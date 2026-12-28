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

## Windows private-storage groundwork — milestone B, ledger-only

Exact published parent `09b93225f378a4ba2c983eccbf874271a58f590a` /
tree `32ef99e80b85294b628ce63ddec036c856f43c16`. Linux Rust/Cargo 1.101.0,
locked offline full ledger suite 51/51 PASS (1 unit + 22 durability + 13
fanout + 9 fixed + 6 new storage-check cases). Strict Clippy `--all-targets
-- -D warnings` and fmt check PASS. All original exact legacy snapshot,
receipt, graph and recovery tests passed without stored-schema changes.

The new portable tests verify exact callback order/actual open file handles,
new-file emptiness, header seek reset, explicit close and successful disposable
root removal, rejection before creating/opening or before initial/recovery
CAS, rejection after actual durable CAS (observed committed revision/epoch,
no usable Ledger returned), no automatic adoption of partial file, wrong
expected workspace before recovery CAS, and sticky fence before activate and
begin (no revision/receipt/permit/Running changes; explicit safe subsequent
recovery preserves conservative Unknown and slot where activation happened).
They use disposable synthetic SQLite data, no live Agent. Native Windows
ACL/file-ID/sidecar/lock integration and real backend tests are pending the
separately scoped private-store/hosted Windows QA gates; Linux portable checks
are not evidence of Windows platform support. Later CAS guard integration is
explicitly deferred rather than claimed by these checked open/create APIs.

The Stage4 independent 6.3 conditional-GO report identified three corruption-
only historical P2 checks (retained revoke/route generation receipt chronology,
operation receipt owner-epoch chronology, historical enabled/revoked grant
generation validation). They are explicitly deferred to a separately reviewed
narrow round; this milestone makes no graph/receipt-validation expansion and
no Windows runtime enablement.


## Windows B independent-review P1 strict WAL correction

Exact reviewed parent `f1c6d8025179320db08578ff14118ce8e81ef56f`
/ tree `37875f99e366becd96cf996d014b22e4bb2f9fdf`. Rust/Cargo 1.101.0
Linux, locked offline. New portable regressions on the unchanged old
production files were actually RED (exit 101; 6 PASS / 4 FAIL):
initial and recovery `AfterCommit` verifier refusal and fenced close each
changed the main DB SHA256 on last-connection teardown, with no SQLite
reopen before that assertion; a directory read error incorrectly returned
ForeignStore instead of Storage. These matched the independent review.

Strict checked connections now disable close and automatic WAL checkpoints
before their first SQL/WAL access. Legacy entrypoints retain default close
behavior; actual old fixed snapshot, receipt, graph and recovery tests
passed. Full post-fix ledger suite 60/60 PASS, then final 16/16 storage tests
PASS after two extra narrow checks (62 distinct final tests: 2 unit, 22
durability, 13 fanout, 9 fixed, 16 storage). Final strict Clippy all targets
and rustfmt check PASS. The unit test crosses 1000 committed WAL frames with
unchanged primary DB bytes through close. Single connection rejection,
fenced explicit close and Drop preserve exact main/WAL SHA256 and SHM
existence before any reopening. A verified successful explicit TRUNCATE
checkpoint is result-checked; denied pre-check, post-check uncertainty,
actual reader-busy checkpoint and stale revision all fence without later
implicit write or retry. Reopened rejection cases preserve the actual
durable commit, original client/seq/dispatch/committed phase receipt with
replayed=true, and conservative Unknown slot. Strict non-WAL header
rejected before SQLite interprets an unexpected journal; legacy mode
switch remains unchanged. Checked header open/read distinguish absence,
short/foreign, and other I/O errors.

The native bridge source integrates strict checked mode with the actual
owner/root/DB pin, explicit guarded checkpoint before marker-last,
physical file hashes on rejected initial/recovery and fenced close, and
full original historical receipt comparisons. Native Windows evidence
still requires the hosted CI on real native NTFS/SQLite. These portable
tests do not prove Windows acceptance, future CAS guard coverage, or
production execution. No live Agent, DSH, model or real workspace used.


## Windows B second independent-review correction — rollback journal and unwind

Exact independently reviewed parent `5b6f5f65c766ee99c5a6ffca9a8c4b8d896d2509`
/ tree `c6ab0b9850e97c7713cf794e418f62db672b003f`. Actual old source portable
regressions RED exit101: storage_checks 16 PASS / 2 FAIL. An authentic
initialized WAL [2,2] main header beside an owned 4096-byte nonzero
rollback journal trap caused SQLite to delete the trap before later
`BeforeRecoveryCommit` verifier denial, despite no SQLite reopen for
evidence. A caught trusted verifier panic left the old ledger unfenced.

After correction full ledger suite 65/65 PASS (2 unit, 22 durability,
13 fanout, 9 fixed, 19 storage), strict offline Clippy all targets and
rustfmt check PASS. Strict checked recovery now refuses any pre-existing rollback journal,
including empty file, directory, dangling symlink and canonical DB alias
companion, without touching primary/WAL/journal bytes or opening SQLite.
Genuine surviving WAL/SHM alone remains recoverable. Legacy mode and
normal initialized checked schema transaction behavior are unchanged.
Checkpoint begins fenced and uses direct Store revision checks while
fenced; only complete verified success clears its own fence. Caught
unwinds from both before and after callbacks keep status/receipt/retry
blocked, with no implicit close checkpoint. The tests compare the observed
raw physical bytes before any further SQLite access and recover the exact
original historical receipt and conservative Unknown slot when applicable.
No real workspace/model/Agent/DSH used; these portable tests and source
corrections do not replace the separate native Windows CI or actual
independent 6.3 review gate.
