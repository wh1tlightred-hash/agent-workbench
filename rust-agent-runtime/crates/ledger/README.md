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
reviewer spec cannot cross recovery, even in a trusted Rust embedding. Stored
historical edges compare their two recorded epochs rather than the current
owner epoch; exact receipt replay returns only the old receipt, never a permit.
Retained receipt validation is also global across graph edges: if producer
Activate remains in the rolling tail, a later reviewer Reserve must remain
and follow it even across different client sequences. An actually evicted
producer prefix is allowed, not reconstructed.
