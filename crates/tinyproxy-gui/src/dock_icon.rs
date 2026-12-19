//! Set the macOS Dock icon at runtime when running as a bare binary
//! (without a `.app` bundle / `Info.plist`).

#[cfg(target_os = "macos")]
pub fn set_dock_icon() {
    use base64::Engine;
    use objc2::ClassType;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::{MainThreadMarker, NSData};

    let b64: String = include_str!("../../../assets/icon-dock-256.png.b64")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let png_bytes = match base64::engine::general_purpose::STANDARD.decode(b64) {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("dock_icon: base64 decode failed: {e}");
            return;
        }
    };

    let Some(mtm) = MainThreadMarker::new() else {
        eprintln!("dock_icon: not on main thread");
        return;
    };

    let data = NSData::with_bytes(&png_bytes);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        eprintln!("dock_icon: NSImage::initWithData returned None");
        return;
    };

    let app = NSApplication::sharedApplication(mtm);
    unsafe {
        app.setApplicationIconImage(Some(&image));
        app.dockTile().display();
    }
    eprintln!("dock_icon: applied ({} bytes)", png_bytes.len());
}

#[cfg(not(target_os = "macos"))]
pub fn set_dock_icon() {}
