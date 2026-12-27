# Experimental one-shot Windows synthetic fixture supervisor

Standalone scratch prototype, not part of Agent Workbench α5/α6 or team DAG.
Default gate is Unsupported. The opt-in feature windows-fixture builds a
one-shot supervisor and a fixed sibling fixture. The supervisor accepts only
a fixed fixture scenario; the exact test binary SHA256 must be enrolled at
compile time in AWB_FIXED_FIXTURE_SHA256. A caller cannot replace the expected
digest. Without enrollment, launch fails closed. No raw
argv, arbitrary executable, shell, real agent/model, network or credentials.
No actual DSH/Codex integration or OS sandbox.

On Windows the supervisor creates an unnamed KILL_ON_JOB_CLOSE Job Object,
requires creation-time JOB_LIST and exact three-handle inheritance list,
creates suspended, verifies containment, closes child copies, resumes, and
keeps exact root/job handles. Synchronous anonymous pipe ends are used only
with explicit synchronous Win32 I/O on dedicated owned Rust threads (not
converted to async std Child* handles). Bounded output/input, explicit
cancellation, job empty/root signaled/pipes joined required. Any uncertainty
returns an Unconfirmed result and exits the dedicated single-use helper; it
does not report success or accept another run. Kill-on-close is fallback,
not evidence of cleanup or external-effects rollback.

No real Windows execution has been performed. Windows-only tests are a
proposed native CI suite; the default feature gate test runs on Linux (and
Windows without opt-in). Cross-target cargo check if available tests source
only. The suite covers actual fixed fixture success, nonzero exit, early
root exit while grandchild holds inherited pipes, independent supervisors,
timeout/blocked stdin, active and suspended cancellation, output limits,
tampered fixture detection and pre-cancel.
Additional release gates remain: actual hosted CI + physical QA, explicit
failure injection pre-resume and membership/cleanup failures, confirmed
host-death cleanup, path/reparse/adversarial permission tests, integration
review, and independent Windows artifact publication. No Git changes.

## Future hosted Windows CI recipe (not executed)

Build the fixture first on the native Windows x64 MSVC runner and enroll
that exact SHA-256 into the supervisor and integration tests at compilation.
In PowerShell, from this independent crate:

    cargo build --locked --features windows-fixture --bin awb-windows-fixture
    $env:AWB_FIXED_FIXTURE_SHA256=(Get-FileHash -LiteralPath target/debug/awb-windows-fixture.exe -Algorithm SHA256).Hash.ToLowerInvariant()
    cargo fmt --check
    cargo clippy --locked --features windows-fixture --all-targets -- -D warnings
    cargo test --locked --features windows-fixture --all-targets

Tests independently copy the exact compiled binaries to a new temp path
containing spaces and Unicode; staged file content is checked against the
compile-time hash, so Cargo rebuild drift or hardlink alias cannot silently
change the executable. Running the Windows test suite without enrollment
must fail rather than skip required positive tests. The default no-feature
test remains Unsupported. Later gates include real pre-resume API failure
injection, supervisor abrupt-death proof, and reparse/ACL/path testing.

## Early-root observed-state evidence

The pre-stop ActiveProcesses sample is reported as observed, not normalized:
the initial native run (52141526878, both MSVC toolchains) saw 2 even after
root exit code 0 was observed. Windows process-handle signaling and job
accounting are distinct observations; the exact retained root must be
signaled and the distinct, job-member grandchild must be live before stop.
The test accepts a pre-stop count of 1 or 2 only alongside those handle
observations, then requires final job active count 0, root and grandchild
signaled, all pipe workers joined and streams complete, fixture marker and
sentinel unchanged. A complete newline-terminated PID marker is required
before opening a grandchild observation handle. This is a narrow
synthetic-only test correction; native CI must rerun on the exact repair.
