# Alpha.6 synthetic collaboration contract

This crate defines bounded, typed work orders and outcomes for orchestrating
existing Agents. It does not implement a model engine, launch a process, open
files, execute shell, contact a network service, read credentials, or bill.
Only a pure in-memory fake connector lives here; a supervised bundled
synthetic-process fixture may consume a full envelope from the separate
durable coordinator. External connectors (including DSH) remain disabled.

A decoded wire envelope verifies integrity but is not authorization.
The trusted host must select the exact workspace/project/goal/run/job/member/
step/attempt, role, dependencies, reviewed instructions, and source or handoff
versions. The catalog seals an immutable body and approved route in a
non-clone LaunchSpec. Activation consumes that permit; just before committing
Running, revalidate_started checks the original pristine gate, catalog issuer
and revocation revision, launch digest, current attempt and approved sources,
artifacts and route. The check is point-in-time, not a replacement for a
serialized durable grant/lease transaction or an OS supervisor. Runtime
roles and dependency completion are the coordinator's responsibility.

Agent events have bounded line/total/output/event counts, exact dispatch
identity, contiguous sequence and typed outcomes. They cannot authorize
tools, shell, file reads, grants or publication. Completion requires a valid
terminal event, meaningful Agent output and trusted successful process
observation; failure/stop/unknown remains distinct. A malformed event poisons
the gate. The coordinator owns durable terminal CAS and must never replay a
possibly started attempt automatically.

Artifact events are only declarations. Handoff requires a completion receipt
returned after a trusted terminal commit, exact synthetic UTF-8 text bytes
and digest, explicit reader grants, same-run and dependency scope, inherited
source and ancestor permissions, and current catalog/attempt authority.
Addressed Chat stays private to its member. Reviewer independence is
conservative: no member may review either their own direct deliverable or
a derivative with their own artifact in its trusted ancestry. Distinct
member IDs alone do not prove independent real model/provider identity.
Any durable source/reader or route mutation must be bound to coordinator
authorization and fail closed; this crate's catalog is memory-only and cannot
reconstruct a trusted completion receipt from persisted wire data. Real file
access, artifact storage across restart, publish/merge, broader agent tool
approvals and actual external side effects remain out of scope.

Attempt previews are repeatable before approval. Once the in-memory
catalog seals a launch, it consumes that task's attempt watermark. The
same or older attempt is refused already at review time even if the
caller loses the sealed launch spec or a durable reservation later
fails or is uncertain. A strictly larger attempt still needs fresh
approval and must pass the durable ledger's attempt/capacity rules.
