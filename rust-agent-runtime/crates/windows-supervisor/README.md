# Isolated Windows synthetic supervisor milestone A (experimental)

This new crate is a deliberately **non-authorizing**, single-use synthetic process
transport. It accepts no executable path, arguments, environment overrides, real
agent, provider, OS credentials or user file input. It does not activate the
existing runtime/connector, modify the previously published Windows experiment,
write a ledger, or claim a sandbox, installer, remote rollback or native UI.
Default platform/feature remains Unsupported.

## Build and execution boundaries

- The fixed executable awb-win-synthetic-supervisor.exe is a dedicated binary,
  not a general Win32 library embedded in Tauri. Its only invocation has no
  arguments and exactly one bounded RunRequest on inherited pipes. The exact
  sibling awb-mock-agent.exe SHA is baked in at compile time using
  AWB_FIXED_MOCK_AGENT_SHA256. Request hash must match that immutable pin and
  actual binary bytes; canonical single-link non-reparse file held read-only
  through launch, no runtime pin/env/path authority. Actual mock itself validates
  the exact wire envelope and deterministic synthetic route; helper is only
  opaque bounded transport, parent owns approval, EventGate and ledger commit.
- windows-supervisor enables isolated native helper build on Windows.
  windows-supervisor-test-host also exposes the narrow dedicated-process-only
  EnrolledHelper::open / consuming run_dedicated in private milestone host.
  This API assumes trusted install root and private empty cwd, checks exact
  bundled helper and fixture compile-time SHA pins, no generic process launch,
  retains typed non-authorizing local observations. It deliberately fail-stops
  its standalone test/dedicated host if outer ownership/actor cleanup cannot be
  verified; **never use inside Tauri or a shared long-lived runtime process**.
  Future runtime integration must separately own uncertain retained/quarantine
  state or isolate the dedicated host, and settle a committed worker Unknown
  without retry on lost evidence.
- windows-qa-fixture implies helper opt-in but is a distinctly built,
  hash-enrolled benign adversarial test artifact, never the actual mock
  release packaging. Exact fixed QA-only envelope markers; sibling name still
  awb-mock-agent.exe, byte hash pinned to specific separately built
  awb-win-supervisor-adversarial-fixture.exe copied only into QA test stage.
  No caller hash override; adversarial mode never accepted in ordinary helper.

Parent host owns exact private outer Job with creation-time JOB_LIST and three
specific inherited stdio handles, no breakaway. Inner helper separately owns
its own private Job with creation-time assignment and exact child pipes,
verifies membership before ResumeThread, controls three synchronous I/O
workers, never converts CreatePipe into async std Child*. Parent control pipe
is not passed to mock. Environment block is explicitly empty at both creation
layers. Nested incompatibility fails closed. Parent/child side handle copies
closed explicitly. Parent sends framed bounded request and optionally one
Cancel; helper dedicated control reader is canceled and actually joined before
terminal reply (no normal EOF deadlock). Parent force-stop uses exact owned Job
and process handles; local cleanup proof never manufactures a missing framed
receipt. A canceled/late/missing/invalid/unclean result is not usable completion.

## Five narrow previous P2 regressions

- Child observational PID marker read uses bounded metadata + capped stream read
  (12-byte max with newline, decimal <=10 digits, distinct retained root/job
  membership, no numeric PID kill) plus post-root-exit re-observation. Root
  readiness is bounded to 16 bytes; partial prefix never treated as complete.
- QA blocked fixture marks ready then never consumes stdin; fixed 256KiB
  request over pipe buffer, positive exact prior WriteFile transfer and
  stalled pending operation observation, then at actual deadline accepted
  CancelSynchronousIo against exact writer and actual ERROR_OPERATION_ABORTED.
  Only that concrete evidence yields QA TimedOut; otherwise ProtocolError.
  Preserved nonzero partial input progress; no usable output.
- Bounds and error counts preserved for all three I/O workers: successful byte
  count lower bound on failure, saturating cap fact on overflow, no raw fixture
  diagnostic bytes, non-NaturalExit always drops raw stdout; all three streams
  must complete exactly/EOF before NaturalExit.
- Parent wrapper bounded retained helper handle/outer-job active-zero, explicit
  response EOF and diagnostic EOF, actual I/O actors joined; forced outer stop
  with live nested fixture yields no receipt, even if local cleanup proved.
  Cleanup unconfirmed is dedicated-process fail-stop, not hidden success.
- Parent explicitly clears environment when starting supervisor, which uses
  another empty block for fixture. QA hosted harness has a benign environment
  sentinel; helper and QA fixture require absence. QA inner inert inheritable
  event sentinel excluded from HANDLE_LIST, checked unchanged.

## Exact native CI enrollment (see separate workflow)

Build actual awb-mock-agent.exe from existing pinned Rust1.101 runtime in
separate target. For each mapped helper toolchain, compile helper once in
separate target with immutable mock pin and correct feature; stage helper +
mock copies using exact known filenames and hashes. For separate QA build,
build adversarial fixture with mapped helper toolchain, stage as exact
awb-mock-agent.exe and bake that exact hash into distinct helper target.
Only then compile **parent tests in another isolated target** with
AWB_FIXED_WIN_SUPERVISOR_SHA256, AWB_FIXED_MOCK_AGENT_SHA256 and compile-time
test-only AWB_TEST_FIXED_BUNDLE_DIR from immutable staged pair. No caller
expected path/digest to helper. Verify staged hashes remain unchanged.
Default gate test name default_gate_refuses_launch; native integration target
acceptance has twelve actual bundled mock tests under actual::mock and nine
separate QA-only tests under actual::qa, plus helper PID marker unit.
For actual mock parent build use windows-supervisor,windows-supervisor-test-host.
For QA parent build use windows-qa-fixture,windows-supervisor-test-host.
QA CI sets benign AWB_TEST_PARENT_SENTINEL in the parent only.

Six static test envelopes under tests/data were generated by exact Stage4
awb-agent-contract ReviewCatalog/approve_launch from synthetic fixed v1
descriptor plus public test marker strings, validated by decode_bounded.
generate_v1.rs is provenance generator intended for a separate Rust1.101 host
with exact Stage4 contract/serde_json, not a runtime API or MSRV dependency.
The helper transport's tests intentionally do not grant graph/ledger authority.

Initial source verification on Linux cloud Rust1.101.0: actual
x86_64-pc-windows-msvc cross-target cargo check and strict Clippy all targets
for both feature variants passed, Linux all-features default gate 1/1 and
strict lint/fmt pass. These are source checks only, not native Windows
link/run. Dedicated hosted native MSVC1.85/1.101 acceptance and independent
source review remain necessary. No real Agent/test on user laptop. Further
native storage, runtime integration, adversarial same-user containment and
Tauri/UI gates remain independent. Never use any test artifact as a release.

## P1/P2 review remediation gates (not executed on Windows yet)

The prior exact review candidate omitted the declared ignored src/bin QA fixture.
It was restored byte-for-byte from the preexisting verified crate archive and
then narrowly extended with fixed observer/delayed scenarios. The release
manifest must explicitly include that ignored source and verify all declared
targets in a fresh exact candidate checkout.

Standard dedicated-host cancellation now shares an Arc atomic with the actual
Run writer. The gate fences before resume, before and during each bounded write
and flush; a cancellation or deadline during possible partial Run aborts
transmission, closes the control pipe and observes/terminates only the outer
owned helper/job within bounds. Parent flags are sticky and rechecked after
actual helper exit and at final handoff after joins. A complete framed receipt
observed after policy cutoff is discarded; it never becomes authorization or
an automatic replay. Helper execution budget begins before receiving Run.
Test-host-only bounded pause seams exercise the standard run_dedicated path at
before-resume, first-write, partial-write and post-exit delivery boundaries.
Future ledger owner still checks current authority/cancel before CAS.

QA force-stop requires *current* live nested observation before the actual
outer terminate request. A distinct QA-only parent-death driver plus
independent observer duplicates retained exact helper, fixture root and
grandchild process observation handles (never the outer Job), holds the
driver's control **write** duplicate until all target handles signal, and
terminates only its owned parent driver with a distinct test exit code before
the fixture's natural deadline. This isolates kill-on-close from cooperative
control EOF. Independent release-triggered force-stop has the same real
live-before/signaled-after witnesses and requires actual outer termination.
This proves only the fixed synthetic test case on actual Windows; no sandbox,
universal descendant or remote-effect claim.

Controller finishing suppresses only an actual accepted exact thread cancel
whose read failed with Windows ERROR_OPERATION_ABORTED and consumed zero
control bytes. Malformed/foreign/truncated/partial frames remain ProtocolError
even across finishing. The separate delayed QA fixture tests both a wrong
nonce and a held partial Cancel prefix before normal termination; no raw
NaturalExit result is allowed. Actual running timeout/cancel tests assert
RunningObserved, assignment, termination and post-stop handle/job evidence.
Current dedicated native suite is 12 actual mock + 9 QA tests; native PID marker
unit and default refusal remain. Pure protocol tests are separate. Actual
hosted Windows native link/run on both pinned helper MSVC toolchains and
independent exact review remain required.
