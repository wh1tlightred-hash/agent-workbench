# Synthetic collaboration runtime (alpha.6 first slice)

This is an experimental, separate Rust control plane for coordinating external
agents. It is **not a new direct-LLM agent**. Only the bundled, deterministic
synthetic executable is available. No DSH/Codex/real model invocation, shell
commands, user-supplied executable or arguments, credentials, source documents,
network action, external tool execution, or publishing are implemented.

## Verified boundary

The Linux host owns the synthetic workspace and SQLite connection underneath a
per-database OS host lock. Reopen also requires current-effective-user ownership,
0700 private workspace/work/artifact directories and 0600 marker, database and
existing SQLite/host-lock companions; widened or foreign-owned paths are
rejected before database recovery. A trusted in-memory catalog creates a reviewed,
immutable fixed-scope work order; the caller explicitly returns its exact
approval hash and two fresh consecutive request keys. Reservation, launch
intent and running state are durable before the fixed sibling process receives
the bounded envelope. Durable terminal CAS and verified scoped event stream
precede local text-result publication. Replay never creates a new worker.
A timeout or unverified protocol can retain an unknown slot across restarts.
There is deliberately no operator override to declare old work absent.

One synchronous host serializes catalog and dispatch; there is not yet DAG
scheduling or a configurable team, concurrent GUI cancellation, persistent
catalog approvals, approved cross-member artifact handoff or full multi-agent
workflow. The synthetic local JSON result is not a contract-approved handoff
and cannot authorize downstream work. It is separate from the ledger; a crash
between terminal CAS and file publication can leave a missing artifact (or a
private pending file), not another dispatch. A completed process does not imply
that an artifact is published. Power-loss durability and hostile same-user/FS
replacement are not proven. The host does not claim Windows process execution:
the host rejects non-Linux initialization and session startup before touching
workspace storage; the owned-process backend also fails closed, and artifact
publication is Linux-only. Actual Windows Job Object/pipe lifetime, WebView2,
real CLI adapters, and user authorization require separate acceptance gates.

## Local synthetic-only use (Linux)

Run from this directory:

```sh
cargo build --locked --bins
# Install the two exact built executables together into a NEW trusted directory.
# Cargo hardlinks debug outputs; the host intentionally requires regular,
# single-link bundled executables, so copy rather than run them in target/.
install_dir=$(mktemp -d)
cp target/debug/awb-agent-runtime target/debug/awb-mock-agent "$install_dir/"
"$install_dir/awb-agent-runtime" init-synthetic "$install_dir/data"
"$install_dir/awb-agent-runtime" synthetic-session "$install_dir/data"
```

The session emits one JSON response for each newline-delimited JSON command.
It starts with a ready event and the checked durable view, recovering old
unfinished state explicitly. Input is limited to 32 KiB per newline-terminated
command; unknown fields/commands are rejected. The caller is a *trusted local*
operator using the same OS account, not an authentication protocol or remote API.

1. Send `{"op":"review","job_id":1,"attempt":1,"scenario":"success"}`.
   The reply describes a fixed reviewed synthetic task and returns its exact
   `approval_sha256`, work hash, dispatch ID and pinned fixture hash. It never
   launches a process.
2. Explicitly approve by sending
   `{"op":"execute","approval_sha256":"<exact returned hash>","client_id":"11111111111111111111111111111111","reserve_seq":1,"activate_seq":2}`.
   Use a distinct random 32-character lowercase hex client identity for each
   actual application/client. Request sequences are nonzero and consecutive
   for one dispatch; new requests must use fresh keys. Do not automatically
   resend failed commands. Check the durable receipts/status before proceeding.
3. Inspect `{"op":"status"}`, or
   `{"op":"receipt","client_id":"11111111111111111111111111111111","request_seq":2}`.
   A checked status field `running_state_committed` means the pre-spawn durable
intent, not evidence of a spawned OS process. The execution reply separately
reports `process_spawned`, natural `root_exit_observed`, `cleanup_root_reaped`
and `cleanup_group_signal` (signal request accepted or group absent); these do
not establish termination of every descendant or external effects. The actual
completed synthetic process returns an artifact receipt including
   relative name and content/file hashes after file and directory sync; inspect only that local result. A
   repeat of the exact in-session approval and keys reports receipts without
   spawning only if both exact correlated receipts are applied; a rejected or partial dispatch instead reports reconciliation required with the observed receipts, and does not launch. A fresh review is required after restart. A terminal failed run
   may be explicitly reviewed at a greater attempt number. A completed job cannot be re-executed under another
attempt number; a different intentional task needs a new job ID. A known
capacity/admission refusal is checked before consuming the one-shot approval;
no request receipt or state mutation is implied. Unknown attempts
   retain capacity and cannot be silently retried.
4. End ownership with `{"op":"exit"}`.

Scenarios are fixed: `success`, `failed`, `timeout`, `malformed`. There is
no arbitrary text input. A new workspace directory is exclusive; partial
creation is never silently adopted/deleted. The marker pins exact bundled
fixture bytes and descriptor; a different binary/descriptor is refused on
open. This pin trusts the initial installed sibling (TOFU), not a signed distribution or protection against a malicious same-user filesystem writer. Keep original exact binaries with the disposable workspace. Files and
IDs are synthetic-only, not existing Agent Workbench core DBs.

## Validation

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
# Each independent subcrate also has a locked test suite.
cargo test --locked --manifest-path crates/contract/Cargo.toml
cargo test --locked --manifest-path crates/ledger/Cargo.toml
cargo test --locked --manifest-path crates/owned-process/Cargo.toml
cargo test --locked --manifest-path crates/connector/Cargo.toml
```

The independent Linux black-box tests copy both actual built binaries to isolated
temporary roots and exercise explicit approval, real local fake-child launch,
receipt replay/restart, artifact file/hash/identity, second host rejection,
retry after terminal failure, timeout and malformed unknown handling, and
bounded line admission. These are synthetic tests only, not acceptance of
real-provider operation or a full collaboration workbench.
