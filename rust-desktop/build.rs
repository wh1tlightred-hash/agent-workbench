use std::{fs, io, path::Path};

const ASSETS: [&str; 3] = ["index.html", "app.js", "styles.css"];

fn prepare_assets() -> io::Result<()> {
    let source = Path::new("../rust-workbench/web");
    let dest = Path::new("ui");
    fs::create_dir_all(dest)?;
    for asset in ASSETS {
        let from = source.join(asset);
        println!("cargo:rerun-if-changed={}", from.display());
        let to = dest.join(asset);
        let bytes = fs::read(&from)?;
        if fs::read(&to).ok().as_deref() != Some(bytes.as_slice()) {
            fs::write(&to, bytes)?;
        }
    }
    for entry in fs::read_dir(dest)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() || !ASSETS.iter().any(|asset| entry.file_name() == *asset)
        {
            return Err(io::Error::other(
                "unexpected asset in generated ui directory",
            ));
        }
    }
    Ok(())
}

// A small deterministic 32-bit DIB icon: independent of the old desktop app.
fn prepare_icon() -> io::Result<()> {
    let dir = Path::new("icons");
    fs::create_dir_all(dir)?;
    let w = 32usize;
    let pixel_bytes = (w * w * 4) as u32;
    let mask_bytes = (w * 4) as u32;
    let image_bytes = 40 + pixel_bytes + mask_bytes;
    let mut data = Vec::new();
    data.extend([0, 0, 1, 0, 1, 0, 32, 32, 0, 0, 1, 0, 32, 0]);
    data.extend(image_bytes.to_le_bytes());
    data.extend(22u32.to_le_bytes());
    data.extend(40u32.to_le_bytes());
    data.extend(32u32.to_le_bytes());
    data.extend(64u32.to_le_bytes());
    data.extend(1u16.to_le_bytes());
    data.extend(32u16.to_le_bytes());
    data.extend(0u32.to_le_bytes());
    data.extend(pixel_bytes.to_le_bytes());
    data.extend([0u8; 16]);
    // BGRA pixels, bottom-up. Three overlapping teal columns on a slate field.
    for y in (0..w).rev() {
        for x in 0..w {
            let stroke = (5..=8).contains(&x) && (9..=22).contains(&y)
                || (13..=16).contains(&x) && (5..=24).contains(&y)
                || (21..=24).contains(&x) && (12..=26).contains(&y);
            let pixel = if stroke {
                [0xd3, 0xce, 0x4f, 0xff]
            } else {
                [0x31, 0x20, 0x15, 0xff]
            };
            data.extend(pixel);
        }
    }
    data.resize(data.len() + mask_bytes as usize, 0);
    let path = dir.join("icon.ico");
    if fs::read(&path).ok().as_deref() != Some(data.as_slice()) {
        fs::write(path, data)?;
    }
    Ok(())
}
fn main() {
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities/main.json");
    prepare_assets().expect("unable to prepare exact bundled web assets");
    prepare_icon().expect("unable to prepare bundled icon");
    // Native Windows build is supported. Linux builds exercise actor tests only;
    // they do not compile a window or the Windows-specific build dependency.
    #[cfg(windows)]
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(&[
                "state",
                "create_goal",
                "run_demo",
                "decide_approval",
                "configure_team",
                "edit_milestone",
            ]))
            .windows_attributes(
                tauri_build::WindowsAttributes::new().window_icon_path("icons/icon.ico"),
            ),
    )
    .expect("Tauri Windows build setup failed");
}
