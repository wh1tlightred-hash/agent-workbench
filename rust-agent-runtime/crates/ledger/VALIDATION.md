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

## Stage 4 bounded configurable fanout
Exact detached parent `d101e108d97a1a2a2d668351b262be43f4094ba9`.
Linux Rust/Cargo 1.101.0; locked offline full ledger tests PASS 38/38
(1 unit, 22 durability, 9 fixed, 6 fanout), strict Clippy `--all-targets
-- -D warnings` and fmt check PASS. Only synthetic in-memory events, SQLite
and isolated self-test crash fixtures; no real DSH/model/Agent process.

Actual old fixed snapshot fixture `tests/legacy_fixed_stage3_snapshot.json`
was captured with byte-unchanged Stage3 ledger production `src/lib.rs` and
`src/store.rs` before the union implementation. SHA256
`f92d36ec0be5c77e7808ba339c84563ad9028586c306ee2fb5648a589f751844`,
5303 bytes, exact two terminal synthetic rows and 4 receipts, no raw body.
New fixed wrapper/union reads it through real Store recover; serialized graph
bytes/digest and persisted receipts are identical, old exact replay yields
only the receipt. Both old and union recover APIs tested. Wrong expected plan
fails before CAS. Fanout tests cover arbitrary job IDs, two readers of one
producer with independently granted audience, same-content distinct producer
identities, unreviewed root, independent branch ordering, failed/Unknown
branches and capacity, fresh branch after owner recovery, old held spec
rejection, exact historic receipt-only replay, v2 no-plan/Fixed rejection,
and cross-node/metadata tampering.

Two actual residual 6.3 corruption cases were reproduced before their
validation fixes: `fanout_dag` yielded 4 PASS/2 FAIL (next attempt Reserve
before preceding Stop; descending owner epochs `[2,1]`, both recovered rather
than CorruptStore). Both tests pass after narrow causal and append-epoch
checks. Also test full rolling ring with producer Activate genuinely evicted
but next attempt Reserve absent while previous Stop remains; rejected. The
legitimate prefix-evicted state recovers. No active graph or approval grant
is reconstructed via metadata on restart.

## Stage 4 whole-graph authority remediation
Exact detached parent `ce2e275d1eca90250d7243b82634eb4a1c3ed7ca`.
The exact old ledger and contract crates were exported directly from that
commit into a disposable baseline; only the new regression test was added.
Actual old `fanout_dag` suite: 6 PASS / 4 FAIL, specifically unpinned v2
catalog spec accepted, different whole graph with same local Worker accepted,
revoked route preflight reported available, and reversed independent Reserve
receipts passed recovery. Each red was the intended failed assertion, not a
build/tool failure.

New full locked offline suite PASS 44/44 (1 unit, 22 durability, 12 fanout,
9 fixed). After adding a direct wrong-live-catalog activation/begin regression,
all 13 fanout cases passed again. Thus 45 distinct final tests verified (full
44 before that test-only addition + all final fanout 13); strict Clippy and
fmt checks passed both runs. No real Agent/DSH/model called. Evidence includes
whole-graph seal denied before reserve/replay, same-local-edge Reviewer
mismatch, v2 unpinned approval denial, no authority/receipt/revision change,
actual admitted fixture SHA on the one-shot worker, wrong live catalog at
both activation and begin, no new permit or Running evidence, Unknown slot
held after interrupted recovery, enabled-but-wrong planned generation
preflight, revoked worker/reviewer route preflight before/after restart,
missing/foreign durable source seal rejection, global append-order Reserve
receipt suffix (including full-ring omitted newer independent reservation)
and true oldest-prefix eviction. Exact pre-union v1 fixture plan, receipt
hashes, and receipt-only replay remain byte-compatible. This runtime still
runs only synthetic fixtures under trusted local supervision.
