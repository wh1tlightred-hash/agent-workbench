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

## Fixed two-node synthetic review graph

The optional FixedReviewGraph data shape binds workspace/project/goal/run,
worker job 1 / assigned member, reviewer job 2 / distinct assigned member,
exact two bounded public SyntheticProcess route descriptors, and fixture
SHA-256. The only topology is job 1 → job 2; no edge/cycle DSL or arbitrary
instruction/role can be expressed. Strict decoded graph validation does not
grant approval. The trusted caller and ledger must persist its exact digest,
and the supervisor independently pins the executable.

Graph validation restricts worker to the finite synthetic scenarios and no
sources/handoffs/deps; reviewer gets exactly one trusted Public result.txt
from worker job 1, with depends=[1] and no private sources or ancestry. An
ArtifactRef now carries exact producer dispatch/work/launch/event hashes.
CompletionReceipt obtains its accepted event hash from u64 big-endian line
length + exact accepted raw line bytes, the same framing as the ledger.
Handoff approval checks body size/hash against the actual completion
declaration and current catalog/source/audience; the ledger must match the
reference's predecessor identity, launch/event hash and terminal completion
against its committed run before reviewer reservation. Structs/decode/digests
are data only, not permission. No local file, persisted reference or arbitrary
wire text can recreate a catalog handoff on restart. This preview explicitly
requires a live trusted same-session approval/evidence chain. No real Agent,
tool, model, private data, or filesystem artifact access.

## Bounded configurable synthetic fanout

FanoutGraphDraft accepts only worker/reviewer node IDs/member assignments,
each reviewer with exactly one worker_job_id. FanoutReviewGraph derives an
immutable sorted team roster, caps 1–4 Worker roots / 1–8 Reviewer leaves,
unique positive job IDs and unique case-insensitive member IDs. It validates
strict canonical persisted shape and pins exact v2 public bundled synthetic
route descriptors and fixture digest. No cycle/fanin/other role, free-form
instruction, direct source or arbitrary route/path supported. ReviewPlan
is a strict format-discriminated-by-inner-shape union; legacy fixed graph
serialization and digest stay unchanged. Decoding graph data is not approval.

The host pins a freshly scoped ReviewCatalog via register_fanout_graph
after both exact descriptors are registered, before reviewing/approving
any attempt. Pinned graph validates every order and envelope; legacy
approve_handoff with a caller-selected reader set is denied in fanout.
approve_fanout_handoff requires genuine live completion receipt, exact
declared bytes and immutable reference, and the explicit target reviewer
job in the same pinned graph. A second approved reader adds only that
reader to the existing identical artifact, never replaces content or
inherently approves the whole fanout; same reader replay returns the same
reference. Existing legacy duplicate-key semantics remain unchanged.

The actual ledger must independently match the full declared predecessor
identity, launch/event digest and terminal declaration with same-owner
live authorization; no permission is restored from persisted graph or
reference after restart. Existing host has no automatic scheduler, real
Agent, arbitrary CLI, cancellation/reconciliation or private source in
this preview. See the integration and connector tests for actual process
behavior; pure contract tests alone do not establish it.

### Whole-graph v2 launch seal

Reserved v2 fanout routes cannot issue a LaunchSpec without an immutable,
fresh catalog graph pin. The privately issued LaunchSpec and EventGate
carry the exact canonical whole graph SHA-256. The v2 envelope's launch
digest adds a domain-separated prefix and the immutable pinned graph hash;
the optional field is omitted for all legacy routes, whose serialization
and launch digest tuple are unchanged. A hash or rehashed wire envelope is
not authority. Reservation must compare the catalog-issued graph hash to the
admitted ledger plan before mutation; activation and pre-Running checks
must preserve the same seal. A same-slot or same-edge envelope from a
different complete graph cannot authorize work. Completion and artifact
handoff remain bound to the exact pinned graph and accepted event evidence.
New fanout drafts and their nodes require named JSON objects (not Serde
positional arrays); duplicate/unknown fields are rejected without lossy
JSON value conversion. Legacy fixed graph serialization is unchanged.
