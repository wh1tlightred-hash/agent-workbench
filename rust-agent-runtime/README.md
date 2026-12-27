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

One synchronous host serializes catalog and dispatch. The fixed two-node
producer/reviewer preview below has one explicit synthetic handoff; there is
not yet a general DAG scheduler, arbitrary team/role editor, concurrent GUI cancellation,
persistent catalog approvals, or full multi-agent workflow. A local JSON result
alone is not a contract-approved handoff and cannot authorize downstream work. It is separate from the ledger; a crash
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
no request receipt or state mutation is implied. A full durable client ID
registry refuses a new ID before consuming the review; use an existing client
with genuinely fresh request sequences instead. Unknown attempts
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

## Fixed two-node synthetic collaboration preview (Linux)

Use a separate new directory, initialized with
`awb-agent-runtime init-synthetic-dag NEW_DIR`; start it with the same
`synthetic-session DIR` command. The marker and ledger bind the immutable
fixed graph digest, both distinct role-specific connector descriptors and the
trusted installed fixture digest. An existing single-task workspace remains
single-task and is not silently promoted to a graph.

Only two graph nodes exist. Job 1 is the producer (a fixed Worker member),
with no dependencies or source inputs. Job 2 is a different Reviewer member
and depends on job 1. The same bundled deterministic synthetic executable
implements two separate typed connector routes, not two LLMs. The operator
cannot override member identity, step, role, dependency, filesystem path,
instructions, arguments, or connector.

1. Review job 1 at attempt 1 with scenario `success` (or the fixed
   `review_fail` test scenario, which produces a mismatched synthetic marker).
   Explicitly return the exact work approval via `execute`, with fresh
   consecutive request sequences. `failed`, `timeout`, and `malformed`
   scenarios exercise failure/unknown; they cannot create a handoff.
2. If the producer is durably Completed and the exact synthetic declaration
   matches the verified output bytes, its local result is atomically published
   and the response includes a `handoff_offer`: logical name `result.txt`,
   exact producer identity and launch/event digests, its tiny synthetic text
   preview, content size/hash, deterministic local JSON wrapper path and
   file hash, approved reviewer identity, and `approval_sha256`.
   The offer alone grants nothing. Explicitly send
   `{"op":"approve_handoff","approval_sha256":"<exact handoff offer hash>"}`.
   This approval is **session-only**, never a durable mutation receipt.
   Only the genuine current-session completion report and validated immutable
   artifact can establish the catalog's approved handoff. A duplicate exact
   approval response is a session replay, not a launch.
3. Review job 2 with `scenario:"success"`, then explicitly approve its own
   returned hash using new request keys in `execute`. Its role, dependency,
   identity and handoff are derived from the fixed approved graph. The host
   checks the bounded local artifact wrapper/hash/producer event before the
   handoff approval, reviewer work review, and immediately before reviewer
   reservation. The ledger atomically binds the exact Completed predecessor
   and artifact metadata to the reviewer reservation; the sealed catalog
   approval is rechecked at activation/begin. Missing, altered, symlinked,
   stale or unapproved producer result, Wrong-role/route, failed/Unknown
   predecessor, and wrong approval hash never authorize a reviewer spawn.
4. A reviewer execution that safely completes has a typed `review_verdict`
   of `pass` or `fail`, tied to the exact producer artifact and dispatch,
   with a reason (`expected_marker` or `marker_mismatch`). A negative
   review verdict is a successfully executed review with a negative finding,
   not a transport/process failure. This is a fixed synthetic predicate, not
   substantive AI evaluation or authority for external actions. The local
   reviewer result wrapper contains the typed verdict; it is not another
   declared handoff.
5. A completed node never reruns under a higher attempt number. A terminal
   failed producer can be explicitly reviewed at a new attempt; Unknown
   retains its slot. Review failures/unknown do not establish a verdict.

The ledger and both result wrappers survive a restart, but the in-memory
catalog, original completion receipt and user-approved handoff authority do
**not**. Reopening recovers the exact graph and durable facts, does not start
another subprocess, and deliberately does not reconstruct approval from disk,
a digest, old result, or saved receipt. A previously completed producer with
no live handoff authority cannot be silently rerun to unblock the reviewer.
This is a narrow fixed-DAG milestone, not a complete persisted team editor,
parallel scheduler, durable catalog, real Agent adapter, or Windows process
backend. There is no automatic review, real tool invocation, or dispatch to
an external model.

## Bounded configurable fanout preview (Linux only)

Opt into a separate immutable multi-edge graph using one bounded JSON object
on stdin followed by EOF. The program does not accept a file path from the
JSON body or a user-supplied executable, descriptor, role, command or scenario
instruction. For example, pass the following JSON to
`awb-agent-runtime init-synthetic-fanout NEW_DIR`:

```json
{
  "workers": [
    {"job_id":17,"member_id":"worker-a"},
    {"job_id":42,"member_id":"worker-b"}
  ],
  "reviewers": [
    {"job_id":101,"member_id":"reviewer-a","worker_job_id":17},
    {"job_id":102,"member_id":"reviewer-b","worker_job_id":17},
    {"job_id":201,"member_id":"reviewer-c","worker_job_id":42}
  ]
}
```

Only one to four Workers and one to eight Reviewers are allowed, with unique
nonzero job IDs and case-insensitive unique member IDs. Each Reviewer must
depend on exactly one existing Worker. Workers have no predecessors.
Fanout is allowed; fan-in, chains, arbitrary role assignment, arbitrary DAGs,
cycles and external inputs/agents are not implemented. Invalid/oversized
topology is rejected before creating a workspace. The validated canonical
graph, descriptor pair and fixture pin are immutable and checked against
both marker and ledger before recovery. Legacy single/fixed graph modes and
their durable plan/receipt identity remain distinct.

Open the workspace with `synthetic-session DIR`. The same explicit
`review`/`execute` process applies to each assigned node: use a fixed
Worker scenario (e.g. success, review_fail, failed, timeout, malformed), or
Reviewer success (the fixture computes a deterministic pass/fail verdict).
Each actual subprocess remains synchronous, bounded and explicitly
authorized; the topology does not automatically schedule/spawn tasks.

A completed Worker returns a `handoff_offers` array, one offer hash for
each eligible Reviewer. Each hash binds the exact graph, producer dispatch,
launch/event digests, declared content/wrapper and **one specific reader
job/member**. Send `approve_handoff` with that exact hash. This grants only
that reader in the current session; another Reviewer needs another explicit
approval even if the artifact bytes match. Identical content from a different
Worker is never equivalent provenance. Approved immutable content is stored
once per producer and never replaced by a re-read or another artifact.
Then explicitly review and execute the selected Reviewer node using its own
work approval and new durable request IDs. Handoff approval itself never
launches or writes a durable mutation receipt. On review/approval/reserve,
the exact previously published bounded file/hash and current session proof
are checked; missing/tampered/unsafe paths block its dependent edges.
The reviewer predecessor is atomically persisted at reserve; true terminal
producer declaration, exact event/launch and current authorization epoch
are required. The sealed v2 launch carries the issuing Catalog's complete
pinned graph digest and the ledger independently compares it with the
selected durable plan. Matching only one node or edge cannot authorize launch
under a different plan. The v2 fixture also must match the exact graph pin. Failed/Unknown or missing predecessor cannot be bypassed.
Independent branches may proceed only when retained global/project slots allow.

`ready`/`status` includes the checked `nodes` projection:
`role`, `member_id`, `predecessor_job_id`, `latest_attempt`,
`latest_phase`, `handoff_approval_in_session` and `readiness`.
The latter distinguishes `ready_for_review`, `ready_for_retry_review`,
`needs_handoff_approval`, `blocked_predecessor`, `blocked_session_authority`,
`blocked_artifact_invalid`, `blocked_authorization`, `blocked_capacity`, `unknown_holds_slot`,
`in_flight`, `completed`, `attempt_unavailable` and `attempt_limit`.
`next_attempt` is proposed only for nodes ready for review/retry, and accounts
for any consumed current-session launch watermark; it is not a launch permit.
A disabled or stale-generation planned route is reported as blocked; an
execute request rejected for this reason does not consume the reviewed
approval, create a receipt or start a fixture.
Current valid in-session offers can be recovered from status after a missed
reply, but after restart they are gone. Durable facts survive; the genuine
completion report and live handoff approvals do not. No old catalog/approval
is reconstructed and no completed Worker automatically reexecutes. The prior
fixed graph still returns its singular `handoff_offer` for compatibility.

This is a finite layered synthetic collaboration graph, not a parallel
scheduler or arbitrary plan executor. Real agents, tool/provider authorization,
external effects and Windows process backend remain disabled.
