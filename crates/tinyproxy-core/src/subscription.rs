//! Universal subscription parsing.
//!
//! A universal subscription is base64 text that decodes to one share link
//! per line (`ss://`, `vmess://`, `vless://`, `trojan://`, `hysteria2://`,
//! `tuic://`). Plain (unencoded) link lists are also accepted.

use base64::{engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::process::Command;

use crate::node::Node;

/// Fetch subscription content over HTTP(S) using the system `curl` binary.
///
/// `curl` is preinstalled on macOS, most Linux distributions, and Windows 10+,
/// keeping dependencies minimal while inheriting OS TLS certificates and
/// redirect handling.
pub fn fetch_subscription(url: &str) -> Result<String, String> {
    let url = url.trim();
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("订阅链接必须以 http:// 或 https:// 开头".to_string());
    }
    let output = Command::new("curl")
        .args(["-fsSL", "--max-time", "20", "-A", "TinyProxy/0.1", url])
        .output()
        .map_err(|e| format!("调用 curl 失败：{e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("拉取订阅失败（退出码 {}）", output.status)
        } else {
            format!("拉取订阅失败：{stderr}")
        });
    }
    String::from_utf8(output.stdout).map_err(|e| format!("订阅内容不是有效的 UTF-8：{e}"))
}

/// Derive a unique group name from a subscription URL (typically its hostname).
pub fn subscription_group_name(url: &str, existing: &[String]) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    let host = authority
        .split('@')
        .next_back()
        .unwrap_or(authority)
        .split(':')
        .next()
        .unwrap_or(authority)
        .trim();
    let base = if host.is_empty() { "订阅" } else { host };

    if !existing.iter().any(|g| g == base) {
        return base.to_string();
    }
    for n in 2..=999 {
        let candidate = format!("{base} ({n})");
        if !existing.iter().any(|g| g == &candidate) {
            return candidate;
        }
    }
    format!("{base}-{}", existing.len() + 1)
}

#[derive(Debug, Clone)]
pub struct ParseReport {
    pub nodes: Vec<Node>,
    /// Lines that could not be parsed, kept for diagnostics in the UI.
    pub skipped: Vec<String>,
}

/// Parse subscription content (base64 or plain link list).
pub fn parse_subscription(content: &str) -> ParseReport {
    let text = decode_maybe_base64(content.trim());
    let mut nodes = Vec::new();
    let mut skipped = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match parse_link(line) {
            Some(node) => nodes.push(node),
            None => skipped.push(line.to_string()),
        }
    }
    ParseReport { nodes, skipped }
}

fn decode_maybe_base64(content: &str) -> String {
    if content.contains("://") {
        return content.to_string();
    }
    let compact: String = content.chars().filter(|c| !c.is_whitespace()).collect();
    for engine in [&STANDARD, &URL_SAFE_NO_PAD] {
        if let Ok(bytes) = engine.decode(&compact) {
            if let Ok(text) = String::from_utf8(bytes) {
                if text.contains("://") {
                    return text;
                }
            }
        }
    }
    // Try again with padding restored for URL-safe input.
    let mut padded = compact.replace('-', "+").replace('_', "/");
    for _ in 0..(4 - padded.len() % 4) % 4 {
        padded.push('=');
    }
    if let Ok(bytes) = STANDARD.decode(&padded) {
        if let Ok(text) = String::from_utf8(bytes) {
            return text;
        }
    }
    content.to_string()
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if let Ok(v) = STANDARD.decode(s) {
        return Some(v);
    }
    if let Ok(v) = URL_SAFE_NO_PAD.decode(s.trim_end_matches('=')) {
        return Some(v);
    }
    let mut padded = s.replace('-', "+").replace('_', "/");
    for _ in 0..(4 - padded.len() % 4) % 4 {
        padded.push('=');
    }
    STANDARD.decode(&padded).ok()
}

fn b64_decode_string(s: &str) -> Option<String> {
    String::from_utf8(b64_decode(s)?).ok()
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Link {
    userinfo: String,
    host: String,
    port: u16,
    query: HashMap<String, String>,
    name: String,
}

/// Split `scheme://userinfo@host:port?query#name`.
fn split_link(rest: &str) -> Option<Link> {
    let (rest, name) = match rest.split_once('#') {
        Some((r, n)) => (r, percent_decode(n)),
        None => (rest, String::new()),
    };
    let (authority, query_str) = match rest.split_once('?') {
        Some((a, q)) => (a, q),
        None => (rest, ""),
    };
    let (userinfo, hostport) = authority.rsplit_once('@')?;
    let (host, port) = split_host_port(hostport)?;
    let mut query = HashMap::new();
    for pair in query_str.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        query.insert(percent_decode(k), percent_decode(v));
    }
    Some(Link {
        userinfo: percent_decode(userinfo),
        host,
        port,
        query,
        name,
    })
}

fn split_host_port(s: &str) -> Option<(String, u16)> {
    let s = s.trim_end_matches('/');
    if let Some(rest) = s.strip_prefix('[') {
        // IPv6 literal: [::1]:443
        let (host, port) = rest.split_once("]:")?;
        return Some((host.to_string(), port.parse().ok()?));
    }
    let (host, port) = s.rsplit_once(':')?;
    Some((host.to_string(), port.parse().ok()?))
}

fn q<'a>(query: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    query.get(key).map(|s| s.as_str()).filter(|s| !s.is_empty())
}

fn truthy(v: Option<&str>) -> bool {
    matches!(v, Some("1") | Some("true") | Some("True"))
}

/// Build the sing-box `tls` object from common share-link parameters.
/// Returns None when TLS is not requested.
fn tls_object(query: &HashMap<String, String>, default_sni: &str, force: bool) -> Option<Value> {
    let security = q(query, "security").unwrap_or("");
    if !force && security != "tls" && security != "reality" {
        return None;
    }
    let mut tls = Map::new();
    tls.insert("enabled".into(), json!(true));
    let sni = q(query, "sni")
        .or_else(|| q(query, "peer"))
        .unwrap_or(default_sni);
    if !sni.is_empty() {
        tls.insert("server_name".into(), json!(sni));
    }
    if truthy(q(query, "allowInsecure")) || truthy(q(query, "insecure")) {
        tls.insert("insecure".into(), json!(true));
    }
    if let Some(alpn) = q(query, "alpn") {
        let list: Vec<&str> = alpn.split(',').collect();
        tls.insert("alpn".into(), json!(list));
    }
    if let Some(fp) = q(query, "fp") {
        tls.insert("utls".into(), json!({ "enabled": true, "fingerprint": fp }));
    }
    if security == "reality" {
        tls.insert(
            "reality".into(),
            json!({
                "enabled": true,
                "public_key": q(query, "pbk").unwrap_or(""),
                "short_id": q(query, "sid").unwrap_or(""),
            }),
        );
    }
    Some(Value::Object(tls))
}

/// Build the sing-box `transport` object (ws / grpc / httpupgrade).
fn transport_object(query: &HashMap<String, String>) -> Option<Value> {
    match q(query, "type").unwrap_or("tcp") {
        "ws" => {
            let mut t = Map::new();
            t.insert("type".into(), json!("ws"));
            t.insert("path".into(), json!(q(query, "path").unwrap_or("/")));
            if let Some(host) = q(query, "host") {
                t.insert("headers".into(), json!({ "Host": host }));
            }
            Some(Value::Object(t))
        }
        "grpc" => Some(json!({
            "type": "grpc",
            "service_name": q(query, "serviceName").unwrap_or(""),
        })),
        "httpupgrade" => Some(json!({
            "type": "httpupgrade",
            "host": q(query, "host").unwrap_or(""),
            "path": q(query, "path").unwrap_or("/"),
        })),
        _ => None,
    }
}

fn fallback_name(name: String, protocol: &str, host: &str, port: u16) -> String {
    if name.trim().is_empty() {
        format!("{protocol} {host}:{port}")
    } else {
        name
    }
}

pub fn parse_link(line: &str) -> Option<Node> {
    let (scheme, rest) = line.split_once("://")?;
    match scheme.to_ascii_lowercase().as_str() {
        "ss" => parse_ss(rest),
        "vmess" => parse_vmess(rest),
        "vless" => parse_vless(rest),
        "trojan" => parse_trojan(rest),
        "hysteria2" | "hy2" => parse_hysteria2(rest),
        "tuic" => parse_tuic(rest),
        _ => None,
    }
}

fn parse_ss(rest: &str) -> Option<Node> {
    // SIP002: ss://base64(method:password)@host:port?plugin=...#name
    // Legacy: ss://base64(method:password@host:port)#name
    if !rest.contains('@') {
        let (encoded, name) = match rest.split_once('#') {
            Some((e, n)) => (e, percent_decode(n)),
            None => (rest, String::new()),
        };
        let decoded = b64_decode_string(encoded)?;
        let link = split_link(&decoded)?;
        let (method, password) = link.userinfo.split_once(':')?;
        let (method, password) = (method.to_string(), password.to_string());
        return Some(ss_node(name, &method, &password, link, None));
    }
    let link = split_link(rest)?;
    let creds = b64_decode_string(&link.userinfo).unwrap_or_else(|| link.userinfo.clone());
    let (method, password) = creds.split_once(':')?;
    let (method, password) = (method.to_string(), password.to_string());
    let plugin = q(&link.query, "plugin").map(|s| s.to_string());
    let name = link.name.clone();
    Some(ss_node(name, &method, &password, link, plugin))
}

fn ss_node(name: String, method: &str, password: &str, link: Link, plugin: Option<String>) -> Node {
    let mut outbound = json!({
        "type": "shadowsocks",
        "server": link.host,
        "server_port": link.port,
        "method": method,
        "password": password,
    });
    if let Some(plugin) = plugin {
        // plugin string looks like "obfs-local;obfs=http;obfs-host=example.com"
        let mut parts = plugin.split(';');
        if let Some(name) = parts.next() {
            outbound["plugin"] = json!(name);
            let opts: Vec<&str> = parts.collect();
            if !opts.is_empty() {
                outbound["plugin_opts"] = json!(opts.join(";"));
            }
        }
    }
    let name = fallback_name(name, "SS", &link.host, link.port);
    Node::new(name, "shadowsocks", link.host, link.port, outbound)
}

fn parse_vmess(rest: &str) -> Option<Node> {
    let (encoded, _) = match rest.split_once('#') {
        Some((e, n)) => (e, n),
        None => (rest, ""),
    };
    let text = b64_decode_string(encoded)?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let get = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let host = get("add");
    let port: u16 = match v.get("port") {
        Some(Value::Number(n)) => n.as_u64()? as u16,
        Some(Value::String(s)) => s.parse().ok()?,
        _ => return None,
    };
    let alter_id: u64 = match v.get("aid") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    };
    let mut outbound = json!({
        "type": "vmess",
        "server": host,
        "server_port": port,
        "uuid": get("id"),
        "security": if get("scy").is_empty() { "auto".to_string() } else { get("scy") },
        "alter_id": alter_id,
    });
    if get("tls") == "tls" {
        let sni = if get("sni").is_empty() {
            host.clone()
        } else {
            get("sni")
        };
        outbound["tls"] = json!({ "enabled": true, "server_name": sni });
    }
    match get("net").as_str() {
        "ws" => {
            let mut t = json!({ "type": "ws", "path": if get("path").is_empty() { "/".into() } else { get("path") } });
            if !get("host").is_empty() {
                t["headers"] = json!({ "Host": get("host") });
            }
            outbound["transport"] = t;
        }
        "grpc" => {
            outbound["transport"] = json!({ "type": "grpc", "service_name": get("path") });
        }
        _ => {}
    }
    let name = fallback_name(get("ps"), "VMess", &host, port);
    Some(Node::new(name, "vmess", host, port, outbound))
}

fn parse_vless(rest: &str) -> Option<Node> {
    let link = split_link(rest)?;
    let mut outbound = json!({
        "type": "vless",
        "server": link.host,
        "server_port": link.port,
        "uuid": link.userinfo,
    });
    if let Some(flow) = q(&link.query, "flow") {
        outbound["flow"] = json!(flow);
    }
    if let Some(tls) = tls_object(&link.query, &link.host, false) {
        outbound["tls"] = tls;
    }
    if let Some(transport) = transport_object(&link.query) {
        outbound["transport"] = transport;
    }
    let name = fallback_name(link.name.clone(), "VLESS", &link.host, link.port);
    Some(Node::new(name, "vless", link.host, link.port, outbound))
}

fn parse_trojan(rest: &str) -> Option<Node> {
    let link = split_link(rest)?;
    let mut outbound = json!({
        "type": "trojan",
        "server": link.host,
        "server_port": link.port,
        "password": link.userinfo,
    });
    // Trojan always runs over TLS.
    if let Some(tls) = tls_object(&link.query, &link.host, true) {
        outbound["tls"] = tls;
    }
    if let Some(transport) = transport_object(&link.query) {
        outbound["transport"] = transport;
    }
    let name = fallback_name(link.name.clone(), "Trojan", &link.host, link.port);
    Some(Node::new(name, "trojan", link.host, link.port, outbound))
}

fn parse_hysteria2(rest: &str) -> Option<Node> {
    let link = split_link(rest)?;
    let mut outbound = json!({
        "type": "hysteria2",
        "server": link.host,
        "server_port": link.port,
        "password": link.userinfo,
    });
    if let Some(obfs) = q(&link.query, "obfs") {
        outbound["obfs"] = json!({
            "type": obfs,
            "password": q(&link.query, "obfs-password").unwrap_or(""),
        });
    }
    if let Some(tls) = tls_object(&link.query, &link.host, true) {
        outbound["tls"] = tls;
    }
    let name = fallback_name(link.name.clone(), "Hysteria2", &link.host, link.port);
    Some(Node::new(name, "hysteria2", link.host, link.port, outbound))
}

fn parse_tuic(rest: &str) -> Option<Node> {
    let link = split_link(rest)?;
    let (uuid, password) = link.userinfo.split_once(':')?;
    let mut outbound = json!({
        "type": "tuic",
        "server": link.host,
        "server_port": link.port,
        "uuid": uuid,
        "password": password,
        "congestion_control": q(&link.query, "congestion_control").unwrap_or("bbr"),
    });
    if let Some(tls) = tls_object(&link.query, &link.host, true) {
        outbound["tls"] = tls;
    }
    let name = fallback_name(link.name.clone(), "TUIC", &link.host, link.port);
    Some(Node::new(name, "tuic", link.host, link.port, outbound))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(s: &str) -> String {
        STANDARD.encode(s)
    }

    #[test]
    fn parses_ss_sip002() {
        let link = format!("ss://{}@example.com:8388#HK-01", b64("aes-256-gcm:secret"));
        let node = parse_link(&link).unwrap();
        assert_eq!(node.name, "HK-01");
        assert_eq!(node.protocol, "shadowsocks");
        assert_eq!(node.outbound["method"], "aes-256-gcm");
        assert_eq!(node.outbound["password"], "secret");
        assert_eq!(node.port, 8388);
    }

    #[test]
    fn parses_vless_reality() {
        let link = "vless://11111111-2222-3333-4444-555555555555@example.com:443?security=reality&sni=www.microsoft.com&fp=chrome&pbk=PUBKEY&sid=ab12&flow=xtls-rprx-vision&type=tcp#US-Reality";
        let node = parse_link(link).unwrap();
        assert_eq!(node.outbound["flow"], "xtls-rprx-vision");
        assert_eq!(node.outbound["tls"]["reality"]["public_key"], "PUBKEY");
        assert_eq!(node.outbound["tls"]["server_name"], "www.microsoft.com");
    }

    #[test]
    fn parses_vmess_ws_tls() {
        let payload = r#"{"v":"2","ps":"JP-01","add":"example.com","port":"443","id":"11111111-2222-3333-4444-555555555555","aid":"0","scy":"auto","net":"ws","host":"cdn.example.com","path":"/ws","tls":"tls","sni":"example.com"}"#;
        let link = format!("vmess://{}", b64(payload));
        let node = parse_link(&link).unwrap();
        assert_eq!(node.name, "JP-01");
        assert_eq!(node.outbound["transport"]["type"], "ws");
        assert_eq!(node.outbound["tls"]["enabled"], true);
    }

    #[test]
    fn parses_trojan_and_hysteria2_and_tuic() {
        let t = parse_link("trojan://pass@example.com:443?sni=example.com#T1").unwrap();
        assert_eq!(t.outbound["tls"]["enabled"], true);

        let h =
            parse_link("hysteria2://pass@example.com:443?insecure=1&sni=example.com#H1").unwrap();
        assert_eq!(h.outbound["tls"]["insecure"], true);

        let u = parse_link(
            "tuic://11111111-2222-3333-4444-555555555555:pass@example.com:443?congestion_control=bbr&alpn=h3#U1",
        )
        .unwrap();
        assert_eq!(u.outbound["congestion_control"], "bbr");
    }

    #[test]
    fn parses_base64_subscription_and_skips_garbage() {
        let inner = format!(
            "ss://{}@a.example.com:8388#A\nnot-a-link\ntrojan://p@b.example.com:443#B",
            b64("aes-128-gcm:pw")
        );
        let report = parse_subscription(&b64(&inner));
        assert_eq!(report.nodes.len(), 2);
        assert_eq!(report.skipped.len(), 1);
    }

    #[test]
    fn percent_decoded_names() {
        let link = format!(
            "ss://{}@example.com:8388#%E9%A6%99%E6%B8%AF%2001",
            b64("aes-256-gcm:secret")
        );
        assert_eq!(parse_link(&link).unwrap().name, "香港 01");
    }

    #[test]
    fn derives_unique_subscription_group_names() {
        let mut existing = vec!["本地".to_string()];
        let g1 = subscription_group_name("https://sub.example.com/api/v1?token=abc", &existing);
        assert_eq!(g1, "sub.example.com");
        existing.push(g1);

        let g2 = subscription_group_name("https://sub.example.com/other", &existing);
        assert_eq!(g2, "sub.example.com (2)");
    }
}
