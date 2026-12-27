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

## Next reviewed candidate, stage 1
Based on published Alpha.6 `9a34130cfb69f66b06d3cba8248475dfca07c70b`.
Linux Rust/Cargo 1.101.0, locked offline. `cargo test --locked --offline
--manifest-path crates/ledger/Cargo.toml` from `rust-agent-runtime`: 1 unit +
19 integration PASS (20 total). Strict `cargo clippy --locked --offline
--manifest-path crates/ledger/Cargo.toml --all-targets -- -D warnings` and
`cargo fmt --manifest-path crates/ledger/Cargo.toml --check`: PASS.
Added no-mutation capacity preflight, completed-task retry denial after reopen
with exact replay retained, five malformed causal receipt histories, legacy
`running_observed` migration and compatible recovery, and actual receipt-tail
reopen after rollover. The abrupt test process never launches an Agent even
when `running_state_committed` is true; recovery keeps Unknown and its slot.
Old field names are accepted only when reading old rows. This is not process
spawn evidence or Windows process validation.

## Fixed two-task graph candidate, stage 2
Linux Rust/Cargo 1.101.0, locked offline; 1 unit + 19 prior durability +
5 fixed-DAG integration tests = 25 PASS. Strict Clippy `--all-targets --
-D warnings` and fmt check PASS. The new tests simulate accepted event lines
only: no actual Agent process. Evidence includes pre-completion rejection,
three independently constructed but wrong producer proofs (dispatch, event,
work/launch), exact durable predecessor and declaration matching, replay
without a second permit, wrong descriptor/plan before any mutation,
metadata-only recovery without rehydrated handoff authority, blocked missing
producer declaration (Unknown/slot retained), and six corrupted retained
predecessor cases (event, phase, order, declaration hash/size/missing).

## Stage 3 targeted graph epoch/receipt review repairs
Exact published parent `482036270f67c91e45f6f3eb0552484b9fa6fa13`, Linux
Rust/Cargo 1.101.0 locked offline. On unchanged production code the new
`fixed_dag` tests produced 4 PASS / 4 FAIL: old live catalog + sealed
not-yet-reserved reviewer spec could reserve after owner recovery; a forged
historical reviewer owner epoch passed; the cross-client A1/B1/A2 order
passed; and the full receipt tail accepted an omitted later reviewer Reserve
even with the producer's Activate retained. All four failures were the exact
expected assertions (received no error, not Dependency/CorruptStore).

After the narrow repairs the complete ledger suite passed 31/31 (1 unit,
22 durability, 8 fixed DAG). Strict Clippy `--all-targets -- -D warnings`
and fmt check also passed. Historical same-owner edges and exact replay after
recovery remain valid without another permit; new approval and preflight fail
closed after owner recovery. A genuinely rotated tail (producer receipts
expired, later reviewer receipts retained) reopens successfully. No live
Agent/model/DSH process used; synthetic event tests and SQLite only.
