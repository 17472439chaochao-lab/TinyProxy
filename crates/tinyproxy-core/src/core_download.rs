//! Automatic platform-aware download of the `sing-box` core binary with
//! real-time progress reporting and cancellation support.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use crate::core_proc::core_binary_name;

#[derive(Debug, Clone)]
pub enum DownloadProgress {
    Stage(String),
    Progress {
        stage: String,
        downloaded: u64,
        total: u64,
    },
    Done(PathBuf),
    Cancelled,
    Failed(String),
}

/// Return the official `sing-box` release asset OS/arch identifier for this host.
pub fn current_platform_target() -> Result<&'static str, String> {
    let os = std::env::consts::OS;
    let arch = std::env::consts::ARCH;
    match (os, arch) {
        ("macos", "x86_64") => Ok("darwin-amd64"),
        ("macos", "aarch64") => Ok("darwin-arm64"),
        ("linux", "x86_64") => Ok("linux-amd64"),
        ("linux", "aarch64") => Ok("linux-arm64"),
        ("windows", "x86_64") => Ok("windows-amd64"),
        ("windows", "aarch64") => Ok("windows-arm64"),
        _ => Err(format!("暂不支持自动下载此平台内核：{os}/{arch}")),
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

/// Resolve `(version_tag, download_url, asset_size)` for the current platform
/// from the official GitHub release API.
fn resolve_latest_release(target: &str) -> Result<(String, String, u64), String> {
    if let Ok(custom_url) = std::env::var("TINYPROXY_CORE_URL") {
        let trimmed = custom_url.trim();
        if !trimmed.is_empty() {
            return Ok(("custom".to_string(), trimmed.to_string(), 0));
        }
    }

    let output = Command::new("curl")
        .args([
            "-fsSL",
            "--max-time",
            "15",
            "-A",
            "TinyProxy/0.1",
            "https://api.github.com/repos/SagerNet/sing-box/releases/latest",
        ])
        .output()
        .map_err(|e| format!("查询 sing-box 最新版本失败：{e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("查询最新版本失败（退出码 {}）", output.status)
        } else {
            format!("查询最新版本失败：{stderr}")
        });
    }

    let json: serde_json::Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("解析 Release JSON 失败：{e}"))?;
    let tag = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("latest")
        .to_string();
    let assets = json
        .get("assets")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Release 响应中缺少 assets 字段".to_string())?;

    let suffix = if cfg!(windows) {
        format!("-{target}.zip")
    } else {
        format!("-{target}.tar.gz")
    };

    for asset in assets {
        let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name.ends_with(&suffix) && !name.contains("legacy") {
            let url = asset
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "缺少下载链接".to_string())?
                .to_string();
            let size = asset.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
            return Ok((tag, url, size));
        }
    }

    Err(format!("未在 {tag} 中找到匹配 {target} 的内核安装包"))
}

fn find_extracted_binary(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() && path.file_name().and_then(|n| n.to_str()) == Some(name) {
            return Some(path);
        }
        if path.is_dir() {
            if let Some(found) = find_extracted_binary(&path, name) {
                return Some(found);
            }
        }
    }
    None
}

/// Download and install the `sing-box` binary into `<data_dir>/core/`.
///
/// Designed to run on a background thread; reports progress over `tx` and
/// honors `cancel`.
pub fn download_core(
    data_dir: PathBuf,
    cancel: Arc<AtomicBool>,
    tx: Sender<DownloadProgress>,
) {
    let send = |p: DownloadProgress| {
        let _ = tx.send(p);
    };

    let target = match current_platform_target() {
        Ok(t) => t,
        Err(e) => {
            send(DownloadProgress::Failed(e));
            return;
        }
    };

    send(DownloadProgress::Stage(format!(
        "正在查询 {target} 最新内核版本..."
    )));
    if cancel.load(Ordering::Relaxed) {
        send(DownloadProgress::Cancelled);
        return;
    }

    let (tag, url, expected_size) = match resolve_latest_release(target) {
        Ok(info) => info,
        Err(e) => {
            send(DownloadProgress::Failed(e));
            return;
        }
    };

    let core_dir = data_dir.join("core");
    if let Err(e) = std::fs::create_dir_all(&core_dir) {
        send(DownloadProgress::Failed(format!("创建内核目录失败：{e}")));
        return;
    }

    let tmp_dir = std::env::temp_dir().join(format!("tinyproxy-core-dl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    if let Err(e) = std::fs::create_dir_all(&tmp_dir) {
        send(DownloadProgress::Failed(format!("创建临时目录失败：{e}")));
        return;
    }
    let archive_name = if url.ends_with(".zip") {
        "sing-box.zip"
    } else {
        "sing-box.tar.gz"
    };
    let archive_path = tmp_dir.join(archive_name);

    let stage_label = format!("正在下载 sing-box {tag}（{target}）...");
    send(DownloadProgress::Progress {
        stage: stage_label.clone(),
        downloaded: 0,
        total: expected_size,
    });

    let mut child = match Command::new("curl")
        .args(["-fSL", "--max-time", "300", "-A", "TinyProxy/0.1", "-o"])
        .arg(&archive_path)
        .arg(&url)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            send(DownloadProgress::Failed(format!("启动下载失败：{e}")));
            return;
        }
    };

    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = std::fs::remove_dir_all(&tmp_dir);
            send(DownloadProgress::Cancelled);
            return;
        }

        let downloaded = std::fs::metadata(&archive_path)
            .map(|m| m.len())
            .unwrap_or(0);
        send(DownloadProgress::Progress {
            stage: stage_label.clone(),
            downloaded,
            total: expected_size.max(downloaded),
        });

        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(150)),
            Err(e) => {
                let _ = std::fs::remove_dir_all(&tmp_dir);
                send(DownloadProgress::Failed(format!("监控下载进程失败：{e}")));
                return;
            }
        }
    };

    if !status.success() {
        let mut stderr_msg = String::new();
        if let Some(mut err_pipe) = child.stderr.take() {
            use std::io::Read;
            let _ = err_pipe.read_to_string(&mut stderr_msg);
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
        let msg = stderr_msg.trim();
        send(DownloadProgress::Failed(if msg.is_empty() {
            format!("下载失败（退出码 {status}）")
        } else {
            format!("下载失败：{msg}")
        }));
        return;
    }

    send(DownloadProgress::Stage("正在解压并安装内核...".to_string()));
    let extract_status = if archive_name.ends_with(".zip") {
        Command::new("tar")
            .arg("-xf")
            .arg(&archive_path)
            .arg("-C")
            .arg(&tmp_dir)
            .status()
    } else {
        Command::new("tar")
            .arg("-xzf")
            .arg(&archive_path)
            .arg("-C")
            .arg(&tmp_dir)
            .status()
    };
    match extract_status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            send(DownloadProgress::Failed(format!("解压内核失败（退出码 {s}）")));
            return;
        }
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            send(DownloadProgress::Failed(format!("调用解压命令失败：{e}")));
            return;
        }
    }

    let bin_name = core_binary_name();
    let Some(extracted) = find_extracted_binary(&tmp_dir, bin_name) else {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        send(DownloadProgress::Failed(format!(
            "压缩包中未找到 {bin_name}"
        )));
        return;
    };

    let dest = core_dir.join(bin_name);
    if let Err(e) = std::fs::copy(&extracted, &dest) {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        send(DownloadProgress::Failed(format!("安装内核失败：{e}")));
        return;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(&dest) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = std::fs::set_permissions(&dest, perms);
        }
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
    send(DownloadProgress::Done(dest));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_supported_platform() {
        let target = current_platform_target().unwrap();
        assert!(target.contains('-'));
    }

    #[test]
    fn formats_byte_sizes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
    }
}
