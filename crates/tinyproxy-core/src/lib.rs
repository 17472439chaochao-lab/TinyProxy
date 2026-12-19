//! TinyProxy core logic.
//!
//! The proxy protocols themselves are handled by the mature sing-box core
//! running as a separate process. This crate only does the parts a client
//! shell needs:
//! - parse universal subscriptions (base64 share links) into nodes,
//! - generate a sing-box configuration (inbounds, outbounds, split routing),
//! - manage the core process lifecycle,
//! - toggle the operating system's proxy settings.

pub mod config;
pub mod core_proc;
pub mod node;
pub mod subscription;
pub mod sysproxy;

pub use config::{generate_config, Mode, Settings};
pub use node::Node;
pub use subscription::parse_subscription;
