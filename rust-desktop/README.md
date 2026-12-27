# Agent Workbench Rust native Windows preview

**Status: independent experimental native host.** The existing Rust browser demo remains available separately; this crate does not run it or start a loopback HTTP server. It launches one Tauri v2 window rendered by the system WebView2 runtime, reusing the offline workbench and its Rust service through local native IPC. It does not call models, install tools, use credentials, scan local files, grant provider access, run external programs, or open the legacy C# database.

## Build and test

On Windows 11 x64, use a native current Rust MSVC toolchain (MSRV 1.92; the dependency graph is locked), VS 2022 Build Tools with C++ Desktop workload and Windows SDK, and the WebView2 Evergreen runtime. The preview builds directly with Cargo; no Node, Vite, Tauri CLI, or dev server is needed.

```powershell
cargo test --locked --manifest-path rust-desktop/Cargo.toml
cargo build --locked --release --manifest-path rust-desktop/Cargo.toml
.\rust-desktop\target\release\agent-workbench-desktop.exe
```

For native QA without touching the normal native preview database/profile, launch with a fresh unique opaque ID (1–64 lowercase ASCII letters, digits, or hyphens; first character must be a letter or digit):

```powershell
.\rust-desktop\target\release\agent-workbench-desktop.exe --qa run-20261227-unique
```

This uses a fixed `agent-workbench-native-qa.v2-<id>` directory below the OS temporary directory, with its own DB, lock and WebView2 profile. Reuse that exact ID only to test restart persistence. Uppercase aliases are rejected, not normalized. The versioned prefix separates these fixtures from older, possibly mixed-case QA directories on Windows; it does not migrate or delete those fixtures. No arbitrary filesystem path is accepted, and no QA or normal data is automatically deleted.

A native build **must actually complete and launch on Windows** before claiming the UI works. Linux/macOS compile the headless test path and are not supported GUI targets:

```sh
cargo test --locked --manifest-path rust-desktop/Cargo.toml
```

The current Linux checks exercise the single writer lock, persistent goal/demo/approval flow, restart, input bounds, queue overflow, persistent mutation receipts and retries, stale/invalid IDs, shutdown drain/timeout/retry and worker failure, QA identifier validation, deterministic asset generation and (Unix) rejection of symlinked database/generated paths. They do not execute Tauri or Windows/WebView2. The pure exact-page and known-section-anchor allowlist test also runs on Linux; WebView2 navigation and IPC behavior still need native Windows verification. Inspect build/CI results and manually test before distributing the EXE.

`build.rs` byte-copies exactly three assets from `rust-workbench/web/` into ignored `ui/`, and creates a deterministic local icon in ignored `icons/`. Both output directories are checked before any generated file is written. Unexpected entries, symlinks, Windows reparse points and non-regular generated files fail the build. Changed bytes are staged in new files and renamed into place, never written through existing files. This assumes the checkout is not being changed by another process during the build. There is no external frontend CDN. `Cargo.lock` pins the entire graph; top-level Tauri 2.13.1 and tauri-build 2.8.1 are explicit pins.

## Data and lifecycle

- The app's unique bundle identifier is `com.lightred.agent-workbench-rust-preview`. Its Windows app-local-data directory (resolved by Tauri) contains `native-preview-v1/workspace-rust-native-preview-v1.db` and a separate `webview-profile/`. This is not an in-place upgrade, does not import old data, and never accepts a database or file path over IPC. Use synthetic inputs only. Current-user data is not encrypted.
- One dedicated thread owns the Store and Workspace. It holds an OS file lock (released at process exit), rejects another instance using the same preview directory, and processes a bounded queue of eight requests serially. UI commands wait via asynchronous oneshot replies; state updates use the existing optimistic/revision-checked transaction service. The lock blocks simultaneous writers, not a hostile operating-system administrator or same-user process deliberately ignoring it.
- A second process now also checks a shared HTTP/native ownership guard for the actual canonical database before opening or recovering it. Its empty `.awb-host.lock` companion remains on disk; the operating-system lock is released automatically when the owner closes or dies. Do not delete it or run an older uncoordinated host against the same database. Database, lock and SQLite sidecar paths must be regular, single-link files or absent; symlinks/reparse points and hardlink aliases fail closed. Remote filesystems and hostile same-user concurrent path replacement are outside the boundary. A legacy empty database produces an explicit safe diagnostic, not an automatic overwrite; Windows publication, ownership and WebView2 behavior still need exact-candidate runtime QA.
- Closing the window stops admitting work and gives already accepted offline requests up to five seconds to drain. Only a successfully joined worker counts as a clean exit. A timeout or worker failure displays a warning to verify the last operation on reopening and returns a nonzero process exit code. It does not hide or launch a background service. Unexpected termination may interrupt an operation but the SQLite commit is atomic. The app does not add startup registrations.
- Expected startup failures, including a second instance holding the data lock, surface a bounded native error message and return nonzero, rather than panicking in the Tauri setup hook or dumping sensitive paths. Missing WebView2 runtime is a user-visible prerequisite. This build is an unsigned preview and is not a signed installer, updater, or release candidate.

## IPC boundary

The exact bundled main WebView receives only these custom commands:

| Command | Arguments |
|---|---|
| `state` | none |
| `create_goal`, `run_demo`, `decide_approval`, `configure_team`, `edit_milestone`, `execution_command` | `{payload: JSON.stringify(existingRequestBody), workspaceInstance: currentState.workspace_instance, clientId: stableClientId, requestSeq: increasingSequence}` |
| `mutation_receipt` | `{workspaceInstance: currentState.workspace_instance, clientId: stableClientId, requestSeq: sequenceToQuery}` |

The stepwise offline execution command accepts only goal and command IDs plus the exact action-specific job/attempt fields. Completion output is produced by the offline backend, not provided by the WebView. On reopening the data, interrupted running leases are recovered durably before IPC starts; no automatic redispatch occurs. Each state response includes a fresh per-host-start random `workspace_instance` marker, kept only in memory; every mutation and receipt query must echo it as `workspaceInstance`. Missing or stale values return a 409 before enqueue/mutation, preventing an old UI from accidentally acting on a different or restarted workspace. This marker is not authentication, and the local-only capability remains the security boundary. State reads expose only the current public Workspace state. Successful mutations include a durable receipt atomically committed with the state; replaying the same operation and request ID does not apply it twice. Client IDs are 32 lowercase hexadecimal characters; sequence IDs must be nonzero and increasing for an individual client. The exact receipt query reports applied, expired, or unknown for the specified pair without exposing the full ledger. Errors contain a bounded status/message. Mutations pass through the transport-neutral service's exact schema, body limits (32 KiB; team configuration up to 1.5 MiB), version conflict handling, and provenance validation. No generic execute, shell, SQL, filesystem, clipboard, or HTTP plugin is enabled.

The receipt ledger retains the latest 256 detailed receipts and up to 4,096 durable client high-water marks; it does not forget old client IDs to make stale requests valid again. A matching applied receipt contains the original route, SHA-256 of the canonical payload, and created goal ID where applicable. The native WebView profile stores only its client/sequence, pending route, prior workspace marker and payload digest, not the raw request body. When recovering a lost reply, it queries the exact receipt using the current instance marker, checks route and digest, then reloads current state. An expired or uncertain request is not automatically resent; a same-ID retry requires the same in-memory payload and instance and explicit confirmation. If necessary, the user can verify the workspace and explicitly abandon the unresolved request. Losing the WebView profile or bypassing this flow is outside the UI's recovery guarantee.

The capability applies to the exact local `main` WebView label, and each command also checks the WebView's actual top-level URL and label. Only the two exact bundled page URLs and their six static section anchors (`#main`, `#workflow`, `#team`, `#milestones`, `#approvals`, `#events`) are allowed; query strings, other paths/origins and unknown fragments fail closed. Windows's `https://tauri.localhost/` is WebView2's in-process custom protocol, not an HTTP listening socket. Remote navigation and new windows are denied; the main window uses strict CSP, no remote capabilities, disabled devtools, and a deny-all WebView permission handler. The framework's global JS bridge is available to the bundled UI, but unlisted IPC commands remain unauthorized by the capability. Do not treat this as an OS-level sandbox or protection against a compromised same-user process.

Before a production native release, verify on Windows that:
1. The bundle launches, IPC works, synthetic task/approval/team/schedule flows persist, and window closing exits normally.
2. No listening socket exists; an external browser cannot access the desktop state. Verify current WebView2 URL, CSP, remote-page/popup rejection and all denied WebView permission prompts.
3. Malformed arguments and stale edits reject; a second instance gets the expected lock error dialog and nonzero exit; repeated exact request IDs and lost-reply reconciliation remain idempotent after reopen. A previous C# installation and browser preview remain untouched.
4. WebView2 profile and native UI behavior work at common DPI/scaling and Chinese IME; artifact contains no database/credentials. Code signing, process-tree measurements, tray/island behavior, file preview/import/export and real provider execution require separate implementation and acceptance.

Reference: [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/), [local IPC](https://v2.tauri.app/concept/inter-process-communication/), [capabilities](https://v2.tauri.app/security/capabilities/), [CSP](https://v2.tauri.app/security/csp/), [Windows WebView builder API](https://docs.rs/tauri/2.13.1/x86_64-pc-windows-msvc/tauri/webview/struct.WebviewWindowBuilder.html).
