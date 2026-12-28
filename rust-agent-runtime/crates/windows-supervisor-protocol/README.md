# Windows synthetic supervisor protocol

This standalone Rust crate implements bounded binary framing and structural
checks only. It owns no process, OS handle, path, tool, model, credential,
catalog, graph grant, token, ledger, artifact publication, or actual timeout.
Caller owns the trusted enrolled helper/fixture identities, interruptible pipe
actors, actual Windows Job/handle evidence, cancellation and deadlines. Host
alone applies the exact EventGate and ledger CAS. A valid frame is not proof
that OS facts occurred or authority to launch anything.

All integers little-endian. Common 16-byte prefix has 8-byte magic AWBWHLP1,
u16 protocol 1, u8 kind (Run=1, Cancel=2, Receipt=3), reserved zero, u32 bounded
payload length. Run body = nonce[16], fixture SHA-256[32], envelope SHA-256[32],
u32 timeout 1..3000, exact opaque bytes 1..256KiB. Header length is bounded
before allocation. SHA-256 is computed on actual bytes and verified during
read_run. Exactly one Run, then retained stdin for one Cancel (nonce[16]) or
true initial EOF. A partial Cancel is truncated, never parent-lost EOF.
A second Run is rejected as a control. The native owner uses
read_cancel_observed to retain exact bytes consumed and raw OS error code.
Only a zero-progress underlying I/O abort after an independently initiated
local cancellation may acknowledge idle-reader shutdown; malformed,
foreign-nonce, truncated or partially consumed controls cannot be swallowed
by the finishing race. Blocking codec operations do not automatically retry
Interrupted, which may be the owned Windows synchronous-I/O cancellation. Control reader is cancelled and joined
by the owning supervisor before terminal response, not by this blocking codec.

Receipt body = nonce[16], exact request envelope SHA-256[32], fixture SHA[32],
u32 timeout echo, 34 fixed evidence bytes, raw stdout 0..128KiB. Evidence
encodes closed enum tags and canonical bool/optional-u32 fields, partial IO
counts capped independently (input envelope len, stdout 128KiB, stderr
16KiB). NaturalExit means local fixture exit of **any code** with complete
input, stdout/stderr EOF, verified assignment before resume, exact root HANDLE
signaled before termination, an independent post-cleanup retained-root HANDLE
signal, Job active_after=0, Job empty, pipe/control actors joined and cleanup
confirmed. The post-cleanup observation is independent of whether
TerminateJobObject was needed. It is transport evidence, not Agent success.
Actual fixture pipe actors and natural root exit samples exist only after
RunningObserved. Before confirmed resume (including MayHaveRun uncertainty),
all fixture IO facts must be NotStarted with zero bytes and natural root exit
absent; honest post-stop root/job evidence and uncertainty remain independent.
All other outcomes omit raw stdout entirely (counts only), including timeout,
cancel, launch/protocol/IO/cleanup failures. Natural root exit code 259 is
permitted if the actual HANDLE was signaled. Local cleanup evidence is never
a claim about remote effects. Invalid or inconsistent facts fail closed.

RunRequest and Receipt are private-field nonclone values; getters expose
exact bounded bytes or typed evidence, never a new permit. Receipt binds nonce,
envelope digest, fixture digest, timeout; after read_receipt parent must also
prove the outer helper exit, exact outer Job/pipe cleanup and ensure_eof on
stdout, independently. Unexpected/truncated/trailing/duplicate records and
unknown/canonical violations fail closed. This blocking codec intentionally
does not spawn reader threads, implement Windows APIs, or claim a deadline.
