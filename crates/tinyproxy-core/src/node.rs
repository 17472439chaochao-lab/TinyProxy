use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const LOCAL_GROUP: &str = "本地";

fn default_group() -> String {
    LOCAL_GROUP.to_string()
}

/// One proxy node parsed from a subscription share link.
///
/// `outbound` is the ready-to-use sing-box outbound object (without `tag`,
/// which is assigned at config generation time so tags stay unique).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Node {
    pub name: String,
    /// Protocol identifier: shadowsocks / vmess / vless / trojan /
    /// hysteria2 / tuic.
    pub protocol: String,
    pub server: String,
    pub port: u16,
    /// Subscription/group name this node belongs to (defaults to `"本地"`).
    #[serde(default = "default_group")]
    pub group: String,
    /// Last measured TCP latency in milliseconds (`None` if untested or timed out).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_latency_ms: Option<u64>,
    /// Whether the last latency test failed / timed out.
    #[serde(default)]
    pub last_latency_failed: bool,
    /// Last resolved country/region label for `server` (e.g. "日本 · 东京").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    pub outbound: Value,
}

impl Node {
    pub fn new(name: String, protocol: &str, server: String, port: u16, outbound: Value) -> Self {
        Self {
            name,
            protocol: protocol.to_string(),
            server,
            port,
            group: default_group(),
            last_latency_ms: None,
            last_latency_failed: false,
            region: None,
            outbound,
        }
    }

    /// Stable identity used to restore selection / caches across list edits.
    pub fn identity(&self) -> (String, String, String, u16) {
        (
            self.group.clone(),
            self.name.clone(),
            self.server.clone(),
            self.port,
        )
    }

    /// Synchronize `server`, `port`, and `protocol` fields into `outbound`.
    pub fn sync_fields_to_outbound(&mut self) {
        if let Some(obj) = self.outbound.as_object_mut() {
            obj.insert("type".to_string(), Value::String(self.protocol.clone()));
            obj.insert("server".to_string(), Value::String(self.server.clone()));
            obj.insert("server_port".to_string(), Value::Number(self.port.into()));
        }
    }
}

/// Metadata for an imported remote subscription URL.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionSource {
    pub name: String,
    pub url: String,
}

/// Load persisted subscriptions from `<data_dir>/subscriptions.json`.
pub fn load_subscriptions(data_dir: &Path) -> Vec<SubscriptionSource> {
    let path = data_dir.join("subscriptions.json");
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str(&content).unwrap_or_default()
}

/// Persist subscriptions to `<data_dir>/subscriptions.json`.
pub fn save_subscriptions(data_dir: &Path, subs: &[SubscriptionSource]) -> io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("subscriptions.json");
    let json = serde_json::to_string_pretty(subs)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, json)
}

/// Load persisted nodes from `<data_dir>/nodes.json`.
pub fn load_nodes(data_dir: &Path) -> Vec<Node> {
    let path = data_dir.join("nodes.json");
    let Ok(content) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    serde_json::from_str(&content).unwrap_or_default()
}

/// Persist nodes to `<data_dir>/nodes.json`.
pub fn save_nodes(data_dir: &Path, nodes: &[Node]) -> io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let path = data_dir.join("nodes.json");
    let json = serde_json::to_string_pretty(nodes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    std::fs::write(path, json)
}
