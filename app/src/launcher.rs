//! Starts an ecosystem app for a confirmed file.
//!
//! The C++ core decides *what* to run (the launch plan); Rust looks the
//! program up and spawns it, so process handling stays in safe code.

use std::path::PathBuf;
use std::process::Command;

use crate::core_ffi::LaunchPlan;

pub enum Outcome {
    Launched,
    /// The app is part of the ecosystem but not installed yet (expected while
    /// the ecosystem is being built).
    NotInstalled,
}

pub fn launch(plan: &LaunchPlan) -> std::io::Result<Outcome> {
    let Some(program) = find_program(&plan.program) else {
        return Ok(Outcome::NotInstalled);
    };
    let mut child = Command::new(program).args(&plan.args).spawn()?;
    // Reap the child when it exits so it does not linger as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(Outcome::Launched)
}

/// Looks next to the FiLume executable first (apps installed together), then in PATH.
fn find_program(name: &str) -> Option<PathBuf> {
    // Only bare names are accepted: a plan can never point at an arbitrary path.
    if name.is_empty() || name.contains(['/', '\\']) {
        return None;
    }
    let file_name = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    let beside_exe = std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from));
    let path_dirs = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .unwrap_or_default();
    beside_exe
        .into_iter()
        .chain(path_dirs)
        .map(|dir| dir.join(&file_name))
        .find(|candidate| candidate.is_file())
}
