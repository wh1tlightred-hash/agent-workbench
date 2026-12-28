//! Dedicated single-use, build-enrolled Windows synthetic supervisor.
//! Not a generic command launcher, service, real agent, or runtime backend.
#[cfg(all(windows, feature = "windows-supervisor"))]
mod digest;
#[cfg(all(windows, feature = "windows-supervisor"))]
mod native;
#[cfg(all(windows, feature = "windows-supervisor"))]
mod pipes;
#[cfg(all(windows, feature = "windows-supervisor"))]
mod scratch;
#[cfg(all(windows, feature = "windows-supervisor"))]
mod supervisor;
#[cfg(all(windows, feature = "windows-supervisor"))]
fn main() {
    std::process::exit(supervisor::run());
}
#[cfg(not(all(windows, feature = "windows-supervisor")))]
fn main() {
    eprintln!("unsupported: opt-in Windows synthetic supervisor required");
    std::process::exit(2);
}
