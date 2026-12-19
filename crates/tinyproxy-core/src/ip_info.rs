//! Lightweight egress IP and region lookup via system `curl`.

use std::process::Command;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IpRegionInfo {
    pub ip: String,
    pub country: String,
    pub country_code: String,
    pub region: String,
    pub city: String,
    pub isp: String,
    pub via_proxy: bool,
}

impl IpRegionInfo {
    pub fn region_short(&self) -> String {
        let mut loc_parts = Vec::new();
        if !self.country.is_empty() {
            loc_parts.push(self.country.as_str());
        }
        if !self.city.is_empty() && self.city != self.country {
            loc_parts.push(self.city.as_str());
        } else if !self.region.is_empty() && self.region != self.country {
            loc_parts.push(self.region.as_str());
        }
        if loc_parts.is_empty() {
            "未知地区".to_string()
        } else {
            loc_parts.join(" · ")
        }
    }

    pub fn summary(&self) -> String {
        let loc = self.region_short();
        let prefix = if self.via_proxy { "代理出口" } else { "节点 IP" };
        format!("{prefix}：{}（{loc}）", self.ip)
    }
}

/// Parse an `ip-api.com` JSON response into `IpRegionInfo`.
pub fn parse_ip_api_json(raw: &str, via_proxy: bool) -> Result<IpRegionInfo, String> {
    let v: serde_json::Value =
        serde_json::from_str(raw).map_err(|e| format!("解析 IP 响应失败：{e}"))?;
    if v.get("status").and_then(|s| s.as_str()) == Some("fail") {
        let msg = v
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("unknown error");
        return Err(format!("IP 归属查询失败：{msg}"));
    }
    let get_str = |key: &str| {
        v.get(key)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let ip = get_str("query");
    if ip.is_empty() {
        return Err("未返回有效 IP 地址".to_string());
    }
    Ok(IpRegionInfo {
        ip,
        country: get_str("country"),
        country_code: get_str("countryCode"),
        region: get_str("regionName"),
        city: get_str("city"),
        isp: get_str("isp"),
        via_proxy,
    })
}

/// Look up the country/region of a proxy node's server IP or domain.
pub fn lookup_host_region(server: &str) -> Result<IpRegionInfo, String> {
    let host = server.trim();
    if host.is_empty() {
        return Err("节点服务器地址为空".to_string());
    }
    let url = format!(
        "http://ip-api.com/json/{host}?fields=status,message,country,countryCode,regionName,city,query,isp&lang=zh-CN"
    );
    let output = Command::new("curl")
        .args(["-fsSL", "--max-time", "8", "-A", "TinyProxy/0.1", &url])
        .output()
        .map_err(|e| format!("调用 curl 失败：{e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("节点 {host} 地区查询失败（退出码 {}）", output.status)
        } else {
            format!("节点 {host} 地区查询失败：{stderr}")
        });
    }
    let body = String::from_utf8(output.stdout)
        .map_err(|e| format!("IP 响应不是有效 UTF-8：{e}"))?;
    parse_ip_api_json(&body, false)
}

/// Query current egress IP and country/region using system `curl`.
///
/// When `proxy_port` is `Some(port)`, routes the request through
/// `http://127.0.0.1:<port>` so it reflects the active proxy node.
pub fn check_ip_region(proxy_port: Option<u16>) -> Result<IpRegionInfo, String> {
    let mut cmd = Command::new("curl");
    cmd.args([
        "-fsSL",
        "--max-time",
        "8",
        "-A",
        "TinyProxy/0.1",
    ]);
    if let Some(port) = proxy_port {
        cmd.args(["-x", &format!("http://127.0.0.1:{port}")]);
    }
    cmd.arg("http://ip-api.com/json/?fields=status,message,country,countryCode,regionName,city,query,isp&lang=zh-CN");

    let output = cmd.output().map_err(|e| format!("调用 curl 失败：{e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("IP 归属查询失败（退出码 {}）", output.status)
        } else {
            format!("IP 归属查询失败：{stderr}")
        });
    }
    let body = String::from_utf8(output.stdout)
        .map_err(|e| format!("IP 响应不是有效 UTF-8：{e}"))?;
    parse_ip_api_json(&body, proxy_port.is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ip_api_success_response() {
        let raw = r#"{"status":"success","country":"日本","countryCode":"JP","regionName":"Tokyo","city":"东京","isp":"Example ISP","query":"1.2.3.4"}"#;
        let info = parse_ip_api_json(raw, true).unwrap();
        assert_eq!(info.ip, "1.2.3.4");
        assert_eq!(info.country, "日本");
        assert_eq!(info.country_code, "JP");
        assert_eq!(info.city, "东京");
        assert!(info.summary().contains("代理出口：1.2.3.4（日本 · 东京）"));
    }

    #[test]
    fn parses_ip_api_failure_response() {
        let raw = r#"{"status":"fail","message":"reserved range"}"#;
        assert!(parse_ip_api_json(raw, false).is_err());
    }
}
