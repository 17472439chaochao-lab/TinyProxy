//! sing-box configuration generation.
//!
//! Split routing ("rule" mode): China geosite/geoip goes direct, private
//! addresses go direct, everything else goes through the selected node.
//! Rule sets are downloaded by the core at runtime (`.srs` files), so the
//! repository ships no rule data.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::node::Node;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Mode {
    /// Split routing: domestic direct, the rest via proxy.
    #[default]
    Rule,
    /// Everything via proxy.
    Global,
    /// Everything direct (proxy effectively off, core still running).
    Direct,
}

impl Mode {
    pub fn as_index(self) -> i32 {
        match self {
            Mode::Rule => 0,
            Mode::Global => 1,
            Mode::Direct => 2,
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Mode::Global,
            2 => Mode::Direct,
            _ => Mode::Rule,
        }
    }
}

fn default_mixed_port() -> u16 {
    7890
}

fn default_api_port() -> u16 {
    9090
}

fn default_true() -> bool {
    true
}

fn default_network_service() -> String {
    "Wi-Fi".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// Local mixed (HTTP + SOCKS5) inbound port.
    #[serde(default = "default_mixed_port")]
    pub mixed_port: u16,
    /// Clash API port, used for latency tests and traffic stats.
    #[serde(default = "default_api_port")]
    pub api_port: u16,
    /// Enable system proxy (mutually exclusive with `tun_enabled`).
    #[serde(default = "default_true")]
    pub system_proxy: bool,
    /// Enable TUN mode (mutually exclusive with `system_proxy`).
    #[serde(default)]
    pub tun_enabled: bool,
    /// Minimize to tray instead of quitting when closing the main window.
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    /// Register the app to start automatically on OS login.
    #[serde(default)]
    pub launch_at_login: bool,
    /// Automatically restart the proxy on launch if it was running before exit.
    #[serde(default = "default_true")]
    pub auto_start_proxy: bool,
    /// Whether the proxy was running when the app last exited.
    #[serde(default)]
    pub was_running: bool,
    /// Network service name used by macOS `networksetup` (e.g. "Wi-Fi").
    #[serde(default = "default_network_service")]
    pub network_service: String,
    #[serde(default)]
    pub mode: Mode,
    /// Index into the node list; clamped at generation time.
    #[serde(default)]
    pub selected: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mixed_port: default_mixed_port(),
            api_port: default_api_port(),
            system_proxy: true,
            tun_enabled: false,
            minimize_to_tray: true,
            launch_at_login: false,
            auto_start_proxy: true,
            was_running: false,
            network_service: default_network_service(),
            mode: Mode::Rule,
            selected: 0,
        }
    }
}

impl Settings {
    /// Ensure mutually exclusive options (`system_proxy` and `tun_enabled`)
    /// stay consistent; if both are enabled, prefer TUN mode.
    pub fn normalize(&mut self) {
        if self.tun_enabled && self.system_proxy {
            self.system_proxy = false;
        }
        let service = self.network_service.trim();
        if service.is_empty() {
            self.network_service = default_network_service();
        } else if service.len() != self.network_service.len() {
            self.network_service = service.to_string();
        }
    }

    pub fn set_system_proxy(&mut self, enabled: bool) {
        self.system_proxy = enabled;
        if enabled {
            self.tun_enabled = false;
        }
    }

    pub fn set_tun_enabled(&mut self, enabled: bool) {
        self.tun_enabled = enabled;
        if enabled {
            self.system_proxy = false;
        }
    }
}

/// Load settings from `<data_dir>/settings.json`, falling back to defaults.
pub fn load_settings(data_dir: &Path) -> Settings {
    let path = data_dir.join("settings.json");
    let Ok(content) = std::fs::read_to_string(path) else {
        return Settings::default();
    };
    let mut settings: Settings = serde_json::from_str(&content).unwrap_or_default();
    settings.normalize();
    settings
}

/// Persist settings to `<data_dir>/settings.json`.
pub fn save_settings(data_dir: &Path, settings: &Settings) -> io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("settings.json");
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, json)
}

pub const TAG_PROXY: &str = "proxy";
pub const TAG_DIRECT: &str = "direct";

fn node_tag(index: usize) -> String {
    format!("node-{index}")
}

/// Generate a complete sing-box configuration for the given nodes/settings.
pub fn generate_config(nodes: &[Node], settings: &Settings) -> Value {
    let selected = if nodes.is_empty() {
        None
    } else {
        Some(settings.selected.min(nodes.len() - 1))
    };
    let final_tag = match (settings.mode, selected) {
        (Mode::Direct, _) | (_, None) => TAG_DIRECT.to_string(),
        _ => node_tag(selected.unwrap()),
    };

    let mut inbounds = vec![json!({
        "type": "mixed",
        "tag": "mixed-in",
        "listen": "127.0.0.1",
        "listen_port": settings.mixed_port,
    })];
    if settings.tun_enabled {
        inbounds.push(json!({
            "type": "tun",
            "tag": "tun-in",
            "address": ["172.19.0.1/30", "fdfe:dcba:9876::1/126"],
            "auto_route": true,
            "strict_route": true,
            "stack": "system",
        }));
    }

    let mut outbounds: Vec<Value> = Vec::new();
    for (i, node) in nodes.iter().enumerate() {
        let mut outbound = node.outbound.clone();
        outbound["tag"] = json!(node_tag(i));
        normalize_reality_utls(&mut outbound);
        outbounds.push(outbound);
    }
    outbounds.push(json!({ "type": "direct", "tag": TAG_DIRECT }));

    let mut route_rules = vec![
        json!({ "action": "sniff" }),
        json!({ "protocol": "dns", "action": "hijack-dns" }),
        json!({ "ip_is_private": true, "outbound": TAG_DIRECT }),
    ];
    let mut rule_set = Vec::new();
    if settings.mode == Mode::Rule && selected.is_some() {
        route_rules.push(json!({ "rule_set": "geosite-cn", "outbound": TAG_DIRECT }));
        route_rules.push(json!({ "rule_set": "geoip-cn", "outbound": TAG_DIRECT }));
        rule_set = vec![
            remote_rule_set(
                "geosite-cn",
                "https://raw.githubusercontent.com/SagerNet/sing-geosite/rule-set/geosite-cn.srs",
            ),
            remote_rule_set(
                "geoip-cn",
                "https://raw.githubusercontent.com/SagerNet/sing-geoip/rule-set/geoip-cn.srs",
            ),
        ];
    }

    json!({
        "log": { "level": "info", "timestamp": true },
        "dns": {
            "servers": [
                { "type": "https", "tag": "dns-remote", "server": "8.8.8.8", "detour": final_tag },
                { "type": "local", "tag": "dns-local" },
            ],
            "rules": [
                { "rule_set": "geosite-cn", "server": "dns-local" },
            ],
            "final": "dns-remote",
            "strategy": "prefer_ipv4",
        },
        "inbounds": inbounds,
        "outbounds": outbounds,
        "route": {
            "rules": route_rules,
            "rule_set": rule_set,
            "final": final_tag,
            "auto_detect_interface": true,
            "default_domain_resolver": "dns-local",
        },
        "experimental": {
            "clash_api": {
                "external_controller": format!("127.0.0.1:{}", settings.api_port),
            },
            "cache_file": {
                "enabled": true,
                "path": if settings.tun_enabled { "cache-tun.db" } else { "cache.db" },
            },
        },
    })
}

/// Work around `sing-box` 1.14+ uTLS compatibility with older Reality servers:
/// fingerprints such as `chrome`/`firefox`/`safari`/`random` fail Reality
/// verification on servers that reject the newer ClientHello/key-share layout,
/// whereas `edge` succeeds reliably.
fn normalize_reality_utls(outbound: &mut Value) {
    let Some(tls) = outbound.get_mut("tls").and_then(Value::as_object_mut) else {
        return;
    };
    let is_reality = tls
        .get("reality")
        .and_then(|r| r.get("enabled"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !is_reality {
        return;
    }
    let needs_fallback = match tls
        .get("utls")
        .and_then(|u| u.get("fingerprint"))
        .and_then(Value::as_str)
    {
        None => true,
        Some("chrome" | "firefox" | "safari" | "random" | "randomized" | "") => true,
        Some(_) => false,
    };
    if needs_fallback {
        tls.insert(
            "utls".to_string(),
            json!({ "enabled": true, "fingerprint": "edge" }),
        );
    }
}

fn remote_rule_set(tag: &str, url: &str) -> Value {
    json!({
        "type": "remote",
        "tag": tag,
        "format": "binary",
        "url": url,
        "update_interval": "7d",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subscription::parse_link;
    use base64::{engine::general_purpose::STANDARD, Engine};

    fn sample_nodes() -> Vec<Node> {
        let link = format!(
            "ss://{}@example.com:8388#A",
            STANDARD.encode("aes-256-gcm:secret")
        );
        vec![parse_link(&link).unwrap()]
    }

    #[test]
    fn rule_mode_has_split_routing_and_no_tun_by_default() {
        let cfg = generate_config(&sample_nodes(), &Settings::default());
        assert_eq!(cfg["inbounds"].as_array().unwrap().len(), 1);
        assert_eq!(cfg["route"]["final"], "node-0");
        assert_eq!(cfg["route"]["rule_set"].as_array().unwrap().len(), 2);
        assert_eq!(cfg["outbounds"][0]["tag"], "node-0");
    }

    #[test]
    fn tun_mode_adds_tun_inbound() {
        let settings = Settings {
            tun_enabled: true,
            ..Default::default()
        };
        let cfg = generate_config(&sample_nodes(), &settings);
        let inbounds = cfg["inbounds"].as_array().unwrap();
        assert!(inbounds.iter().any(|i| i["type"] == "tun"));
    }

    #[test]
    fn empty_nodes_fall_back_to_direct() {
        let cfg = generate_config(&[], &Settings::default());
        assert_eq!(cfg["route"]["final"], "direct");
    }

    #[test]
    fn global_mode_skips_rule_sets() {
        let settings = Settings {
            mode: Mode::Global,
            ..Default::default()
        };
        let cfg = generate_config(&sample_nodes(), &settings);
        assert!(cfg["route"]["rule_set"].as_array().unwrap().is_empty());
        assert_eq!(cfg["route"]["final"], "node-0");
    }

    #[test]
    fn system_proxy_and_tun_are_mutually_exclusive() {
        let mut settings = Settings::default();
        assert!(settings.system_proxy);
        assert!(!settings.tun_enabled);

        settings.set_tun_enabled(true);
        assert!(settings.tun_enabled);
        assert!(!settings.system_proxy);

        settings.set_system_proxy(true);
        assert!(settings.system_proxy);
        assert!(!settings.tun_enabled);

        settings.system_proxy = true;
        settings.tun_enabled = true;
        settings.normalize();
        assert!(settings.tun_enabled);
        assert!(!settings.system_proxy);
    }

    #[test]
    fn normalizes_incompatible_reality_fingerprint_to_edge() {
        let mut outbound = json!({
            "type": "vless",
            "server": "1.2.3.4",
            "server_port": 443,
            "tls": {
                "enabled": true,
                "server_name": "addons.mozilla.org",
                "utls": { "enabled": true, "fingerprint": "chrome" },
                "reality": { "enabled": true, "public_key": "abc", "short_id": "123" }
            }
        });
        normalize_reality_utls(&mut outbound);
        assert_eq!(outbound["tls"]["utls"]["fingerprint"], "edge");
    }

    #[test]
    fn settings_round_trip_and_compat_defaults() {
        let dir =
            std::env::temp_dir().join(format!("tinyproxy-settings-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let mut settings = Settings {
            mixed_port: 10808,
            minimize_to_tray: false,
            ..Settings::default()
        };
        settings.set_tun_enabled(true);
        save_settings(&dir, &settings).unwrap();

        let loaded = load_settings(&dir);
        assert_eq!(loaded.mixed_port, 10808);
        assert!(!loaded.minimize_to_tray);
        assert!(loaded.tun_enabled);
        assert!(!loaded.system_proxy);

        // Old config missing new fields should deserialize with safe defaults.
        std::fs::write(
            dir.join("settings.json"),
            r#"{"mixed_port":7891,"api_port":9091,"tun_enabled":false,"mode":"Rule","selected":0}"#,
        )
        .unwrap();
        let compat = load_settings(&dir);
        assert_eq!(compat.mixed_port, 7891);
        assert!(compat.minimize_to_tray);
        assert!(compat.system_proxy);
        assert_eq!(compat.network_service, "Wi-Fi");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
