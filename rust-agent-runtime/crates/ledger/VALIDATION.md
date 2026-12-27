# Alpha6 integrated synthetic ledger checks
Validation in isolated alpha6 worktree based on released alpha5 d94bf0ec.
Rust/Cargo 1.101.0 Linux x86_64; locked offline cache.

- cargo test --locked --offline --manifest-path rust-agent-runtime/crates/ledger/Cargo.toml
  PASS: 1 CAS unit test and 15 integration cases (16 total).
- cargo clippy --locked --offline --manifest-path rust-agent-runtime/crates/ledger/Cargo.toml --all-targets -- -D warnings
  PASS.
- cargo fmt --manifest-path rust-agent-runtime/crates/ledger/Cargo.toml --check
  PASS.

Evidence includes real SQLite WAL + FULL CAS loser, abrupt self-test child exit
at 5 durable boundaries, exact request replay without a second permit, unknown
capacity hold and explicit abandonment, stale old worker attempts, route and
catalog revoke both before activation and immediately before begin, immutable
SyntheticProcess envelope via the sealed contract, stopped late-success fencing,
source scope/capacity, corrupted duplicate highwater and corrupted activation
receipt on still-Reserved row, receipt rollover, no raw work/output in DB.
All fixture inputs are synthetic. No DSH or real Agent is invoked by this crate.
The surrounding runtime must hold its process-owner latch before recovery and
provide verified child supervision and source-revocation cancellation. Actual
process tree/Windows acceptance and independent 6.3 full-worktree review remain
separate; this file only records the standalone crate checks.
