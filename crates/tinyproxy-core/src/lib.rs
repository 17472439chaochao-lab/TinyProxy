//! TinyProxy core logic.
//!
//! The proxy protocols themselves are handled by the mature sing-box core
//! running as a separate process. This crate only does the parts a client
//! shell needs:
//! - parse universal subscriptions (base64 share links) into nodes,
//! - generate a sing-box configuration (inbounds, outbounds, split routing),
//! - manage the core process lifecycle,
//! - toggle the operating system's proxy settings.

pub mod autostart;
pub mod config;
pub mod core_download;
pub mod core_proc;
pub mod geo;
pub mod ip_info;
pub mod latency;
pub mod node;
pub mod subscription;
pub mod sysproxy;

pub use autostart::set_launch_at_login;
pub use config::{generate_config, load_settings, save_settings, Mode, Settings};
pub use geo::{
    download_geoip_with_progress, ensure_geoip_db, geoip_db_path, lookup_region, region_from_name,
    update_geoip_db,
};
pub use ip_info::{check_ip_region, IpRegionInfo};
pub use latency::measure_tcp_latency;
pub use node::{
    load_nodes, load_subscriptions, save_nodes, save_subscriptions, Node, SubscriptionSource,
    LOCAL_GROUP,
};
pub use subscription::{fetch_subscription, parse_subscription, subscription_group_name};
