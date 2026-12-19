//! Cross-platform launch-at-login registration (zero extra dependencies).
//!
//! - macOS: `~/Library/LaunchAgents/com.tinyproxy.app.plist`
//! - Linux: `~/.config/autostart/tinyproxy.desktop`
//! - Windows: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (`TinyProxy`)

use std::path::{Path, PathBuf};

const APP_LABEL: &str = "com.tinyproxy.app";

#[cfg(target_os = "macos")]
pub fn launch_agent_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library/LaunchAgents")
            .join(format!("{APP_LABEL}.plist")),
    )
}

#[cfg(target_os = "macos")]
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(target_os = "macos")]
pub fn render_macos_plist(exe: &Path) -> String {
    let exe_esc = xml_escape(&exe.to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{APP_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{exe_esc}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
    )
}

#[cfg(all(unix, not(target_os = "macos")))]
fn linux_desktop_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("autostart").join("tinyproxy.desktop"))
}

/// Enable or disable launch-at-login for the current executable.
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("获取当前程序路径失败：{e}"))?;

    #[cfg(target_os = "macos")]
    {
        let path = launch_agent_path().ok_or_else(|| "无法定位 LaunchAgents 目录".to_string())?;
        if enabled {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建 LaunchAgents 目录失败：{e}"))?;
            }
            let plist = render_macos_plist(&exe);
            std::fs::write(&path, plist)
                .map_err(|e| format!("写入开机启动配置失败：{e}"))?;
        } else if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|e| format!("移除开机启动配置失败：{e}"))?;
        }
        return Ok(());
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let path = linux_desktop_path().ok_or_else(|| "无法定位 autostart 目录".to_string())?;
        if enabled {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("创建 autostart 目录失败：{e}"))?;
            }
            let desktop = format!(
                "[Desktop Entry]\nType=Application\nName=TinyProxy\nExec={}\nX-GNOME-Autostart-enabled=true\n",
                exe.to_string_lossy()
            );
            std::fs::write(&path, desktop)
                .map_err(|e| format!("写入开机启动配置失败：{e}"))?;
        } else if path.exists() {
            std::fs::remove_file(&path)
                .map_err(|e| format!("移除开机启动配置失败：{e}"))?;
        }
        return Ok(());
    }

    #[cfg(windows)]
    {
        use std::process::Command;
        const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let output = if enabled {
            Command::new("reg")
                .args([
                    "add",
                    RUN_KEY,
                    "/v",
                    "TinyProxy",
                    "/t",
                    "REG_SZ",
                    "/d",
                    &format!("\"{}\"", exe.to_string_lossy()),
                    "/f",
                ])
                .output()
        } else {
            Command::new("reg")
                .args(["delete", RUN_KEY, "/v", "TinyProxy", "/f"])
                .output()
        }
        .map_err(|e| format!("执行 reg 命令失败：{e}"))?;
        if !enabled || output.status.success() {
            Ok(())
        } else {
            Err(format!(
                "设置开机启动失败：{}",
                String::from_utf8_lossy(&output.stderr).trim()
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn renders_valid_macos_plist() {
        let plist = render_macos_plist(Path::new("/Applications/TinyProxy.app/Contents/MacOS/tinyproxy"));
        assert!(plist.contains("com.tinyproxy.app"));
        assert!(plist.contains("<key>RunAtLoad</key>"));
        assert!(plist.contains("/Applications/TinyProxy.app/Contents/MacOS/tinyproxy"));
    }
}
