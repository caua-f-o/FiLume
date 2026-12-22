//! FiTXT — texto, Markdown, código e dados do ecossistema FiLume.
//!
//! T0 (docs/plano-texto.md): prova de velocidade. Abre e rola arquivos de
//! texto, só leitura, mostra quanto a abertura levou e mede os modos de desenho.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod bench;
mod clock;
mod doc;
mod raster;
mod soft;
#[cfg(windows)]
mod floor;
mod view;

use egui::{Color32, FontFamily, RichText};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    OpenGl,
    Cpu,
}

impl Mode {
    fn key(self) -> &'static str {
        if self == Mode::OpenGl { "opengl" } else { "cpu" }
    }
    fn parse(s: &str) -> Option<Mode> {
        match s.trim() {
            "opengl" => Some(Mode::OpenGl),
            "cpu" => Some(Mode::Cpu),
            _ => None,
        }
    }
}

pub struct Colors {
    pub bg: Color32,
    pub bar: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub line: Color32,
}

fn colors(dark: bool) -> Colors {
    let c = Color32::from_rgb;
    if dark {
        Colors { bg: c(0x16, 0x18, 0x1B), bar: c(0x20, 0x23, 0x27), text: c(0xE6, 0xE8, 0xEB), muted: c(0x9A, 0xA1, 0xA9), line: c(0x4A, 0x50, 0x57) }
    } else {
        Colors { bg: c(0xFC, 0xFC, 0xFD), bar: c(0xEF, 0xF1, 0xF4), text: c(0x1B, 0x1D, 0x20), muted: c(0x5E, 0x65, 0x6E), line: c(0xBD, 0xC3, 0xCB) }
    }
}

/// Milissegundos (ou segundos) com vírgula.
pub fn num(v: f64) -> String {
    let d = if v < 10.0 { 1 } else { 0 };
    format!("{v:.d$}").replace('.', ",")
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn size_text(b: u64) -> String {
    let (v, u) = match b {
        0..1024 => return format!("{b} bytes"),
        1024..1_048_576 => (b as f64 / 1024.0, "KB"),
        1_048_576..1_073_741_824 => (b as f64 / 1_048_576.0, "MB"),
        _ => (b as f64 / 1_073_741_824.0, "GB"),
    };
    format!("{} {u}", num(v))
}

fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut o = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            o.push('.');
        }
        o.push(c);
    }
    o
}

pub fn system() -> String {
    #[cfg(windows)]
    let os = {
        // só o número: o resto vem na página de código do terminal
        let v = std::process::Command::new("cmd").args(["/c", "ver"]).stdout_text();
        format!("Windows {}", v.split(|c: char| !c.is_ascii_digit() && c != '.').find(|p| p.contains('.')).unwrap_or(""))
    };
    #[cfg(not(windows))]
    let os = std::env::consts::OS.to_string();
    format!("{os} · {} núcleos lógicos", std::thread::available_parallelism().map_or(0, |n| n.get()))
}

#[cfg(windows)]
trait StdoutText {
    fn stdout_text(&mut self) -> String;
}
#[cfg(windows)]
impl StdoutText for std::process::Command {
    fn stdout_text(&mut self) -> String {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: sem piscar um terminal
        let o = self.creation_flags(0x0800_0000).output();
        o.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
    }
}

// ---------------------------------------------------------------- arquivos ao lado do programa

fn side_file(name: &str) -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join(name))
}

const MODE_FILE: &str = "FiTXT-modo.txt";
const LOG_FILE: &str = "FiTXT-tempos.txt";

fn append_log(text: &str) {
    use std::io::Write;
    if let Some(p) = side_file(LOG_FILE) {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
            let _ = f.write_all(text.replace('\n', "\r\n").as_bytes());
        }
    }
}

// ---------------------------------------------------------------- fontes

type Fonts = [Option<Vec<u8>>; 2];

fn read_fonts() -> Fonts {
    let find = |names: &[&str]| {
        let dir = if cfg!(windows) { std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()) + "\\Fonts\\" } else { "/usr/share/fonts/truetype/dejavu/".into() };
        names.iter().find_map(|n| std::fs::read(format!("{dir}{n}")).ok())
    };
    [find(&["segoeui.ttf"]), find(&["consola.ttf", "lucon.ttf", "cour.ttf", "DejaVuSansMono.ttf"])]
}

fn install_fonts(ctx: &egui::Context, [ui, mono]: Fonts) {
    let mut f = egui::FontDefinitions::empty();
    let inter = include_bytes!("../../../assets/fonts/Inter-Regular.otf");
    let mut add = |name: &str, data: Option<Vec<u8>>| {
        let d = data.map(egui::FontData::from_owned).unwrap_or_else(|| egui::FontData::from_static(inter));
        f.font_data.insert(name.into(), Arc::new(d));
    };
    add("ui", ui);
    add("mono", mono);
    f.families.insert(FontFamily::Proportional, vec!["ui".into()]);
    f.families.insert(FontFamily::Monospace, vec!["mono".into(), "ui".into()]);
    ctx.set_fonts(f);
}

// ---------------------------------------------------------------- aplicativo

struct App {
    mode: Mode,
    gpu: String,
    main_at: Duration,
    ready_at: Duration,
    /// Primeira tela com o texto (só do arquivo aberto junto com o programa).
    shown_at: Option<Duration>,
    /// O texto foi desenhado neste quadro da egui.
    drawn: Option<u64>,
    loader: Option<doc::Loader>,
    opened_at: Instant,
    /// Tempo do arquivo aberto com a janela já na tela.
    warm: Option<Duration>,
    warm_open: bool,
    doc: Option<doc::Doc>,
    view: view::View,
    bench: Option<bench::Bench>,
    bench_open: bool,
    bench_logged: bool,
    /// Este processo está sendo medido.
    probe: Option<bool>,
    probe_frames: Vec<f64>,
}

impl App {
    fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        let l = doc::Loader::start(path);
        l.attach(ctx);
        self.loader = Some(l);
        self.doc = None;
        self.view = Default::default();
        self.opened_at = Instant::now();
        self.warm = None;
        self.warm_open = true;
        self.drawn = None;
        self.bench_open = false;
        self.title(ctx);
    }

    fn title(&self, ctx: &egui::Context) {
        if let Some(n) = self.loader.as_ref().and_then(|l| l.path.file_name()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!("{} · FiTXT", n.to_string_lossy())));
        }
    }

    /// Anota quando o texto chegou à tela: o quadro seguinte ao que o desenhou.
    fn track(&mut self, ctx: &egui::Context) {
        let now = ctx.cumulative_frame_nr();
        let Some(f) = self.drawn else { return };
        if now <= f || (self.shown_at.is_some() && !self.warm_open) || (self.warm_open && self.warm.is_some()) {
            return;
        }
        clock::wait_composed();
        if self.warm_open {
            self.warm = Some(self.opened_at.elapsed());
            return;
        }
        self.shown_at = Some(clock::elapsed());
        if self.probe.is_none() {
            let d = self.doc.as_ref();
            append_log(&format!(
                "{} · {} · programa começou {} ms · janela pronta {} ms · texto na tela {} ms\n",
                self.mode.key(),
                size_text(d.map_or(0, |d| d.bytes)),
                num(ms(self.main_at)),
                num(ms(self.ready_at)),
                num(ms(self.shown_at.unwrap()))
            ));
        }
    }

    /// Processo medido: com 100 KB sai assim que mostra; com 200 MB espera o
    /// arquivo todo e pula por ele, medindo o trabalho de cada quadro.
    fn run_probe(&mut self, ctx: &egui::Context, big: bool, cpu: Option<f32>) {
        ctx.request_repaint();
        let Some(shown) = self.shown_at else { return };
        let mut s = bench::Sample { mode: self.mode.key().into(), main: ms(self.main_at), ready: ms(self.ready_at), shown: ms(shown), gpu: self.gpu.clone(), ..Default::default() };
        if big {
            let Some(d) = self.doc.as_ref().filter(|d| d.complete) else { return };
            // o primeiro valor ainda é de um quadro anterior aos saltos
            if let Some(c) = cpu {
                self.probe_frames.push(c as f64 * 1e3);
            }
            let n = self.probe_frames.len();
            if n == 1 {
                // o pior caso para o processador é a tela cheia
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            }
            if n < 91 {
                self.view.line = (n * 7919 % 97) as f64 / 97.0 * d.text.len_lines() as f64;
                return;
            }
            // os primeiros quadros são da troca de tamanho
            let mut v = self.probe_frames.split_off(10);
            let size = ctx.content_rect().size() * ctx.pixels_per_point();
            s.gpu = format!("rolagem medida em {:.0}x{:.0} pixels", size.x, size.y);
            // da abertura do programa: o arquivo começa a ser lido logo no início
            s.full = ms(self.main_at + d.full_in);
            s.frame = bench::median(&mut v);
            s.frame_max = v.iter().copied().fold(0.0, f64::max);
        }
        bench::report(&s);
        std::process::exit(0);
    }

    fn pick(&mut self, ctx: &egui::Context) {
        if let Some(p) = rfd::FileDialog::new().set_title("Abrir arquivo de texto").pick_file() {
            self.open(p, ctx);
        }
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            if ui.button("Abrir…").clicked() {
                self.pick(&ui.ctx().clone());
            }
            if ui.button("Medir abertura").clicked() {
                self.bench_open = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let before = self.mode_choice(ui);
                if let Some(m) = before {
                    if let Some(p) = side_file(MODE_FILE) {
                        let _ = std::fs::write(p, m.key());
                    }
                }
            });
        });
    }

    fn mode_choice(&mut self, ui: &mut egui::Ui) -> Option<Mode> {
        let id = egui::Id::new("proximo-modo");
        let mut next = ui.data(|d| d.get_temp::<bool>(id)).map_or(self.mode, |gl| if gl { Mode::OpenGl } else { Mode::Cpu });
        let old = next;
        ui.selectable_value(&mut next, Mode::Cpu, "Processador");
        ui.selectable_value(&mut next, Mode::OpenGl, "OpenGL");
        ui.label("Próxima abertura:");
        (next != old).then(|| {
            ui.data_mut(|d| d.insert_temp(id, next == Mode::OpenGl));
            next
        })
    }

    fn status(&self, ui: &mut egui::Ui, c: &Colors) {
        ui.horizontal_centered(|ui| {
            if let Some(d) = &self.doc {
                if d.error.is_none() {
                    let lines = d.text.len_lines();
                    let mut t = format!("{} · {} · {} {}", size_text(d.bytes), d.encoding, thousands(lines), if lines == 1 { "linha" } else { "linhas" });
                    if d.truncated {
                        t += " · mostrando só os primeiros 64 MB";
                    } else if !d.complete {
                        t += " · carregando o resto…";
                    }
                    if d.binary {
                        t += " · não parece ser texto";
                    }
                    ui.label(RichText::new(t).color(c.muted));
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut t = match (self.warm_open, self.warm, self.shown_at) {
                    (true, Some(w), _) => format!("Texto na tela em {} ms (janela já aberta)", num(ms(w))),
                    (false, _, Some(s)) => format!("Texto na tela em {} ms", num(ms(s))),
                    _ => return,
                };
                if let Some(d) = self.doc.as_ref().filter(|d| d.complete && !d.truncated && d.full_in > d.first_in) {
                    t += &format!(" · arquivo todo lido em {} ms", num(ms(d.full_in)));
                }
                ui.label(RichText::new(t).color(c.text)).on_hover_text(format!(
                    "{}\nPrograma começou: {} ms\nJanela pronta: {} ms",
                    self.gpu,
                    num(ms(self.main_at)),
                    num(ms(self.ready_at))
                ));
            });
        });
    }

    fn bench_page(&mut self, ui: &mut egui::Ui, c: &Colors) {
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(24.0).show(ui, |ui| {
                ui.visuals_mut().override_text_color = Some(c.text);
                ui.set_max_width(820.0);
                ui.label(RichText::new("Medir abertura").size(22.0));
                ui.add_space(4.0);
                ui.label(RichText::new("O FiTXT abre e fecha sozinho várias vezes, com um arquivo de 100 KB e outro de 200 MB criados na pasta temporária e apagados no fim. Leva até um minuto na maioria dos PCs. Não mexa no mouse nem no teclado enquanto mede.").color(c.muted));
                ui.add_space(12.0);
                let running = self.bench.as_ref().is_some_and(|b| !b.state.lock().unwrap().finished);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!running, egui::Button::new(if self.bench.is_some() { "Medir de novo" } else { "Começar" })).clicked() {
                        self.bench = Some(bench::Bench::start(ui.ctx().clone()));
                        self.bench_logged = false;
                    }
                    if ui.button("Voltar").clicked() {
                        self.bench_open = false;
                        if running {
                            self.bench = None;
                        }
                    }
                });
                let Some(b) = &self.bench else { return };
                let s = b.state.lock().unwrap();
                ui.add_space(12.0);
                if !s.finished {
                    ui.add(egui::ProgressBar::new(s.done as f32 / s.total.max(1) as f32).desired_width(420.0).text(format!("{} de {}", s.done, s.total)));
                    ui.add_space(8.0);
                }
                for (id, title, cols, rows) in [("p", "Arquivo de 100 KB, programa fechado", bench::SMALL_COLS, s.small_rows()), ("g", "Arquivo de 200 MB", bench::BIG_COLS, s.big_rows())] {
                    if rows.is_empty() {
                        continue;
                    }
                    ui.label(RichText::new(title).size(16.0));
                    egui::Grid::new(id).num_columns(5).spacing([28.0, 8.0]).show(ui, |ui| {
                        ui.label("");
                        for t in cols {
                            ui.label(RichText::new(t).color(c.muted));
                        }
                        ui.end_row();
                        for r in rows {
                            ui.label(&r.mode);
                            for v in r.v {
                                ui.label(format!("{} ms", num(v)));
                            }
                            ui.end_row();
                        }
                    });
                    ui.add_space(14.0);
                }
                for n in &s.notes {
                    ui.label(RichText::new(n).color(Color32::from_rgb(0xD9, 0x5A, 0x3A)));
                }
                if s.finished {
                    if !self.bench_logged {
                        self.bench_logged = true;
                        append_log(&format!("\n{}\n", s.report()));
                    }
                    if ui.button("Copiar resultado").clicked() {
                        ui.ctx().copy_text(s.report());
                    }
                    ui.label(RichText::new(format!("Também gravado em {LOG_FILE}, ao lado do programa.")).color(c.muted));
                }
            });
        });
    }
}

impl eframe::App for App {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        soft::SoftApp::close(self);
    }
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        soft::SoftApp::ui(self, ctx, frame.info().cpu_usage);
    }
}

impl soft::SoftApp for App {
    fn close(&mut self) {
        if let Some(b) = self.bench.take() {
            b.stop();
        }
    }

    fn clear(&self, ctx: &egui::Context) -> Color32 {
        colors(ctx.style().visuals.dark_mode).bg
    }

    fn ui(&mut self, ctx: &egui::Context, cpu: Option<f32>) {
        self.track(ctx);
        if let Some(d) = self.loader.as_ref().and_then(|l| l.take()) {
            self.doc = Some(d);
        }
        if let Some(big) = self.probe {
            self.run_probe(ctx, big, cpu);
        }
        if let Some(p) = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone())) {
            self.open(p, ctx);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O)) {
            self.pick(ctx);
        }
        let c = colors(ctx.style().visuals.dark_mode);
        let bar = egui::Frame::new().fill(c.bar).inner_margin(egui::Margin::symmetric(12, 4));
        egui::TopBottomPanel::top("topo").exact_height(44.0).frame(bar).show_separator_line(false).show(ctx, |ui| self.toolbar(ui));
        egui::TopBottomPanel::bottom("rodape").exact_height(32.0).frame(bar).show_separator_line(false).show(ctx, |ui| self.status(ui, &c));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(c.bg)).show(ctx, |ui| {
            if self.bench_open {
                return self.bench_page(ui, &c);
            }
            match &self.doc {
                Some(d) if d.error.is_some() => {
                    ui.centered_and_justified(|ui| ui.label(format!("Não foi possível abrir o arquivo.\n{}", d.error.as_deref().unwrap_or(""))));
                }
                Some(d) => {
                    self.view.show(ui, &d.text, &c);
                    if self.drawn.is_none() {
                        self.drawn = Some(ctx.cumulative_frame_nr());
                        ctx.request_repaint();
                    }
                }
                None if self.loader.is_none() => {
                    ui.centered_and_justified(|ui| ui.label(RichText::new("Arraste um arquivo de texto para cá ou use Abrir").color(c.muted)));
                }
                None => {}
            }
        });
    }
}

fn main() {
    let main_at = clock::start();
    let file = std::env::args_os().nth(1).map(PathBuf::from);
    let probe = std::env::var("FITXT_BENCH").ok().map(|v| v == "big");
    let wanted = std::env::var("FITXT_MODE").ok();
    #[cfg(windows)]
    if let (Some("gdi"), Some(f)) = (wanted.as_deref(), &file) {
        floor::run(f, main_at);
    }
    let mode = wanted
        .as_deref()
        .and_then(Mode::parse)
        .or_else(|| Mode::parse(&std::fs::read_to_string(side_file(MODE_FILE)?).ok()?))
        .unwrap_or(Mode::Cpu);

    // arquivo e fontes são lidos enquanto o sistema cria a janela
    let loader = file.clone().map(doc::Loader::start);
    let fonts = std::thread::spawn(read_fonts);

    if let Err(e) = run(mode, main_at, probe, loader, fonts) {
        // sem retorno possível no mesmo processo: reabre no outro modo, uma vez
        let retry = probe.is_none() && std::env::var_os("FITXT_RETRY").is_none();
        if retry {
            append_log(&format!("{} falhou: {e}\n", mode.key()));
            let other = if mode == Mode::OpenGl { Mode::Cpu } else { Mode::OpenGl };
            if let Ok(exe) = std::env::current_exe() {
                let _ = std::process::Command::new(exe).args(file).env("FITXT_MODE", other.key()).env("FITXT_RETRY", "1").spawn();
            }
            return;
        }
        if probe.is_none() {
            rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("FiTXT").set_description(format!("Não foi possível abrir a janela.\n{e}")).show();
        }
        std::process::exit(2);
    }
}

fn run(mode: Mode, main_at: Duration, probe: Option<bool>, loader: Option<doc::Loader>, fonts: std::thread::JoinHandle<Fonts>) -> Result<(), String> {
    let title = loader.as_ref().and_then(|l| l.path.file_name().map(|n| format!("{} · FiTXT", n.to_string_lossy()))).unwrap_or_else(|| "FiTXT".into());
    let viewport = egui::ViewportBuilder::default().with_title(&title).with_app_id("filume-txt").with_inner_size([1100.0, 760.0]).with_min_inner_size([560.0, 360.0]);
    let started = std::cell::Cell::new(false);
    let make = |ctx: &egui::Context, gpu: String| {
        started.set(true);
        let ready_at = clock::elapsed();
        install_fonts(ctx, fonts.join().unwrap_or_default());
        if let Some(l) = &loader {
            l.attach(ctx);
        }
        App {
            mode,
            gpu,
            main_at,
            ready_at,
            shown_at: None,
            drawn: None,
            loader,
            opened_at: Instant::now(),
            warm: None,
            warm_open: false,
            doc: None,
            view: Default::default(),
            bench: None,
            bench_open: false,
            bench_logged: false,
            probe,
            probe_frames: Vec::new(),
        }
    };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match mode {
        Mode::Cpu => soft::run(viewport, |ctx| make(ctx, "sem placa de vídeo".into())),
        Mode::OpenGl => {
            let options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Glow, centered: true, ..Default::default() };
            eframe::run_native(&title, options, Box::new(|cc| Ok(Box::new(make(&cc.egui_ctx, gpu_name(cc)))))).map_err(|e| e.to_string())
        }
    }));
    match r {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(e),
        Err(p) if started.get() => std::panic::resume_unwind(p),
        Err(_) => Err("a placa de vídeo não aceitou este modo".into()),
    }
}

fn gpu_name(cc: &eframe::CreationContext<'_>) -> String {
    if let Some(gl) = &cc.gl {
        use eframe::glow::HasContext;
        // SAFETY: contexto OpenGL atual, na linha de execução que o criou.
        return unsafe { gl.get_parameter_string(eframe::glow::RENDERER) };
    }
    String::new()
}

