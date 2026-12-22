//! Relógio da abertura: tudo é contado desde a criação do processo (o clique).

use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

static T0: OnceLock<Instant> = OnceLock::new();

/// Primeira linha do programa. Devolve quanto o sistema levou para chegar aqui.
pub fn start() -> Duration {
    let before = since_launch().unwrap_or_default();
    let now = Instant::now();
    let _ = T0.set(now.checked_sub(before).unwrap_or(now));
    before
}

pub fn elapsed() -> Duration {
    T0.get().map(|t| t.elapsed()).unwrap_or_default()
}

/// Quem mede passa a hora do pedido; no uso normal vale a criação do processo.
fn since_launch() -> Option<Duration> {
    if let Some(ns) = std::env::var("FITXT_LAUNCH").ok().and_then(|v| v.parse::<u64>().ok()) {
        return SystemTime::now().duration_since(UNIX_EPOCH + Duration::from_nanos(ns)).ok().filter(|d| d.as_secs() < 60);
    }
    process_age()
}

#[cfg(windows)]
fn process_age() -> Option<Duration> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut born, mut a, mut b, mut c, mut now) = (z, z, z, z, z);
    // SAFETY: ponteiros para variáveis locais válidas.
    unsafe {
        if GetProcessTimes(GetCurrentProcess(), &mut born, &mut a, &mut b, &mut c) == 0 {
            return None;
        }
        GetSystemTimePreciseAsFileTime(&mut now);
    }
    let v = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
    v(now).checked_sub(v(born)).map(|t| Duration::from_nanos(t * 100))
}

#[cfg(not(windows))]
fn process_age() -> Option<Duration> {
    None
}

/// Espera o sistema compor o quadro já entregue: a partir daqui está na tela.
pub fn wait_composed() {
    #[cfg(windows)]
    // SAFETY: sem parâmetros; só espera a próxima composição.
    unsafe {
        windows_sys::Win32::Graphics::Dwm::DwmFlush();
    }
}
