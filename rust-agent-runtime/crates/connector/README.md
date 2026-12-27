# Synthetic external-Agent CLI adapter (Alpha6)

A deliberately narrow test-only process route. The trusted orchestrator
registers the exact descriptor, reviews an immutable WorkOrder, activates its
durable one-shot permit, and hands the resulting SyntheticWorker to this
adapter. No arbitrary public WireEnvelope launch. Only the bundled, explicitly
hash-pinned Rust fixture executable may run, with no arguments, shell,
inherited environment, or user files. Fresh private empty cwd required.

The child reads a bounded canonical WireEnvelope from stdin and emits the
shared AgentEvent JSONL protocol on stdout. Concurrent bounded drains cap raw
stdout and discarded diagnostics; the shared ledger EventGate checks identity,
sequence, route and source bindings, output limits and final outcome. No
artifact/tool/non-Agent output capability. Exit observation is independently
taken from the owned Linux process; its process group is signaled before pipe
joins. A private ConnectorRun returns the exact worker for durable settlement;
candidate text is released only if the committed settlement is Completed.
Timeout, cancellation, malformed data, uncertain process cleanup or launch
failure cannot publish partial output and never trigger retry.

Linux only, trusted cooperative fixture. Windows intentionally fails closed
pending genuinely tested Job Object + pipe integration. Numeric process group
ownership is not a sandbox for untrusted or detached descendants; if a worker
cannot drain after bounded cleanup, report unknown rather than wait forever.
No real DSH, Codex, HTTP provider, user secrets, credentials, remote action,
or claims of external-agent acceptance. No real CLI is enabled.

Lifecycle evidence is separated: `process_spawned` confirms the owned spawn,
`root_exit_observed` only a direct root exit seen before group cleanup,
`cleanup_root_reaped` only successful explicit reaping by the supervisor.
`cleanup_group_signal` distinguishes the accepted signal request from ESRCH
(group absent), and remains absent without an explicit successful root reap.
None confirms full descendant drain or remote effects. Timeout/cancellation
still remain Unknown regardless of local cleanup.

For the fixed two-node synthetic graph, separate descriptors retain the
legacy text-only route unchanged. The artifact-worker route validates
exactly one declaration of `result.txt`, where the declared byte count and
SHA256 match the complete accepted synthetic text. The reviewer route takes
one session-approved public worker handoff, exact producer dispatch/work/
launch/event digest and independent member dependency. It recomputes and
checks a canonical typed verdict, including artifact key/hash and producer
identity, before returning it after terminal ledger CAS. Review pass/fail is
not process success/failure and cannot authorize further work. Raw reviewer
JSON is not exposed by the general text accessor. No arbitrary task strings,
paths, tools, arguments, account data or real agents are part of these fixed
graph routes. Extra synthetic fault scenarios are restricted to connector QA,
not the host graph's task menu.

The separately versioned v2 graph descriptors use the same deterministic
fixture and typed result contracts, not the v1 fixed job IDs. A v2 worker has
a positive graph-assigned Work job and no dependencies or input material;
a v2 reviewer has a distinct Review job, exactly one Public worker result
whose producer job equals the sole dependency, and a distinct member.
The graph/catalog/ledger independently seal and enforce the exact node,
edge, route, grant and terminal producer identity. An identical artifact
hash on another worker never authorizes cross-branch review. Fanout shares
immutable bytes only with explicitly approved eligible reader(s); no
filesystem paths, arbitrary instructions, external model or tools.

Each v2 synthetic worker now requires exact matching authenticated graph digest
in its one-shot envelope and persisted ledger token, and exact matching
fixture bytes pinned by that plan before spawning the trusted executable.
Neither a raw decoded envelope nor a different graph with the same node or
edge authorizes dispatch. These checks complement the host install/marker
checks; they do not provide an OS sandbox or validate arbitrary binaries.
