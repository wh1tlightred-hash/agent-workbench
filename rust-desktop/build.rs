mod build_assets;
use std::path::Path;
fn main() {
    println!("cargo:rerun-if-changed=build_assets.rs");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    println!("cargo:rerun-if-changed=capabilities/main.json");
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-changed=icons");
    let source = Path::new("../rust-workbench/web");
    for name in build_assets::ASSETS {
        println!("cargo:rerun-if-changed={}", source.join(name).display());
    }
    build_assets::prepare(source, Path::new(".")).expect("invalid or unavailable bundled assets");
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
                "execution_command",
                "mutation_receipt",
                "workbench_run_status",
                "workbench_run_start",
                "workbench_run_cancel",
                "workbench_run_decide",
            ]))
            .windows_attributes(
                tauri_build::WindowsAttributes::new().window_icon_path("icons/icon.ico"),
            ),
    )
    .expect("Tauri Windows build setup failed");
}
