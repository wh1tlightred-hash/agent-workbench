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
