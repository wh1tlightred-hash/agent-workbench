//! Isolated one-shot synthetic supervisor. No production agent or generic spawn.
#[cfg(all(windows, feature = "windows-fixture"))]
mod digest;
#[cfg(all(windows, feature = "windows-fixture"))]
mod windows;
#[cfg(all(windows, feature = "windows-fixture"))]
fn main() {
    std::process::exit(windows::run_cli());
}
#[cfg(not(all(windows, feature = "windows-fixture")))]
fn main() {
    eprintln!("unsupported: explicit Windows fixture experiment required");
    std::process::exit(2);
}
