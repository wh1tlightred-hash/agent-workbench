//! Project-local, offline authorization and accounting for the text-only workbench.
//!
//! This module is a policy decision point, not a sandbox or credential vault. Its
//! mutating configuration methods belong exclusively to a trusted coordinator/UI;
//! model responses never call them. Inputs are versioned metadata from that trusted
//! coordinator. An executor must bind the reviewed payload to the plan's sources,
//! enforce its bounds and adapter profile, check/activate immediately before dispatch,
//! cancel on revocation, and settle all outcomes (including timeouts and failures).
//! Persist reservations before calling a real provider; a crash must not reset budget.
use crate::context::{CatalogSource, VerifiedContext};
use crate::scheduler::Step;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Provider {
    Demo,
    Codex,
    Claude,
    Api,
    WorkBuddy,
    DeepSeekHarness,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Capability {
    GenerateText,
    ReadSelectedSources,
    // Recognized future capabilities are fail-closed in this text-only migration.
    ReadFilesystem,
    WriteFilesystem,
    ExecuteProcess,
    NetworkSearch,
    GitWrite,
    SendExternal,
    Publish,
    Deploy,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Sensitivity {
    Public,
    ProjectPrivate,
    Restricted,
    Secret,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    GoalInput,
    MaterialSnapshot,
    UpstreamOutput,
    ChatHistory,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdapterProfile {
    /// Deterministic offline template mode. No external connection; no charges.
    OfflineDemo,
    /// HTTPS (HTTP only on literal loopback), no redirect/follow-up tool calls.
    TextApi,
    /// Isolated temp directory, ignored user config, read-only, shell/search disabled.
    CodexReadOnly,
    /// Print text, tools disabled, empty strict MCP config, no session persistence.
    ClaudeTextOnly,
    /// Third-party chat bridge, isolated session, not a desktop automation grant.
    WorkBuddyChatOnly,
    /// Explicit read-only mode and no auto-approval of tool requests.
    DeepSeekReadOnly,
}
impl Provider {
    fn profile(self) -> AdapterProfile {
        match self {
            Self::Demo => AdapterProfile::OfflineDemo,
            Self::Api => AdapterProfile::TextApi,
            Self::Codex => AdapterProfile::CodexReadOnly,
            Self::Claude => AdapterProfile::ClaudeTextOnly,
            Self::WorkBuddy => AdapterProfile::WorkBuddyChatOnly,
            Self::DeepSeekHarness => AdapterProfile::DeepSeekReadOnly,
        }
    }
    pub fn is_external(self) -> bool {
        self != Self::Demo
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyError {
    InvalidId,
    InvalidConfiguration,
    InvalidEndpoint,
    InvalidModel,
    WrongProject,
    UnknownMember,
    UnknownTask,
    UnknownSource,
    SourceScope,
    SourceVersion,
    ContextProvenance,
    AttemptMismatch,
    SourceDenied,
    SecretDenied,
    ProviderDenied,
    EndpointChanged,
    CapabilityDenied,
    WrongMember,
    DuplicateSource,
    DuplicateReservation,
    InvalidEstimate,
    InputLimit,
    OutputLimit,
    DeadlineLimit,
    ConcurrencyLimit,
    CallQuota,
    CostQuota,
    ArithmeticOverflow,
    StalePlan,
    AlreadyActivated,
    InvalidReservation,
    InvalidSettlement,
}
impl fmt::Display for PolicyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}
impl std::error::Error for PolicyError {}
type Result<T> = std::result::Result<T, PolicyError>;

/// Reject ambiguity, credential-bearing URL components and non-loopback HTTP. Intentionally
/// accepts a conservative API-base subset: ASCII DNS/IP, optional port and plain URL path.
/// Any rejected noncanonical address must be explicitly normalized/reviewed by the user;
/// there is no general-purpose URL parser or DNS check here.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ApiEndpoint(String);
impl ApiEndpoint {
    pub fn parse(value: &str) -> Result<Self> {
        if value.len() > 1024
            || !value.is_ascii()
            || value
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
            || value.contains(['?', '#', '@', '%', '\\'])
        {
            return Err(PolicyError::InvalidEndpoint);
        }
        let (scheme, rest) = value
            .split_once("://")
            .ok_or(PolicyError::InvalidEndpoint)?;
        if !matches!(scheme, "http" | "https") {
            return Err(PolicyError::InvalidEndpoint);
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        if authority.is_empty()
            || path.split('/').any(|s| s == "." || s == "..")
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~'))
        {
            return Err(PolicyError::InvalidEndpoint);
        }
        fn port(s: &str) -> Result<u16> {
            let p = s.parse::<u16>().map_err(|_| PolicyError::InvalidEndpoint)?;
            if p == 0 || s != p.to_string() {
                Err(PolicyError::InvalidEndpoint)
            } else {
                Ok(p)
            }
        }
        let (host, loopback, p) = if let Some(ipv6) = authority.strip_prefix('[') {
            let (literal, suffix) = ipv6.split_once(']').ok_or(PolicyError::InvalidEndpoint)?;
            let ip: Ipv6Addr = literal.parse().map_err(|_| PolicyError::InvalidEndpoint)?;
            let p = if suffix.is_empty() {
                None
            } else {
                Some(port(
                    suffix
                        .strip_prefix(':')
                        .ok_or(PolicyError::InvalidEndpoint)?,
                )?)
            };
            (format!("[{ip}]"), ip.is_loopback(), p)
        } else {
            let (raw, p) = match authority.split_once(':') {
                Some((h, p)) => (h, Some(port(p)?)),
                None => (authority, None),
            };
            let host = raw.to_ascii_lowercase();
            let loopback = if let Ok(ip) = host.parse::<Ipv4Addr>() {
                if host != ip.to_string() {
                    return Err(PolicyError::InvalidEndpoint);
                }
                ip.is_loopback()
            } else {
                if host.len() > 253
                    || host.is_empty()
                    || host.ends_with('.')
                    || host.split('.').any(|label| {
                        label.is_empty()
                            || label.len() > 63
                            || label.starts_with('-')
                            || label.ends_with('-')
                            || !label
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
                    || host
                        .split('.')
                        .all(|label| label.bytes().all(|b| b.is_ascii_digit()))
                    || host
                        .rsplit('.')
                        .next()
                        .unwrap_or("")
                        .bytes()
                        .all(|b| b.is_ascii_digit())
                {
                    return Err(PolicyError::InvalidEndpoint);
                }
                // Do not rely on an editable hosts file to decide whether HTTP is local.
                // Enable conventional localhost for parity; executor must require loopback
                // resolution for this host before any unencrypted transport.
                host == "localhost"
            };
            (host, loopback, p)
        };
        if scheme == "http" && !loopback {
            return Err(PolicyError::InvalidEndpoint);
        }
        let port = match (scheme, p) {
            ("https", Some(443)) | ("http", Some(80)) | (_, None) => String::new(),
            (_, Some(n)) => format!(":{n}"),
        };
        let path = path.trim_end_matches('/');
        let path = if path.is_empty() {
            String::new()
        } else {
            format!("/{path}")
        };
        Ok(Self(format!("{scheme}://{host}{port}{path}")))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
fn valid_id(id: &str) -> bool {
    // Opaque identifiers, never an absolute path, arbitrary prompt or control sequence.
    !id.is_empty()
        && id.len() <= 256
        && id
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}
fn valid_model(provider: Provider, model: &str) -> bool {
    model.len() <= 512
        && model.trim() == model
        && !model.starts_with('-')
        && !model.chars().any(char::is_control)
        && (provider != Provider::Api || !model.is_empty())
}
fn permitted_capabilities(caps: &BTreeSet<Capability>) -> bool {
    caps.iter().all(|c| {
        matches!(
            c,
            Capability::GenerateText | Capability::ReadSelectedSources
        )
    })
}

/// Amounts in millionths of a user-defined currency; no floating-point rounding or
/// inferred provider pricing. Reservations are conservative user/coordinator estimates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UsageLimit {
    pub calls: u64,
    pub cost_micros: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub usage: UsageLimit,
    pub concurrent: u8,
    pub max_input_bytes: u64,
    pub max_output_bytes: u64,
    pub max_timeout_seconds: u32,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            usage: UsageLimit {
                calls: 1000,
                cost_micros: 0,
            },
            concurrent: 2,
            max_input_bytes: 256_000,
            max_output_bytes: 256_000,
            max_timeout_seconds: 300,
        }
    }
}
impl Limits {
    fn validate(self) -> Result<()> {
        if !(1..=8).contains(&self.concurrent)
            || self.max_input_bytes == 0
            || self.max_input_bytes > 2_000_000
            || self.max_output_bytes == 0
            || self.max_output_bytes > 2_000_000
            || self.max_timeout_seconds == 0
            || self.max_timeout_seconds > 300
        {
            return Err(PolicyError::InvalidConfiguration);
        }
        Ok(())
    }
}
/// An API grant has exactly one owner-selected authentication mode. A missing
/// vault entry is never permission to switch to anonymous.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ApiAuthMode {
    Bearer,
    Anonymous,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderGrant {
    pub provider: Provider,
    pub endpoint: Option<ApiEndpoint>,
    /// Required for API, forbidden for providers without this HTTP credential contract.
    pub api_auth: Option<ApiAuthMode>,
    pub max_sensitivity: Sensitivity,
    pub usage: UsageLimit,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberGrant {
    pub id: String,
    pub provider: Provider,
    pub model: String,
    pub capabilities: BTreeSet<Capability>,
    pub max_sensitivity: Sensitivity,
}
/// A task grant comes from a trusted coordinator after resolving approved member and
/// material references, not arbitrary IDs supplied by a model's proposed plan.
/// Catalog-bound grants must allow every inherited material version too, not merely directly rendered sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskGrant {
    pub id: String,
    pub goal_id: String,
    pub member_id: String,
    pub capabilities: BTreeSet<Capability>,
    pub sources: BTreeSet<SourceVersion>,
    pub max_sensitivity: Sensitivity,
}
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourceVersion {
    pub id: String,
    pub version: String,
}
/// No prompt, source text, absolute file path, credential or opaque command is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMetadata {
    pub key: SourceVersion,
    pub goal_id: String,
    pub kind: SourceKind,
    pub sensitivity: Sensitivity,
    pub bytes: u64,
    pub derived_from: Vec<SourceVersion>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimate {
    /// Upper bound of actual serialized input (including source snapshots), not characters.
    pub input_bytes: u64,
    pub output_bytes: u64,
    pub timeout_seconds: u32,
    /// Mandatory for external calls, even if they are expected to be free.
    pub cost_micros: Option<u64>,
}
/// The scheduler provides explicit yet untrusted requested scope; policy compares it
/// against current grants and independent metadata and never accepts extra claims.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionRequest {
    pub project_id: String,
    pub task_id: String,
    pub goal_id: String,
    pub member_id: String,
    pub provider: Provider,
    pub endpoint: Option<ApiEndpoint>,
    pub model: String,
    pub capabilities: BTreeSet<Capability>,
    pub sources: Vec<SourceVersion>,
    pub estimate: Estimate,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Usage {
    pub calls_reserved: u64,
    pub cost_spent_micros: u64,
    pub cost_held_micros: u64,
}
impl Usage {
    fn reserve(&self, limit: UsageLimit, cost: u64) -> Result<Self> {
        let calls = self
            .calls_reserved
            .checked_add(1)
            .ok_or(PolicyError::ArithmeticOverflow)?;
        if calls > limit.calls {
            return Err(PolicyError::CallQuota);
        }
        let held = self
            .cost_held_micros
            .checked_add(cost)
            .ok_or(PolicyError::ArithmeticOverflow)?;
        let total = self
            .cost_spent_micros
            .checked_add(held)
            .ok_or(PolicyError::ArithmeticOverflow)?;
        if total > limit.cost_micros {
            return Err(PolicyError::CostQuota);
        }
        Ok(Self {
            calls_reserved: calls,
            cost_spent_micros: self.cost_spent_micros,
            cost_held_micros: held,
        })
    }
    fn settle(&self, hold: u64, actual: u64) -> Self {
        // Saturation is fail-closed: an unrepresentable expense never becomes a credit.
        Self {
            calls_reserved: self.calls_reserved,
            cost_spent_micros: self.cost_spent_micros.saturating_add(actual),
            cost_held_micros: self.cost_held_micros.saturating_sub(hold),
        }
    }
}
static NEXT_POLICY: AtomicU64 = AtomicU64::new(1);
fn next_policy_instance() -> Result<u64> {
    // compare_exchange keeps the declared Rust 1.85 MSRV and checks overflow.
    let mut current = NEXT_POLICY.load(Ordering::Relaxed);
    loop {
        let next = current
            .checked_add(1)
            .ok_or(PolicyError::ArithmeticOverflow)?;
        match NEXT_POLICY.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(_) => return Ok(current),
            Err(observed) => current = observed,
        }
    }
}

/// Monotonic policy-issued generations, never caller-supplied. A policy instance
/// is fresh even when the same project ID and grant configuration are reloaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ApiAuthStamp {
    policy_instance: u64,
    grant_generation: u64,
    credential_revision: u64,
    member_generation: u64,
    mode: ApiAuthMode,
}

/// Exact, non-serializable key for the trusted host's scoped credential entry.
/// Obtain this at enrollment/rotation, not by stamping an unversioned cached
/// secret with whatever grant happens to be current at dispatch time.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ApiCredentialScope {
    stamp: ApiAuthStamp,
    project_id: String,
    member_id: String,
    endpoint: ApiEndpoint,
    model: String,
}
impl fmt::Debug for ApiCredentialScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiCredentialScope([REDACTED])")
    }
}
impl ApiCredentialScope {
    pub fn mode(&self) -> ApiAuthMode {
        self.stamp.mode
    }
    pub fn project_id(&self) -> &str {
        &self.project_id
    }
    pub fn member_id(&self) -> &str {
        &self.member_id
    }
    pub fn endpoint(&self) -> &ApiEndpoint {
        &self.endpoint
    }
    pub fn model(&self) -> &str {
        &self.model
    }
    pub(crate) fn permits(&self, plan: &ExecutionPlan) -> bool {
        plan.api_auth == Some(self.stamp)
            && plan.provider == Provider::Api
            && plan.project_id == self.project_id
            && plan.member_id == self.member_id
            && plan.endpoint.as_ref() == Some(&self.endpoint)
            && plan.model == self.model
    }
}

/// Issued only after both project and per-provider ledgers reserve quota. Private
/// identity fields prevent fabricating an authorization with a struct literal.
#[derive(Debug)]
pub struct ExecutionPlan {
    policy_id: u64,
    revision: u64,
    ticket: u64,
    project_id: String,
    task_id: String,
    goal_id: String,
    member_id: String,
    provider: Provider,
    endpoint: Option<ApiEndpoint>,
    api_auth: Option<ApiAuthStamp>,
    model: String,
    profile: AdapterProfile,
    capabilities: BTreeSet<Capability>,
    sources: Vec<SourceMetadata>,
    verified_context: Option<Box<VerifiedContext>>,
    estimate: Estimate,
}
impl ExecutionPlan {
    /// Only catalog-bound reservations carry a dispatchable payload.
    pub fn verified_context(&self) -> Option<&VerifiedContext> {
        self.verified_context.as_deref()
    }
    pub fn ticket(&self) -> u64 {
        self.ticket
    }
    pub fn project_id(&self) -> &str {
        &self.project_id
    }
    pub fn task_id(&self) -> &str {
        &self.task_id
    }
    pub fn goal_id(&self) -> &str {
        &self.goal_id
    }
    pub fn member_id(&self) -> &str {
        &self.member_id
    }
    pub fn provider(&self) -> Provider {
        self.provider
    }
    pub fn endpoint(&self) -> Option<&ApiEndpoint> {
        self.endpoint.as_ref()
    }
    pub fn model(&self) -> &str {
        &self.model
    }
    pub fn profile(&self) -> AdapterProfile {
        self.profile
    }
    pub fn capabilities(&self) -> &BTreeSet<Capability> {
        &self.capabilities
    }
    pub fn sources(&self) -> &[SourceMetadata] {
        &self.sources
    }
    pub fn estimate(&self) -> Estimate {
        self.estimate
    }
}
struct Reservation {
    task_id: String,
    provider: Provider,
    cost: u64,
    active: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settlement {
    Released,
    Recorded,
    OverEstimate,
    UnknownActualHeld,
}

/// Mutable ownership serializes checks/reservations, allowing a coordinator to place
/// this policy behind its project transaction/lock before dispatching in parallel.
/// This type intentionally has no deserialization or "clone with permissions" API.
pub struct ProjectPolicy {
    id: String,
    instance: u64,
    revision: u64,
    next_ticket: u64,
    limits: Limits,
    // The revision at issuance makes identical regrants distinct, even after removal.
    provider_grants: BTreeMap<Provider, (u64, ProviderGrant)>,
    api_credential_revision: u64,
    members: BTreeMap<String, (u64, MemberGrant)>,
    tasks: BTreeMap<String, TaskGrant>,
    sources: BTreeMap<SourceVersion, SourceMetadata>,
    catalog_sources: BTreeMap<SourceVersion, CatalogSource>,
    attempt_watermarks: BTreeMap<(String, String), u32>,
    usage: Usage,
    provider_usage: BTreeMap<Provider, Usage>,
    reservations: BTreeMap<u64, Reservation>,
    cost_unknown: bool,
    provider_cost_unknown: BTreeSet<Provider>,
}
impl ProjectPolicy {
    pub fn new(id: impl Into<String>, limits: Limits) -> Result<Self> {
        let id = id.into();
        if !valid_id(&id) {
            return Err(PolicyError::InvalidId);
        }
        limits.validate()?;
        let instance = next_policy_instance()?;
        Ok(Self {
            id,
            instance,
            revision: 0,
            next_ticket: 1,
            limits,
            provider_grants: BTreeMap::new(),
            api_credential_revision: 0,
            members: BTreeMap::new(),
            tasks: BTreeMap::new(),
            sources: BTreeMap::new(),
            catalog_sources: BTreeMap::new(),
            attempt_watermarks: BTreeMap::new(),
            usage: Usage::default(),
            provider_usage: BTreeMap::new(),
            reservations: BTreeMap::new(),
            cost_unknown: false,
            provider_cost_unknown: BTreeSet::new(),
        })
    }
    fn revise(&mut self) -> Result<()> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or(PolicyError::ArithmeticOverflow)?;
        Ok(())
    }
    pub fn set_limits(&mut self, limits: Limits) -> Result<()> {
        limits.validate()?;
        self.revise()?;
        self.limits = limits;
        Ok(())
    }
    pub fn authorize_provider(&mut self, grant: ProviderGrant) -> Result<()> {
        if !grant.provider.is_external()
            || (grant.provider == Provider::Api) != grant.endpoint.is_some()
            || (grant.provider == Provider::Api) != grant.api_auth.is_some()
            || grant.max_sensitivity == Sensitivity::Secret
        {
            return Err(PolicyError::InvalidConfiguration);
        }
        self.revise()?;
        if grant.provider == Provider::Api {
            self.api_credential_revision = self.revision;
        }
        self.provider_grants
            .insert(grant.provider, (self.revision, grant));
        Ok(())
    }
    /// Rotate the API vault binding without changing the endpoint or model.
    /// Both outstanding API credentials and pre-rotation execution plans become
    /// unusable; the host must enroll a new credential under the new exact scope.
    pub fn rotate_api_credential(&mut self) -> Result<()> {
        if !self.provider_grants.contains_key(&Provider::Api) {
            return Err(PolicyError::ProviderDenied);
        }
        self.revise()?;
        self.api_credential_revision = self.revision;
        Ok(())
    }
    fn api_auth_stamp(
        &self,
        grant_generation: u64,
        member_generation: u64,
        mode: ApiAuthMode,
    ) -> ApiAuthStamp {
        ApiAuthStamp {
            policy_instance: self.instance,
            grant_generation,
            credential_revision: self.api_credential_revision,
            member_generation,
            mode,
        }
    }
    /// Provision a vault entry against this exact approved provider/member
    /// generation. Never fall back to a project/URL-only lookup. This operation
    /// neither reserves a task nor authorizes or performs any transmission.
    pub fn api_credential_scope(&self, member_id: &str) -> Result<ApiCredentialScope> {
        let (grant_generation, grant) = self
            .provider_grants
            .get(&Provider::Api)
            .ok_or(PolicyError::ProviderDenied)?;
        let (member_generation, member) = self
            .members
            .get(member_id)
            .ok_or(PolicyError::UnknownMember)?;
        if member.provider != Provider::Api {
            return Err(PolicyError::ProviderDenied);
        }
        let mode = grant.api_auth.ok_or(PolicyError::InvalidConfiguration)?;
        Ok(ApiCredentialScope {
            stamp: self.api_auth_stamp(*grant_generation, *member_generation, mode),
            project_id: self.id.clone(),
            member_id: member.id.clone(),
            endpoint: grant
                .endpoint
                .clone()
                .ok_or(PolicyError::InvalidConfiguration)?,
            model: member.model.clone(),
        })
    }
    /// Revocation/endpoint change invalidates all old plans immediately. Running calls
    /// must be cancelled by the executor. Usage remains, even if the provider is regranted.
    pub fn revoke_provider(&mut self, provider: Provider) -> Result<()> {
        self.revise()?;
        self.provider_grants.remove(&provider);
        Ok(())
    }
    pub fn set_member(&mut self, grant: MemberGrant) -> Result<()> {
        if !valid_id(&grant.id)
            || !valid_model(grant.provider, &grant.model)
            || !permitted_capabilities(&grant.capabilities)
            || grant.max_sensitivity == Sensitivity::Secret
        {
            return Err(PolicyError::InvalidConfiguration);
        }
        self.revise()?;
        self.members
            .insert(grant.id.clone(), (self.revision, grant));
        Ok(())
    }
    pub fn remove_member(&mut self, id: &str) -> Result<()> {
        self.revise()?;
        self.members.remove(id);
        Ok(())
    }
    /// Register an opaque catalog snapshot and provenance, never raw metadata.
    pub fn register_catalog_source(&mut self, source: CatalogSource) -> Result<()> {
        if source.project_id() != self.id {
            return Err(PolicyError::WrongProject);
        }
        let meta = source.metadata();
        if meta.derived_from.iter().any(|key| {
            !self
                .catalog_sources
                .get(key)
                .is_some_and(|p| source.same_issuer(p))
        }) {
            return Err(PolicyError::ContextProvenance);
        }
        let key = meta.key.clone();
        self.register_source(meta.clone())?;
        self.catalog_sources.insert(key, source);
        Ok(())
    }
    /// Source registration is append-only by version. Taint is computed transitively
    /// from prior registered snapshots, so a relabeled summary cannot downgrade data.
    pub fn register_source(&mut self, mut source: SourceMetadata) -> Result<()> {
        if !valid_id(&source.key.id)
            || !valid_id(&source.key.version)
            || !valid_id(&source.goal_id)
            || source.bytes == 0
        {
            return Err(PolicyError::InvalidConfiguration);
        }
        if self.sources.contains_key(&source.key) {
            return Err(PolicyError::DuplicateSource);
        }
        let mut seen = BTreeSet::new();
        for parent in &source.derived_from {
            if !seen.insert(parent) {
                return Err(PolicyError::DuplicateSource);
            }
            let meta = self.sources.get(parent).ok_or(PolicyError::UnknownSource)?;
            if meta.goal_id != source.goal_id {
                return Err(PolicyError::SourceScope);
            }
            source.sensitivity = source.sensitivity.max(meta.sensitivity);
        }
        if matches!(
            source.kind,
            SourceKind::UpstreamOutput | SourceKind::ChatHistory
        ) && source.derived_from.is_empty()
        {
            // Even a public result or carried chat history must identify its input/version.
            // A new user question may instead be registered as GoalInput.
            return Err(PolicyError::InvalidConfiguration);
        }
        self.sources.insert(source.key.clone(), source);
        Ok(())
    }
    pub fn set_task(&mut self, grant: TaskGrant) -> Result<()> {
        if !valid_id(&grant.id)
            || !valid_id(&grant.goal_id)
            || !valid_id(&grant.member_id)
            || !permitted_capabilities(&grant.capabilities)
            || grant.max_sensitivity == Sensitivity::Secret
        {
            return Err(PolicyError::InvalidConfiguration);
        }
        if !self.members.contains_key(&grant.member_id) {
            return Err(PolicyError::UnknownMember);
        }
        for key in &grant.sources {
            let meta = self.sources.get(key).ok_or(PolicyError::UnknownSource)?;
            if meta.goal_id != grant.goal_id {
                return Err(PolicyError::SourceScope);
            }
        }
        self.revise()?;
        self.tasks.insert(grant.id.clone(), grant);
        Ok(())
    }
    pub fn remove_task(&mut self, id: &str) -> Result<()> {
        self.revise()?;
        self.tasks.remove(id);
        Ok(())
    }
    pub fn usage(&self) -> Usage {
        self.usage
    }
    pub fn provider_usage(&self, p: Provider) -> Usage {
        self.provider_usage.get(&p).copied().unwrap_or_default()
    }
    pub fn reservations(&self) -> usize {
        self.reservations.len()
    }
    pub fn cost_unknown(&self) -> bool {
        self.cost_unknown
    }

    /// The trusted scheduler independently provides the current step and attempt.
    /// The same goal/task attempt cannot be reserved a second time in this policy,
    /// including after cancellation or settlement. Persist that fact before I/O.
    pub fn authorize_context_and_reserve(
        &mut self,
        r: &ExecutionRequest,
        expected_step: Step,
        expected_attempt: u32,
        context: VerifiedContext,
    ) -> Result<ExecutionPlan> {
        if context.project_id() != self.id || context.project_id() != r.project_id {
            return Err(PolicyError::WrongProject);
        }
        if context.goal_id() != r.goal_id
            || context.task_id() != r.task_id
            || context.member_id() != r.member_id
            || context.step() != expected_step
            || context.attempt() != expected_attempt
        {
            return Err(PolicyError::AttemptMismatch);
        }
        if context.source_versions() != r.sources {
            return Err(PolicyError::SourceVersion);
        }
        if context.source_versions().iter().any(|key| {
            !self
                .catalog_sources
                .get(key)
                .is_some_and(|s| context.matches_registration(s))
        }) {
            return Err(PolicyError::ContextProvenance);
        }
        // A stale ContextAccess cannot launder revoked material via an already-derived output.
        let task = self.tasks.get(&r.task_id).ok_or(PolicyError::UnknownTask)?;
        if !context.material_versions().is_subset(&task.sources) {
            return Err(PolicyError::SourceVersion);
        }
        if context.payload().len() as u64 > r.estimate.input_bytes {
            return Err(PolicyError::InvalidEstimate);
        }
        let task_key = (r.goal_id.clone(), r.task_id.clone());
        if self
            .attempt_watermarks
            .get(&task_key)
            .is_some_and(|last| expected_attempt <= *last)
        {
            return Err(PolicyError::AttemptMismatch);
        }
        let sealed = Box::new(context);
        let mut plan = self.authorize_and_reserve(r)?;
        self.attempt_watermarks.insert(task_key, expected_attempt);
        plan.verified_context = Some(sealed);
        Ok(plan)
    }
    /// This is the single authorize-and-reserve gate. It performs no process, disk,
    /// credential, shell, network, or API operations. Any rejection is side-effect free.
    pub fn authorize_and_reserve(&mut self, r: &ExecutionRequest) -> Result<ExecutionPlan> {
        if r.project_id != self.id {
            return Err(PolicyError::WrongProject);
        }
        let (member_generation, member) = self
            .members
            .get(&r.member_id)
            .ok_or(PolicyError::UnknownMember)?;
        let task = self.tasks.get(&r.task_id).ok_or(PolicyError::UnknownTask)?;
        if task.member_id != r.member_id {
            return Err(PolicyError::WrongMember);
        }
        if task.goal_id != r.goal_id {
            return Err(PolicyError::SourceScope);
        }
        if member.provider != r.provider {
            return Err(PolicyError::ProviderDenied);
        }
        if !valid_model(r.provider, &r.model) || member.model != r.model {
            return Err(PolicyError::InvalidModel);
        }
        if !r.capabilities.contains(&Capability::GenerateText)
            || !permitted_capabilities(&r.capabilities)
            || !r.capabilities.is_subset(&member.capabilities)
            || !r.capabilities.is_subset(&task.capabilities)
        {
            return Err(PolicyError::CapabilityDenied);
        }
        let (provider_sensitivity, provider_limit, api_auth) = if r.provider.is_external() {
            let (grant_generation, grant) = self
                .provider_grants
                .get(&r.provider)
                .ok_or(PolicyError::ProviderDenied)?;
            if grant.endpoint != r.endpoint {
                return Err(PolicyError::EndpointChanged);
            }
            let auth = grant
                .api_auth
                .map(|mode| self.api_auth_stamp(*grant_generation, *member_generation, mode));
            (grant.max_sensitivity, grant.usage, auth)
        } else {
            if r.endpoint.is_some() {
                return Err(PolicyError::EndpointChanged);
            }
            (
                Sensitivity::Restricted,
                UsageLimit {
                    calls: self.limits.usage.calls,
                    cost_micros: 0,
                },
                None,
            )
        };
        if self.cost_unknown && r.provider.is_external() {
            return Err(PolicyError::CostQuota);
        }
        if self.provider_cost_unknown.contains(&r.provider) {
            return Err(PolicyError::CostQuota);
        }
        if r.sources.is_empty() {
            return Err(PolicyError::SourceDenied);
        }
        let ceiling = member
            .max_sensitivity
            .min(task.max_sensitivity)
            .min(provider_sensitivity);
        let mut seen = BTreeSet::new();
        let mut sources = Vec::new();
        let mut source_bytes = 0u64;
        let mut has_goal_input = false;
        for key in &r.sources {
            if !seen.insert(key) {
                return Err(PolicyError::DuplicateSource);
            }
            let meta = self.sources.get(key).ok_or(PolicyError::UnknownSource)?;
            if meta.goal_id != r.goal_id {
                return Err(PolicyError::SourceScope);
            }
            if meta.kind == SourceKind::GoalInput && meta.derived_from.is_empty() {
                has_goal_input = true;
            } else if !r.capabilities.contains(&Capability::ReadSelectedSources) {
                return Err(PolicyError::CapabilityDenied);
            }
            if !task.sources.contains(key) {
                return Err(PolicyError::SourceVersion);
            }
            if meta.sensitivity == Sensitivity::Secret {
                return Err(PolicyError::SecretDenied);
            }
            if meta.sensitivity > ceiling {
                return Err(PolicyError::SourceDenied);
            }
            source_bytes = source_bytes
                .checked_add(meta.bytes)
                .ok_or(PolicyError::ArithmeticOverflow)?;
            sources.push(meta.clone());
        }
        if !has_goal_input {
            return Err(PolicyError::SourceDenied);
        }
        let e = r.estimate;
        // Every text input must correspond to approved source metadata at dispatch;
        // permit envelope overhead, but never omit the registered bytes in the estimate.
        if e.input_bytes < source_bytes
            || e.input_bytes == 0
            || e.output_bytes == 0
            || e.timeout_seconds == 0
        {
            return Err(PolicyError::InvalidEstimate);
        }
        if e.input_bytes > self.limits.max_input_bytes {
            return Err(PolicyError::InputLimit);
        }
        if e.output_bytes > self.limits.max_output_bytes {
            return Err(PolicyError::OutputLimit);
        }
        if e.timeout_seconds > self.limits.max_timeout_seconds {
            return Err(PolicyError::DeadlineLimit);
        }
        let cost = if r.provider.is_external() {
            e.cost_micros.ok_or(PolicyError::InvalidEstimate)?
        } else {
            if e.cost_micros.unwrap_or(0) != 0 {
                return Err(PolicyError::InvalidEstimate);
            }
            0
        };
        if self.reservations.values().any(|v| v.task_id == r.task_id) {
            return Err(PolicyError::DuplicateReservation);
        }
        if self.reservations.len() >= usize::from(self.limits.concurrent) {
            return Err(PolicyError::ConcurrencyLimit);
        }
        let project = self.usage.reserve(self.limits.usage, cost)?;
        let provider = self
            .provider_usage(r.provider)
            .reserve(provider_limit, cost)?;
        let ticket = self.next_ticket;
        let next = ticket
            .checked_add(1)
            .ok_or(PolicyError::ArithmeticOverflow)?;
        self.next_ticket = next;
        self.usage = project;
        self.provider_usage.insert(r.provider, provider);
        self.reservations.insert(
            ticket,
            Reservation {
                task_id: r.task_id.clone(),
                provider: r.provider,
                cost,
                active: false,
            },
        );
        Ok(ExecutionPlan {
            policy_id: self.instance,
            revision: self.revision,
            ticket,
            project_id: self.id.clone(),
            task_id: r.task_id.clone(),
            goal_id: r.goal_id.clone(),
            member_id: r.member_id.clone(),
            provider: r.provider,
            endpoint: r.endpoint.clone(),
            api_auth,
            model: r.model.clone(),
            profile: r.provider.profile(),
            capabilities: r.capabilities.clone(),
            sources,
            verified_context: None,
            estimate: e,
        })
    }
    fn reservation(&self, plan: &ExecutionPlan) -> Result<&Reservation> {
        if plan.policy_id != self.instance || plan.project_id != self.id {
            return Err(PolicyError::WrongProject);
        }
        self.reservations
            .get(&plan.ticket)
            .ok_or(PolicyError::InvalidReservation)
    }
    pub fn check_live(&self, plan: &ExecutionPlan) -> Result<()> {
        self.reservation(plan)?;
        if plan.revision != self.revision {
            return Err(PolicyError::StalePlan);
        }
        Ok(())
    }
    /// Must succeed exactly once before execution. A plan is a one-shot lease, not a
    /// reusable permission token. Config changes between planning/dispatch fail closed.
    pub fn activate(&mut self, plan: &ExecutionPlan) -> Result<()> {
        self.check_live(plan)?;
        let r = self
            .reservations
            .get_mut(&plan.ticket)
            .ok_or(PolicyError::InvalidReservation)?;
        if r.active {
            return Err(PolicyError::AlreadyActivated);
        }
        r.active = true;
        Ok(())
    }
    /// A declared unstarted reservation can release its cost but not the call count,
    /// preventing cancellation/retry loops from circumventing quota accounting.
    pub fn cancel_unstarted(&mut self, plan: &ExecutionPlan) -> Result<Settlement> {
        if self.reservation(plan)?.active {
            return Err(PolicyError::InvalidSettlement);
        }
        self.release(plan.ticket, 0);
        Ok(Settlement::Released)
    }
    /// Report the actual expense even if it exceeded the reservation, or None if it
    /// cannot be established. Unknown real charges retain the full estimated charge,
    /// block all subsequent external calls and require trusted ledger reconciliation.
    /// This core has no automatic reconciliation/reset; an integration must implement
    /// persistent, explicit owner-approved reconciliation before resuming external work.
    pub fn settle(
        &mut self,
        plan: &ExecutionPlan,
        actual_cost_micros: Option<u64>,
    ) -> Result<Settlement> {
        let r = self.reservation(plan)?;
        if !r.active {
            return Err(PolicyError::InvalidSettlement);
        }
        if !r.provider.is_external() && actual_cost_micros.unwrap_or(0) != 0 {
            return Err(PolicyError::InvalidSettlement);
        }
        let (provider, reserved) = (r.provider, r.cost);
        let actual = actual_cost_micros.unwrap_or(reserved);
        self.release(plan.ticket, actual);
        if provider.is_external() && actual_cost_micros.is_none() {
            self.cost_unknown = true;
            self.provider_cost_unknown.insert(provider);
            self.revise()?;
            return Ok(Settlement::UnknownActualHeld);
        }
        if actual > reserved {
            self.revise()?;
            return Ok(Settlement::OverEstimate);
        }
        Ok(Settlement::Recorded)
    }
    fn release(&mut self, ticket: u64, actual: u64) {
        if let Some(r) = self.reservations.remove(&ticket) {
            self.usage = self.usage.settle(r.cost, actual);
            let settled = self.provider_usage(r.provider).settle(r.cost, actual);
            self.provider_usage.insert(r.provider, settled);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn set<T: Ord, const N: usize>(items: [T; N]) -> BTreeSet<T> {
        items.into_iter().collect()
    }
    fn caps() -> BTreeSet<Capability> {
        set([Capability::GenerateText, Capability::ReadSelectedSources])
    }
    fn key(id: &str) -> SourceVersion {
        SourceVersion {
            id: id.into(),
            version: "v1".into(),
        }
    }
    fn endpoint(s: &str) -> ApiEndpoint {
        ApiEndpoint::parse(s).unwrap()
    }
    fn limits(calls: u64, cost: u64, parallel: u8) -> Limits {
        Limits {
            usage: UsageLimit {
                calls,
                cost_micros: cost,
            },
            concurrent: parallel,
            ..Limits::default()
        }
    }
    fn grant(
        provider: Provider,
        endpoint: Option<ApiEndpoint>,
        max_sensitivity: Sensitivity,
        calls: u64,
        cost: u64,
    ) -> ProviderGrant {
        ProviderGrant {
            provider,
            endpoint,
            api_auth: (provider == Provider::Api).then_some(ApiAuthMode::Bearer),
            max_sensitivity,
            usage: UsageLimit {
                calls,
                cost_micros: cost,
            },
        }
    }
    fn source(
        name: &str,
        goal: &str,
        kind: SourceKind,
        sensitivity: Sensitivity,
        parents: Vec<SourceVersion>,
    ) -> SourceMetadata {
        SourceMetadata {
            key: key(name),
            goal_id: goal.into(),
            kind,
            sensitivity,
            bytes: 10,
            derived_from: parents,
        }
    }
    fn task(
        id: &str,
        member: &str,
        goal: &str,
        sources: Vec<SourceVersion>,
        max_sensitivity: Sensitivity,
    ) -> TaskGrant {
        TaskGrant {
            id: id.into(),
            member_id: member.into(),
            goal_id: goal.into(),
            capabilities: caps(),
            sources: sources.into_iter().collect(),
            max_sensitivity,
        }
    }
    fn build(provider: Provider, limits: Limits) -> (ProjectPolicy, ExecutionRequest) {
        let mut p = ProjectPolicy::new("project-a", limits).unwrap();
        let ep = (provider == Provider::Api).then(|| endpoint("https://api.example.test/v1"));
        p.set_member(MemberGrant {
            id: "m1".into(),
            provider,
            model: "reviewer".into(),
            capabilities: caps(),
            max_sensitivity: Sensitivity::Restricted,
        })
        .unwrap();
        p.register_source(source(
            "goal",
            "g1",
            SourceKind::GoalInput,
            Sensitivity::ProjectPrivate,
            vec![],
        ))
        .unwrap();
        let r = ExecutionRequest {
            project_id: "project-a".into(),
            task_id: "job-a".into(),
            goal_id: "g1".into(),
            member_id: "m1".into(),
            provider,
            endpoint: ep,
            model: "reviewer".into(),
            capabilities: caps(),
            sources: vec![key("goal")],
            estimate: Estimate {
                input_bytes: 100,
                output_bytes: 200,
                timeout_seconds: 30,
                cost_micros: Some(if provider.is_external() { 10 } else { 0 }),
            },
        };
        p.set_task(task(
            "job-a",
            "m1",
            "g1",
            vec![key("goal")],
            Sensitivity::Restricted,
        ))
        .unwrap();
        (p, r)
    }
    fn authorize(p: &mut ProjectPolicy, r: &ExecutionRequest, calls: u64, cost: u64) {
        p.authorize_provider(grant(
            r.provider,
            r.endpoint.clone(),
            Sensitivity::Restricted,
            calls,
            cost,
        ))
        .unwrap();
    }
    fn second(p: &mut ProjectPolicy, r: &ExecutionRequest, id: &str) -> ExecutionRequest {
        p.set_task(task(
            id,
            "m1",
            "g1",
            r.sources.clone(),
            Sensitivity::Restricted,
        ))
        .unwrap();
        let mut q = r.clone();
        q.task_id = id.into();
        q
    }
    #[test]
    fn api_grant_requires_explicit_auth_and_non_api_forbids_it() {
        let (mut p, r) = build(Provider::Api, limits(50, 1000, 2));
        assert_eq!(
            p.rotate_api_credential().unwrap_err(),
            PolicyError::ProviderDenied
        );
        let mut api = grant(
            Provider::Api,
            r.endpoint.clone(),
            Sensitivity::Public,
            50,
            1000,
        );
        api.api_auth = None;
        assert_eq!(
            p.authorize_provider(api).unwrap_err(),
            PolicyError::InvalidConfiguration
        );
        let mut claude = grant(Provider::Claude, None, Sensitivity::Public, 50, 1000);
        claude.api_auth = Some(ApiAuthMode::Anonymous);
        assert_eq!(
            p.authorize_provider(claude).unwrap_err(),
            PolicyError::InvalidConfiguration
        );
        assert_eq!(
            p.api_credential_scope("m1").unwrap_err(),
            PolicyError::ProviderDenied
        );
    }
    #[test]
    fn cached_scope_is_invalid_after_rotation_endpoint_or_auth_mode_changes() {
        let (mut p, r) = build(Provider::Api, limits(50, 1000, 2));
        authorize(&mut p, &r, 50, 1000);
        let old = p.api_credential_scope("m1").unwrap();
        let old_plan = p.authorize_and_reserve(&r).unwrap();
        assert!(old.permits(&old_plan));
        p.rotate_api_credential().unwrap();
        assert_eq!(p.check_live(&old_plan).unwrap_err(), PolicyError::StalePlan);
        p.cancel_unstarted(&old_plan).unwrap();
        let rotated = p.api_credential_scope("m1").unwrap();
        assert_eq!(old.stamp.grant_generation, rotated.stamp.grant_generation);
        assert_ne!(
            old.stamp.credential_revision,
            rotated.stamp.credential_revision
        );
        let plan = p.authorize_and_reserve(&r).unwrap();
        assert!(!old.permits(&plan));
        assert!(rotated.permits(&plan));
        p.cancel_unstarted(&plan).unwrap();
        let mut moved = r.clone();
        moved.endpoint = Some(endpoint("https://other.example.test/v1"));
        authorize(&mut p, &moved, 50, 1000);
        let moved_plan = p.authorize_and_reserve(&moved).unwrap();
        assert!(!rotated.permits(&moved_plan));
        p.cancel_unstarted(&moved_plan).unwrap();
        let mut api = grant(
            Provider::Api,
            r.endpoint.clone(),
            Sensitivity::Restricted,
            50,
            1000,
        );
        api.api_auth = Some(ApiAuthMode::Anonymous);
        p.authorize_provider(api).unwrap();
        let anon = p.api_credential_scope("m1").unwrap();
        let anon_plan = p.authorize_and_reserve(&r).unwrap();
        assert_eq!(anon.mode(), ApiAuthMode::Anonymous);
        assert!(
            !old.permits(&anon_plan) && !rotated.permits(&anon_plan) && anon.permits(&anon_plan)
        );
        p.cancel_unstarted(&anon_plan).unwrap();
        authorize(&mut p, &r, 50, 1000);
        let bearer_again = p.authorize_and_reserve(&r).unwrap();
        assert!(!anon.permits(&bearer_again) && !rotated.permits(&bearer_again));
    }
    #[test]
    fn cached_scope_binds_member_model_including_edit_away_and_back() {
        let (mut p, r) = build(Provider::Api, limits(50, 1000, 2));
        authorize(&mut p, &r, 50, 1000);
        let old = p.api_credential_scope("m1").unwrap();
        assert_eq!(old.member_id(), "m1");
        assert_eq!(old.project_id(), r.project_id);
        assert_eq!(old.model(), r.model);
        assert_eq!(Some(old.endpoint()), r.endpoint.as_ref());
        let member = |id: &str, model: &str| MemberGrant {
            id: id.into(),
            provider: Provider::Api,
            model: model.into(),
            capabilities: caps(),
            max_sensitivity: Sensitivity::Restricted,
        };
        p.set_member(member("m2", &r.model)).unwrap();
        let other = p.api_credential_scope("m2").unwrap();
        let plan = p.authorize_and_reserve(&r).unwrap();
        assert!(old.permits(&plan) && !other.permits(&plan));
        p.cancel_unstarted(&plan).unwrap();
        let mut edited_request = r.clone();
        edited_request.model = "alternate".into();
        p.set_member(member("m1", &edited_request.model)).unwrap();
        let edited = p.api_credential_scope("m1").unwrap();
        let edited_plan = p.authorize_and_reserve(&edited_request).unwrap();
        assert!(!old.permits(&edited_plan) && edited.permits(&edited_plan));
        p.cancel_unstarted(&edited_plan).unwrap();
        p.remove_member("m1").unwrap();
        assert_eq!(
            p.api_credential_scope("m1").unwrap_err(),
            PolicyError::UnknownMember
        );
        p.set_member(member("m1", &r.model)).unwrap();
        let restored = p.authorize_and_reserve(&r).unwrap();
        assert!(!old.permits(&restored) && !edited.permits(&restored));
        assert!(p.api_credential_scope("m1").unwrap().permits(&restored));
    }
    #[test]
    fn provider_is_explicit_and_scoped() {
        let (mut p, mut r) = build(Provider::Api, limits(10, 100, 2));
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::ProviderDenied
        );
        authorize(&mut p, &r, 10, 100);
        r.project_id = "project-b".into();
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::WrongProject
        );
        r.project_id = "project-a".into();
        r.endpoint = Some(endpoint("https://other.example.test/v1"));
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::EndpointChanged
        );
        assert_eq!(p.usage(), Usage::default());
        assert_eq!(p.reservations(), 0);
        r.provider = Provider::Claude;
        r.endpoint = None;
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::ProviderDenied
        );
        let (mut local, request) = build(Provider::Demo, limits(10, 0, 2));
        let plan = local.authorize_and_reserve(&request).unwrap();
        assert_eq!(plan.profile(), AdapterProfile::OfflineDemo);
    }
    #[test]
    fn api_endpoint_validation() {
        assert_eq!(
            endpoint("https://API.EXAMPLE.test:443/v1/").as_str(),
            "https://api.example.test/v1"
        );
        assert_eq!(
            endpoint("http://127.0.0.2:8000/v1").as_str(),
            "http://127.0.0.2:8000/v1"
        );
        assert_eq!(
            endpoint("http://[0:0:0:0:0:0:0:1]:8080").as_str(),
            "http://[::1]:8080"
        );
        for s in [
            "http://example.org",
            "https://",
            "https://me:secret@api.test/v1",
            "https://api.test/v1?key=123",
            "https://api.test/v1#foo",
            "https://api.test/%2E%2e",
            "https://api.test/../v1",
            "https://api.test\\x",
            "https://api.test:0",
            "https://api.test:99999",
            "https://api.test:00080",
            "http://localhost.evil.test",
            "http://2130706433",
            "http://127.0.0.01",
            "http://[::ffff:127.0.0.1]",
            "ftp://api.test",
            " https://api.test",
            "https://api.test\n",
        ] {
            assert_eq!(
                ApiEndpoint::parse(s).unwrap_err(),
                PolicyError::InvalidEndpoint,
                "unexpectedly accepted {s}"
            );
        }
    }
    #[test]
    fn model_and_tool_escalation_fail_closed() {
        let (mut p, mut r) = build(Provider::Codex, limits(10, 100, 2));
        authorize(&mut p, &r, 10, 100);
        r.model = "--dangerously-bypass-approvals-and-sandbox".into();
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::InvalidModel
        );
        r.model = "reviewer".into();
        r.capabilities.insert(Capability::ExecuteProcess);
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::CapabilityDenied
        );
        r.capabilities = caps();
        r.member_id = "intruder".into();
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::UnknownMember
        );
        r.member_id = "m1".into();
        r.task_id = "invented".into();
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::UnknownTask
        );
        r.task_id = "job-a".into();
        r.sources.clear();
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::SourceDenied
        );
    }
    #[test]
    fn sources_are_declared_versioned_and_transitively_tainted() {
        let (mut p, mut r) = build(Provider::Api, limits(20, 100, 2));
        authorize(&mut p, &r, 20, 100);
        p.register_source(source(
            "brief",
            "g1",
            SourceKind::MaterialSnapshot,
            Sensitivity::Restricted,
            vec![],
        ))
        .unwrap();
        p.register_source(source(
            "summary1",
            "g1",
            SourceKind::UpstreamOutput,
            Sensitivity::Public,
            vec![key("brief")],
        ))
        .unwrap();
        p.register_source(source(
            "summary2",
            "g1",
            SourceKind::UpstreamOutput,
            Sensitivity::Public,
            vec![key("summary1")],
        ))
        .unwrap();
        p.register_source(source(
            "secret",
            "g1",
            SourceKind::MaterialSnapshot,
            Sensitivity::Secret,
            vec![],
        ))
        .unwrap();
        p.register_source(source(
            "other",
            "g2",
            SourceKind::GoalInput,
            Sensitivity::Public,
            vec![],
        ))
        .unwrap();
        r.sources.push(key("summary2"));
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::SourceVersion
        );
        let g = task(
            "job-a",
            "m1",
            "g1",
            vec![key("goal"), key("summary2"), key("secret")],
            Sensitivity::ProjectPrivate,
        );
        p.set_task(g).unwrap();
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::SourceDenied
        );
        r.sources[1] = key("secret");
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::SecretDenied
        );
        r.sources[1] = key("other");
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::SourceScope
        );
        r.sources[1] = key("goal");
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::DuplicateSource
        );
        r.sources[1] = SourceVersion {
            id: "summary2".into(),
            version: "invented".into(),
        };
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::UnknownSource
        );
        r.sources[1] = key("summary2");
        p.set_task(task(
            "job-a",
            "m1",
            "g1",
            r.sources.clone(),
            Sensitivity::Restricted,
        ))
        .unwrap();
        r.capabilities = set([Capability::GenerateText]);
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::CapabilityDenied
        );
        r.capabilities = caps();
        let plan = p.authorize_and_reserve(&r).unwrap();
        assert_eq!(plan.sources()[1].sensitivity, Sensitivity::Restricted);
        assert_eq!(plan.sources()[1].derived_from, vec![key("summary1")]);
        assert_eq!(plan.profile(), AdapterProfile::TextApi);
    }
    #[test]
    fn provider_and_member_ceiling_and_source_lineage_scope() {
        let (mut p, mut r) = build(Provider::Api, limits(10, 100, 2));
        p.authorize_provider(grant(
            r.provider,
            r.endpoint.clone(),
            Sensitivity::Public,
            10,
            100,
        ))
        .unwrap();
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::SourceDenied
        );
        authorize(&mut p, &r, 10, 100);
        p.register_source(source(
            "other",
            "g2",
            SourceKind::GoalInput,
            Sensitivity::Restricted,
            vec![],
        ))
        .unwrap();
        assert_eq!(
            p.register_source(source(
                "bad",
                "g1",
                SourceKind::ChatHistory,
                Sensitivity::Public,
                vec![key("other")]
            ))
            .unwrap_err(),
            PolicyError::SourceScope
        );
        assert_eq!(
            p.register_source(source(
                "bad",
                "g1",
                SourceKind::ChatHistory,
                Sensitivity::Public,
                vec![]
            ))
            .unwrap_err(),
            PolicyError::InvalidConfiguration
        );
        p.register_source(source(
            "brief",
            "g1",
            SourceKind::MaterialSnapshot,
            Sensitivity::Restricted,
            vec![],
        ))
        .unwrap();
        p.register_source(source(
            "chat",
            "g1",
            SourceKind::ChatHistory,
            Sensitivity::Public,
            vec![key("brief")],
        ))
        .unwrap();
        r.sources.push(key("chat"));
        p.set_task(task(
            "job-a",
            "m1",
            "g1",
            r.sources.clone(),
            Sensitivity::Restricted,
        ))
        .unwrap();
        p.set_member(MemberGrant {
            id: "m1".into(),
            provider: r.provider,
            model: r.model.clone(),
            capabilities: caps(),
            max_sensitivity: Sensitivity::ProjectPrivate,
        })
        .unwrap();
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::SourceDenied
        );
        r.sources.pop();
        r.capabilities = set([Capability::GenerateText]);
        let plan = p.authorize_and_reserve(&r).unwrap();
        assert_eq!(plan.sources().len(), 1);
    }
    #[test]
    fn revocation_invalidates_old_plans_and_no_double_execution() {
        let (mut p, r) = build(Provider::DeepSeekHarness, limits(10, 100, 2));
        authorize(&mut p, &r, 10, 100);
        let plan = p.authorize_and_reserve(&r).unwrap();
        p.activate(&plan).unwrap();
        assert_eq!(
            p.activate(&plan).unwrap_err(),
            PolicyError::AlreadyActivated
        );
        assert_eq!(
            p.cancel_unstarted(&plan).unwrap_err(),
            PolicyError::InvalidSettlement
        );
        p.revoke_provider(r.provider).unwrap();
        assert_eq!(p.check_live(&plan).unwrap_err(), PolicyError::StalePlan);
        assert_eq!(p.settle(&plan, Some(7)).unwrap(), Settlement::Recorded);
        assert_eq!(
            p.settle(&plan, Some(7)).unwrap_err(),
            PolicyError::InvalidReservation
        );
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::ProviderDenied
        );
        authorize(&mut p, &r, 1, 100);
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::CallQuota
        );
        let (mut other, _) = build(Provider::DeepSeekHarness, limits(10, 100, 2));
        assert_eq!(
            other.activate(&plan).unwrap_err(),
            PolicyError::WrongProject
        );
    }
    #[test]
    fn quota_and_cost_are_reserved_before_execution() {
        let (mut p, r) = build(Provider::Api, limits(10, 15, 2));
        authorize(&mut p, &r, 10, 100);
        let q = second(&mut p, &r, "job-b");
        let a = p.authorize_and_reserve(&r).unwrap();
        assert_eq!(p.usage().cost_held_micros, 10);
        assert_eq!(
            p.authorize_and_reserve(&q).unwrap_err(),
            PolicyError::CostQuota
        );
        assert_eq!(p.usage().calls_reserved, 1);
        p.activate(&a).unwrap();
        p.settle(&a, Some(4)).unwrap();
        let b = p.authorize_and_reserve(&q).unwrap();
        assert_eq!(p.usage().cost_spent_micros, 4);
        p.cancel_unstarted(&b).unwrap();
        assert_eq!(p.usage().cost_held_micros, 0);
        assert_eq!(p.provider_usage(r.provider).calls_reserved, 2);
        p.authorize_provider(grant(
            r.provider,
            r.endpoint.clone(),
            Sensitivity::Restricted,
            10,
            12,
        ))
        .unwrap();
        assert_eq!(
            p.authorize_and_reserve(&q).unwrap_err(),
            PolicyError::CostQuota
        );
    }
    #[test]
    fn concurrency_retries_and_payload_limits() {
        let (mut p, mut r) = build(Provider::Claude, limits(2, 100, 1));
        authorize(&mut p, &r, 10, 100);
        let q = second(&mut p, &r, "job-b");
        r.estimate.cost_micros = None;
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::InvalidEstimate
        );
        r.estimate.cost_micros = Some(10);
        r.estimate.timeout_seconds = 301;
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::DeadlineLimit
        );
        r.estimate.timeout_seconds = 30;
        r.estimate.input_bytes = 1;
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::InvalidEstimate
        );
        r.estimate.input_bytes = 256_001;
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::InputLimit
        );
        r.estimate.input_bytes = 100;
        r.estimate.output_bytes = 256_001;
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::OutputLimit
        );
        r.estimate.output_bytes = 200;
        let a = p.authorize_and_reserve(&r).unwrap();
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::DuplicateReservation
        );
        assert_eq!(
            p.authorize_and_reserve(&q).unwrap_err(),
            PolicyError::ConcurrencyLimit
        );
        p.cancel_unstarted(&a).unwrap();
        let b = p.authorize_and_reserve(&q).unwrap();
        p.cancel_unstarted(&b).unwrap();
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::CallQuota
        );
    }
    #[test]
    fn unknown_and_overestimated_expenses_never_become_credits() {
        let (mut p, r) = build(Provider::Api, limits(10, 20, 2));
        authorize(&mut p, &r, 10, 100);
        let a = p.authorize_and_reserve(&r).unwrap();
        p.activate(&a).unwrap();
        assert_eq!(p.settle(&a, Some(30)).unwrap(), Settlement::OverEstimate);
        assert_eq!(p.usage().cost_spent_micros, 30);
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::CostQuota
        );
        let (mut p, r) = build(Provider::WorkBuddy, limits(10, 100, 2));
        authorize(&mut p, &r, 10, 100);
        let a = p.authorize_and_reserve(&r).unwrap();
        p.activate(&a).unwrap();
        assert_eq!(p.settle(&a, None).unwrap(), Settlement::UnknownActualHeld);
        assert!(p.cost_unknown());
        assert_eq!(p.usage().cost_spent_micros, 10);
        assert_eq!(
            p.authorize_and_reserve(&r).unwrap_err(),
            PolicyError::CostQuota
        );
    }
}
