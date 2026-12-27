#[path = "../build_assets.rs"]
mod build_assets;
use build_assets::{ASSETS, prepare};
use std::{
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
struct Fixture {
    root: PathBuf,
    source: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = loop {
            let path = std::env::temp_dir().join(format!(
                "awb-build-fixture-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            match fs::create_dir(&path) {
                Ok(()) => break path,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("fixture creation: {e}"),
            }
        };
        let source = root.join("source");
        fs::create_dir(&source).unwrap();
        for name in ASSETS {
            fs::write(source.join(name), name.as_bytes()).unwrap();
        }
        Self { root, source }
    }
    fn prepare(&self) -> io::Result<()> {
        prepare(&self.source, &self.root)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
#[test]
fn deterministic_exact_outputs_refresh_only_changed_bytes() {
    let a = Fixture::new();
    let b = Fixture::new();
    a.prepare().unwrap();
    b.prepare().unwrap();
    let icon = a.root.join("icons/icon.ico");
    let original_icon = fs::read(&icon).unwrap();
    assert_eq!(&original_icon[..6], &[0, 0, 1, 0, 1, 0]);
    assert_eq!(
        original_icon,
        fs::read(b.root.join("icons/icon.ico")).unwrap()
    );
    let original_time = fs::metadata(&icon).unwrap().modified().unwrap();
    fs::write(a.source.join("app.js"), b"revised bytes").unwrap();
    a.prepare().unwrap();
    for name in ASSETS {
        assert_eq!(
            fs::read(a.root.join("ui").join(name)).unwrap(),
            fs::read(a.source.join(name)).unwrap()
        );
    }
    assert_eq!(
        fs::metadata(icon).unwrap().modified().unwrap(),
        original_time
    );
    assert_eq!(
        fs::read_dir(a.root.join("ui")).unwrap().count(),
        ASSETS.len()
    );
    assert_eq!(fs::read_dir(a.root.join("icons")).unwrap().count(), 1);
}
#[test]
fn preflight_both_generated_directories_before_touching_either() {
    for (dir, unexpected) in [("ui", "extra"), ("icons", "extra"), ("icons", "ICON.ICO")] {
        let a = Fixture::new();
        fs::create_dir(a.root.join("ui")).unwrap();
        fs::create_dir(a.root.join("icons")).unwrap();
        let prior = a.root.join("ui/index.html");
        fs::write(&prior, b"previous build").unwrap();
        fs::write(a.root.join(dir).join(unexpected), b"fixture").unwrap();
        assert!(a.prepare().is_err());
        assert_eq!(fs::read(prior).unwrap(), b"previous build");
        assert!(!a.root.join("ui/app.js").exists());
    }
}
#[test]
fn expected_names_must_be_regular_files_not_directories() {
    for (dir, name) in [("ui", "index.html"), ("icons", "icon.ico")] {
        let a = Fixture::new();
        fs::create_dir(a.root.join(dir)).unwrap();
        fs::create_dir(a.root.join(dir).join(name)).unwrap();
        assert!(a.prepare().is_err());
        assert!(!a.root.join("ui/app.js").exists());
    }
}
#[cfg(unix)]
#[test]
fn rejects_dangling_links_in_generated_paths_before_creation() {
    use std::os::unix::fs::symlink;
    for parts in [
        &["ui"][..],
        &["icons"],
        &["ui", "index.html"],
        &["icons", "icon.ico"],
    ] {
        let a = Fixture::new();
        let mut link = a.root.clone();
        for (index, name) in parts.iter().enumerate() {
            link.push(name);
            if index + 1 < parts.len() {
                fs::create_dir(&link).unwrap();
            }
        }
        let absent = a.root.join("absent-fixture");
        symlink(&absent, &link).unwrap();
        assert!(a.prepare().is_err());
        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert!(fs::symlink_metadata(&absent).is_err());
        assert!(!a.root.join("ui/app.js").exists());
    }
}
