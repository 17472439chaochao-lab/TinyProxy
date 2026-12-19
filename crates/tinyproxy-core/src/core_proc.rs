//! sing-box core process management.
//!
//! The core binary is NOT bundled with this MIT-licensed code (sing-box is
//! GPL-3.0). It is downloaded separately into the app data directory, or
//! placed next to the executable by the user.

use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
#[cfg(target_os = "macos")]
use std::process::Command;
use std::sync::mpsc::Sender;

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

#[cfg(target_os = "macos")]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(target_os = "macos")]
fn applescript_quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

#[cfg(target_os = "macos")]
fn pid_alive(pid: u32) -> bool {
    // Signal 0 checks existence without killing. Inaccessible root pids return EPERM
    // on Unix `kill`, while `ps -p <pid>` cleanly checks if the process exists.
    Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "pid="])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub struct CoreProcess {
    child: Option<Child>,
    #[cfg(target_os = "macos")]
    privileged_pid: Option<u32>,
    #[cfg(target_os = "macos")]
    pid_path: Option<PathBuf>,
}

impl Default for CoreProcess {
    fn default() -> Self {
        Self::new()
    }
}

impl CoreProcess {
    pub fn new() -> Self {
        Self {
            child: None,
            #[cfg(target_os = "macos")]
            privileged_pid: None,
            #[cfg(target_os = "macos")]
            pid_path: None,
        }
    }

    pub fn is_running(&mut self) -> bool {
        if let Some(child) = self.child.as_mut() {
            return matches!(child.try_wait(), Ok(None));
        }
        #[cfg(target_os = "macos")]
        if let Some(pid) = self.privileged_pid {
            if pid_alive(pid) {
                return true;
            }
            self.privileged_pid = None;
        }
        false
    }

    /// Validate the config with `sing-box check`, then start the core.
    pub fn start(&mut self, binary: &Path, config_path: &Path, work_dir: &Path) -> io::Result<()> {
        self.start_inner(binary, config_path, work_dir, false, None)
    }

    /// Validate and start the core, forwarding stdout/stderr lines to `log_tx`.
    pub fn start_with_logs(
        &mut self,
        binary: &Path,
        config_path: &Path,
        work_dir: &Path,
        log_tx: Sender<String>,
    ) -> io::Result<()> {
        self.start_inner(binary, config_path, work_dir, false, Some(log_tx))
    }

    /// Validate and start the core; when `privileged` is true on macOS,
    /// prompts the user via the native administrator password dialog so TUN
    /// interfaces can be created.
    pub fn start_with_mode(
        &mut self,
        binary: &Path,
        config_path: &Path,
        work_dir: &Path,
        privileged: bool,
        log_tx: Sender<String>,
    ) -> io::Result<()> {
        self.start_inner(binary, config_path, work_dir, privileged, Some(log_tx))
    }

    fn start_inner(
        &mut self,
        binary: &Path,
        config_path: &Path,
        work_dir: &Path,
        privileged: bool,
        log_tx: Option<Sender<String>>,
    ) -> io::Result<()> {
        self.stop();
        let check = crate::silent_command(binary)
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

        if privileged {
            #[cfg(target_os = "macos")]
            {
                return self.start_privileged_macos(binary, config_path, work_dir, log_tx);
            }
        }

        let mut child = crate::silent_command(binary)
            .args(["run", "-c"])
            .arg(config_path)
            .current_dir(work_dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;

        #[cfg(target_os = "macos")]
        {
            let pid_path = work_dir.join("core.pid");
            let _ = std::fs::write(&pid_path, child.id().to_string());
            self.pid_path = Some(pid_path);
        }

        if let Some(tx) = log_tx {
            if let Some(stdout) = child.stdout.take() {
                let tx_out = tx.clone();
                std::thread::spawn(move || {
                    for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                        let _ = tx_out.send(format!("[core] {line}"));
                    }
                });
            }
            if let Some(stderr) = child.stderr.take() {
                let tx_err = tx;
                std::thread::spawn(move || {
                    for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                        let _ = tx_err.send(format!("[core] {line}"));
                    }
                });
            }
        }

        // Verify the core actually stays up (e.g. port already in use makes
        // it exit immediately); callers must not enable the system proxy or
        // report "running" for a dead core.
        std::thread::sleep(std::time::Duration::from_millis(350));
        if let Ok(Some(status)) = child.try_wait() {
            return Err(io::Error::other(format!(
                "sing-box 启动后立即退出（{status}），请查看运行日志"
            )));
        }

        self.child = Some(child);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    fn start_privileged_macos(
        &mut self,
        binary: &Path,
        config_path: &Path,
        work_dir: &Path,
        log_tx: Option<Sender<String>>,
    ) -> io::Result<()> {
        let log_path = work_dir.join("core-tun.log");
        let pid_path = work_dir.join("core.pid");
        let _ = std::fs::write(&log_path, "");
        let _ = std::fs::remove_file(&pid_path);

        // Use python3 with `close_fds=True` and `start_new_session=True` so
        // `osascript` returns immediately instead of hanging on inherited fds.
        let py_launcher = format!(
            "import subprocess; log=open({}, 'ab'); p=subprocess.Popen([{}, 'run', '-c', {}], cwd={}, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT, close_fds=True, start_new_session=True); open({}, 'w').write(str(p.pid))",
            sh_quote(&log_path.to_string_lossy()),
            sh_quote(&binary.to_string_lossy()),
            sh_quote(&config_path.to_string_lossy()),
            sh_quote(&work_dir.to_string_lossy()),
            sh_quote(&pid_path.to_string_lossy()),
        );
        let shell_cmd = format!("/usr/bin/python3 -c {}", sh_quote(&py_launcher));
        let script = format!(
            "do shell script \"{}\" with administrator privileges",
            applescript_quote(&shell_cmd)
        );
        let output = Command::new("osascript").args(["-e", &script]).output()?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                if err.is_empty() {
                    "管理员授权已取消或失败".to_string()
                } else {
                    format!("管理员授权失败：{err}")
                },
            ));
        }

        let pid_str = std::fs::read_to_string(&pid_path)
            .map_err(|e| io::Error::other(format!("读取提权内核 PID 失败：{e}")))?;
        let pid: u32 = pid_str
            .trim()
            .parse()
            .map_err(|_| io::Error::other(format!("无法解析提权后的内核 PID：{pid_str:?}")))?;
        self.privileged_pid = Some(pid);
        self.pid_path = Some(pid_path);

        if let Some(tx) = log_tx {
            let log_path_bg = log_path;
            std::thread::spawn(move || {
                // Tail the log file produced by the privileged sing-box process.
                let mut offset = 0u64;
                let mut idle_ticks = 0u32;
                loop {
                    if let Ok(content) = std::fs::read_to_string(&log_path_bg) {
                        if (content.len() as u64) > offset {
                            let slice = &content[offset as usize..];
                            for line in slice.lines() {
                                let _ = tx.send(format!("[core] {line}"));
                            }
                            offset = content.len() as u64;
                            idle_ticks = 0;
                        } else {
                            idle_ticks += 1;
                        }
                    } else {
                        idle_ticks += 1;
                    }
                    if !pid_alive(pid) && idle_ticks > 2 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
            });
        }

        Ok(())
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(pid) = self.privileged_pid.take() {
                if pid_alive(pid) {
                    let _ = Command::new("kill").arg(pid.to_string()).status();
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    if pid_alive(pid) {
                        let script = format!(
                            "do shell script \"kill {pid} 2>/dev/null || true\" with administrator privileges"
                        );
                        let _ = Command::new("osascript").args(["-e", &script]).status();
                    }
                }
            }
            if let Some(pid_path) = self.pid_path.take() {
                let _ = std::fs::remove_file(pid_path);
            }
        }
    }
}

/// Clean up any stale `sing-box` process recorded in `<data_dir>/core.pid`
/// from a previous unexpected exit.
pub fn cleanup_stale_core(data_dir: &Path) {
    #[cfg(target_os = "macos")]
    {
        let pid_path = data_dir.join("core.pid");
        if let Ok(pid_str) = std::fs::read_to_string(&pid_path) {
            if let Ok(pid) = pid_str.trim().parse::<u32>() {
                if pid_alive(pid) {
                    let _ = Command::new("kill").arg(pid.to_string()).status();
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    if pid_alive(pid) {
                        let script = format!(
                            "do shell script \"kill {pid} 2>/dev/null || true\" with administrator privileges"
                        );
                        let _ = Command::new("osascript").args(["-e", &script]).status();
                    }
                }
            }
        }
        let _ = std::fs::remove_file(pid_path);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = data_dir;
}

impl Drop for CoreProcess {
    fn drop(&mut self) {
        self.stop();
    }
}
