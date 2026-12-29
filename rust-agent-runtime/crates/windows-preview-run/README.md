# Enrolled synthetic pair (Windows QA only)
This is a disposable, opt-in integration check, **not a desktop client, real agent, paid model call, production backend, or sandbox**. Neither the default feature set nor any non-Windows build creates storage or launches a process. The dedicated executable is never linked into Tauri; uncertainty in the underlying supervisor can terminate its owning process.

## What it exercises
The sole caller chooses a fixed two-stage public fixture. A fresh OS-private QA workspace is created marker-last under LocalAppData using a held workspace owner and checked ledger open/checkpoint. Each role consumes a new request pair, live reviewed graph, and a single-use execution permit. The enrolled supervisor and independently enrolled fixture run under the previously checked Windows Job/pipe transport. Returned wire bytes alone have no authority: the same EventGate/parser and terminal database commit used by the existing synthetic connector control publication. The producer artifact is read back using the live genuine completion receipt. The catalog grants one reviewer exactly that immutable handoff. A negative **verdict** is different from a failed dispatch; malformed output holds the job unknown, without a reviewer, retry or automatic recovery launch.

Commands are limited to `--run-synthetic-pair`, `--run-synthetic-review-rejection`, `--run-synthetic-malformed`, and `--inspect-synthetic-pair BASE_ID WORKSPACE_ID` (both identifiers must be exactly 32 lowercase hexadecimal digits). All three runs are QA fixtures with distinct random IDs; none can accept user text, paths, programs, shell commands, environment variables, or models. Inspection performs a checked owner-epoch recovery and returns durable status only, **not** executable authority/envelopes, a new handoff, or original reviewer output. A root left partial after a failed initializer is not adopted. On an uncertain dispatch, preserve the root for diagnosis; do not retry that work. There are no human workflow/cancellation controls in this QA slice.

## Repeatable native acceptance
On a disposable Windows x64 MSVC host with Rust 1.101.0, from repository root in PowerShell 7: `./rust-agent-runtime/crates/windows-preview-run/check-native.ps1`. The script fetches locked dependencies, stages separately built fixture, helper and parent in a unique temp directory, and runs default-disabled checks, a genuine pass, a genuine negative review, a malformed response, fresh-process recovery and wrong-hash refusal. Existing user data, provider credential stores, agents, and developer workspaces are not used. It deliberately does not sweep the disposable profile's synthetic roots. The fixture marker and ledger metadata are not permission for production or operational control of an external CLI.

### Reconciliation and machine-readable evidence
An opted-in run flushes a single bounded JSON inspection ticket to **stderr**
before its first reservation can mutate the ledger. Keep its opaque
`base_id` and `workspace_id`. If the process exits with no final record,
inspect those two IDs instead of retrying. Successful runs and inspections
emit a single JSON reply on stdout. Inspection never emits a dispatch ticket.
Pre-dispatch operational refusal (3), actual preflight digest mismatch (4),
inspection failure (5), and uncertainty after an attempted reservation (6)
are distinct; the latter repeats the same locators and authorizes inspection
only. Errors do not expose OS paths or serialized exception messages.
A malformed test passes only with an observed fixture root exit, the event
parser's malformed-JSON error, and one exact durable dispatch held
`unknown/protocol_violation` before and after fresh-process inspection.

Only an additional `checkpoint-refusal-fixture` build exposes
`--run-synthetic-checkpoint-refusal`: the ordinary binary refuses this flag.
This closed control rejects the real final post-checkpoint guard after the
two-role synthetic chain, with no override for paths or input. The native
smoke inspects the original ticket twice using the ordinary binary, with no
rerun or new role. This verifies recovery of the confirmed ledger history,
not general publication or provider execution. `test-smoke-evidence.ps1`
exercises the portable evidence predicates only; it is **not** Windows QA.

### Failed native-run diagnostics
The acceptance runner keeps a nonzero exit a failure. It records its actual
integer code and only allowlisted scalar step/fault tags, never exception text,
raw fixture output or local paths. Tags identify the checked operation and
observed error category; they do not assert the underlying cause. For an
unexpected exit 6 only, it verifies both bounded records agree on the same
canonical inspection locators, then attempts one checked fresh inspection,
reports only validated durable counts/IDs/phase, and fails the original smoke
regardless of the inspection result. Other or malformed replies do not trigger
inspection. The portable injection regression exercises the exact production
failure branches without a native process or model. It does not prove Windows
acceptance or that the observed R2 native failure is repaired.

The R4 diagnostic gate rejects duplicate decoded JSON keys before conversion,
then checks exact case-sensitive field names, value types and nullable fields.
Missing and empty installation-file controls require different native
operation/fault pairs; unsupported commands require the exact expected line.
A ticket may have been written before a pre-reservation refusal; that never
authorizes an inspection. Only the original unexpected run with an unambiguous
exit-6 ticket can trigger a single diagnostic inspect. The dedicated checkpoint
control still requires its two explicit inspections and a complete ledger pair.

The two redirected streams each use a fixed 65,537-byte buffer (64 KiB plus
one overflow byte), a strict UTF-8 decoder and concurrent bounded reads. The
run deadline is 60 s; an observed root exit allows at most 5 s to drain; a
failed capture can request tree termination and waits at most 5 s for the
root to exit. Failure returns **no** partial channel. The typed cause and an
observed root exit (or explicitly unknown code) remain separate.
A reaped root is not proof that every descendant terminated. Real controlled
subprocesses exercise both byte ceilings, encoding faults, missing launch,
timeout/reaping and inherited writers. They are not native preview or agent
proof. The four portable gates do not replace any of the five native gates.
