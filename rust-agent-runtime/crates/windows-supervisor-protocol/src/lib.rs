//! Bounded one-shot transport for a separately trusted synthetic fixture
//! supervisor. Wire bytes, digests and evidence are not process authority,
//! a sandbox, authenticated measurements, or ledger completion receipts.
//! This crate never launches a process, reads a path/credential or calls a
//! provider. The caller owns interruptible I/O, deadlines, handle identity,
//! install/hash enrollment, exact EventGate and durable ledger settlement.
#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use std::{
    fmt,
    io::{self, Read, Write},
};

pub const MAGIC: [u8; 8] = *b"AWBWHLP1";
pub const VERSION: u16 = 1;
pub const MAX_PAYLOAD: usize = 256 * 1024;
pub const MAX_STDOUT: usize = 128 * 1024;
pub const MAX_STDERR: usize = 16 * 1024;
pub const MAX_TIMEOUT_MS: u32 = 3000;
const HEADER_LEN: usize = 16;
const RUN_META_LEN: usize = 16 + 32 + 32 + 4;
const FACTS_LEN: usize = 34;
const RECEIPT_META_LEN: usize = 16 + 32 + 32 + 4 + FACTS_LEN;
const CANCEL_META_LEN: usize = 16;
pub const MAX_RUN_FRAME: usize = HEADER_LEN + RUN_META_LEN + MAX_PAYLOAD;
pub const MAX_RECEIPT_FRAME: usize = HEADER_LEN + RECEIPT_META_LEN + MAX_STDOUT;
const RUN: u8 = 1;
const CANCEL: u8 = 2;
const RECEIPT: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Io(io::ErrorKind),
    Truncated,
    Magic,
    Version,
    Kind,
    Canonical,
    Length,
    Digest,
    Mismatch,
    Proof,
    Trailing,
    Duplicate,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "synthetic supervisor protocol: {self:?}")
    }
}
impl std::error::Error for Error {}
impl From<Error> for io::Error {
    fn from(error: Error) -> Self {
        let kind = match error {
            Error::Io(kind) => kind,
            Error::Truncated => io::ErrorKind::UnexpectedEof,
            _ => io::ErrorKind::InvalidData,
        };
        io::Error::new(kind, error)
    }
}
pub type Result<T> = std::result::Result<T, Error>;

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

// These are one-shot supervised pipe operations. Do not silently retry an
// Interrupted error: on Windows it may represent the caller's exact
// cancellation of synchronous I/O. The owner, not this codec, controls
// deadlines/cancellation. Ordinary short successful reads/writes are fine.
fn io_error(e: &io::Error) -> Error {
    if e.kind() == io::ErrorKind::UnexpectedEof {
        Error::Truncated
    } else {
        Error::Io(e.kind())
    }
}
fn read_exact(r: &mut impl Read, mut buf: &mut [u8]) -> Result<()> {
    while !buf.is_empty() {
        let n = r.read(buf).map_err(|e| io_error(&e))?;
        if n == 0 {
            return Err(Error::Truncated);
        }
        if n > buf.len() {
            return Err(Error::Canonical);
        }
        buf = &mut buf[n..];
    }
    Ok(())
}
fn write_all(w: &mut impl Write, mut bytes: &[u8]) -> Result<()> {
    while !bytes.is_empty() {
        let n = w.write(bytes).map_err(|e| Error::Io(e.kind()))?;
        if n == 0 {
            return Err(Error::Io(io::ErrorKind::WriteZero));
        }
        if n > bytes.len() {
            return Err(Error::Canonical);
        }
        bytes = &bytes[n..];
    }
    Ok(())
}
fn flush(w: &mut impl Write) -> Result<()> {
    w.flush().map_err(|e| Error::Io(e.kind()))
}
fn read_first(r: &mut impl Read) -> Result<Option<u8>> {
    let mut b = [0u8; 1];
    match r.read(&mut b) {
        Ok(0) => Ok(None),
        Ok(1) => Ok(Some(b[0])),
        Ok(_) => Err(Error::Canonical),
        Err(e) => Err(io_error(&e)),
    }
}
fn encode_header(kind: u8, len: usize) -> Result<[u8; HEADER_LEN]> {
    let mut h = [0u8; HEADER_LEN];
    h[..8].copy_from_slice(&MAGIC);
    h[8..10].copy_from_slice(&VERSION.to_le_bytes());
    h[10] = kind;
    // h[11] reserved canonical zero
    h[12..16].copy_from_slice(&u32::try_from(len).map_err(|_| Error::Length)?.to_le_bytes());
    Ok(h)
}
fn decode_header(h: &[u8; HEADER_LEN], kind: u8, min: usize, max: usize) -> Result<usize> {
    if h[..8] != MAGIC {
        return Err(Error::Magic);
    }
    if u16::from_le_bytes(h[8..10].try_into().map_err(|_| Error::Length)?) != VERSION {
        return Err(Error::Version);
    }
    if h[10] != kind {
        return Err(Error::Kind);
    }
    if h[11] != 0 {
        return Err(Error::Canonical);
    }
    let n = usize::try_from(u32::from_le_bytes(
        h[12..16].try_into().map_err(|_| Error::Length)?,
    ))
    .map_err(|_| Error::Length)?;
    if n < min || n > max {
        return Err(Error::Length);
    }
    Ok(n)
}
fn read_header(r: &mut impl Read, kind: u8, min: usize, max: usize) -> Result<usize> {
    let mut h = [0u8; HEADER_LEN];
    read_exact(r, &mut h)?;
    decode_header(&h, kind, min, max)
}

/// One request, no clone/relaunch API. An envelope is opaque bounded bytes
/// here; only the actual trusted host parses/authorizes its graph and route.
/// The control pipe must stay open after write_run until terminal handling.
pub struct RunRequest {
    nonce: [u8; 16],
    fixture_sha256: [u8; 32],
    envelope_sha256: [u8; 32],
    timeout_ms: u32,
    envelope: Vec<u8>,
}
impl fmt::Debug for RunRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunRequest")
            .field("envelope_bytes", &self.envelope.len())
            .field("timeout_ms", &self.timeout_ms)
            .finish_non_exhaustive()
    }
}
impl RunRequest {
    pub fn new(
        nonce: [u8; 16],
        fixture_sha256: [u8; 32],
        timeout_ms: u32,
        envelope: Vec<u8>,
    ) -> Result<Self> {
        if envelope.is_empty() || envelope.len() > MAX_PAYLOAD {
            return Err(Error::Length);
        }
        if timeout_ms == 0 || timeout_ms > MAX_TIMEOUT_MS {
            return Err(Error::Canonical);
        }
        let envelope_sha256 = sha256(&envelope);
        Ok(Self {
            nonce,
            fixture_sha256,
            envelope_sha256,
            timeout_ms,
            envelope,
        })
    }
    pub fn nonce(&self) -> [u8; 16] {
        self.nonce
    }
    pub fn fixture_sha256(&self) -> [u8; 32] {
        self.fixture_sha256
    }
    pub fn envelope_sha256(&self) -> [u8; 32] {
        self.envelope_sha256
    }
    pub fn timeout_ms(&self) -> u32 {
        self.timeout_ms
    }
    pub fn envelope(&self) -> &[u8] {
        &self.envelope
    }
}
pub fn write_run(w: &mut impl Write, request: &RunRequest) -> Result<()> {
    write_all(
        w,
        &encode_header(RUN, RUN_META_LEN + request.envelope.len())?,
    )?;
    write_all(w, &request.nonce)?;
    write_all(w, &request.fixture_sha256)?;
    write_all(w, &request.envelope_sha256)?;
    write_all(w, &request.timeout_ms.to_le_bytes())?;
    write_all(w, &request.envelope)?;
    flush(w)
}
pub fn read_run(r: &mut impl Read) -> Result<RunRequest> {
    let n = read_header(r, RUN, RUN_META_LEN + 1, RUN_META_LEN + MAX_PAYLOAD)?;
    let mut meta = [0u8; RUN_META_LEN];
    read_exact(r, &mut meta)?;
    let mut fields = Fields::new(&meta);
    let nonce = fields.array::<16>()?;
    let fixture = fields.array::<32>()?;
    let claimed = fields.array::<32>()?;
    let timeout = fields.u32()?;
    fields.end()?;
    if timeout == 0 || timeout > MAX_TIMEOUT_MS {
        return Err(Error::Canonical);
    }
    let mut envelope = vec![0u8; n - RUN_META_LEN];
    read_exact(r, &mut envelope)?;
    let request = RunRequest::new(nonce, fixture, timeout, envelope)?;
    if request.envelope_sha256 != claimed {
        return Err(Error::Digest);
    }
    Ok(request)
}

/// Exactly one cancellation control, or EOF before the first control byte.
/// EOF after ANY prefix byte is a truncated frame, not ordinary parent loss.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Control {
    Cancel,
    ParentEof,
}
pub fn write_cancel(w: &mut impl Write, nonce: [u8; 16]) -> Result<()> {
    write_all(w, &encode_header(CANCEL, CANCEL_META_LEN)?)?;
    write_all(w, &nonce)?;
    flush(w)
}
/// Redacted exact control failure, including bytes actually consumed and
/// the raw numeric I/O error (only if one occurred). A parser error never
/// acquires an OS cancellation code. This is not a shutdown authorization:
/// the native owner must separately prove its exact local cancel request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ControlFailure {
    pub error: Error,
    pub observed_bytes: usize,
    pub raw_os_error: Option<i32>,
}
impl fmt::Display for ControlFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "synthetic control failure: {:?} (observed bytes {}, OS code {:?})",
            self.error, self.observed_bytes, self.raw_os_error
        )
    }
}
impl std::error::Error for ControlFailure {}

fn control_error(error: Error, observed_bytes: usize) -> ControlFailure {
    ControlFailure {
        error,
        observed_bytes,
        raw_os_error: None,
    }
}
fn control_io_error(e: &io::Error, observed_bytes: usize) -> ControlFailure {
    ControlFailure {
        error: io_error(e),
        observed_bytes,
        raw_os_error: e.raw_os_error(),
    }
}
fn fill_control(
    r: &mut impl Read,
    mut bytes: &mut [u8],
    observed: &mut usize,
) -> std::result::Result<(), ControlFailure> {
    while !bytes.is_empty() {
        let n = r.read(bytes).map_err(|e| control_io_error(&e, *observed))?;
        if n == 0 {
            return Err(control_error(Error::Truncated, *observed));
        }
        if n > bytes.len() {
            return Err(control_error(Error::Canonical, *observed));
        }
        *observed += n;
        bytes = &mut bytes[n..];
    }
    Ok(())
}
/// At most one bounded control per Run. Preserve actual progress and exact
/// raw OS error, with no automatic retry on Interrupted. Only a successful
/// initial zero-byte read means ParentEof. All partial, malformed or
/// foreign frames fail even if the supervisor concurrently finishes.
pub fn read_cancel_observed(
    r: &mut impl Read,
    expected: [u8; 16],
) -> std::result::Result<Control, ControlFailure> {
    let mut h = [0u8; HEADER_LEN];
    let mut observed = 0;
    match r.read(&mut h[..1]) {
        Ok(0) => return Ok(Control::ParentEof),
        Ok(1) => observed += 1,
        Ok(_) => return Err(control_error(Error::Canonical, observed)),
        Err(e) => return Err(control_io_error(&e, observed)),
    }
    fill_control(r, &mut h[1..], &mut observed)?;
    decode_header(&h, CANCEL, CANCEL_META_LEN, CANCEL_META_LEN)
        .map_err(|e| control_error(e, observed))?;
    let mut nonce = [0u8; 16];
    fill_control(r, &mut nonce, &mut observed)?;
    if nonce != expected {
        return Err(control_error(Error::Mismatch, observed));
    }
    Ok(Control::Cancel)
}
/// Compatibility decoder. Native controlled shutdown must use
/// read_cancel_observed so it cannot discard a partially consumed frame.
pub fn read_cancel(r: &mut impl Read, expected: [u8; 16]) -> Result<Control> {
    read_cancel_observed(r, expected).map_err(|e| e.error)
}
/// Optional stateful decoder; a second call is refused even after malformed
/// input. The first call must run in an owned bounded/cancellable I/O actor.
pub struct ControlReader {
    nonce: [u8; 16],
    consumed: bool,
}
impl ControlReader {
    pub fn new(nonce: [u8; 16]) -> Self {
        Self {
            nonce,
            consumed: false,
        }
    }
    pub fn read_observed(
        &mut self,
        r: &mut impl Read,
    ) -> std::result::Result<Control, ControlFailure> {
        if self.consumed {
            return Err(control_error(Error::Duplicate, 0));
        }
        self.consumed = true;
        read_cancel_observed(r, self.nonce)
    }
    pub fn read(&mut self, r: &mut impl Read) -> Result<Control> {
        self.read_observed(r).map_err(|e| e.error)
    }
}
/// Parent must prove expected terminal receipt and stdout EOF; any trailing
/// byte is an error. Blocking/timeout handling belongs to its owned I/O actor.
pub fn ensure_eof(r: &mut impl Read) -> Result<()> {
    if read_first(r)?.is_some() {
        Err(Error::Trailing)
    } else {
        Ok(())
    }
}

macro_rules! wire_enum {
    ($(#[$meta:meta])* pub enum $name:ident { $($variant:ident=$number:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[repr(u8)]
        #[derive(Clone,Copy,Debug,PartialEq,Eq)]
        pub enum $name {$($variant=$number),+}
        impl $name {
            fn decode(v:u8)->Result<Self>{
                match v {$($number=>Ok(Self::$variant),)+ _=>Err(Error::Canonical)}
            }
        }
    };
}
wire_enum! {
    /// CreateAttempted lacks a verified root HANDLE; MayHaveRun is resume
    /// uncertainty. RunningObserved is a verified local resume operation,
    /// not proof an actual instruction or external effect happened.
    pub enum LaunchStage {NeverCreated=0,CreateAttempted=1,CreatedSuspended=2,MayHaveRun=3,RunningObserved=4}
}
wire_enum! {
    pub enum IoStatus {NotStarted=0,Complete=1,Eof=2,Cancelled=3,Limit=4,Error=5,Unknown=6}
}
wire_enum! {
    pub enum Cleanup {Unconfirmed=0,Confirmed=1}
}
wire_enum! {
    /// NaturalExit is a complete local transport with *any* fixture exit code,
    /// not an Agent-completion result. The host checks EventGate and CAS.
    pub enum Outcome {NaturalExit=1,Cancelled=2,TimedOut=3,InputError=4,OutputLimit=5,DiagnosticLimit=6,ReadError=7,ProtocolError=8,LaunchError=9,CleanupUnconfirmed=10}
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IoFacts {
    /// Observed progress, lower bound if cancelled/error/unknown. Limit
    /// saturates at the relevant hard cap. No raw diagnostic bytes returned.
    pub observed_bytes: u32,
    pub status: IoStatus,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReceiptFacts {
    pub stage: LaunchStage,
    pub assignment_verified: bool,
    /// Exact root HANDLE signaled before termination, not STILL_ACTIVE probe.
    pub natural_root_exit: Option<u32>,
    /// Independent observation of the retained root HANDLE after cleanup,
    /// whether or not TerminateJobObject had to be requested. An earlier
    /// natural exit sample alone is insufficient to attest cleanup.
    pub root_signaled_after_stop: bool,
    pub active_after: Option<u32>,
    pub job_empty: bool,
    pub pipes_joined: bool,
    pub control_joined: bool,
    pub terminate_requested: bool,
    pub cleanup: Cleanup,
    pub outcome: Outcome,
    pub input: IoFacts,
    pub stdout: IoFacts,
    pub stderr: IoFacts,
}
fn validate_io(io: &IoFacts, cap: usize, is_input: bool) -> Result<()> {
    let count = usize::try_from(io.observed_bytes).map_err(|_| Error::Proof)?;
    if count > cap
        || (io.status == IoStatus::NotStarted && count != 0)
        || (io.status == IoStatus::Limit && count != cap)
    {
        return Err(Error::Proof);
    }
    if is_input {
        if matches!(io.status, IoStatus::Eof | IoStatus::Limit)
            || (io.status == IoStatus::Complete && count != cap)
        {
            return Err(Error::Proof);
        }
    } else if io.status == IoStatus::Complete {
        // Reads have no known exact expected length; require EOF for a
        // completed stream, not the input-only "Complete".
        return Err(Error::Proof);
    }
    Ok(())
}
impl ReceiptFacts {
    fn read_error_possible(&self) -> bool {
        let reads = [self.stdout.status, self.stderr.status];
        if self.natural_root_exit.is_none() {
            // A failed root query can leave both readers at EOF. If instead
            // actor creation failed, input -> stdout -> stderr setup stopped
            // at the first missing actor; later actors cannot have started.
            let missing = IoStatus::NotStarted;
            return (self.input.status != missing || reads[0] == missing)
                && (reads[0] != missing || reads[1] == missing);
        }
        // With a natural root sample, all three actors started. Only final
        // drain classification can now select ReadError, after the limit and
        // incomplete-input checks. Do not accept two successful EOFs.
        self.input.status == IoStatus::Complete
            && reads
                .iter()
                .all(|s| matches!(s, IoStatus::Eof | IoStatus::Error | IoStatus::Cancelled))
            && reads != [IoStatus::Eof; 2]
    }

    fn validate(&self, request: &RunRequest, raw: &[u8]) -> Result<()> {
        validate_io(&self.input, request.envelope().len(), true)?;
        validate_io(&self.stdout, MAX_STDOUT, false)?;
        validate_io(&self.stderr, MAX_STDERR, false)?;
        let created = matches!(
            self.stage,
            LaunchStage::CreatedSuspended | LaunchStage::MayHaveRun | LaunchStage::RunningObserved
        );
        let root_observed = self.natural_root_exit.is_some() || self.root_signaled_after_stop;
        if (!created && (root_observed || self.assignment_verified))
            || (matches!(
                self.stage,
                LaunchStage::MayHaveRun | LaunchStage::RunningObserved
            ) && !self.assignment_verified)
            || self.job_empty != (self.active_after == Some(0))
            // This exact helper starts fixture pipe actors and observes a
            // natural root exit only after acknowledged ResumeThread.
            // MayHaveRun preserves uncertain execution/cleanup facts, but
            // even that stage has no actual supervisor fixture I/O actors.
            || (self.stage != LaunchStage::RunningObserved
                && (self.natural_root_exit.is_some()
                    || [self.input, self.stdout, self.stderr]
                        .iter()
                        .any(|f| f.observed_bytes != 0 || f.status != IoStatus::NotStarted)))
        {
            return Err(Error::Proof);
        }
        if self.cleanup == Cleanup::Confirmed {
            if !self.pipes_joined
                || !self.control_joined
                || self.stage == LaunchStage::CreateAttempted
            {
                return Err(Error::Proof);
            }
            if created
                && (!self.assignment_verified || !self.root_signaled_after_stop || !self.job_empty)
            {
                return Err(Error::Proof);
            }
            if !created && self.active_after.is_some_and(|n| n != 0) {
                return Err(Error::Proof);
            }
            if matches!(self.input.status, IoStatus::Unknown)
                || matches!(self.stdout.status, IoStatus::Unknown)
                || matches!(self.stderr.status, IoStatus::Unknown)
            {
                return Err(Error::Proof);
            }
        }
        if (self.stage != LaunchStage::RunningObserved
            && matches!(
                self.outcome,
                Outcome::NaturalExit
                    | Outcome::InputError
                    | Outcome::ReadError
                    | Outcome::OutputLimit
                    | Outcome::DiagnosticLimit
            ))
            || (self.outcome == Outcome::InputError && self.input.status == IoStatus::Complete)
            || (self.outcome == Outcome::ReadError && !self.read_error_possible())
            // LaunchError is the no-fixture startup path, including failure
            // to acquire usable handles after suspended creation. It neither
            // verifies assignment nor observes/stops an owned fixture.
            || (self.outcome == Outcome::LaunchError
                && (self.assignment_verified
                    || self.terminate_requested
                    || self.root_signaled_after_stop
                    || self.active_after.is_some()))
            || (self.outcome == Outcome::OutputLimit && self.stdout.status != IoStatus::Limit)
            || (self.outcome == Outcome::DiagnosticLimit && self.stderr.status != IoStatus::Limit)
            || (self.outcome == Outcome::CleanupUnconfirmed && self.cleanup != Cleanup::Unconfirmed)
        {
            return Err(Error::Proof);
        }
        if self.outcome == Outcome::NaturalExit {
            if self.stage != LaunchStage::RunningObserved
                || !self.assignment_verified
                || self.natural_root_exit.is_none()
                || self.cleanup != Cleanup::Confirmed
                || !self.job_empty
                || !self.pipes_joined
                || !self.control_joined
                || self.input.status != IoStatus::Complete
                || self.stdout.status != IoStatus::Eof
                || self.stderr.status != IoStatus::Eof
                || raw.len() != self.stdout.observed_bytes as usize
            {
                return Err(Error::Proof);
            }
        } else if !raw.is_empty() {
            // Partial output on every non-NaturalExit transport is dropped,
            // counts only, never interpreted as publishable text.
            return Err(Error::Proof);
        }
        Ok(())
    }
    fn encode(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(FACTS_LEN);
        b.push(self.stage as u8);
        b.push(u8::from(self.assignment_verified));
        push_opt_u32(&mut b, self.natural_root_exit);
        b.push(u8::from(self.root_signaled_after_stop));
        push_opt_u32(&mut b, self.active_after);
        b.push(u8::from(self.job_empty));
        b.push(u8::from(self.pipes_joined));
        b.push(u8::from(self.control_joined));
        b.push(u8::from(self.terminate_requested));
        b.push(self.cleanup as u8);
        b.push(self.outcome as u8);
        for stream in [self.input, self.stdout, self.stderr] {
            b.push(stream.status as u8);
            b.extend_from_slice(&stream.observed_bytes.to_le_bytes());
        }
        debug_assert_eq!(b.len(), FACTS_LEN);
        b
    }
    fn decode(f: &mut Fields<'_>) -> Result<Self> {
        let stage = LaunchStage::decode(f.u8()?)?;
        let assignment_verified = f.boolean()?;
        let natural_root_exit = f.opt_u32()?;
        let root_signaled_after_stop = f.boolean()?;
        let active_after = f.opt_u32()?;
        let job_empty = f.boolean()?;
        let pipes_joined = f.boolean()?;
        let control_joined = f.boolean()?;
        let terminate_requested = f.boolean()?;
        let cleanup = Cleanup::decode(f.u8()?)?;
        let outcome = Outcome::decode(f.u8()?)?;
        let input = f.io()?;
        let stdout = f.io()?;
        let stderr = f.io()?;
        Ok(Self {
            stage,
            assignment_verified,
            natural_root_exit,
            root_signaled_after_stop,
            active_after,
            job_empty,
            pipes_joined,
            control_joined,
            terminate_requested,
            cleanup,
            outcome,
            input,
            stdout,
            stderr,
        })
    }
}
fn push_opt_u32(b: &mut Vec<u8>, v: Option<u32>) {
    b.push(u8::from(v.is_some()));
    b.extend_from_slice(&v.unwrap_or(0).to_le_bytes());
}
struct Fields<'a> {
    remaining: &'a [u8],
}
impl<'a> Fields<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { remaining: bytes }
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let (head, tail) = self.remaining.split_at_checked(N).ok_or(Error::Truncated)?;
        self.remaining = tail;
        head.try_into().map_err(|_| Error::Truncated)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.array::<4>()?))
    }
    fn boolean(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(Error::Canonical),
        }
    }
    fn opt_u32(&mut self) -> Result<Option<u32>> {
        let present = self.boolean()?;
        let value = self.u32()?;
        if present {
            Ok(Some(value))
        } else if value == 0 {
            Ok(None)
        } else {
            Err(Error::Canonical)
        }
    }
    fn io(&mut self) -> Result<IoFacts> {
        Ok(IoFacts {
            status: IoStatus::decode(self.u8()?)?,
            observed_bytes: self.u32()?,
        })
    }
    fn end(self) -> Result<()> {
        if self.remaining.is_empty() {
            Ok(())
        } else {
            Err(Error::Trailing)
        }
    }
}

/// Private bounded raw fixture stdout and typed transport facts. Construction
/// validates internal consistency only, not actual OS state. Host must verify
/// owned helper process/Job/pipe facts independently and apply EventGate/CAS.
pub struct Receipt {
    nonce: [u8; 16],
    envelope_sha256: [u8; 32],
    fixture_sha256: [u8; 32],
    timeout_ms: u32,
    facts: ReceiptFacts,
    stdout: Vec<u8>,
}
impl fmt::Debug for Receipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Receipt")
            .field("facts", &self.facts)
            .field("stdout_bytes", &self.stdout.len())
            .finish_non_exhaustive()
    }
}
impl Receipt {
    pub fn new(request: &RunRequest, facts: ReceiptFacts, stdout: Vec<u8>) -> Result<Self> {
        if stdout.len() > MAX_STDOUT {
            return Err(Error::Length);
        }
        facts.validate(request, &stdout)?;
        Ok(Self {
            nonce: request.nonce,
            envelope_sha256: request.envelope_sha256,
            fixture_sha256: request.fixture_sha256,
            timeout_ms: request.timeout_ms,
            facts,
            stdout,
        })
    }
    pub fn facts(&self) -> &ReceiptFacts {
        &self.facts
    }
    pub fn stdout(&self) -> &[u8] {
        &self.stdout
    }
    pub fn nonce(&self) -> [u8; 16] {
        self.nonce
    }
    pub fn envelope_sha256(&self) -> [u8; 32] {
        self.envelope_sha256
    }
    pub fn fixture_sha256(&self) -> [u8; 32] {
        self.fixture_sha256
    }
    pub fn timeout_ms(&self) -> u32 {
        self.timeout_ms
    }
    pub fn validate_for(&self, request: &RunRequest) -> Result<()> {
        if self.nonce != request.nonce
            || self.envelope_sha256 != request.envelope_sha256
            || self.fixture_sha256 != request.fixture_sha256
            || self.timeout_ms != request.timeout_ms
        {
            return Err(Error::Mismatch);
        }
        self.facts.validate(request, &self.stdout)
    }
}
pub fn write_receipt(w: &mut impl Write, receipt: &Receipt) -> Result<()> {
    write_all(
        w,
        &encode_header(RECEIPT, RECEIPT_META_LEN + receipt.stdout.len())?,
    )?;
    write_all(w, &receipt.nonce)?;
    write_all(w, &receipt.envelope_sha256)?;
    write_all(w, &receipt.fixture_sha256)?;
    write_all(w, &receipt.timeout_ms.to_le_bytes())?;
    write_all(w, &receipt.facts.encode())?;
    write_all(w, &receipt.stdout)?;
    flush(w)
}
/// Reads one exact receipt frame. Parent must separately require EOF before
/// trusting it, plus independently verified helper exit and outer Job cleanup.
pub fn read_receipt(r: &mut impl Read, request: &RunRequest) -> Result<Receipt> {
    let n = read_header(r, RECEIPT, RECEIPT_META_LEN, RECEIPT_META_LEN + MAX_STDOUT)?;
    let mut meta = [0u8; RECEIPT_META_LEN];
    read_exact(r, &mut meta)?;
    let mut fields = Fields::new(&meta);
    let nonce = fields.array::<16>()?;
    let envelope_sha256 = fields.array::<32>()?;
    let fixture_sha256 = fields.array::<32>()?;
    let timeout_ms = fields.u32()?;
    let facts = ReceiptFacts::decode(&mut fields)?;
    fields.end()?;
    if nonce != request.nonce
        || envelope_sha256 != request.envelope_sha256
        || fixture_sha256 != request.fixture_sha256
        || timeout_ms != request.timeout_ms
    {
        return Err(Error::Mismatch);
    }
    let mut stdout = vec![0u8; n - RECEIPT_META_LEN];
    read_exact(r, &mut stdout)?;
    Receipt::new(request, facts, stdout)
}
