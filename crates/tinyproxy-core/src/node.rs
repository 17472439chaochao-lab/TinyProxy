use serde::{Deserialize, Serialize};
use serde_json::Value;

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
    pub outbound: Value,
}

impl Node {
    pub fn new(name: String, protocol: &str, server: String, port: u16, outbound: Value) -> Self {
        Self {
            name,
            protocol: protocol.to_string(),
            server,
            port,
            outbound,
        }
    }
}
