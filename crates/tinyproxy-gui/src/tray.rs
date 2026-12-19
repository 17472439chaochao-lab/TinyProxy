//! System tray icon (Windows / macOS).
//!
//! Linux tray support needs GTK/AppIndicator plumbing and is deferred;
//! the icon assets are ready in `assets/tray.png`.

#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use muda::{Menu, MenuEvent, MenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    pub struct Tray {
        _icon: TrayIcon,
        show_id: muda::MenuId,
        quit_id: muda::MenuId,
    }

    pub enum TrayAction {
        Show,
        Quit,
    }

    impl Tray {
        pub fn new() -> Option<Self> {
            let menu = Menu::new();
            let show = MenuItem::new("显示窗口", true, None);
            let quit = MenuItem::new("退出", true, None);
            let show_id = show.id().clone();
            let quit_id = quit.id().clone();
            menu.append_items(&[&show, &quit]).ok()?;

            let rgba = crate::icon_data::TRAY_ICON_RGBA_64.to_vec();
            let icon = Icon::from_rgba(rgba, 64, 64).ok()?;
            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("TinyProxy")
                .with_icon(icon)
                .with_icon_as_template(false)
                .build()
                .ok()?;
            eprintln!("tray: icon applied (64x64 color)");
            Some(Self {
                _icon: tray,
                show_id,
                quit_id,
            })
        }

        /// Non-blocking poll for menu clicks; call from a UI timer.
        pub fn poll(&self) -> Option<TrayAction> {
            let event = MenuEvent::receiver().try_recv().ok()?;
            if event.id == self.show_id {
                Some(TrayAction::Show)
            } else if event.id == self.quit_id {
                Some(TrayAction::Quit)
            } else {
                None
            }
        }
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub use imp::{Tray, TrayAction};

#[cfg(not(any(windows, target_os = "macos")))]
pub struct Tray;

#[cfg(not(any(windows, target_os = "macos")))]
#[allow(dead_code)]
pub enum TrayAction {
    Show,
    Quit,
}

#[cfg(not(any(windows, target_os = "macos")))]
impl Tray {
    pub fn new() -> Option<Self> {
        None
    }

    pub fn poll(&self) -> Option<TrayAction> {
        None
    }
}
