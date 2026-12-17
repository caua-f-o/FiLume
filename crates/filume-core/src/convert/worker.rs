//! Processo trabalhador isolado.
//!
//! O app nunca abre o arquivo a converter: inicia o próprio executável com
//! [`WORKER_FLAG`], prende-o num Job (memória, um processo só, morre junto
//! com o app) e manda a tarefa pela entrada padrão. O trabalhador, antes de
//! ler a tarefa, baixa a própria integridade e proíbe criar processos
//! (`fl_sandbox_enter`). Só nas conversões pelo motor de Office o Job aceita
//! os processos do LibreOffice, que herdam a integridade baixa e o Job. As respostas voltam pela saída padrão, uma por linha:
//!
//! ```text
//! S <bits>      isolamento ativo (1 integridade baixa, 2 sem processos, 4 memória, 8 CPU)
//! P <fração>    progresso
//! R <json>      resposta
//! E <texto>     erro
//! ```

use super::exec::{self, Outcome, Task};
use super::media::{self, Probe};
use crate::{ffi, path_c, Result};
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Primeiro argumento que põe o executável no modo trabalhador.
pub const WORKER_FLAG: &str = "--filume-worker";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Request {
    Convert(Task),
    Probe(PathBuf),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub enum Reply {
    Converted(Outcome),
    Probed(Probe),
    Cancelled,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Memória reservável pelo trabalhador (MB).
    pub memory_mb: i64,
    /// Tempo de CPU (s); 0 = sem limite.
    pub cpu_seconds: i32,
    /// Sem nenhum sinal de progresso por este tempo, o trabalhador é encerrado.
    pub stall: Duration,
    /// Processos no Job: 1 = só o trabalhador (não pode criar processos);
    /// mais que 1 só para o motor de Office (LibreOffice).
    pub processes: i32,
}

impl Limits {
    pub fn for_probe() -> Limits {
        Limits { memory_mb: 2048, cpu_seconds: 60, stall: Duration::from_secs(45), processes: 1 }
    }
    pub fn for_family(f: super::Family) -> Limits {
        use super::Family::*;
        let memory_mb = match f {
            Video => 6144,
            Audio | Subtitle | Text | Archive => 2048,
            Image | Animation => 4096,
            Pdf | Spreadsheet | Document | Presentation | Ebook => 3072,
        };
        Limits { memory_mb, cpu_seconds: 0, stall: Duration::from_secs(300), processes: 1 }
    }
    /// Limites da conversão `family` → `target` (o motor de Office roda em
    /// processos próprios, presos no mesmo Job).
    pub fn for_task(f: super::Family, target: &str) -> Limits {
        let mut l = Limits::for_family(f);
        let office_route = match f {
            super::Family::Spreadsheet => target == "pdf",
            super::Family::Ebook => matches!(target, "pdf" | "docx"),
            _ => false,
        };
        if f.needs_office() || (office_route && super::office::available()) {
            l.processes = super::office::PROCESSES;
        }
        l
    }
}

/// Isto é um trabalhador? (chame no começo do `main`)
pub fn is_worker() -> bool {
    std::env::args().nth(1).as_deref() == Some(WORKER_FLAG)
}

fn arg_after(args: &[String], name: &str) -> Option<i64> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|v| v.parse().ok())
}

fn emit(line: &str) {
    let out = std::io::stdout();
    let mut l = out.lock();
    let _ = writeln!(l, "{}", line.replace('\n', " "));
    let _ = l.flush();
}

/// Laço do trabalhador: isola, lê uma tarefa, executa, responde e sai.
pub fn worker_main() -> ! {
    let args: Vec<String> = std::env::args().collect();
    let mem = arg_after(&args, "--mem").unwrap_or(4096);
    let cpu = arg_after(&args, "--cpu").unwrap_or(0) as i32;
    let procs = arg_after(&args, "--procs").unwrap_or(1) as i32;
    let got = unsafe { ffi::fl_sandbox_enter(mem, cpu, (procs > 1) as i32) };
    emit(&format!("S {got}"));
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line).is_err() || line.trim().is_empty() {
        emit("E tarefa vazia");
        std::process::exit(2);
    }
    let req: Request = match serde_json::from_str(line.trim()) {
        Ok(r) => r,
        Err(e) => {
            emit(&format!("E tarefa inválida: {e}"));
            std::process::exit(2);
        }
    };
    let res = std::panic::catch_unwind(|| serve(req));
    let code = match res {
        Ok(Ok(reply)) => {
            emit(&format!("R {}", serde_json::to_string(&reply).unwrap_or_default()));
            0
        }
        Ok(Err(e)) => {
            emit(&format!("E {e}"));
            1
        }
        Err(_) => {
            emit("E erro interno do conversor");
            1
        }
    };
    std::process::exit(code)
}

fn serve(req: Request) -> Result<Reply> {
    match req {
        Request::Probe(p) => media::probe(&p).map(Reply::Probed),
        Request::Convert(task) => {
            let mut last = -1.0f64;
            let mut at = Instant::now();
            let mut progress = |f: f64| {
                if f - last >= 0.005 || at.elapsed() >= Duration::from_millis(500) || f >= 1.0 {
                    last = f;
                    at = Instant::now();
                    emit(&format!("P {f:.4}"));
                }
                true
            };
            Ok(match exec::run(&task, &mut progress)? {
                Some(o) => Reply::Converted(o),
                None => Reply::Cancelled,
            })
        }
    }
}

/// Lado do app: inicia trabalhadores.
#[derive(Clone, Debug)]
pub struct Runner {
    pub exe: PathBuf,
}

/// Resposta com o isolamento que de fato ficou ativo.
#[derive(Clone, Debug)]
pub struct Answer {
    pub reply: Reply,
    pub sandbox: u32,
}

impl Runner {
    /// O próprio executável do app.
    pub fn current() -> Result<Runner> {
        Ok(Runner { exe: std::env::current_exe().map_err(|e| format!("Não foi possível localizar o conversor: {e}"))? })
    }

    /// Executa `req` num trabalhador. `workdir` é a única pasta onde ele grava.
    pub fn call(&self, req: &Request, limits: Limits, workdir: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(f64)) -> Result<Answer> {
        std::fs::create_dir_all(workdir).map_err(|e| format!("Não foi possível criar a pasta de trabalho: {e}"))?;
        let wd = path_c(workdir)?;
        if unsafe { ffi::fl_sandbox_prepare_dir(wd.as_ptr()) } != 0 {
            return Err(crate::last_error());
        }
        let mut cmd = Command::new(&self.exe);
        cmd.arg(WORKER_FLAG)
            .args(["--mem", &limits.memory_mb.to_string(), "--cpu", &limits.cpu_seconds.to_string(), "--procs", &limits.processes.to_string()])
            .env("TEMP", workdir)
            .env("TMP", workdir)
            .env("TMPDIR", workdir)
            .current_dir(workdir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = cmd.spawn().map_err(|e| format!("Não foi possível iniciar o conversor: {e}"))?;
        // o Job antes da tarefa: o trabalhador espera a tarefa na entrada padrão
        let job = unsafe { ffi::fl_sandbox_job(child.id(), limits.memory_mb, limits.processes.max(1)) };
        if job.is_null() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("{}. Por segurança, a conversão não foi feita.", crate::last_error()));
        }
        struct JobGuard(*mut std::ffi::c_void);
        impl Drop for JobGuard {
            fn drop(&mut self) {
                unsafe { ffi::fl_sandbox_job_close(self.0) }
            }
        }
        let guard = JobGuard(job);

        let mut stdin = child.stdin.take().ok_or("sem entrada do conversor")?;
        let line = serde_json::to_string(req).map_err(|e| e.to_string())?;
        let sent = writeln!(stdin, "{line}").and_then(|_| stdin.flush());
        drop(stdin);
        let stdout = child.stdout.take().ok_or("sem saída do conversor")?;
        let (tx, rx) = mpsc::channel::<String>();
        let reader = std::thread::spawn(move || {
            for l in BufReader::new(stdout).lines() {
                let Ok(l) = l else { break };
                if tx.send(l).is_err() {
                    break;
                }
            }
        });

        let mut sandbox = 0u32;
        let mut reply: Option<Reply> = None;
        let mut error: Option<String> = None;
        let mut last = Instant::now();
        let kill = |child: &mut std::process::Child| {
            let _ = child.kill();
            let _ = child.wait();
        };
        loop {
            if cancel.load(Ordering::Relaxed) {
                kill(&mut child);
                drop(guard);
                let _ = reader.join();
                return Ok(Answer { reply: Reply::Cancelled, sandbox });
            }
            match rx.recv_timeout(Duration::from_millis(150)) {
                Ok(l) => {
                    last = Instant::now();
                    let (tag, rest) = (l.get(..2).unwrap_or(""), l.get(2..).unwrap_or(""));
                    match tag {
                        "S " => sandbox = rest.trim().parse().unwrap_or(0),
                        "P " => progress(rest.trim().parse::<f64>().unwrap_or(0.0).clamp(0.0, 1.0)),
                        "R " => match serde_json::from_str::<Reply>(rest) {
                            Ok(r) => reply = Some(r),
                            Err(e) => error = Some(format!("resposta inválida do conversor: {e}")),
                        },
                        "E " => error = Some(rest.to_string()),
                        _ => {}
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if last.elapsed() > limits.stall {
                        kill(&mut child);
                        drop(guard);
                        let _ = reader.join();
                        return Err("O conversor parou de responder e foi encerrado. O arquivo pode estar danificado.".into());
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let status = child.wait();
        drop(guard);
        let _ = reader.join();
        if let Some(r) = reply {
            return Ok(Answer { reply: r, sandbox });
        }
        if let Some(e) = error {
            return Err(e);
        }
        if sent.is_err() {
            return Err("O conversor não aceitou a tarefa.".into());
        }
        let how = status.map(|s| s.to_string()).unwrap_or_default();
        Err(format!(
            "O conversor parou de forma inesperada ({how}). O arquivo pode estar danificado, ser grande demais para a memória disponível ou explorar uma falha; nada foi gravado no destino."
        ))
    }
}
