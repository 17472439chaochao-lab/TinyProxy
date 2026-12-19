fn main() {
    slint_build::compile("ui/main.slint").expect("Slint UI compilation failed");
    println!("cargo:rerun-if-changed=../../assets/icon-256.png.b64");

    // Embed the app icon into the Windows executable. The icon is stored in
    // the repo as base64 text; decode it here and wrap the PNG in an ICO
    // container (Vista+ supports PNG-compressed ICO entries).
    #[cfg(windows)]
    {
        if let Err(e) = embed_windows_icon() {
            eprintln!("warning: failed to embed Windows icon: {e}");
        }
    }
}

#[cfg(windows)]
fn embed_windows_icon() -> Result<(), Box<dyn std::error::Error>> {
    let b64 = std::fs::read_to_string("../../assets/icon-256.png.b64")?;
    let png = base64_decode(&b64);
    let mut ico = Vec::new();
    ico.extend_from_slice(&[0, 0, 1, 0, 1, 0]); // reserved, type=icon, count=1
    ico.extend_from_slice(&[0, 0, 0, 0]); // 256x256, no palette, reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // color planes
    ico.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
    ico.extend_from_slice(&22u32.to_le_bytes()); // offset of PNG data
    ico.extend_from_slice(&png);

    let out_dir = std::env::var("OUT_DIR")?;
    let ico_path = std::path::Path::new(&out_dir).join("icon.ico");
    std::fs::write(&ico_path, ico)?;

    let mut res = winresource::WindowsResource::new();
    res.set_icon(ico_path.to_str().ok_or("non-UTF8 OUT_DIR")?);
    res.compile()?;
    Ok(())
}

#[cfg(windows)]
fn base64_decode(input: &str) -> Vec<u8> {
    fn val(c: u8) -> Option<u8> {
        match c {
            b'A'..=b'Z' => Some(c - b'A'),
            b'a'..=b'z' => Some(c - b'a' + 26),
            b'0'..=b'9' => Some(c - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let vals: Vec<u8> = input.bytes().filter_map(val).collect();
    let mut out = Vec::with_capacity(vals.len() * 3 / 4);
    for chunk in vals.chunks(4) {
        let n = chunk.len();
        if n < 2 {
            break;
        }
        let acc = chunk.iter().fold(0u32, |acc, &v| (acc << 6) | v as u32) << (6 * (4 - n));
        out.push((acc >> 16) as u8);
        if n > 2 {
            out.push((acc >> 8) as u8);
        }
        if n > 3 {
            out.push(acc as u8);
        }
    }
    out
}
