#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! TinyProxy desktop entry point (Slint UI over tinyproxy-core).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::io::Write;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use slint::{CloseRequestResponse, ComponentHandle, ModelRc, SharedString, VecModel};
use tinyproxy_core::autostart::set_launch_at_login;
use tinyproxy_core::config::{generate_config, load_settings, save_settings, Mode, Settings};
use tinyproxy_core::core_download::{download_core, format_bytes, DownloadProgress};
use tinyproxy_core::core_proc::{cleanup_stale_core, find_core_binary, CoreProcess};
use tinyproxy_core::geo::{
    download_geoip_with_progress, ensure_geoip_db, geoip_db_path, lookup_region, region_from_name,
};
use tinyproxy_core::latency::measure_tcp_latency;
use tinyproxy_core::node::{
    load_nodes, load_subscriptions, save_nodes, save_subscriptions, Node, SubscriptionSource,
    LOCAL_GROUP,
};
use tinyproxy_core::subscription::{
    fetch_subscription, parse_subscription, subscription_group_name,
};
use tinyproxy_core::sysproxy::set_system_proxy;

mod dock_icon;
mod icon_data;
mod tray;

slint::include_modules!();

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LatencyState {
    Untested,
    Testing,
    Ok(u64),
    Timeout,
    /// UDP protocol (Hysteria2/TUIC): TCP connect test is meaningless.
    Udp,
}

impl LatencyState {
    fn to_display(self) -> (String, i32) {
        match self {
            LatencyState::Untested => ("--".to_string(), 0),
            LatencyState::Testing => ("测速中...".to_string(), 1),
            LatencyState::Ok(ms) if ms < 150 => (format!("{ms} ms"), 2),
            LatencyState::Ok(ms) if ms <= 400 => (format!("{ms} ms"), 3),
            LatencyState::Ok(ms) => (format!("{ms} ms"), 4),
            LatencyState::Timeout => ("超时".to_string(), 4),
            LatencyState::Udp => ("UDP".to_string(), 0),
        }
    }
}

const ALL_GROUP: &str = "全部";
const MAX_LOG_LINES: usize = 500;

struct AppState {
    nodes: Vec<Node>,
    latencies: Vec<LatencyState>,
    subscriptions: Vec<SubscriptionSource>,
    active_group: String,
    settings: Settings,
    core: CoreProcess,
    data_dir: PathBuf,
    list_generation: u64,
    logs: VecDeque<String>,
    download_cancel: Option<Arc<AtomicBool>>,
    geoip_download_cancel: Option<Arc<AtomicBool>>,
    start_after_download: bool,
    search_query: String,
    sort_by_latency: bool,
}

fn local_utc_offset_secs() -> i64 {
    use std::sync::OnceLock;
    static OFFSET: OnceLock<i64> = OnceLock::new();
    *OFFSET.get_or_init(|| {
        // Zero-dependency local offset: ask the OS once and cache it.
        #[cfg(windows)]
        let out = tinyproxy_core::silent_command("powershell")
            .args(["-NoProfile", "-Command", "Get-Date -Format zzz"])
            .output();
        #[cfg(not(windows))]
        let out = tinyproxy_core::silent_command("date").arg("+%z").output();
        let Ok(out) = out else { return 0 };
        let text = String::from_utf8_lossy(&out.stdout);
        let text = text.trim().replace(':', "");
        // Formats: +0800 / -0530
        if text.len() == 5 {
            let sign: i64 = if text.starts_with('-') { -1 } else { 1 };
            let hours: i64 = text[1..3].parse().unwrap_or(0);
            let mins: i64 = text[3..5].parse().unwrap_or(0);
            return sign * (hours * 3600 + mins * 60);
        }
        0
    })
}

fn format_log_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        + local_utc_offset_secs();
    let s = secs.rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
}

fn append_log(ui: Option<&MainWindow>, state: &mut AppState, msg: impl AsRef<str>) {
    let line = format!("[{}] {}", format_log_timestamp(), msg.as_ref().trim_end());
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(state.data_dir.join("tinyproxy.log"))
    {
        let _ = writeln!(f, "{line}");
    }
    state.logs.push_back(line);
    while state.logs.len() > MAX_LOG_LINES {
        state.logs.pop_front();
    }
    if let Some(ui) = ui {
        if ui.get_show_logs() {
            ui.set_log_text(format_logs(&state.logs).into());
        }
    }
}

fn format_logs(logs: &VecDeque<String>) -> String {
    // Newest entries first so live updates remain visible at the top without
    // fighting Slint TextEdit resetting scroll position on text replacement.
    logs.iter().rev().cloned().collect::<Vec<_>>().join("\n")
}

fn is_udp_protocol(protocol: &str) -> bool {
    matches!(protocol, "hysteria2" | "tuic")
}

fn latency_from_node(node: &Node) -> LatencyState {
    if is_udp_protocol(&node.protocol) {
        LatencyState::Udp
    } else if let Some(ms) = node.last_latency_ms {
        LatencyState::Ok(ms)
    } else if node.last_latency_failed {
        LatencyState::Timeout
    } else {
        LatencyState::Untested
    }
}

enum FetchResult {
    Ok {
        url: String,
        clear_input: bool,
        nodes: Vec<Node>,
        skipped: usize,
    },
    Err {
        error: String,
    },
}

fn data_dir() -> PathBuf {
    // Platform config directory; the old cwd-relative ".tinyproxy" made
    // settings vanish when launched from Finder / Start menu.
    let base: Option<PathBuf> = if cfg!(target_os = "macos") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support/TinyProxy"))
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("TinyProxy"))
    } else if let Some(x) = std::env::var_os("XDG_CONFIG_HOME") {
        Some(PathBuf::from(x).join("TinyProxy"))
    } else {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config/TinyProxy"))
    };
    let dir = base.unwrap_or_else(|| PathBuf::from(".tinyproxy"));
    let _ = std::fs::create_dir_all(&dir);
    // One-time migration from the legacy cwd-relative directory.
    if !dir.join("settings.json").exists() {
        let legacy = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(".tinyproxy");
        if legacy != dir && legacy.join("settings.json").exists() {
            for name in [
                "settings.json",
                "nodes.json",
                "subscriptions.json",
                "tinyproxy.log",
            ] {
                let _ = std::fs::copy(legacy.join(name), dir.join(name));
            }
            let legacy_core = legacy.join("core");
            if legacy_core.is_dir() {
                let _ = std::fs::create_dir_all(dir.join("core"));
                if let Ok(entries) = std::fs::read_dir(&legacy_core) {
                    for entry in entries.flatten() {
                        let _ =
                            std::fs::copy(entry.path(), dir.join("core").join(entry.file_name()));
                    }
                }
            }
        }
    }
    dir
}

type NodeIdentity = (String, String, String, u16);

fn selected_identity(state: &AppState) -> Option<NodeIdentity> {
    state
        .nodes
        .get(state.settings.selected)
        .map(|n| n.identity())
}

/// Restore `settings.selected` to the node with the given identity after a
/// list edit; falls back to clamping. Returns the UI selected index.
fn restore_selected(state: &mut AppState, identity: Option<NodeIdentity>) -> i32 {
    if state.nodes.is_empty() {
        state.settings.selected = 0;
        return -1;
    }
    if let Some(id) = identity {
        if let Some(pos) = state.nodes.iter().position(|n| n.identity() == id) {
            state.settings.selected = pos;
            return pos as i32;
        }
    }
    state.settings.selected = state.settings.selected.min(state.nodes.len() - 1);
    state.settings.selected as i32
}

fn is_subscription_group(state: &AppState, group: &str) -> bool {
    state.subscriptions.iter().any(|sub| sub.name == group)
}

fn remove_group_nodes(state: &mut AppState, group: &str) {
    let old_nodes = std::mem::take(&mut state.nodes);
    let old_latencies = std::mem::take(&mut state.latencies);
    let mut keep_nodes = Vec::with_capacity(old_nodes.len());
    let mut keep_latencies = Vec::with_capacity(old_latencies.len());
    for (i, node) in old_nodes.into_iter().enumerate() {
        let lat = old_latencies
            .get(i)
            .copied()
            .unwrap_or(LatencyState::Untested);
        if node.group != group {
            keep_nodes.push(node);
            keep_latencies.push(lat);
        }
    }
    state.nodes = keep_nodes;
    state.latencies = keep_latencies;
}

fn refresh_node_list(ui: &MainWindow, state: &AppState) {
    let mut group_order: Vec<(String, bool)> = Vec::new();
    let local_count = state
        .nodes
        .iter()
        .filter(|n| n.group == LOCAL_GROUP)
        .count();
    if local_count > 0 || state.subscriptions.is_empty() {
        group_order.push((LOCAL_GROUP.to_string(), false));
    }
    for sub in &state.subscriptions {
        if !group_order.iter().any(|(name, _)| name == &sub.name) {
            group_order.push((sub.name.clone(), true));
        }
    }
    for node in &state.nodes {
        if !group_order.iter().any(|(name, _)| name == &node.group) {
            group_order.push((node.group.clone(), false));
        }
    }

    let mut chips = Vec::with_capacity(group_order.len() + 1);
    chips.push(GroupChip {
        name: SharedString::from(ALL_GROUP),
        count: state.nodes.len() as i32,
        is_subscription: false,
    });
    for (name, is_sub) in group_order {
        let count = state.nodes.iter().filter(|n| n.group == name).count() as i32;
        chips.push(GroupChip {
            name: SharedString::from(name.as_str()),
            count,
            is_subscription: is_sub,
        });
    }
    ui.set_groups(ModelRc::new(VecModel::from(chips)));
    ui.set_active_group(SharedString::from(state.active_group.as_str()));
    ui.set_active_group_is_subscription(is_subscription_group(state, &state.active_group));

    let query = state.search_query.trim().to_lowercase();
    let mut visible: Vec<(usize, &Node)> = state
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| state.active_group == ALL_GROUP || n.group == state.active_group)
        .filter(|(_, n)| {
            query.is_empty()
                || n.name.to_lowercase().contains(&query)
                || n.server.to_lowercase().contains(&query)
                || n.region.as_deref().unwrap_or("").contains(&query)
        })
        .collect();
    if state.sort_by_latency {
        let rank = |i: usize| match state.latencies.get(i).copied() {
            Some(LatencyState::Ok(ms)) => (0, ms),
            Some(LatencyState::Testing) => (1, 0),
            _ => (2, u64::MAX),
        };
        visible.sort_by_key(|(i, _)| rank(*i));
    }
    let rows: Vec<NodeRow> = visible
        .into_iter()
        .map(|(i, n)| {
            let (latency, latency_level) = state
                .latencies
                .get(i)
                .copied()
                .unwrap_or(LatencyState::Untested)
                .to_display();
            NodeRow {
                node_index: i as i32,
                name: SharedString::from(n.name.as_str()),
                group: SharedString::from(n.group.as_str()),
                region: SharedString::from(n.region.as_deref().unwrap_or("")),
                detail: SharedString::from(format!("{} {}:{}", n.protocol, n.server, n.port)),
                latency: SharedString::from(latency),
                latency_level,
            }
        })
        .collect();
    ui.set_nodes(ModelRc::new(VecModel::from(rows)));
}

fn sync_proxy_toggles(ui: &MainWindow, settings: &Settings) {
    ui.set_system_proxy(settings.system_proxy);
    ui.set_tun_mode(settings.tun_enabled);
    ui.set_mode_index(settings.mode.as_index());
}

/// Stop the core and clear the system proxy. Returns nothing; UI state is
/// updated by the caller where needed.
fn stop_core(ui: &MainWindow, state: &mut AppState) {
    state.core.stop();
    state.settings.was_running = false;
    let _ = save_settings(&state.data_dir, &state.settings);
    let service = state.settings.network_service.clone();
    let _ = set_system_proxy(false, state.settings.mixed_port, &service);
    ui.set_running(false);
}

enum StartOutcome {
    Started,
    NeedDownload,
    Failed(String),
}

/// (Re)start the core with current settings/nodes and apply the system
/// proxy only after the core is verified alive.
fn start_core(
    ui: &MainWindow,
    state: &mut AppState,
    core_log_tx: &std::sync::mpsc::Sender<String>,
) -> StartOutcome {
    if state.nodes.is_empty() {
        return StartOutcome::Failed("还没有节点，先导入订阅".to_string());
    }
    state.settings.normalize();
    sync_proxy_toggles(ui, &state.settings);
    let config = generate_config(&state.nodes, &state.settings);
    let config_path = state.data_dir.join("config.json");
    if let Err(e) = std::fs::write(
        &config_path,
        serde_json::to_string_pretty(&config).unwrap_or_default(),
    ) {
        return StartOutcome::Failed(format!("写入配置失败：{e}"));
    }
    let Some(binary) = find_core_binary(&state.data_dir) else {
        return StartOutcome::NeedDownload;
    };
    let work_dir = state.data_dir.clone();
    let privileged = state.settings.tun_enabled;
    if privileged {
        append_log(
            Some(ui),
            state,
            "TUN 模式需要管理员权限，正在请求系统授权...",
        );
    }
    match state.core.start_with_mode(
        &binary,
        &config_path,
        &work_dir,
        privileged,
        core_log_tx.clone(),
    ) {
        Ok(()) => {
            let service = state.settings.network_service.clone();
            if state.settings.system_proxy {
                if let Err(e) = set_system_proxy(true, state.settings.mixed_port, &service) {
                    ui.set_running(true);
                    state.settings.was_running = true;
                    let _ = save_settings(&state.data_dir, &state.settings);
                    return StartOutcome::Failed(format!("内核已启动，系统代理设置失败：{e}"));
                }
            } else {
                let _ = set_system_proxy(false, state.settings.mixed_port, &service);
            }
            ui.set_running(true);
            state.settings.was_running = true;
            let _ = save_settings(&state.data_dir, &state.settings);
            let mode_label = if state.settings.tun_enabled {
                "TUN 模式"
            } else if state.settings.system_proxy {
                "系统代理"
            } else {
                "仅本地监听"
            };
            let node_idx = state.settings.selected.min(state.nodes.len() - 1);
            let msg = format!(
                "运行中（{mode_label}）：{}（127.0.0.1:{}）",
                state.nodes[node_idx].name, state.settings.mixed_port
            );
            append_log(Some(ui), state, &msg);
            ui.set_status(msg.into());
            StartOutcome::Started
        }
        Err(e) => {
            ui.set_running(false);
            StartOutcome::Failed(format!("内核启动失败：{e}"))
        }
    }
}

/// Region detection, fully local: node-name parsing first (results
/// sent immediately), remaining nodes resolved via the offline
/// DB-IP database in a background thread. No server list leaves
/// the machine. IP geolocation data by DB-IP (CC BY 4.0).
fn spawn_region_lookups(
    targets: Vec<(usize, String, String)>,
    generation: u64,
    data_dir: PathBuf,
    tx: &std::sync::mpsc::Sender<(u64, usize, Option<String>)>,
) {
    if targets.is_empty() {
        return;
    }
    let mut pending = Vec::new();
    for (idx, name, server) in targets {
        match region_from_name(&name) {
            Some(label) => {
                let _ = tx.send((generation, idx, Some(label)));
            }
            None => pending.push((idx, server)),
        }
    }
    if pending.is_empty() {
        return;
    }
    let tx = tx.clone();
    std::thread::spawn(move || {
        // Downloads/refreshes the database if missing or stale;
        // failure keeps name-only results.
        if ensure_geoip_db(&data_dir).is_none() {
            return;
        }
        let mut cache: std::collections::HashMap<String, Option<String>> =
            std::collections::HashMap::new();
        for (idx, server) in pending {
            let label = match cache.get(&server) {
                Some(cached) => cached.clone(),
                None => {
                    let label = lookup_region(&data_dir, &server);
                    cache.insert(server.clone(), label.clone());
                    label
                }
            };
            if label.is_some() && tx.send((generation, idx, label)).is_err() {
                break;
            }
        }
    });
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = MainWindow::new()?;
    ui.set_window_icon(slint::Image::from_rgba8(
        slint::SharedPixelBuffer::clone_from_slice(icon_data::WINDOW_ICON_RGBA_128, 128, 128),
    ));
    ui.set_brand_icon(slint::Image::from_rgba8(
        slint::SharedPixelBuffer::clone_from_slice(icon_data::BRAND_ICON_RGBA_128, 128, 128),
    ));
    // macOS does not use Window.icon for the Dock; set NSApplication icon explicitly
    // both before and shortly after the event loop starts so winit initialization
    // cannot overwrite or skip it.
    dock_icon::set_dock_icon();
    slint::Timer::single_shot(Duration::from_millis(150), || {
        dock_icon::set_dock_icon();
    });

    let dir = data_dir();
    cleanup_stale_core(&dir);
    let mut initial_settings = load_settings(&dir);
    let should_auto_start = initial_settings.auto_start_proxy && initial_settings.was_running;
    let initial_nodes = load_nodes(&dir);
    let has_nodes = !initial_nodes.is_empty();
    let initial_subscriptions = load_subscriptions(&dir);
    if initial_settings.selected >= initial_nodes.len() {
        initial_settings.selected = 0;
    }
    let initial_selected = if initial_nodes.is_empty() {
        -1
    } else {
        initial_settings.selected as i32
    };
    let initial_latencies: Vec<LatencyState> =
        initial_nodes.iter().map(latency_from_node).collect();

    sync_proxy_toggles(&ui, &initial_settings);
    ui.set_selected_node(initial_selected);

    let (latency_tx, latency_rx) = std::sync::mpsc::channel::<(u64, usize, LatencyState)>();
    let (fetch_tx, fetch_rx) = std::sync::mpsc::channel::<FetchResult>();
    let (core_log_tx, core_log_rx) = std::sync::mpsc::channel::<String>();
    let (ip_tx, ip_rx) = std::sync::mpsc::channel::<(u64, usize, Option<String>)>();
    let (download_tx, download_rx) = std::sync::mpsc::channel::<DownloadProgress>();
    let (geoip_tx, geoip_rx) = std::sync::mpsc::channel::<DownloadProgress>();

    let state = Rc::new(RefCell::new(AppState {
        nodes: initial_nodes,
        latencies: initial_latencies,
        subscriptions: initial_subscriptions,
        active_group: ALL_GROUP.to_string(),
        settings: initial_settings,
        core: CoreProcess::new(),
        data_dir: dir,
        list_generation: 0,
        logs: VecDeque::new(),
        download_cancel: None,
        geoip_download_cancel: None,
        start_after_download: false,
        search_query: String::new(),
        sort_by_latency: false,
    }));

    append_log(Some(&ui), &mut state.borrow_mut(), "TinyProxy 已启动");
    refresh_node_list(&ui, &state.borrow());

    // Auto-detect region for any persisted nodes missing a cached region.
    {
        let s = state.borrow();
        let pending: Vec<(usize, String, String)> = s
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| n.region.is_none())
            .map(|(i, n)| (i, n.name.clone(), n.server.clone()))
            .collect();
        spawn_region_lookups(pending, s.list_generation, s.data_dir.clone(), &ip_tx);
    }

    // Intercept window close button: minimize to tray if enabled in settings.
    {
        let state = state.clone();
        ui.window().on_close_requested(move || {
            let mut s = state.borrow_mut();
            if s.settings.minimize_to_tray && !cfg!(target_os = "linux") {
                CloseRequestResponse::HideWindow
            } else {
                s.core.stop();
                let service = s.settings.network_service.clone();
                let port = s.settings.mixed_port;
                let _ = set_system_proxy(false, port, &service);
                let _ = slint::quit_event_loop();
                CloseRequestResponse::HideWindow
            }
        });
    }

    // Import subscription (URL -> independent group via curl, pasted text -> "本地" group)
    let spawn_fetch = {
        let tx = fetch_tx.clone();
        move |url: String, clear_input: bool| {
            let tx_bg = tx.clone();
            std::thread::spawn(move || match fetch_subscription(&url) {
                Ok(content) => {
                    let report = parse_subscription(&content);
                    if report.nodes.is_empty() {
                        let _ = tx_bg.send(FetchResult::Err {
                            error: "订阅拉取成功，但未解析出任何可用节点".to_string(),
                        });
                    } else {
                        let _ = tx_bg.send(FetchResult::Ok {
                            url,
                            clear_input,
                            nodes: report.nodes,
                            skipped: report.skipped.len(),
                        });
                    }
                }
                Err(error) => {
                    let _ = tx_bg.send(FetchResult::Err { error });
                }
            });
        }
    };

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let spawn_fetch = spawn_fetch.clone();
        let ip_tx = ip_tx.clone();
        ui.on_import_subscription(move |input| {
            let ui = ui_weak.unwrap();
            let input = input.trim().to_string();
            if input.is_empty() {
                ui.set_status("请先粘贴订阅链接或内容".into());
                return;
            }
            if input.starts_with("http://") || input.starts_with("https://") {
                ui.set_status("正在拉取订阅...".into());
                spawn_fetch(input, true);
                return;
            }
            let report = parse_subscription(&input);
            let mut s = state.borrow_mut();
            let was_empty = s.nodes.is_empty();
            let start_idx = s.nodes.len();
            let mut new_targets = Vec::new();
            let mut added = 0usize;
            let mut duplicates = 0usize;
            for mut node in report.nodes.into_iter() {
                node.group = LOCAL_GROUP.to_string();
                let dup = s.nodes.iter().any(|n| {
                    n.group == node.group
                        && n.server == node.server
                        && n.port == node.port
                        && n.protocol == node.protocol
                });
                if dup {
                    duplicates += 1;
                    continue;
                }
                new_targets.push((start_idx + added, node.name.clone(), node.server.clone()));
                s.latencies.push(latency_from_node(&node));
                s.nodes.push(node);
                added += 1;
            }
            if was_empty {
                s.settings.selected = 0;
                ui.set_selected_node(if s.nodes.is_empty() { -1 } else { 0 });
            }
            s.list_generation = s.list_generation.wrapping_add(1);
            let gen = s.list_generation;
            let _ = save_nodes(&s.data_dir, &s.nodes);
            let _ = save_settings(&s.data_dir, &s.settings);
            if added > 0 {
                ui.set_subscription_url("".into());
                if s.active_group != ALL_GROUP && s.active_group != LOCAL_GROUP {
                    s.active_group = LOCAL_GROUP.to_string();
                }
                spawn_region_lookups(new_targets, gen, s.data_dir.clone(), &ip_tx);
            }
            let status_msg = format!(
                "已导入 {added} 个节点至「{LOCAL_GROUP}」（共 {} 个）{}{}",
                s.nodes.len(),
                if duplicates > 0 {
                    format!("，忽略 {duplicates} 个重复节点")
                } else {
                    String::new()
                },
                if report.skipped.is_empty() {
                    String::new()
                } else {
                    format!("，跳过 {} 行无法解析", report.skipped.len())
                }
            );
            append_log(Some(&ui), &mut s, &status_msg);
            ui.set_status(status_msg.into());
            refresh_node_list(&ui, &s);
        });
    }

    // Group filter bar callbacks
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_select_group(move |group| {
            let ui = ui_weak.unwrap();
            let mut s = state.borrow_mut();
            s.active_group = group.to_string();
            refresh_node_list(&ui, &s);
        });
    }

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let spawn_fetch = spawn_fetch.clone();
        ui.on_refresh_active_subscription(move || {
            let ui = ui_weak.unwrap();
            let url = {
                let s = state.borrow();
                s.subscriptions
                    .iter()
                    .find(|sub| sub.name == s.active_group)
                    .map(|sub| sub.url.clone())
            };
            if let Some(url) = url {
                ui.set_status("正在更新订阅...".into());
                spawn_fetch(url, false);
            }
        });
    }

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_delete_active_group(move || {
            let ui = ui_weak.unwrap();
            let mut s = state.borrow_mut();
            let group = s.active_group.clone();
            if group == ALL_GROUP || group == LOCAL_GROUP {
                return;
            }
            let identity = selected_identity(&s);
            remove_group_nodes(&mut s, &group);
            s.subscriptions.retain(|sub| sub.name != group);
            s.active_group = ALL_GROUP.to_string();
            let sel = restore_selected(&mut s, identity);
            ui.set_selected_node(sel);
            s.list_generation = s.list_generation.wrapping_add(1);
            let _ = save_nodes(&s.data_dir, &s.nodes);
            let _ = save_subscriptions(&s.data_dir, &s.subscriptions);
            let _ = save_settings(&s.data_dir, &s.settings);
            refresh_node_list(&ui, &s);
            ui.set_status(format!("已删除订阅分组「{group}」").into());
        });
    }

    // Select node (restart core when running so the new node takes effect)
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let core_log_tx = core_log_tx.clone();
        ui.on_select_node(move |index| {
            if index < 0 {
                return;
            }
            let ui = ui_weak.unwrap();
            let mut s = state.borrow_mut();
            if (index as usize) >= s.nodes.len() {
                return;
            }
            let changed = s.settings.selected != index as usize;
            s.settings.selected = index as usize;
            let _ = save_settings(&s.data_dir, &s.settings);
            if changed && s.core.is_running() {
                match start_core(&ui, &mut s, &core_log_tx) {
                    StartOutcome::Started => {}
                    StartOutcome::NeedDownload => {
                        ui.set_status("未找到 sing-box 内核".into());
                    }
                    StartOutcome::Failed(msg) => {
                        append_log(Some(&ui), &mut s, &msg);
                        ui.set_status(msg.into());
                    }
                }
            }
        });
    }

    // Search / sort (display only; selected identity is index-based in state)
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_search_changed(move |query| {
            let ui = ui_weak.unwrap();
            let mut s = state.borrow_mut();
            s.search_query = query.to_string();
            refresh_node_list(&ui, &s);
        });
    }
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_toggle_sort_latency(move |enabled| {
            let ui = ui_weak.unwrap();
            let mut s = state.borrow_mut();
            s.sort_by_latency = enabled;
            refresh_node_list(&ui, &s);
        });
    }

    // Split mode segmented control
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let core_log_tx = core_log_tx.clone();
        ui.on_set_mode(move |index| {
            let ui = ui_weak.unwrap();
            let mut s = state.borrow_mut();
            s.settings.mode = Mode::from_index(index);
            sync_proxy_toggles(&ui, &s.settings);
            let _ = save_settings(&s.data_dir, &s.settings);
            if s.core.is_running() {
                if let StartOutcome::Failed(msg) = start_core(&ui, &mut s, &core_log_tx) {
                    append_log(Some(&ui), &mut s, &msg);
                    ui.set_status(msg.into());
                }
            }
        });
    }

    // Mutually exclusive system proxy / TUN toggles; switching while
    // running restarts the core so config and system proxy stay consistent.
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let core_log_tx = core_log_tx.clone();
        ui.on_toggle_system_proxy(move |enabled| {
            let ui = ui_weak.unwrap();
            let mut s = state.borrow_mut();
            s.settings.set_system_proxy(enabled);
            sync_proxy_toggles(&ui, &s.settings);
            let _ = save_settings(&s.data_dir, &s.settings);
            if s.core.is_running() {
                if let StartOutcome::Failed(msg) = start_core(&ui, &mut s, &core_log_tx) {
                    append_log(Some(&ui), &mut s, &msg);
                    ui.set_status(msg.into());
                }
            }
        });
    }

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let core_log_tx = core_log_tx.clone();
        ui.on_toggle_tun_mode(move |enabled| {
            let ui = ui_weak.unwrap();
            let mut s = state.borrow_mut();
            s.settings.set_tun_enabled(enabled);
            sync_proxy_toggles(&ui, &s.settings);
            let _ = save_settings(&s.data_dir, &s.settings);
            if s.core.is_running() {
                if let StartOutcome::Failed(msg) = start_core(&ui, &mut s, &core_log_tx) {
                    append_log(Some(&ui), &mut s, &msg);
                    ui.set_status(msg.into());
                }
            }
        });
    }

    // Latency tests (single & all)
    let start_latency_tests = {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let tx = latency_tx.clone();
        move |indices: Vec<usize>| {
            let (targets, generation) = {
                let mut s = state.borrow_mut();
                let mut targets = Vec::new();
                for idx in indices {
                    if let Some(node) = s.nodes.get(idx) {
                        if is_udp_protocol(&node.protocol) {
                            if let Some(slot) = s.latencies.get_mut(idx) {
                                *slot = LatencyState::Udp;
                            }
                            continue;
                        }
                    }
                    if let Some((server, port)) =
                        s.nodes.get(idx).map(|n| (n.server.clone(), n.port))
                    {
                        if let Some(slot) = s.latencies.get_mut(idx) {
                            *slot = LatencyState::Testing;
                        }
                        targets.push((idx, server, port));
                    }
                }
                if let Some(ui) = ui_weak.upgrade() {
                    refresh_node_list(&ui, &s);
                    if !targets.is_empty() {
                        ui.set_status(format!("正在测试 {} 个节点延迟...", targets.len()).into());
                    } else {
                        ui.set_status("暂无可测试的节点".into());
                    }
                }
                (targets, s.list_generation)
            };

            for (idx, server, port) in targets {
                let tx_bg = tx.clone();
                std::thread::spawn(move || {
                    let result = measure_tcp_latency(&server, port, Duration::from_secs(3));
                    let next = match result {
                        Some(ms) => LatencyState::Ok(ms),
                        None => LatencyState::Timeout,
                    };
                    let _ = tx_bg.send((generation, idx, next));
                });
            }
        }
    };

    {
        let start = start_latency_tests.clone();
        ui.on_test_node_latency(move |index| {
            if index >= 0 {
                start(vec![index as usize]);
            }
        });
    }

    {
        let state = state.clone();
        let start = start_latency_tests.clone();
        ui.on_test_all_latency(move || {
            let indices: Vec<usize> = {
                let s = state.borrow();
                s.nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| s.active_group == ALL_GROUP || n.group == s.active_group)
                    .map(|(i, _)| i)
                    .collect()
            };
            start(indices);
        });
    }

    // Logs dialog
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_open_logs(move || {
            let ui = ui_weak.unwrap();
            let s = state.borrow();
            ui.set_log_text(format_logs(&s.logs).into());
            ui.set_show_logs(true);
        });
    }

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_clear_logs(move || {
            let ui = ui_weak.unwrap();
            let mut s = state.borrow_mut();
            s.logs.clear();
            let _ = std::fs::write(s.data_dir.join("tinyproxy.log"), "");
            ui.set_log_text("".into());
        });
    }

    // Helper to trigger background GeoIP database download with progress UI.
    let spawn_geoip_download = {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let geoip_tx = geoip_tx.clone();
        move |only_if_missing: bool| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            {
                let mut s = state.borrow_mut();
                if only_if_missing && geoip_db_path(&s.data_dir).is_file() {
                    return;
                }
                if s.geoip_download_cancel.is_some() {
                    ui.set_show_geoip_dl_item(true);
                    ui.set_show_core_download(true);
                    return;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                s.geoip_download_cancel = Some(cancel.clone());
                let dir = s.data_dir.clone();
                append_log(
                    Some(&ui),
                    &mut s,
                    if only_if_missing {
                        "未检测到 GeoIP 国家数据包，开始自动下载..."
                    } else {
                        "开始下载/更新 GeoIP 国家数据包..."
                    },
                );
                let tx_bg = geoip_tx.clone();
                std::thread::spawn(move || download_geoip_with_progress(dir, cancel, tx_bg));
            }
            ui.set_geoip_updating(true);
            ui.set_geoip_status_text("正在下载更新...".into());
            ui.set_geoip_download_stage("正在准备下载国家数据包...".into());
            ui.set_geoip_download_progress(0.0);
            ui.set_geoip_download_detail("".into());
            ui.set_show_geoip_dl_item(true);
            ui.set_show_core_download(true);
        }
    };

    // Helper to trigger background core download with progress dialog
    let begin_core_download = {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let download_tx = download_tx.clone();
        let spawn_geoip_download = spawn_geoip_download.clone();
        move |auto_start: bool| {
            let Some(ui) = ui_weak.upgrade() else {
                return;
            };
            spawn_geoip_download(true);
            {
                let mut s = state.borrow_mut();
                if s.download_cancel.is_some() {
                    if auto_start {
                        s.start_after_download = true;
                    }
                    ui.set_show_core_dl_item(true);
                    ui.set_show_core_download(true);
                    return;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                s.download_cancel = Some(cancel.clone());
                s.start_after_download = auto_start;
                let dir = s.data_dir.clone();
                append_log(Some(&ui), &mut s, "开始自动下载 sing-box 内核...");
                let tx_bg = download_tx.clone();
                std::thread::spawn(move || download_core(dir, cancel, tx_bg));
            }
            ui.set_core_download_stage("正在准备下载 sing-box 内核...".into());
            ui.set_core_download_progress(0.0);
            ui.set_core_download_detail("".into());
            ui.set_show_core_dl_item(true);
            ui.set_show_core_download(true);
        }
    };

    // On first launch, pop the progress dialog immediately for any missing package.
    {
        let (need_core, need_geoip) = {
            let s = state.borrow();
            (
                find_core_binary(&s.data_dir).is_none(),
                !geoip_db_path(&s.data_dir).is_file(),
            )
        };
        if need_core {
            begin_core_download(false);
        } else if need_geoip {
            spawn_geoip_download(true);
        }
    }

    {
        let begin = begin_core_download.clone();
        ui.on_redownload_core(move || {
            begin(false);
        });
    }

    {
        let spawn_geoip_download = spawn_geoip_download.clone();
        let ui_weak = ui.as_weak();
        ui.on_redownload_geoip(move || {
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_show_settings(false);
            }
            spawn_geoip_download(false);
        });
    }

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_cancel_core_download(move || {
            let mut s = state.borrow_mut();
            if let Some(cancel) = s.download_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
            if let Some(cancel) = s.geoip_download_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
            }
            s.start_after_download = false;
            if let Some(ui) = ui_weak.upgrade() {
                ui.set_geoip_updating(false);
                ui.set_show_core_dl_item(false);
                ui.set_show_geoip_dl_item(false);
                ui.set_show_core_download(false);
                ui.set_status("已取消下载".into());
                append_log(Some(&ui), &mut s, "已取消组件下载");
            }
        });
    }

    // Settings dialog
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_open_settings(move || {
            let ui = ui_weak.unwrap();
            let s = state.borrow();
            ui.set_draft_minimize_to_tray(s.settings.minimize_to_tray);
            ui.set_draft_launch_at_login(s.settings.launch_at_login);
            ui.set_draft_auto_start_proxy(s.settings.auto_start_proxy);
            ui.set_draft_mixed_port(s.settings.mixed_port.to_string().into());
            ui.set_draft_api_port(s.settings.api_port.to_string().into());
            ui.set_draft_mode_index(s.settings.mode.as_index());
            ui.set_draft_network_service(s.settings.network_service.as_str().into());
            let core_label = match find_core_binary(&s.data_dir) {
                Some(path) => {
                    let size = std::fs::metadata(&path)
                        .map(|m| format_bytes(m.len()))
                        .unwrap_or_else(|_| "未知大小".to_string());
                    format!("已安装（{size}）")
                }
                None => "未安装（启动时自动下载）".to_string(),
            };
            ui.set_core_status_text(core_label.into());
            let geoip_path = geoip_db_path(&s.data_dir);
            let geoip_label = if geoip_path.is_file() {
                let size = std::fs::metadata(&geoip_path)
                    .map(|m| format_bytes(m.len()))
                    .unwrap_or_else(|_| "未知大小".to_string());
                format!("已安装（{size}）")
            } else {
                "未安装".to_string()
            };
            if !ui.get_geoip_updating() {
                ui.set_geoip_status_text(geoip_label.into());
            }
            ui.set_settings_error("".into());
            ui.set_show_settings(true);
        });
    }

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_save_settings(move || {
            let ui = ui_weak.unwrap();
            let Ok(mixed_port) = ui.get_draft_mixed_port().trim().parse::<u16>() else {
                ui.set_settings_error("混合代理端口必须是 1~65535 的数字".into());
                return;
            };
            let Ok(api_port) = ui.get_draft_api_port().trim().parse::<u16>() else {
                ui.set_settings_error("Clash API 端口必须是 1~65535 的数字".into());
                return;
            };
            if mixed_port == 0 || api_port == 0 {
                ui.set_settings_error("端口号不能为 0".into());
                return;
            }
            if mixed_port == api_port {
                ui.set_settings_error("混合代理端口和 API 端口不能相同".into());
                return;
            }
            let service = ui.get_draft_network_service().trim().to_string();
            if service.is_empty() {
                ui.set_settings_error("网络服务名不能为空（如 Wi-Fi）".into());
                return;
            }

            let mut s = state.borrow_mut();
            let old_ports_mode = (s.settings.mixed_port, s.settings.api_port, s.settings.mode);
            let launch_at_login = ui.get_draft_launch_at_login();
            if launch_at_login != s.settings.launch_at_login {
                if let Err(e) = set_launch_at_login(launch_at_login) {
                    ui.set_settings_error(e.into());
                    return;
                }
            }
            s.settings.minimize_to_tray = ui.get_draft_minimize_to_tray();
            s.settings.launch_at_login = launch_at_login;
            s.settings.auto_start_proxy = ui.get_draft_auto_start_proxy();
            s.settings.mixed_port = mixed_port;
            s.settings.api_port = api_port;
            s.settings.mode = Mode::from_index(ui.get_draft_mode_index());
            s.settings.network_service = service;
            s.settings.normalize();

            if let Err(e) = save_settings(&s.data_dir, &s.settings) {
                ui.set_settings_error(format!("保存设置失败：{e}").into());
                return;
            }
            ui.set_settings_error("".into());
            ui.set_show_settings(false);
            sync_proxy_toggles(&ui, &s.settings);
            let needs_restart = s.core.is_running()
                && old_ports_mode != (s.settings.mixed_port, s.settings.api_port, s.settings.mode);
            ui.set_status(
                if needs_restart {
                    "设置已保存，端口/分流模式将在重启代理后生效"
                } else {
                    "设置已保存"
                }
                .into(),
            );
        });
    }

    // Node viewer / editor dialog
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_open_node_editor(move |index| {
            let ui = ui_weak.unwrap();
            if index < 0 {
                return;
            }
            let s = state.borrow();
            let Some(node) = s.nodes.get(index as usize) else {
                return;
            };
            ui.set_editing_node_index(index);
            ui.set_draft_node_name(node.name.as_str().into());
            ui.set_draft_node_group(node.group.as_str().into());
            ui.set_draft_node_protocol(node.protocol.as_str().into());
            ui.set_draft_node_server(node.server.as_str().into());
            ui.set_draft_node_port(node.port.to_string().into());
            ui.set_draft_node_json(
                serde_json::to_string_pretty(&node.outbound)
                    .unwrap_or_default()
                    .into(),
            );
            ui.set_node_editor_error("".into());
            ui.set_show_node_editor(true);
        });
    }

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let ip_tx = ip_tx.clone();
        ui.on_save_node_editor(move || {
            let ui = ui_weak.unwrap();
            let idx = ui.get_editing_node_index();
            if idx < 0 {
                return;
            }
            let name = ui.get_draft_node_name().trim().to_string();
            let group_raw = ui.get_draft_node_group().trim().to_string();
            let group = if group_raw.is_empty() {
                LOCAL_GROUP.to_string()
            } else {
                group_raw
            };
            let protocol = ui.get_draft_node_protocol().trim().to_string();
            let server = ui.get_draft_node_server().trim().to_string();
            if name.is_empty() || server.is_empty() || protocol.is_empty() {
                ui.set_node_editor_error("名称、协议和服务器不能为空".into());
                return;
            }
            let Ok(port) = ui.get_draft_node_port().trim().parse::<u16>() else {
                ui.set_node_editor_error("端口必须是 1~65535 的数字".into());
                return;
            };
            if port == 0 {
                ui.set_node_editor_error("端口不能为 0".into());
                return;
            }
            let raw_json = ui.get_draft_node_json().to_string();
            let outbound = match serde_json::from_str::<serde_json::Value>(&raw_json) {
                Ok(v) if v.is_object() => v,
                Ok(_) => {
                    ui.set_node_editor_error("出站配置 JSON 必须是一个对象（{ ... }）".into());
                    return;
                }
                Err(e) => {
                    ui.set_node_editor_error(format!("JSON 解析失败：{e}").into());
                    return;
                }
            };

            let mut s = state.borrow_mut();
            let idx_usize = idx as usize;
            let Some(node) = s.nodes.get_mut(idx_usize) else {
                return;
            };
            let name_changed = node.name != name;
            node.name = name;
            node.group = group;
            node.protocol = protocol;
            let server_changed = node.server != server;
            if server_changed || name_changed {
                node.region = None;
            }
            node.server = server.clone();
            node.port = port;
            node.last_latency_ms = None;
            node.last_latency_failed = false;
            node.outbound = outbound;
            node.sync_fields_to_outbound();
            let edited_name = node.name.clone();

            if let Some(slot) = s.latencies.get_mut(idx_usize) {
                *slot = LatencyState::Untested;
            }
            s.list_generation = s.list_generation.wrapping_add(1);
            let gen = s.list_generation;
            let _ = save_nodes(&s.data_dir, &s.nodes);
            if server_changed || name_changed {
                spawn_region_lookups(
                    vec![(idx_usize, edited_name.clone(), server)],
                    gen,
                    s.data_dir.clone(),
                    &ip_tx,
                );
            }
            append_log(Some(&ui), &mut s, format!("已保存节点编辑：{edited_name}"));
            refresh_node_list(&ui, &s);
            ui.set_node_editor_error("".into());
            ui.set_show_node_editor(false);
            ui.set_status("节点已保存".into());
        });
    }

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_delete_editing_node(move || {
            let ui = ui_weak.unwrap();
            let idx = ui.get_editing_node_index();
            if idx < 0 {
                return;
            }
            let mut s = state.borrow_mut();
            let idx_usize = idx as usize;
            if idx_usize >= s.nodes.len() {
                return;
            }
            let identity = selected_identity(&s);
            s.nodes.remove(idx_usize);
            if idx_usize < s.latencies.len() {
                s.latencies.remove(idx_usize);
            }
            let sel = restore_selected(&mut s, identity);
            ui.set_selected_node(sel);
            s.list_generation = s.list_generation.wrapping_add(1);
            let _ = save_nodes(&s.data_dir, &s.nodes);
            let _ = save_settings(&s.data_dir, &s.settings);
            refresh_node_list(&ui, &s);
            ui.set_node_editor_error("".into());
            ui.set_show_node_editor(false);
            ui.set_status("已删除节点".into());
        });
    }

    // Start / Stop core
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        let core_log_tx = core_log_tx.clone();
        let begin_core_download = begin_core_download.clone();
        ui.on_toggle_running(move |start| {
            let ui = ui_weak.unwrap();
            let mut need_download = false;
            {
                let mut s = state.borrow_mut();
                if !start {
                    stop_core(&ui, &mut s);
                    append_log(Some(&ui), &mut s, "代理已停止");
                    ui.set_status("已停止".into());
                    return;
                }
                match start_core(&ui, &mut s, &core_log_tx) {
                    StartOutcome::Started => {}
                    StartOutcome::NeedDownload => {
                        need_download = true;
                        let msg = "未找到 sing-box 内核，正在自动下载...";
                        append_log(Some(&ui), &mut s, msg);
                        ui.set_status(msg.into());
                    }
                    StartOutcome::Failed(msg) => {
                        append_log(Some(&ui), &mut s, &msg);
                        ui.set_status(msg.into());
                    }
                }
            }
            if need_download {
                begin_core_download(true);
            }
        });
    }

    // System tray + async latency results polling timer
    let tray = tray::Tray::new();
    let timer = slint::Timer::default();
    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(120),
            move || {
                // Drain GeoIP database download progress updates
                while let Ok(progress) = geoip_rx.try_recv() {
                    let ui_opt = ui_weak.upgrade();
                    match progress {
                        DownloadProgress::Stage(stage) => {
                            if let Some(ui) = ui_opt.as_ref() {
                                ui.set_geoip_download_stage(stage.into());
                                ui.set_geoip_download_detail("".into());
                            }
                        }
                        DownloadProgress::Progress {
                            stage,
                            downloaded,
                            total,
                        } => {
                            if let Some(ui) = ui_opt.as_ref() {
                                ui.set_geoip_download_stage(stage.into());
                                if total > 0 {
                                    let ratio = (downloaded as f32 / total as f32).clamp(0.0, 1.0);
                                    ui.set_geoip_download_progress(ratio);
                                    ui.set_geoip_download_detail(
                                        format!(
                                            "{} / {}",
                                            format_bytes(downloaded),
                                            format_bytes(total)
                                        )
                                        .into(),
                                    );
                                } else {
                                    ui.set_geoip_download_detail(format_bytes(downloaded).into());
                                }
                            }
                        }
                        DownloadProgress::Done(path) => {
                            let size = std::fs::metadata(&path)
                                .map(|m| format_bytes(m.len()))
                                .unwrap_or_else(|_| "未知大小".to_string());
                            let label = format!("已安装（{size}）");
                            let msg = format!("GeoIP 国家数据包更新完成（{size}）");
                            let (pending, all_done) = {
                                let mut s = state.borrow_mut();
                                s.geoip_download_cancel = None;
                                append_log(ui_opt.as_ref(), &mut s, &msg);
                                let list: Vec<(usize, String, String)> = s
                                    .nodes
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, n)| n.region.is_none())
                                    .map(|(i, n)| (i, n.name.clone(), n.server.clone()))
                                    .collect();
                                (
                                    (list, s.list_generation, s.data_dir.clone()),
                                    s.download_cancel.is_none(),
                                )
                            };
                            if !pending.0.is_empty() {
                                spawn_region_lookups(pending.0, pending.1, pending.2, &ip_tx);
                            }
                            if let Some(ui) = ui_opt.as_ref() {
                                ui.set_geoip_updating(false);
                                ui.set_geoip_status_text(label.into());
                                ui.set_geoip_download_progress(1.0);
                                ui.set_geoip_download_stage("国家数据包已就绪".into());
                                if all_done {
                                    ui.set_show_core_dl_item(false);
                                    ui.set_show_geoip_dl_item(false);
                                    ui.set_show_core_download(false);
                                }
                                ui.set_status(msg.into());
                            }
                        }
                        DownloadProgress::Cancelled => {
                            let all_done = {
                                let mut s = state.borrow_mut();
                                s.geoip_download_cancel = None;
                                s.download_cancel.is_none()
                            };
                            if let Some(ui) = ui_opt.as_ref() {
                                ui.set_geoip_updating(false);
                                ui.set_show_geoip_dl_item(false);
                                if all_done {
                                    ui.set_show_core_download(false);
                                }
                            }
                        }
                        DownloadProgress::Failed(err) => {
                            let all_done = {
                                let mut s = state.borrow_mut();
                                s.geoip_download_cancel = None;
                                append_log(ui_opt.as_ref(), &mut s, &err);
                                s.download_cancel.is_none()
                            };
                            if let Some(ui) = ui_opt.as_ref() {
                                ui.set_geoip_updating(false);
                                ui.set_geoip_status_text("更新失败".into());
                                ui.set_show_geoip_dl_item(false);
                                if all_done {
                                    ui.set_show_core_download(false);
                                }
                                ui.set_status(err.into());
                            }
                        }
                    }
                }

                // Drain core download progress updates
                while let Ok(progress) = download_rx.try_recv() {
                    let ui_opt = ui_weak.upgrade();
                    match progress {
                        DownloadProgress::Stage(stage) => {
                            if let Some(ui) = ui_opt.as_ref() {
                                ui.set_core_download_stage(stage.into());
                                ui.set_core_download_detail("".into());
                            }
                        }
                        DownloadProgress::Progress {
                            stage,
                            downloaded,
                            total,
                        } => {
                            if let Some(ui) = ui_opt.as_ref() {
                                ui.set_core_download_stage(stage.into());
                                if total > 0 {
                                    let ratio = (downloaded as f32 / total as f32).clamp(0.0, 1.0);
                                    ui.set_core_download_progress(ratio);
                                    ui.set_core_download_detail(
                                        format!(
                                            "{} / {}",
                                            format_bytes(downloaded),
                                            format_bytes(total)
                                        )
                                        .into(),
                                    );
                                } else {
                                    ui.set_core_download_detail(format_bytes(downloaded).into());
                                }
                            }
                        }
                        DownloadProgress::Done(path) => {
                            let (auto_start, all_done) = {
                                let mut s = state.borrow_mut();
                                s.download_cancel = None;
                                let start = s.start_after_download;
                                s.start_after_download = false;
                                append_log(
                                    ui_opt.as_ref(),
                                    &mut s,
                                    format!("sing-box 内核已安装：{}", path.display()),
                                );
                                (start, s.geoip_download_cancel.is_none())
                            };
                            if let Some(ui) = ui_opt.as_ref() {
                                ui.set_core_download_progress(1.0);
                                ui.set_core_download_stage("sing-box 内核已就绪".into());
                                if all_done {
                                    ui.set_show_core_dl_item(false);
                                    ui.set_show_geoip_dl_item(false);
                                    ui.set_show_core_download(false);
                                }
                                ui.set_status("sing-box 内核下载完成".into());
                                if auto_start {
                                    ui.invoke_toggle_running(true);
                                }
                            }
                        }
                        DownloadProgress::Cancelled => {
                            let all_done = {
                                let mut s = state.borrow_mut();
                                s.download_cancel = None;
                                s.start_after_download = false;
                                s.geoip_download_cancel.is_none()
                            };
                            if let Some(ui) = ui_opt.as_ref() {
                                ui.set_show_core_dl_item(false);
                                if all_done {
                                    ui.set_show_core_download(false);
                                }
                            }
                        }
                        DownloadProgress::Failed(err) => {
                            let all_done = {
                                let mut s = state.borrow_mut();
                                s.download_cancel = None;
                                s.start_after_download = false;
                                append_log(ui_opt.as_ref(), &mut s, &err);
                                s.geoip_download_cancel.is_none()
                            };
                            if let Some(ui) = ui_opt.as_ref() {
                                ui.set_show_core_dl_item(false);
                                if all_done {
                                    ui.set_show_core_download(false);
                                }
                                ui.set_status(err.into());
                            }
                        }
                    }
                }

                // Drain completed local region detections
                {
                    let mut s = state.borrow_mut();
                    let ui_opt = ui_weak.upgrade();
                    let mut region_updated = false;
                    while let Ok((gen, idx, label)) = ip_rx.try_recv() {
                        if gen != s.list_generation {
                            continue;
                        }
                        if let (Some(label), Some(node)) = (label, s.nodes.get_mut(idx)) {
                            if node.region.as_deref() != Some(label.as_str()) {
                                node.region = Some(label);
                                region_updated = true;
                            }
                        }
                    }
                    if region_updated {
                        let _ = save_nodes(&s.data_dir, &s.nodes);
                        if let Some(ui) = ui_opt.as_ref() {
                            refresh_node_list(ui, &s);
                        }
                    }
                }

                // Drain sing-box core stdout/stderr logs
                {
                    let mut s = state.borrow_mut();
                    let ui_opt = ui_weak.upgrade();
                    while let Ok(line) = core_log_rx.try_recv() {
                        append_log(ui_opt.as_ref(), &mut s, line);
                    }
                }

                // Drain completed subscription fetches
                while let Ok(result) = fetch_rx.try_recv() {
                    let mut s = state.borrow_mut();
                    match result {
                        FetchResult::Ok {
                            url,
                            clear_input,
                            nodes,
                            skipped,
                        } => {
                            let identity = selected_identity(&s);
                            let existing_name = s
                                .subscriptions
                                .iter()
                                .find(|sub| sub.url == url)
                                .map(|sub| sub.name.clone());
                            // Preserve latency/region caches and the group's
                            // position in the list across a refresh.
                            let mut insert_at = s.nodes.len();
                            let mut cache: std::collections::HashMap<
                                NodeIdentity,
                                (LatencyState, Option<String>, Option<u64>, bool),
                            > = std::collections::HashMap::new();
                            let group_name = match existing_name {
                                Some(name) => {
                                    if let Some(pos) = s.nodes.iter().position(|n| n.group == name)
                                    {
                                        insert_at = pos;
                                    }
                                    for (i, node) in s.nodes.iter().enumerate() {
                                        if node.group == name {
                                            cache.insert(
                                                node.identity(),
                                                (
                                                    s.latencies
                                                        .get(i)
                                                        .copied()
                                                        .unwrap_or(LatencyState::Untested),
                                                    node.region.clone(),
                                                    node.last_latency_ms,
                                                    node.last_latency_failed,
                                                ),
                                            );
                                        }
                                    }
                                    remove_group_nodes(&mut s, &name);
                                    insert_at = insert_at.min(s.nodes.len());
                                    name
                                }
                                None => {
                                    let mut existing_names: Vec<String> =
                                        vec![LOCAL_GROUP.to_string()];
                                    existing_names
                                        .extend(s.subscriptions.iter().map(|sub| sub.name.clone()));
                                    for node in &s.nodes {
                                        existing_names.push(node.group.clone());
                                    }
                                    let name = subscription_group_name(&url, &existing_names);
                                    s.subscriptions.push(SubscriptionSource {
                                        name: name.clone(),
                                        url,
                                    });
                                    name
                                }
                            };
                            let added = nodes.len();
                            let was_empty = s.nodes.is_empty();
                            let mut new_nodes: Vec<Node> = Vec::with_capacity(added);
                            let mut new_latencies: Vec<LatencyState> = Vec::with_capacity(added);
                            let mut new_targets = Vec::new();
                            for (offset, mut node) in nodes.into_iter().enumerate() {
                                node.group = group_name.clone();
                                let lat = if let Some((lat, region, ms, failed)) =
                                    cache.get(&node.identity())
                                {
                                    node.region = region.clone();
                                    node.last_latency_ms = *ms;
                                    node.last_latency_failed = *failed;
                                    *lat
                                } else {
                                    latency_from_node(&node)
                                };
                                if node.region.is_none() {
                                    new_targets.push((
                                        insert_at + offset,
                                        node.name.clone(),
                                        node.server.clone(),
                                    ));
                                }
                                new_latencies.push(lat);
                                new_nodes.push(node);
                            }
                            let tail_nodes: Vec<Node> = s.nodes.drain(insert_at..).collect();
                            let tail_lat: Vec<LatencyState> =
                                s.latencies.drain(insert_at..).collect();
                            s.nodes.extend(new_nodes);
                            s.nodes.extend(tail_nodes);
                            s.latencies.extend(new_latencies);
                            s.latencies.extend(tail_lat);
                            s.active_group = group_name.clone();
                            if was_empty {
                                s.settings.selected = 0;
                            } else {
                                restore_selected(&mut s, identity);
                            }
                            s.list_generation = s.list_generation.wrapping_add(1);
                            let gen = s.list_generation;
                            let _ = save_nodes(&s.data_dir, &s.nodes);
                            let _ = save_subscriptions(&s.data_dir, &s.subscriptions);
                            let _ = save_settings(&s.data_dir, &s.settings);
                            spawn_region_lookups(new_targets, gen, s.data_dir.clone(), &ip_tx);
                            if let Some(ui) = ui_weak.upgrade() {
                                if clear_input {
                                    ui.set_subscription_url("".into());
                                }
                                ui.set_selected_node(s.settings.selected as i32);
                                refresh_node_list(&ui, &s);
                                let msg = format!(
                                    "已同步订阅「{group_name}」：{added} 个节点{}",
                                    if skipped == 0 {
                                        String::new()
                                    } else {
                                        format!("，跳过 {skipped} 行无法解析")
                                    }
                                );
                                append_log(Some(&ui), &mut s, &msg);
                                ui.set_status(msg.into());
                            }
                        }
                        FetchResult::Err { error } => {
                            if let Some(ui) = ui_weak.upgrade() {
                                append_log(Some(&ui), &mut s, &error);
                                ui.set_status(error.into());
                            }
                        }
                    }
                }

                // Drain completed latency measurements
                let mut updated = false;
                {
                    let mut s = state.borrow_mut();
                    let ui_opt = ui_weak.upgrade();
                    while let Ok((gen, idx, latency)) = latency_rx.try_recv() {
                        if gen == s.list_generation {
                            if let Some(slot) = s.latencies.get_mut(idx) {
                                *slot = latency;
                                updated = true;
                            }
                            let mut log_msg = None;
                            if let Some(node) = s.nodes.get_mut(idx) {
                                match latency {
                                    LatencyState::Ok(ms) => {
                                        node.last_latency_ms = Some(ms);
                                        node.last_latency_failed = false;
                                        log_msg = Some(format!("测速 {}：{ms} ms", node.name));
                                    }
                                    LatencyState::Timeout => {
                                        node.last_latency_ms = None;
                                        node.last_latency_failed = true;
                                        log_msg = Some(format!("测速 {}：超时", node.name));
                                    }
                                    _ => {}
                                }
                            }
                            if let Some(msg) = log_msg {
                                append_log(ui_opt.as_ref(), &mut s, msg);
                            }
                        }
                    }
                    if updated {
                        let _ = save_nodes(&s.data_dir, &s.nodes);
                        let remaining_testing = s
                            .latencies
                            .iter()
                            .filter(|l| **l == LatencyState::Testing)
                            .count();
                        if let Some(ui) = ui_opt.as_ref() {
                            refresh_node_list(ui, &s);
                            if remaining_testing == 0 {
                                ui.set_status("延迟测试完成".into());
                            }
                        }
                    }
                }

                // Detect unexpected core exit so UI never stays stuck on "running"
                if let Some(ui) = ui_weak.upgrade() {
                    if ui.get_running() {
                        let mut s = state.borrow_mut();
                        if !s.core.is_running() {
                            let service = s.settings.network_service.clone();
                            let port = s.settings.mixed_port;
                            let _ = set_system_proxy(false, port, &service);
                            s.settings.was_running = false;
                            let _ = save_settings(&s.data_dir, &s.settings);
                            ui.set_running(false);
                            let msg = "内核已退出，请打开运行日志查看原因";
                            append_log(Some(&ui), &mut s, msg);
                            ui.set_status(msg.into());
                        }
                    }
                }

                // Poll system tray actions
                if let Some(tray) = tray.as_ref() {
                    match tray.poll() {
                        Some(tray::TrayAction::Show) => {
                            if let Some(ui) = ui_weak.upgrade() {
                                let _ = ui.show();
                            }
                        }
                        Some(tray::TrayAction::Quit) => {
                            let mut s = state.borrow_mut();
                            s.core.stop();
                            let service = s.settings.network_service.clone();
                            let port = s.settings.mixed_port;
                            let _ = set_system_proxy(false, port, &service);
                            let _ = slint::quit_event_loop();
                        }
                        None => {}
                    }
                }
            },
        );
    }

    // Auto-resume proxy on launch if enabled and it was running before exit.
    if should_auto_start && has_nodes {
        let ui_weak = ui.as_weak();
        let state = state.clone();
        slint::Timer::single_shot(Duration::from_millis(250), move || {
            if let Some(ui) = ui_weak.upgrade() {
                append_log(
                    Some(&ui),
                    &mut state.borrow_mut(),
                    "检测到上次退出前代理正在运行，正在自动拉起...",
                );
                ui.invoke_toggle_running(true);
            }
        });
    }

    // Use run_event_loop_until_quit() instead of ui.run() so hiding the window
    // to the system tray keeps the app and tray icon alive until Quit is chosen.
    ui.show()?;
    let res = slint::run_event_loop_until_quit();

    // Always clean up sing-box and disable system proxy on exit.
    {
        let mut s = state.borrow_mut();
        s.core.stop();
        let service = s.settings.network_service.clone();
        let port = s.settings.mixed_port;
        let _ = set_system_proxy(false, port, &service);
    }
    res
}
