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
