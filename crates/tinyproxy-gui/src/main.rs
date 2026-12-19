//! TinyProxy desktop entry point (Slint UI over tinyproxy-core).

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use slint::{ModelRc, SharedString, VecModel};
use tinyproxy_core::config::{generate_config, Settings};
use tinyproxy_core::core_proc::{find_core_binary, CoreProcess};
use tinyproxy_core::node::Node;
use tinyproxy_core::subscription::parse_subscription;
use tinyproxy_core::sysproxy::set_system_proxy;

mod icon_data;
mod tray;

slint::include_modules!();

struct AppState {
    nodes: Vec<Node>,
    settings: Settings,
    core: CoreProcess,
    data_dir: PathBuf,
}

fn data_dir() -> PathBuf {
    // TODO: use platform config dirs (~/Library/Application Support on macOS,
    // %APPDATA% on Windows, ~/.config on Linux). For the skeleton, keep
    // state next to the working directory under .tinyproxy/.
    let dir = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(".tinyproxy");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn refresh_node_list(ui: &MainWindow, state: &AppState) {
    let rows: Vec<NodeRow> = state
        .nodes
        .iter()
        .map(|n| NodeRow {
            name: SharedString::from(n.name.as_str()),
            detail: SharedString::from(format!("{} {}:{}", n.protocol, n.server, n.port).as_str()),
        })
        .collect();
    ui.set_nodes(ModelRc::new(VecModel::from(rows)));
}

fn main() -> Result<(), slint::PlatformError> {
    let ui = MainWindow::new()?;
    ui.set_window_icon(slint::Image::from_rgba8(
        slint::SharedPixelBuffer::clone_from_slice(icon_data::WINDOW_ICON_RGBA_128, 128, 128),
    ));
    let state = Rc::new(RefCell::new(AppState {
        nodes: Vec::new(),
        settings: Settings::default(),
        core: CoreProcess::new(),
        data_dir: data_dir(),
    }));

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_import_subscription(move |input| {
            let ui = ui_weak.unwrap();
            let input = input.trim().to_string();
            if input.is_empty() {
                ui.set_status("请先粘贴订阅链接或内容".into());
                return;
            }
            // Skeleton: only pasted subscription content is parsed. Fetching
            // an http(s) subscription URL comes next (needs an HTTP client
            // decision); the parser itself is already complete.
            if input.starts_with("http://") || input.starts_with("https://") {
                ui.set_status("订阅链接拉取尚未实现，请先粘贴订阅内容".into());
                return;
            }
            let report = parse_subscription(&input);
            let mut state = state.borrow_mut();
            state.nodes = report.nodes;
            state.settings.selected = 0;
            ui.set_selected_node(if state.nodes.is_empty() { -1 } else { 0 });
            ui.set_status(
                format!(
                    "已导入 {} 个节点{}",
                    state.nodes.len(),
                    if report.skipped.is_empty() {
                        String::new()
                    } else {
                        format!("，跳过 {} 行无法解析", report.skipped.len())
                    }
                )
                .into(),
            );
            refresh_node_list(&ui, &state);
        });
    }

    {
        let state = state.clone();
        ui.on_select_node(move |index| {
            if index >= 0 {
                state.borrow_mut().settings.selected = index as usize;
            }
        });
    }

    {
        let state = state.clone();
        let ui_weak = ui.as_weak();
        ui.on_toggle_running(move |start| {
            let ui = ui_weak.unwrap();
            let mut state = state.borrow_mut();
            if !start {
                state.core.stop();
                let _ = set_system_proxy(false, state.settings.mixed_port, "Wi-Fi");
                ui.set_running(false);
                ui.set_status("已停止".into());
                return;
            }
            if state.nodes.is_empty() {
                ui.set_status("还没有节点，先导入订阅".into());
                return;
            }
            state.settings.tun_enabled = ui.get_tun_mode();
            let config = generate_config(&state.nodes, &state.settings);
            let config_path = state.data_dir.join("config.json");
            if let Err(e) = std::fs::write(
                &config_path,
                serde_json::to_string_pretty(&config).unwrap_or_default(),
            ) {
                ui.set_status(format!("写入配置失败：{e}").into());
                return;
            }
            let Some(binary) = find_core_binary(&state.data_dir) else {
                ui.set_status(
                    "未找到 sing-box 内核：请把 sing-box 放到程序目录或 .tinyproxy/core/ 下".into(),
                );
                return;
            };
            let data_dir = state.data_dir.clone();
            match state.core.start(&binary, &config_path, &data_dir) {
                Ok(()) => {
                    if ui.get_system_proxy() {
                        if let Err(e) = set_system_proxy(true, state.settings.mixed_port, "Wi-Fi") {
                            ui.set_status(format!("内核已启动，系统代理设置失败：{e}").into());
                            ui.set_running(true);
                            return;
                        }
                    }
                    ui.set_running(true);
                    ui.set_status(
                        format!(
                            "运行中：{}（127.0.0.1:{}）",
                            state.nodes[state.settings.selected].name, state.settings.mixed_port
                        )
                        .into(),
                    );
                }
                Err(e) => ui.set_status(format!("内核启动失败：{e}").into()),
            }
        });
    }

    // System tray: keep it alive for the whole run and poll menu clicks.
    let tray = tray::Tray::new();
    let timer = slint::Timer::default();
    if let Some(tray) = tray {
        let ui_weak = ui.as_weak();
        timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(200),
            move || match tray.poll() {
                Some(tray::TrayAction::Show) => {
                    if let Some(ui) = ui_weak.upgrade() {
                        let _ = ui.show();
                    }
                }
                Some(tray::TrayAction::Quit) => {
                    let _ = slint::quit_event_loop();
                }
                None => {}
            },
        );
    }

    ui.run()
}
