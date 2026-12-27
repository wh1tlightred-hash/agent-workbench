//! Exact offline asset preparation shared by the build script and its tests.
use std::{
    fs::{self, Metadata, OpenOptions},
    io::{self, Write},
    path::Path,
};

pub const ASSETS: [&str; 3] = ["index.html", "app.js", "styles.css"];

fn is_plain(metadata: &Metadata) -> bool {
    let plain_type = !metadata.file_type().is_symlink();
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        plain_type && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        plain_type
    }
}

fn metadata_if_present(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}
fn require_plain_directory(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() && is_plain(&metadata) {
        Ok(())
    } else {
        Err(io::Error::other("expected a plain build directory"))
    }
}
fn require_plain_file(metadata: &Metadata) -> io::Result<()> {
    if metadata.is_file() && is_plain(metadata) {
        Ok(())
    } else {
        Err(io::Error::other("expected a plain build file"))
    }
}
// Inspect both output directories before opening or changing any outputs.
fn validate_output(path: &Path, names: &[&str]) -> io::Result<bool> {
    let Some(metadata) = metadata_if_present(path)? else {
        return Ok(false);
    };
    if !metadata.is_dir() || !is_plain(&metadata) {
        return Err(io::Error::other("invalid generated directory"));
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if !names.iter().any(|name| entry.file_name() == *name) {
            return Err(io::Error::other("unexpected entry in generated directory"));
        }
        require_plain_file(&fs::symlink_metadata(entry.path())?)?;
    }
    Ok(true)
}
fn write_if_changed(dir: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let path = dir.join(name);
    if let Some(metadata) = metadata_if_present(&path)? {
        require_plain_file(&metadata)?;
        if metadata.len() == bytes.len() as u64 && fs::read(&path)? == bytes {
            return Ok(());
        }
    }
    // Publish by rename so existing files, including hard links, are not truncated.
    let stage = dir.join(format!(".{name}.{}.pending", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&stage)?;
    let result = file.write_all(bytes);
    drop(file);
    let result = result.and_then(|_| fs::rename(&stage, &path));
    if result.is_err() {
        let _ = fs::remove_file(stage);
    }
    result
}
pub fn prepare(source: &Path, root: &Path) -> io::Result<()> {
    require_plain_directory(source)?;
    require_plain_directory(root)?;
    let ui = root.join("ui");
    let icons = root.join("icons");
    let ui_exists = validate_output(&ui, &ASSETS)?;
    let icons_exist = validate_output(&icons, &["icon.ico"])?;
    let mut assets = Vec::with_capacity(ASSETS.len());
    for name in ASSETS {
        let from = source.join(name);
        require_plain_file(&fs::symlink_metadata(&from)?)?;
        assets.push((name, fs::read(from)?));
    }
    if !ui_exists {
        fs::create_dir(&ui)?;
    }
    if !icons_exist {
        fs::create_dir(&icons)?;
    }
    for (name, bytes) in assets {
        write_if_changed(&ui, name, &bytes)?;
    }
    write_if_changed(&icons, "icon.ico", &icon_data())
}
// A small deterministic 32-bit DIB icon, independent of the old app.
fn icon_data() -> Vec<u8> {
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
    data
}
