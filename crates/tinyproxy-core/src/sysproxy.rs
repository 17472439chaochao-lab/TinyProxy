//! Operating-system proxy toggling.
//!
//! Command construction is pure and unit-tested; execution is a thin shell
//! over `std::process::Command`. Platform notes:
//! - Windows: per-user Internet Settings registry keys + WinINet refresh
//!   (refresh via `rundll32` is best-effort; most apps pick changes up).
//! - macOS: `networksetup` per network service. The caller passes the
//!   active service name (e.g. "Wi-Fi"); auto-detection comes later.
//! - Linux: GNOME `gsettings` (covers most desktop environments that read
//!   it; KDE uses its own config and is not handled yet).

use std::io;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Windows,
    MacOs,
    Linux,
}

pub fn current_platform() -> Platform {
    if cfg!(windows) {
        Platform::Windows
    } else if cfg!(target_os = "macos") {
        Platform::MacOs
    } else {
        Platform::Linux
    }
}

/// Commands to enable the system proxy pointing at 127.0.0.1:`port`.
/// `mac_service` is only used on macOS.
pub fn enable_commands(platform: Platform, port: u16, mac_service: &str) -> Vec<Vec<String>> {
    let host = "127.0.0.1";
    match platform {
        Platform::Windows => vec![
            reg_set("ProxyEnable", "REG_DWORD", "1"),
            reg_set("ProxyServer", "REG_SZ", &format!("{host}:{port}")),
            reg_set(
                "ProxyOverride",
                "REG_SZ",
                "localhost;127.*;10.*;172.16.*;192.168.*;<local>",
            ),
        ],
        Platform::MacOs => vec![
            vec![
                "networksetup".into(),
                "-setwebproxy".into(),
                mac_service.into(),
                host.into(),
                port.to_string(),
            ],
            vec![
                "networksetup".into(),
                "-setsecurewebproxy".into(),
                mac_service.into(),
                host.into(),
                port.to_string(),
            ],
            vec![
                "networksetup".into(),
                "-setsocksfirewallproxy".into(),
                mac_service.into(),
                host.into(),
                port.to_string(),
            ],
        ],
        Platform::Linux => vec![
            gsettings(&["set", "org.gnome.system.proxy", "mode", "manual"]),
            gsettings(&["set", "org.gnome.system.proxy.http", "host", host]),
            gsettings(&[
                "set",
                "org.gnome.system.proxy.http",
                "port",
                &port.to_string(),
            ]),
            gsettings(&["set", "org.gnome.system.proxy.https", "host", host]),
            gsettings(&[
                "set",
                "org.gnome.system.proxy.https",
                "port",
                &port.to_string(),
            ]),
            gsettings(&["set", "org.gnome.system.proxy.socks", "host", host]),
            gsettings(&[
                "set",
                "org.gnome.system.proxy.socks",
                "port",
                &port.to_string(),
            ]),
        ],
    }
}

pub fn disable_commands(platform: Platform, mac_service: &str) -> Vec<Vec<String>> {
    match platform {
        Platform::Windows => vec![reg_set("ProxyEnable", "REG_DWORD", "0")],
        Platform::MacOs => [
            "-setwebproxystate",
            "-setsecurewebproxystate",
            "-setsocksfirewallproxystate",
        ]
        .iter()
        .map(|flag| {
            vec![
                "networksetup".into(),
                flag.to_string(),
                mac_service.into(),
                "off".into(),
            ]
        })
        .collect(),
        Platform::Linux => vec![gsettings(&[
            "set",
            "org.gnome.system.proxy",
            "mode",
            "none",
        ])],
    }
}

fn reg_set(name: &str, ty: &str, value: &str) -> Vec<String> {
    vec![
        "reg".into(),
        "add".into(),
        r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings".into(),
        "/v".into(),
        name.into(),
        "/t".into(),
        ty.into(),
        "/d".into(),
        value.into(),
        "/f".into(),
    ]
}

fn gsettings(args: &[&str]) -> Vec<String> {
    let mut cmd = vec!["gsettings".to_string()];
    cmd.extend(args.iter().map(|s| s.to_string()));
    cmd
}

pub fn run_commands(commands: &[Vec<String>]) -> io::Result<()> {
    for cmd in commands {
        let (program, args) = cmd.split_first().expect("command must not be empty");
        let status = Command::new(program).args(args).status()?;
        if !status.success() {
            return Err(io::Error::other(format!(
                "command failed: {}",
                cmd.join(" ")
            )));
        }
    }
    Ok(())
}

pub fn set_system_proxy(enabled: bool, port: u16, mac_service: &str) -> io::Result<()> {
    let platform = current_platform();
    let commands = if enabled {
        enable_commands(platform, port, mac_service)
    } else {
        disable_commands(platform, mac_service)
    };
    run_commands(&commands)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_enable_sets_registry() {
        let cmds = enable_commands(Platform::Windows, 7890, "");
        assert!(cmds
            .iter()
            .any(|c| c.contains(&"127.0.0.1:7890".to_string())));
        assert!(cmds.iter().any(|c| c.contains(&"ProxyEnable".to_string())));
    }

    #[test]
    fn macos_uses_networksetup_with_service() {
        let cmds = enable_commands(Platform::MacOs, 7890, "Wi-Fi");
        assert_eq!(cmds.len(), 3);
        assert!(cmds
            .iter()
            .all(|c| c[0] == "networksetup" && c.contains(&"Wi-Fi".to_string())));
        let off = disable_commands(Platform::MacOs, "Wi-Fi");
        assert!(off.iter().all(|c| c.last().unwrap() == "off"));
    }

    #[test]
    fn linux_uses_gsettings() {
        let cmds = enable_commands(Platform::Linux, 7890, "");
        assert!(cmds.iter().all(|c| c[0] == "gsettings"));
        assert!(disable_commands(Platform::Linux, "")
            .iter()
            .any(|c| c.contains(&"none".to_string())));
    }
}
