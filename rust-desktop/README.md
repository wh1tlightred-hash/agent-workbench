# Agent Workbench Rust native Windows preview

**Status: independent experimental native host.** The existing Rust browser demo remains available separately; this crate does not run it or start a loopback HTTP server. It launches one Tauri v2 window rendered by the system WebView2 runtime, reusing the offline workbench and its Rust service through local native IPC. It does not call models, install tools, use credentials, scan local files, grant provider access, run external programs, or open the legacy C# database.

## Build and test

On Windows 11 x64, use a native current Rust MSVC toolchain (MSRV 1.92; the dependency graph is locked), VS 2022 Build Tools with C++ Desktop workload and Windows SDK, and the WebView2 Evergreen runtime. The preview builds directly with Cargo; no Node, Vite, Tauri CLI, or dev server is needed.

```powershell
cargo test --locked --manifest-path rust-desktop/Cargo.toml
cargo build --locked --release --manifest-path rust-desktop/Cargo.toml
.\rust-desktop\target\release\agent-workbench-desktop.exe
```

For native QA without touching the normal native preview database/profile, launch with a fresh unique opaque ID (letters/digits/hyphens only, max 64):

```powershell
.\rust-desktop\target\release\agent-workbench-desktop.exe --qa Run-20261227-unique
```

This uses a fixed `agent-workbench-native-qa-<id>` directory below the OS temporary directory, with its own DB, lock and WebView2 profile. Reuse that exact ID only to test restart persistence. No arbitrary filesystem path is accepted, and no QA or normal data is automatically deleted.

A native build **must actually complete and launch on Windows** before claiming the UI works. Linux/macOS compile the headless test path and are not supported GUI targets:

```sh
cargo test --locked --manifest-path rust-desktop/Cargo.toml
```

The current Linux checks exercise the single writer lock, persistent goal/demo/approval flow, restart, input bounds, queue overflow, shutdown drain, QA identifier validation and (Unix) rejection of symlinked database paths. They do not execute Tauri or Windows/WebView2. The pure exact-page and known-section-anchor allowlist test also runs on Linux; WebView2 navigation and IPC behavior still need native Windows verification. Inspect build/CI results and manually test before distributing the EXE.

`build.rs` byte-copies exactly three assets from `rust-workbench/web/` into ignored `ui/`, and creates a deterministic local icon in ignored `icons/`. Unexpected files in the generated UI folder fail the build. There is no external frontend CDN. `Cargo.lock` pins the entire graph; top-level Tauri 2.13.1 and tauri-build 2.8.1 are explicit pins.

## Data and lifecycle

- The app's unique bundle identifier is `com.lightred.agent-workbench-rust-preview`. Its Windows app-local-data directory (resolved by Tauri) contains `native-preview-v1/workspace-rust-native-preview-v1.db` and a separate `webview-profile/`. This is not an in-place upgrade, does not import old data, and never accepts a database or file path over IPC. Use synthetic inputs only. Current-user data is not encrypted.
- One dedicated thread owns the Store and Workspace. It holds an OS file lock (released at process exit), rejects another instance using the same preview directory, and processes a bounded queue of eight requests serially. UI commands wait via asynchronous oneshot replies; state updates use the existing optimistic/revision-checked transaction service. The lock blocks simultaneous writers, not a hostile operating-system administrator or same-user process deliberately ignoring it.
- Closing the window closes the app, stops admitting work, and drains already accepted offline requests for up to five seconds; it does not hide or launch a background service. Unexpected termination may interrupt an operation but the SQLite commit is atomic. The app does not add startup registrations.
- Startup failures surface a generic native message rather than dumping sensitive paths. Missing WebView2 runtime is a user-visible prerequisite. This build is an unsigned preview and is not a signed installer, updater, or release candidate.

## IPC boundary

The exact bundled main WebView receives only these custom commands:

| Command | Arguments |
|---|---|
| `state` | none |
| `create_goal`, `run_demo`, `decide_approval`, `configure_team`, `edit_milestone` | `{payload: JSON.stringify(existingRequestBody)}` |

Each successful call returns the current persisted Workspace state; errors contain a bounded status/message. Mutations pass through the transport-neutral service's exact schema, body limits (32 KiB; team configuration up to 1.5 MiB), version conflict handling, and provenance validation. No generic execute, shell, SQL, filesystem, clipboard, or HTTP plugin is enabled.

The capability applies to the exact local `main` WebView label, and each command also checks the WebView's actual top-level URL and label. Only the two exact bundled page URLs and their six static section anchors (`#main`, `#workflow`, `#team`, `#milestones`, `#approvals`, `#events`) are allowed; query strings, other paths/origins and unknown fragments fail closed. Windows's `https://tauri.localhost/` is WebView2's in-process custom protocol, not an HTTP listening socket. Remote navigation and new windows are denied; the main window uses strict CSP, no remote capabilities, disabled devtools, and a deny-all WebView permission handler. The framework's global JS bridge is available to the bundled UI, but unlisted IPC commands remain unauthorized by the capability. Do not treat this as an OS-level sandbox or protection against a compromised same-user process.

Before a production native release, verify on Windows that:
1. The bundle launches, IPC works, synthetic task/approval/team/schedule flows persist, and window closing exits normally.
2. No listening socket exists; an external browser cannot access the desktop state. Verify current WebView2 URL, CSP, remote-page/popup rejection and all denied WebView permission prompts.
3. Malformed arguments and stale edits reject; another instance cannot write; a previous C# installation and browser preview remain untouched.
4. WebView2 profile and native UI behavior work at common DPI/scaling and Chinese IME; artifact contains no database/credentials. Code signing, process-tree measurements, tray/island behavior, file preview/import/export and real provider execution require separate implementation and acceptance.

Reference: [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/), [local IPC](https://v2.tauri.app/concept/inter-process-communication/), [capabilities](https://v2.tauri.app/security/capabilities/), [CSP](https://v2.tauri.app/security/csp/), [Windows WebView builder API](https://docs.rs/tauri/2.13.1/x86_64-pc-windows-msvc/tauri/webview/struct.WebviewWindowBuilder.html).
