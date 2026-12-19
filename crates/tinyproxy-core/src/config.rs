//! sing-box configuration generation.
//!
//! Split routing ("rule" mode): China geosite/geoip goes direct, private
//! addresses go direct, everything else goes through the selected node.
//! Rule sets are downloaded by the core at runtime (`.srs` files), so the
//! repository ships no rule data.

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    /// Local mixed (HTTP + SOCKS5) inbound port.
    pub mixed_port: u16,
    /// Clash API port, used for latency tests and traffic stats.
    pub api_port: u16,
    pub tun_enabled: bool,
    pub mode: Mode,
    /// Index into the node list; clamped at generation time.
    pub selected: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mixed_port: 7890,
            api_port: 9090,
            tun_enabled: false,
            mode: Mode::Rule,
            selected: 0,
        }
    }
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
            "cache_file": { "enabled": true },
        },
    })
}

fn remote_rule_set(tag: &str, url: &str) -> Value {
    json!({
        "type": "remote",
        "tag": tag,
        "format": "binary",
        "url": url,
        "download_detour": TAG_DIRECT,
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
}
