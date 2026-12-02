//! Safe boundary to the C++ core.
//!
//! Everything that crosses it is an owned value (`String`, `Vec`) or the
//! engine behind a `UniquePtr`, so Rust controls every lifetime: no raw
//! pointer from C++ ever reaches the UI code, and C++ exceptions come back as
//! `Result::Err` instead of unwinding through Rust.

#[cxx::bridge(namespace = "filume::bridge")]
pub mod ffi {
    /// An app of the ecosystem.
    #[derive(Clone, Debug)]
    pub struct AppInfo {
        pub id: String,
        pub name: String,
        pub tagline: String,
        /// 0xRRGGBB
        pub accent: u32,
    }

    /// What the core decided about one file.
    #[derive(Clone, Debug)]
    pub struct Resolution {
        pub path: String,
        pub file_name: String,
        pub extension: String,
        pub size_bytes: u64,
        /// Stable id: document, image, audio, video, archive, text, executable, unknown.
        pub kind: String,
        pub kind_label: String,
        pub type_label: String,
        pub mime: String,
        pub method_label: String,
        /// Empty when no app of the ecosystem should open the file.
        pub app_id: String,
        pub extension_mismatch: bool,
        pub remembered: bool,
        pub error: String,
    }

    #[derive(Clone, Debug)]
    pub struct LaunchPlan {
        pub program: String,
        pub args: Vec<String>,
    }

    unsafe extern "C++" {
        include!("filume-app/cpp/bridge.hpp");

        type Engine;

        fn new_engine() -> UniquePtr<Engine>;
        fn apps(self: &Engine) -> Vec<AppInfo>;
        fn resolve(self: &Engine, path: &str) -> Result<Resolution>;
        fn remember(self: Pin<&mut Engine>, extension: &str, app_id: &str);
        fn forget(self: Pin<&mut Engine>, extension: &str);
        fn launch_plan(self: &Engine, app_id: &str, path: &str) -> LaunchPlan;
    }
}

pub use ffi::{AppInfo, LaunchPlan, Resolution};

/// Owns the C++ engine. Not `Send`: it lives on the UI thread only.
pub struct Core {
    engine: cxx::UniquePtr<ffi::Engine>,
}

impl Core {
    pub fn new() -> Self {
        let engine = ffi::new_engine();
        assert!(!engine.is_null(), "the C++ core failed to start");
        Self { engine }
    }

    pub fn apps(&self) -> Vec<AppInfo> {
        self.engine.apps()
    }

    pub fn resolve(&self, path: &std::path::Path) -> Resolution {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let Some(utf8) = path.to_str() else {
            return failed(path, file_name, "o caminho não é UTF-8 válido".into());
        };
        match self.engine.resolve(utf8) {
            Ok(resolution) => resolution,
            Err(e) => failed(path, file_name, format!("erro no núcleo: {}", e.what())),
        }
    }

    pub fn remember(&mut self, extension: &str, app_id: &str) {
        self.engine.pin_mut().remember(extension, app_id);
    }

    #[allow(dead_code)] // exposed for the upcoming preferences screen
    pub fn forget(&mut self, extension: &str) {
        self.engine.pin_mut().forget(extension);
    }

    pub fn launch_plan(&self, app_id: &str, path: &str) -> LaunchPlan {
        self.engine.launch_plan(app_id, path)
    }
}

fn failed(path: &std::path::Path, file_name: String, error: String) -> Resolution {
    Resolution {
        path: path.display().to_string(),
        file_name,
        extension: String::new(),
        size_bytes: 0,
        kind: "unknown".into(),
        kind_label: "Desconhecido".into(),
        type_label: String::new(),
        mime: String::new(),
        method_label: String::new(),
        app_id: String::new(),
        extension_mismatch: false,
        remembered: false,
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn resolves_a_real_file_through_the_bridge() {
        let dir = std::env::temp_dir().join(format!("filume-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ação.png");
        std::fs::File::create(&file)
            .unwrap()
            .write_all(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0x0D])
            .unwrap();

        let core = Core::new();
        let r = core.resolve(&file);
        assert_eq!(r.error, "");
        assert_eq!(r.file_name, "ação.png");
        assert_eq!(r.kind, "image");
        assert_eq!(r.app_id, "imagens");
        assert_eq!(r.size_bytes, 12);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn remembered_choice_round_trips() {
        let mut core = Core::new();
        core.remember("png", "texto");
        let dir = std::env::temp_dir().join(format!("filume-test-r-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.png");
        std::fs::write(&file, [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]).unwrap();
        assert!(core.resolve(&file).remembered);
        core.forget("png");
        assert!(!core.resolve(&file).remembered);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn missing_file_is_an_error_not_a_crash() {
        let core = Core::new();
        let r = core.resolve(std::path::Path::new("/nao/existe/arquivo.pdf"));
        assert!(!r.error.is_empty());
        assert!(r.app_id.is_empty());
    }
}
