//! Egress IP check via api.ipify.org, with the country resolved
//! against the local GeoIP database (see `geo` module).

use std::net::IpAddr;
use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::geo::lookup_region_for_ip;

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
        let prefix = if self.via_proxy {
            "代理出口"
        } else {
            "节点 IP"
        };
        format!("{prefix}：{}（{loc}）", self.ip)
    }
}

/// Query current egress IP (via api.ipify.org) and resolve its country
/// locally. When `proxy_port` is `Some(port)`, routes the request
/// through `http://127.0.0.1:<port>` so it reflects the active node.
pub fn check_ip_region(data_dir: &Path, proxy_port: Option<u16>) -> Result<IpRegionInfo, String> {
    let mut cmd = Command::new("curl");
    cmd.args(["-fsSL", "--max-time", "8", "-A", "TinyProxy/0.1"]);
    if let Some(port) = proxy_port {
        cmd.args(["-x", &format!("http://127.0.0.1:{port}")]);
    }
    cmd.arg("https://api.ipify.org");

    let output = cmd.output().map_err(|e| format!("调用 curl 失败：{e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("出口 IP 查询失败（退出码 {}）", output.status)
        } else {
            format!("出口 IP 查询失败：{stderr}")
        });
    }
    let body = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let ip: IpAddr = body
        .parse()
        .map_err(|_| format!("出口 IP 响应无效：{body}"))?;
    let country = lookup_region_for_ip(data_dir, ip).unwrap_or_default();
    Ok(IpRegionInfo {
        ip: ip.to_string(),
        country,
        country_code: String::new(),
        region: String::new(),
        city: String::new(),
        isp: String::new(),
        via_proxy: proxy_port.is_some(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_formats_country() {
        let info = IpRegionInfo {
            ip: "1.2.3.4".to_string(),
            country: "日本".to_string(),
            country_code: "JP".to_string(),
            region: String::new(),
            city: String::new(),
            isp: String::new(),
            via_proxy: true,
        };
        assert!(info.summary().contains("代理出口：1.2.3.4（日本）"));
    }
}
