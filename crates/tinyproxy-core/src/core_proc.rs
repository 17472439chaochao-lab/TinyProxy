//! sing-box core process management.
//!
//! The core binary is NOT bundled with this MIT-licensed code (sing-box is
//! GPL-3.0). It is downloaded separately into the app data directory, or
//! placed next to the executable by the user.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub fn core_binary_name() -> &'static str {
    if cfg!(windows) {
        "sing-box.exe"
    } else {
        "sing-box"
    }
}

/// Look for the core binary: next to the executable first, then in the
/// given data directory (`<data>/core/`).
pub fn find_core_binary(data_dir: &Path) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(core_binary_name());
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let candidate = data_dir.join("core").join(core_binary_name());
    candidate.is_file().then_some(candidate)
}

pub struct CoreProcess {
    child: Option<Child>,
}

impl Default for CoreProcess {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreProcess {
    pub fn new() -> Self {
        Self { child: None }
    }

    pub fn is_running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// Validate the config with `sing-box check`, then start the core.
    pub fn start(&mut self, binary: &Path, config_path: &Path, work_dir: &Path) -> io::Result<()> {
        self.stop();
        let check = Command::new(binary)
            .args(["check", "-c"])
            .arg(config_path)
            .current_dir(work_dir)
            .output()?;
        if !check.status.success() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "sing-box config check failed: {}",
                    String::from_utf8_lossy(&check.stderr)
                ),
            ));
        }
        let child = Command::new(binary)
            .args(["run", "-c"])
            .arg(config_path)
            .current_dir(work_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        self.child = Some(child);
        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for CoreProcess {
    fn drop(&mut self) {
        self.stop();
    }
}
