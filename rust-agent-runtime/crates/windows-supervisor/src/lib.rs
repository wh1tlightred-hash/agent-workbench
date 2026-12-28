//! Experimental dedicated-host transport. Does not authorize any work.
//! The Windows test-host feature deliberately fail-stops its own dedicated
//! process if exact cleanup remains unconfirmed. Never call it from Tauri,
//! a long-lived shared actor, real agents, or the production runtime.
#[cfg(all(windows, feature = "windows-supervisor-test-host"))]
pub mod dedicated_host;
#[cfg(all(windows, feature = "windows-supervisor-test-host"))]
mod digest;
#[cfg(all(windows, feature = "windows-supervisor-test-host"))]
mod native;
#[cfg(all(windows, feature = "windows-supervisor-test-host"))]
#[allow(dead_code)] // same source serves inner helper and outer dedicated host
mod pipes;
