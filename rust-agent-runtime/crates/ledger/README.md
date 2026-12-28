# Alpha.6 isolated durable external-Agent ledger prototype

Offline synthetic-only ledger, integrated with sibling awb-agent-contract. Derived from the prior verified independent prototype, then adapted to the common runtime and trusted synthetic supervisor. No DSH or external provider.
No process, shell, model, credentials, pricing, or network calls.

The contract's sealed LaunchSpec and complete DispatchIdentity (workspace,
project, goal, run, job, member, step, attempt, dispatch ID, work SHA256)
are integrated without recreating a grant from wire bytes. The ledger stores
only immutable launch SHA256, route descriptor fingerprint, grant generation,
runtime epoch, attempt status and receipt, never raw inputs or outputs.

A dedicated SQLite WAL/FULL database commits snapshot/revision CAS, slot,
launch intent and request receipt together. Reserve returns non-clone
PreparedLaunch only after commit. Activation rechecks live catalog, commits
LaunchCommitted + receipt, then yields ONE non-clone permit. Exact replay
returns only the receipt, never a new permit. The synthetic worker exposes the exact immutable wire envelope in memory for the trusted synthetic supervisor, and validates ordered events via the contract EventGate. Fake and explicitly authorized SyntheticProcess routes only; ExternalDisabled is rejected. A fresh live catalog revalidation is required immediately before begin.
Completion proof is released only after terminal CAS. Event SHA256 is durable;
artifact bytes/handoff tokens are not persisted by this prototype.

Recovery increments runtime epoch, cancels reserved-only rows and marks
launch-committed/running/stopping rows Unknown. Unknown retains capacity
until a trusted explicit old-process-absent confirmation and abandonment.
No implicit relaunch, retries, or external exactly-once claim. A new attempt
requires fresh catalog approval, increased job attempt, distinct dispatch
ID, current grant and free slots. A completed task is immutable: intentional
new work requires a new job identity, not a retry. Preflight checks task/capacity
without consuming a one-shot catalog approval; reserve rechecks before CAS.
`running_state_committed` records the pre-spawn Running commitment ONLY;
legacy `running_observed` rows read compatibly but do not prove child creation
or exit. Stops after activation retain capacity;
late stale worker tokens cannot publish. Request high-water marks (256)
are permanent; recent detailed receipts (256) rotate, old IDs are rejected;
run rows (512) are retained, never silently evicted. Explicit exhaustion
instead of forgetting. Receipt phase is at commit; current run phase is
available separately. Receipt validation requires unique lifecycle actions in
causal order for each dispatch, preserving a valid retained rollover tail.
Only latest committed state is returned by recovery.

The surrounding runtime must hold OS exclusive HostOwnership before recovery, manage the bundled synthetic child lifetime/termination, and serialize activation and revocation. Production additionally needs
durable artifact references, scheduler/UI connection, and actual DSH adapter.
CAS alone cannot prevent an old paused real process from launching after
another host recovers; this crate has NO external launch capability. Trusted
coordinator methods and confirmed-absence evidence must never be exposed as
untrusted IPC. Tests use only disposable synthetic databases.

Run cargo test --locked --offline; cargo clippy --locked --offline --all-targets -- -D warnings.

The host must serialize catalog/source revocation with durable cancellation.
Revocation after begin must request stopping through the durable host, not
just edit an isolated in-memory catalog while a worker can complete. The
catalog's newer revision rejects eventual handoff proof, and the ledger's
durable Stop/route revoke rejects late successful publication. Coordinated
source-grant persistence is a later integration gate, not claimed here.

## Fixed synthetic worker → reviewer graph

`create_with_plan` accepts only the contract's fixed two-task plan, exact
workspace identity, fixture pin and both descriptors. The immutable graph
and canonical digest are persisted with the snapshot. Unknown or absent
expected graph on `recover_with_plan` fails before recovery CAS; the legacy
`recover` is deliberately for unplanned workspaces only. Legacy `None`
fields are omitted from snapshot/Binding serialization, preserving existing
request digests and receipt replay.

The planned worker must produce a completed contract receipt for the exact
launch and event digest and declare `result.txt` with bounded size and SHA256.
Its declaration metadata (not bytes) and terminal state commit together. A
missing/invalid declaration leaves Unknown with slot held and no completion
proof. Reviewer reserve requires the exact one approved handoff reference
from the sealed envelope, matches its producer's full dispatch identity,
launch/event hashes and committed declaration, then persists the link with
the reservation receipt in one CAS. Activation and pre-spawn begin recheck
the immutable plan/binding and live catalog. Reopen verifies the predecessor
appears earlier, is Completed, has matching declaration/terminal proof, and
belongs to the same plan. The plan/edge/declaration are status metadata, not
permission reconstruction. There is no auto-relaunch, automatic handoff
restoration, or artifact-body persistence. A fresh catalog cannot turn
persisted metadata into a usable handoff; owner must remain fail-closed.

A new reviewer admission requires its completed producer in the current owner
epoch. A previously retained in-memory catalog or sealed but unreserved
reviewer spec cannot authorize a new Reviewer of a prior-owner producer
after recovery, even in a trusted Rust embedding. Stored
historical edges compare their two recorded epochs rather than the current
owner epoch; exact receipt replay returns only the old receipt, never a permit.
Retained receipt validation is also global across graph edges: if producer
Activate remains in the rolling tail, a later reviewer Reserve must remain
and follow it even across different client sequences. An actually evicted
producer prefix is allowed, not reconstructed.

## Configurable synthetic fanout

`ReviewPlan` is the strict union of the old fixed graph and a bounded fanout
(1–4 root Workers, 1–8 Reviewers, each with exactly one configured Worker
predecessor; Worker roots may have no Reviewers). It serializes the original
fixed graph bytes/digest without an enum wrapper; the old fixed create/recover
and typed status projection are preserved. The new `create_with_review_plan`
/`recover_with_review_plan` use the exact expected plan before recovery CAS.
The checked JSON status uses the same `plan` key for either kind; Rust callers
can additionally use `review_plan`. Known synthetic v2 worker/reviewer routes
are forbidden outside an enrolled Fanout plan. All job identity, role, route,
required producer artifact declaration, and dependency predicates derive from
the validated plan rather than hard-coded job numbers. A reviewer must match
its own actual completed producer's declaration/identity/launch/events and
current owner epoch on new admission; equal content hashes of another branch
are not authorization. Distinct branches can progress independently subject
to the same bounded capacities. Failed/Unknown producer branches block only
their configured reviewers; Unknown retains capacity. A still-live old
catalog cannot authorize a new Reviewer from a prior owner's Worker, and
no authority is reconstructed on restart. Historical exact replay remains
receipt-only. Retained receipt chronology also follows adjacent attempts of
the same scoped task, even when clients differ; append-only run owner epochs
are nondecreasing, not necessarily current. True oldest-prefix eviction
remains valid.

### Whole-graph source authority

A synthetic v2 launch must carry the exact whole Fanout graph SHA256 sealed
by the pinned ReviewCatalog, authenticated by its v2 launch digest. Before
computing the durable reservation binding or even replay identity, the ledger
compares the sealed source graph and admitted graph; it cannot add its own
plan digest to authorize a matching local work/edge. Activation and begin
revalidate the immutable graph seal and current catalog. The persisted v2
edge contains `source_graph_sha256` from that actual seal, while v1 fixed
bindings omit it to preserve exact legacy snapshot/receipt bytes. Unbound
pre-fix unpublished fanout snapshots fail closed, not silently migrated.
The trusted synthetic worker exposes the admitted plan's exact fixture SHA
for the connector's pre-spawn pin comparison, not a caller-provided value.

Planned readiness checks the exact route descriptor and enabled grant;
`check_reservation_available_at(scope, generation)` additionally checks the
intended grant generation before consuming reviewed approval. These are
nonmutating preflights, not a permit. Actual reserve independently verifies
generation and exact one-shot authority. Retained Reserve receipts also
constitute the ordered suffix of appended run records across unrelated
branches and client sequences, allowing only genuine oldest-prefix eviction.

## Checked private-storage entrypoints (Windows storage milestone B)

The new trusted Rust `Ledger::create_checked` and `Ledger::recover_checked`
accept a short-lived platform verifier with `StorageCheckpoint` and the exact
DB path. On initialization it sees `BeforeOpen`, the actual exclusive
`CreatedDatabase(&File)` before SQLite, `BeforeInitialCommit` after schema/
configuration, and `AfterCommit`. On recovery it sees `BeforeOpen`, the
actual `OpenedHeader(&File)` before interpreting bytes, `BeforeRecoveryCommit`
after exact stored/expected workspace/plan and state validation, and
`AfterCommit`. A new DB must still be empty after the verifier returns;
header reads start at offset zero. Checked recovery requires a pre-existing
WAL-mode main header before opening SQLite, and distinguishes a missing
path, short/foreign header and other storage I/O failures. A WAL header
alone does not prevent SQLite hot rollback-journal handling on first access:
checked recovery also requires the exact (and canonical) `-journal` path
to be absent before SQLite opens. Any entry (even empty, non-regular or
dangling) or indeterminate metadata result fails closed, without reading,
repairing or deleting that companion. Genuine WAL/SHM material remains
eligible for verified recovery. The private Windows verifier enforces the
same rule at the live checkpoints; SQLite's transient journal during a
new schema transaction is not a pre-existing recovery companion. The caller remains
responsible for holding one actual OS owner lock, verified private root and
the same pinned DB identity throughout. No verifier creates an ACL,
authorizes a process or supplies inputs from IPC. Existing Linux/direct
synthetic wrappers retain their original unguarded SQLite behavior and
stored bytes.

Checker denial is `Storage`, not a definitive business or authorization
rejection. A failure after CAS may have committed the initial/recovered state;
no Ledger, result or permit is returned. Never implicitly retry, repair/adopt
or remove a partial workspace. The strict checked connection sets
`SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE` and disables `wal_autocheckpoint` before
its first WAL access. A rejected check, fence, ordinary drop, or explicit
close therefore never triggers SQLite's automatic close checkpoint; it
does not imply that the previous CAS rolled back. Guarded recovery material
may remain in WAL/SHM. This is a connection policy, not protection from an
uncooperative process opening a different SQLite connection.

A trusted owner can request `Ledger::checkpoint_checked` only on a current,
unfenced strict store. It verifies the same path/root/DB identity/sidecars
with `BeforeCheckpoint`, checks the current persisted revision, performs
explicit TRUNCATE checkpoint (requires SQLite's complete success status
`(0,0,0)`), then verifies `AfterCheckpoint` and current revision. The ledger fences
before either callback and clears that operation's fence only after complete
verified success. A trusted callback unwinding (even when the outer caller
catches it), busy, partial, failed or post-check-denied result cannot leave
a usable ledger, and there is no automatic retry. A pre-check denial does not start the
checkpoint; a post-check denial is not proof no bytes changed. Strict mode
requires the trusted runtime to schedule verified explicit checkpoints to
limit WAL growth. A marker-last initializer must first successfully
checkpoint under the same OS owner/private root/DB pin, explicitly
`Ledger::close(self)` (reports SQLite close failure), reverify the DB and
companions while still holding the guard, then publish the marker. An
unrecognized/partial root is refused by the platform. No direct DB move,
manual WAL deletion or automatic workspace publication is implemented.

`fence_storage(&mut self)` sticks until the Ledger is discarded and a separate
safe recovery is explicitly performed; it writes nothing to a suspect DB,
denies checked status/receipts and mutations, and never permits a stale launch. For a strict checked connection, closing
or dropping after fencing cannot trigger an implicit WAL checkpoint.
Raw diagnostic getters are not authoritative after fencing. The checked
entrypoints only verify the initialization/recovery boundary: subsequent
reserve/activate/begin/settle CAS operations must be integrated with a verified
owner/platform storage guard, including after CAS before releasing a token and
before spawn. That runtime integration and native Windows ACL/NTFS acceptance
are later gates, not claimed in this milestone. No real Agent or DSH execution.
