# Isolated Windows private-store experiment — opt-in QA only

This separate crate has no production runtime linkage, model, agent process,
CLI, network or private source. Default/unsupported build refuses before
touching a workspace. Explicit feature windows-private-store enables
host-owned fixed Windows QA paths only. Actual Windows native tests required;
Linux tests prove only unsupported gating, not Windows runtime.

A fresh generated LocalAppData QA base/workspace uses atomically created
protected current TokenUser SID-only DACL, exact owner/user ACL and held
directory identity, local NTFS, no reparse/hardlinks, no arbitrary task
paths. Held directories request actual FILE_LIST_DIRECTORY data access,
not attributes alone, and forbid FILE_SHARE_DELETE for the guard lifetime.
Ordinary DB/sidecars/lock inherit exact user-only ACE and are checked on
actual handles. An existing DB is retained as a verified FILE_READ_DATA
handle with read/write sharing but no delete sharing; its FileIdInfo, ACL
and exact path must match the actual CreatedDatabase/OpenedHeader callback
and subsequent checks. This prevents ordinary replacement between
verification and SQLite path reopen without pretending to sandbox a
hostile same-user actor. Sidecars remain transient verified handles. Root trust assumes OS-managed user profile and no hostile
same-user/privileged/kernel/installation adversary; this is not a sandbox.
Require no impersonation and TokenOwner == TokenUser, no production token
changes. Native test helper may normalize its own disposable test-process
owner only, never parent/user policy. Unknown/unsafe paths fail closed, no
ACL repair, partial-root adoption, old marker migration or deletion.

Caller must actually hold the existing shared HostOwnership through verified
DB checkpoints, SQLite close, marker-last publication and session. Merely
seeing a valid lock file does NOT prove current caller holds its OS lock.
The checked metadata API does not acquire a second owner lock. Fresh
preflight/verification (false) requires both DB and WAL/SHM/journal absent;
an orphan companion is not disposable initialization material. Existing
strict WAL recovery (true) requires the DB and may check valid WAL/SHM only.
Every preexisting rollback journal is rejected (including a reparse point,
dangling symlink or sharing-inaccessible object). The guard checks the
name without dereferencing it and never reads, repairs or deletes it.
SQLite may use its own transient rollback journal during initial schema
creation between checked hooks, but no residual is accepted at a strict
checkpoint.
Strict checked ledger mode requires successful guarded SQLite checkpoint
before explicit close for marker-last publication; an unsafe check
fences the live ledger and cannot silently retry. Marker describes
exact expected host-provided plan and paired pins; publication
does not prove a committed DB. A future runtime must compare compile-time
enrolled fixture/helper hashes, require required helper Some exact, and
hold actual ledger owner through explicit close before marker publication.
None is proof-only isolated storage mode (helper not used).

Marker/result stage uses CREATE_NEW with explicit protected ACL, retained
data-access parent pin and exact object checks before first write and
before rename, file flush, handle-based
SetFileInformationByHandle(FileRenameInfo no replace) into
same generated sibling directory, exact same FileIdInfo/content verification
on the actual reopened handle. No fallback copy/replace/hardlink, no
overwrite or rerun on failure. Windows file flush is not proven directory
power-loss durability. Missing/uncertain export does not replay execution.

Artifact publish/read requires genuine contract CompletionReceipt, matching
exact declared bytes, accepted identity/launch/event/graph hashes and
same in-memory published file identity. **Caller must pass actual
ledger-completed Settlement after terminal CAS and exact terminal row/owner
verification.** Pure catalog receipt is not independent evidence of durable
CAS; neither marker nor ArtifactReceipt is a work/reader approval. No
file/digest or persistence can reconstruct handoff permission. Independent
storage experiment uses only deterministic test data. Native ledger_bridge
exercise separately tests actual SQLite owner and checked checkpoints.

Validation: cargo test --locked --offline (default/Linux unsupported);
actual Windows cargo test --locked --features windows-private-store
(explicit isolated native tests), fmt/strict Clippy, separate exact
independent review before runtime integration.

A private directory guard is not an initialized ledger. open_workspace
refuses missing/nonprivate/empty/oversized marker even if all private
directories exist. Future runtime should use open_workspace_checked with
exact expected canonical marker, or immediately call verify_marker before
any ledger recovery. The caller still validates the actual committed plan
and held owner through the checked ledger APIs. No partial workspace is
adopted or silently repaired.

## Historical developer verification before hosted Windows gate

Exact Stage4 base 09b93225f378a4ba2c983eccbf874271a58f590a,
tree 32ef99e80b85294b628ce63ddec036c856f43c16. Independently scoped
new crate only, no production runtime enables or edits.

Actual Linux Rust 1.101.0:
- cargo test --locked --offline: 2 unsupported gate tests passed.
- cargo test --locked --offline --features windows-private-store:
  2 unsupported gate tests passed (Linux still unsupported; no Windows
  native suite ran in either command).
- cargo fmt --check and cargo clippy --locked --offline --all-targets
  --all-features -- -D warnings: passed.

Full MSVC cross-target crate check on the Linux computer was **blocked**
by actual ring C/MSVC SDK dependency missing lib.exe. A separate nonshipping
scratch diagnostic typechecked and strict-Clippy checked the exact Win32
platform source against pinned Windows bindings and MSVC Rust std with
minimal protocol type stubs; that is NOT an exact full crate build or a
native runtime test. No stub is part of this crate. Actual Windows native
hosted tests must compile and pass with complete real dependencies.

Native suite command on Windows: cargo test --locked --features
windows-private-store --test native_storage -- --exact native_storage_suite
--nocapture. Parent runs isolated child with bounded kill/reap and minimal
environment; success witnesses AWB_NATIVE_PRIVATE_STORE_CHILD_COMPLETED and
AWB_NATIVE_PRIVATE_STORE_PARENT_COMPLETED only after owned cleanup and
successful exact child status. Actual ACL broad-file injection, inherited
DB/sidecar placeholder verification, hardlinks, symlink and native NTFS
junction traps, no-clobber collisions, same-byte different-file identity
checks are present; not yet executed in Linux. If actual Windows gate
fails, do not report success or enable runtime. Separate ledger_bridge
tests (other owner) cover actual SQLite checked hooks and marker-last
under real HostOwnership.

## Milestone B review corrections (native acceptance pending)

The isolated f1c6d802 source review found metadata-only directory handles
could allow ordinary rename, and an existing DB object was not pinned
across the verified header and later SQLite checks. The corrected native
suite requires DELETE open sharing-violation and rename refusal while
an actual held private directory/DB pin exists, then successful rename
after exact guard release (positive control). A same-byte alternative DB
is constructed with normal inherited ACL. Each orphan companion is
rejected with its exact sentinel bytes unchanged before creating a DB.
The broad SID test now changes only the protected artifact's allow SID;
the hardlink trap aliases a separate sidecar source instead of invalidating
the main DB; symlink/junction targets are themselves valid, marker-checked
workspace structures and must fail with UnsafePath. These are real native
test cases, not proof they have executed successfully on Windows. No
production feature, user workspace, real agent, or model is enabled.

Remediation's actual Linux Rust 1.101.0 default and explicit-feature
unsupported tests each passed (2/2), with fmt and strict all-target/all-feature
Clippy. A separate, compile-only x64 MSVC diagnostic copied the exact platform,
contract, native fixture and host-lock sources and type-checked/strict-linted
the native_storage target using pinned windows-sys bindings and an intentionally
non-executable digest type stub to avoid the missing C SDK. This does not
establish a full exact MSVC build or runtime result; no stub is shipped.
Actual hosted native tests with the real dependencies remain mandatory.

### Narrow follow-up: rollback journals and actual DB object identity

The strict private-storage guard now refuses ANY preexisting rollback
journal in either initialization or existing WAL mode, before the DB can
be used. Native regression fixtures verify ordinary nonempty journal
bytes, a sharing-locked journal, live/dangling symlinks and directory
objects survive denial. The actual DB callback compares the two verified
FileIdInfo values before rejecting a wrong path, returning PinMismatch
for a different valid object; a byte-identical alternate has a separately
measured different native file ID. Held-pin rename refusal and post-drop
success remain separate controls. Actual hosted Windows execution is
still required; this source-only correction is not native acceptance.

Follow-up source validation on Linux Rust 1.101.0: both default and
explicit-feature unsupported tests passed 2/2; fmt and strict Clippy
passed. The existing separate compile-only x64 MSVC diagnostic (exact
native storage/contract/host-lock sources, non-executable digest stub)
again type-checked and strict-linted the revised native suite. It does
not replace the actual real-dependency hosted Windows build/run.
