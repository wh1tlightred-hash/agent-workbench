//! Direct, opt-in Rust HTTP implementation of the core provider transport trait.
//!
//! This crate is not wired to the desktop or demo application. It accepts only
//! already-approved `HttpRequest` and `TransportPolicy` from the trusted core.
//! No URL discovery, credentials, application state, or real API test lives here.
#![forbid(unsafe_code)]

use agent_workbench::provider::{
    BodySink, Cancellation, ConnectionSecurity, HttpRequest, MediaType, ResponseHead, Transport,
    TransportFailure, TransportPolicy,
};
use reqwest::{
    Client, Response, Url,
    header::{self, HeaderMap, HeaderValue},
};
use std::{
    error::Error,
    fmt,
    net::{IpAddr, SocketAddr},
    time::{Duration, Instant},
};

const CANCEL_POLL: Duration = Duration::from_millis(20);
const MAX_RECEIVED_BODY: usize = 2_000_000;
type Result<T> = std::result::Result<T, TransportFailure>;

/// Stateless, one-shot client factory. Fresh client/runtime per call, no shared
/// credentials, cookies or sockets, and no tunable trust/proxy/redirect options.
/// Invoke on a dedicated synchronous execution worker, not inside another Tokio
/// runtime; the timer/cancellation boundary owns all its asynchronous work.
#[derive(Default)]
pub struct HttpTransport {
    // Only unit tests can insert a generated local test CA. Production builds
    // always use the pinned public WebPKI roots and never alter trust.
    #[cfg(test)]
    test_root: Option<reqwest::Certificate>,
}
impl HttpTransport {
    pub fn new() -> Self {
        Self::default()
    }
}
impl fmt::Debug for HttpTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("HttpTransport(direct, verified, no redirects/retries/proxy)")
    }
}

fn signals(policy: TransportPolicy, cancel: &Cancellation) -> Result<()> {
    if cancel.is_cancelled() {
        Err(TransportFailure::Cancelled)
    } else if Instant::now() >= policy.deadline() {
        Err(TransportFailure::Timeout)
    } else {
        Ok(())
    }
}

/// Validate again at the actual transport boundary. In particular, `Url` may
/// normalize an obscure numeric spelling into an IPv4 literal. Exact canonical
/// equality rejects userinfo, fragments, URL rewriting, and confusing forms.
/// HTTP deliberately does not support "localhost" or hostnames: a direct
/// numeric socket address plus disabled proxies makes the destination a
/// literal loopback *before* any Authorization bytes are written.
fn validate_destination(
    raw: &str,
    security: ConnectionSecurity,
) -> Result<(Url, Option<SocketAddr>)> {
    let url = Url::parse(raw).map_err(|_| TransportFailure::PeerRejected)?;
    if url.as_str() != raw
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.path().ends_with("/chat/completions")
    {
        return Err(TransportFailure::PeerRejected);
    }
    match (url.scheme(), security) {
        ("https", ConnectionSecurity::HttpsVerified) => Ok((url, None)),
        ("http", ConnectionSecurity::HttpVerifiedLoopback) => {
            let host = url.host_str().ok_or(TransportFailure::PeerRejected)?;
            let raw_ip = host
                .strip_prefix('[')
                .and_then(|h| h.strip_suffix(']'))
                .unwrap_or(host);
            let ip: IpAddr = raw_ip.parse().map_err(|_| TransportFailure::PeerRejected)?;
            if !ip.is_loopback() {
                return Err(TransportFailure::PeerRejected);
            }
            let port = url
                .port_or_known_default()
                .ok_or(TransportFailure::PeerRejected)?;
            Ok((url, Some(SocketAddr::new(ip, port))))
        }
        _ => Err(TransportFailure::PeerRejected),
    }
}

fn checked_policy(policy: TransportPolicy, body: &BodySink) -> Result<()> {
    if policy.follow_redirects()
        || policy.allow_proxy()
        || policy.allow_retries()
        || policy.accept_compressed_response()
        || policy.max_response_bytes() == 0
        || policy.max_response_bytes() > MAX_RECEIVED_BODY
        || body.remaining() != policy.max_response_bytes()
    {
        return Err(TransportFailure::PeerRejected);
    }
    Ok(())
}

fn classify(error: reqwest::Error) -> TransportFailure {
    // Never propagate reqwest errors, URLs or a remote response/header.
    if error.is_timeout() {
        return TransportFailure::Timeout;
    }
    if error.is_redirect() {
        return TransportFailure::RedirectRejected;
    }
    // Use typed Rustls errors only, not TLS keyword guesses in remote text.
    let mut chain: Option<&(dyn Error + 'static)> = Some(&error);
    // Hyper's connector may wrap Rustls in nested std::io::Errors whose
    // Error::source skips/omits the inner wrapper. Walk get_ref explicitly.
    for _ in 0..16 {
        let Some(e) = chain else { break };
        if e.downcast_ref::<rustls::Error>().is_some() {
            return TransportFailure::TlsRejected;
        }
        chain = if let Some(io) = e.downcast_ref::<std::io::Error>() {
            io.get_ref()
                .map(|inner| inner as &(dyn Error + 'static))
                .or_else(|| e.source())
        } else {
            e.source()
        };
    }
    TransportFailure::Unavailable
}

fn media_type(headers: &HeaderMap) -> MediaType {
    let mut values = headers.get_all(header::CONTENT_TYPE).iter();
    let Some(value) = values.next() else {
        return MediaType::Missing;
    };
    if values.next().is_some() {
        return MediaType::Other;
    }
    let Ok(value) = value.to_str() else {
        return MediaType::Other;
    };
    let mut params = value.split(';');
    if !params
        .next()
        .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    {
        return MediaType::Other;
    }
    let mut charset_seen = false;
    for p in params {
        let Some((name, raw)) = p.split_once('=') else {
            return MediaType::Other;
        };
        if charset_seen || !name.trim().eq_ignore_ascii_case("charset") {
            return MediaType::Other;
        }
        let raw = raw.trim();
        let val = raw
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(raw);
        if !val.eq_ignore_ascii_case("utf-8") {
            return MediaType::Other;
        }
        charset_seen = true;
    }
    MediaType::Json
}
fn identity_encoding(headers: &HeaderMap) -> bool {
    let mut values = headers.get_all(header::CONTENT_ENCODING).iter();
    let Some(v) = values.next() else { return true };
    values.next().is_none()
        && v.to_str()
            .is_ok_and(|s| s.trim().eq_ignore_ascii_case("identity"))
}

async fn cancellation_poll(cancel: &Cancellation) {
    loop {
        if cancel.is_cancelled() {
            return;
        }
        tokio::time::sleep(CANCEL_POLL).await;
    }
}

impl HttpTransport {
    fn client(&self, security: ConnectionSecurity, remaining: Duration) -> Result<Client> {
        let builder = Client::builder()
            .use_rustls_tls()
            .tls_built_in_root_certs(false)
            .tls_built_in_webpki_certs(true)
            .min_tls_version(reqwest::tls::Version::TLS_1_2)
            .https_only(security == ConnectionSecurity::HttpsVerified)
            .tls_sni(true)
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .retry(reqwest::retry::never())
            .no_proxy()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .http1_only()
            .pool_max_idle_per_host(0)
            .connection_verbose(false)
            .hickory_dns(true)
            .connect_timeout(remaining)
            .timeout(remaining);
        #[cfg(test)]
        let builder = if let Some(root) = &self.test_root {
            builder.add_root_certificate(root.clone())
        } else {
            builder
        };
        builder.build().map_err(classify)
    }
    async fn exchange(
        &self,
        request: &HttpRequest<'_>,
        policy: TransportPolicy,
        cancel: &Cancellation,
        body: &mut BodySink,
        url: Url,
        loopback: Option<SocketAddr>,
    ) -> Result<ResponseHead> {
        signals(policy, cancel)?;
        let client = self.client(policy.security(), policy.remaining())?;
        let mut builder = client
            .post(url.clone())
            .header(header::CONTENT_TYPE, request.content_type())
            .header(header::ACCEPT, request.accept())
            .header(header::ACCEPT_ENCODING, request.accept_encoding())
            .header(header::CONNECTION, "close")
            .body(request.body().to_vec());
        if let Some(secret) = request.authorization() {
            let mut value =
                HeaderValue::from_str(secret).map_err(|_| TransportFailure::PeerRejected)?;
            value.set_sensitive(true);
            builder = builder.header(header::AUTHORIZATION, value);
        }
        signals(policy, cancel)?;
        let response = builder.send().await.map_err(classify)?;
        signals(policy, cancel)?;
        // Defense-in-depth post-connect assertion; literal loopback and no
        // proxies already prevented writing credentials to a nonloopback peer.
        if response.url() != &url
            || loopback.is_some_and(|expected| response.remote_addr() != Some(expected))
        {
            return Err(TransportFailure::PeerRejected);
        }
        Self::read_response(response, policy, cancel, body).await
    }
    async fn read_response(
        mut response: Response,
        policy: TransportPolicy,
        cancel: &Cancellation,
        body: &mut BodySink,
    ) -> Result<ResponseHead> {
        let status = response.status().as_u16();
        if (300..400).contains(&status) {
            return Err(TransportFailure::RedirectRejected);
        }
        if !(100..600).contains(&status) {
            return Err(TransportFailure::Unavailable);
        }
        let media_type = media_type(response.headers());
        let head = ResponseHead { status, media_type };
        if status != 200 || media_type != MediaType::Json {
            return Ok(head);
        }
        if !identity_encoding(response.headers()) {
            return Err(TransportFailure::Unavailable);
        }
        if response
            .content_length()
            .is_some_and(|n| n > body.remaining() as u64)
        {
            return Err(TransportFailure::BodyLimit);
        }
        loop {
            signals(policy, cancel)?;
            match response.chunk().await.map_err(classify)? {
                Some(chunk) => {
                    signals(policy, cancel)?;
                    body.append(&chunk)?;
                }
                None => break,
            }
        }
        signals(policy, cancel)?;
        Ok(head)
    }
}

impl Transport for HttpTransport {
    fn send(
        &mut self,
        request: &HttpRequest<'_>,
        policy: TransportPolicy,
        cancel: &Cancellation,
        body: &mut BodySink,
    ) -> Result<ResponseHead> {
        signals(policy, cancel)?;
        checked_policy(policy, body)?;
        let (url, loopback) = validate_destination(request.url(), policy.security())?;
        if tokio::runtime::Handle::try_current().is_ok() {
            return Err(TransportFailure::Unavailable);
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| TransportFailure::Unavailable)?;
        let result = runtime.block_on(async {
            let deadline = tokio::time::Instant::from_std(policy.deadline());
            tokio::select! {biased;
                _=cancellation_poll(cancel)=>Err(TransportFailure::Cancelled),
                _=tokio::time::sleep_until(deadline)=>Err(TransportFailure::Timeout),
                result=self.exchange(request,policy,cancel,body,url,loopback)=>result,
            }
        });
        drop(runtime);
        signals(policy, cancel)?;
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_workbench::{
        context::{ContextAccess, ContextCatalog, ContextRequest, GoalInput, VerifiedContext},
        policy::{
            ApiAuthMode, ApiEndpoint, Capability, Estimate, ExecutionPlan, ExecutionRequest,
            Limits, MemberGrant, ProjectPolicy, Provider, ProviderGrant, Sensitivity,
            SourceVersion, TaskGrant, UsageLimit,
        },
        provider::{
            DispatchStage, Failure, ProviderError, ScopedCredential, TextResponse, invoke_api,
        },
        scheduler::Step,
    };
    use serde_json::{Value, json};
    use std::{
        io::{self, Read, Write},
        net::{TcpListener, TcpStream},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicUsize, Ordering},
        },
        thread,
    };
    const DUMMY_SECRET: &str = "synthetic-local-test-token-7138";
    const REPLACEMENT_SECRET: &str = "synthetic-reenrolled-token-9315";
    fn key() -> SourceVersion {
        SourceVersion {
            id: "source".into(),
            version: "v1".into(),
        }
    }
    fn synthetic_catalog() -> ContextCatalog {
        let mut catalog = ContextCatalog::new("local-test", "goal").unwrap();
        catalog
            .register_common_goal_input(
                key(),
                GoalInput {
                    goal: "Synthetic provider QA".into(),
                    acceptance: "Text only".into(),
                    request: "synthetic public context".into(),
                },
                Sensitivity::Public,
            )
            .unwrap();
        catalog
    }
    fn prepared(catalog: &ContextCatalog, attempt: u32) -> VerifiedContext {
        let request = ContextRequest {
            project_id: "local-test".into(),
            goal_id: "goal".into(),
            member_id: "member".into(),
            step: Step::Work,
            input: key(),
            materials: vec![],
            upstream: vec![],
        };
        let access = ContextAccess {
            project_id: "local-test".into(),
            goal_id: "goal".into(),
            member_id: "member".into(),
            max_sensitivity: Sensitivity::Public,
            allowed_materials: Default::default(),
        };
        catalog
            .prepare_attempt(&request, &access, "task", attempt)
            .unwrap()
    }
    fn request_of(plan: &ExecutionPlan) -> ExecutionRequest {
        ExecutionRequest {
            project_id: plan.project_id().into(),
            goal_id: plan.goal_id().into(),
            task_id: plan.task_id().into(),
            member_id: plan.member_id().into(),
            provider: plan.provider(),
            endpoint: plan.endpoint().cloned(),
            model: plan.model().into(),
            capabilities: plan.capabilities().clone(),
            sources: plan.sources().iter().map(|m| m.key.clone()).collect(),
            estimate: plan.estimate(),
        }
    }
    fn fixture(
        endpoint: &str,
        output_bytes: u64,
        timeout: u32,
    ) -> (ProjectPolicy, ExecutionPlan, ScopedCredential) {
        let (p, plan, credential, _) =
            fixture_with_mode(endpoint, output_bytes, timeout, ApiAuthMode::Bearer);
        (p, plan, credential)
    }
    fn fixture_with_mode(
        endpoint: &str,
        output_bytes: u64,
        timeout: u32,
        mode: ApiAuthMode,
    ) -> (
        ProjectPolicy,
        ExecutionPlan,
        ScopedCredential,
        ContextCatalog,
    ) {
        let endpoint = ApiEndpoint::parse(endpoint).unwrap();
        let limits = UsageLimit {
            calls: 3,
            cost_micros: 100,
        };
        let mut p = ProjectPolicy::new(
            "local-test",
            Limits {
                usage: limits,
                ..Limits::default()
            },
        )
        .unwrap();
        let caps = [Capability::GenerateText]
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        p.authorize_provider(ProviderGrant {
            provider: Provider::Api,
            endpoint: Some(endpoint.clone()),
            api_auth: Some(mode),
            max_sensitivity: Sensitivity::Public,
            usage: limits,
        })
        .unwrap();
        p.set_member(MemberGrant {
            id: "member".into(),
            provider: Provider::Api,
            model: "synthetic-model".into(),
            capabilities: caps.clone(),
            max_sensitivity: Sensitivity::Public,
        })
        .unwrap();
        let catalog = synthetic_catalog();
        p.register_catalog_source(catalog.source_registration(&key()).unwrap())
            .unwrap();
        p.set_task(TaskGrant {
            id: "task".into(),
            goal_id: "goal".into(),
            member_id: "member".into(),
            capabilities: caps.clone(),
            sources: [key()].into_iter().collect(),
            max_sensitivity: Sensitivity::Public,
        })
        .unwrap();
        let plan = p
            .authorize_context_and_reserve(
                &ExecutionRequest {
                    project_id: "local-test".into(),
                    goal_id: "goal".into(),
                    task_id: "task".into(),
                    member_id: "member".into(),
                    provider: Provider::Api,
                    endpoint: Some(endpoint),
                    model: "synthetic-model".into(),
                    capabilities: caps,
                    sources: vec![key()],
                    estimate: Estimate {
                        input_bytes: 1024,
                        output_bytes,
                        timeout_seconds: timeout,
                        cost_micros: Some(5),
                    },
                },
                Step::Work,
                1,
                prepared(&catalog, 1),
            )
            .unwrap();
        let scope = p.api_credential_scope("member").unwrap();
        let cred = match mode {
            ApiAuthMode::Bearer => ScopedCredential::bearer(scope, DUMMY_SECRET.into()),
            ApiAuthMode::Anonymous => ScopedCredential::anonymous(scope),
        }
        .unwrap();
        (p, plan, cred, catalog)
    }
    fn invoke_with(
        endpoint: &str,
        output_bytes: u64,
        timeout: u32,
        tx: &mut HttpTransport,
        cancel: &Cancellation,
    ) -> std::result::Result<TextResponse, Failure> {
        let (mut p, plan, credential) = fixture(endpoint, output_bytes, timeout);
        invoke_api(&mut p, &plan, 16, &credential, tx, cancel)
    }
    fn invoke(
        endpoint: &str,
        output_bytes: u64,
        timeout: u32,
    ) -> std::result::Result<TextResponse, Failure> {
        invoke_with(
            endpoint,
            output_bytes,
            timeout,
            &mut HttpTransport::new(),
            &Cancellation::new(),
        )
    }
    fn after(kind: ProviderError) -> Failure {
        Failure {
            kind,
            stage: DispatchStage::Activated,
        }
    }
    fn before(kind: ProviderError) -> Failure {
        Failure {
            kind,
            stage: DispatchStage::BeforeActivation,
        }
    }
    fn raw_ok() -> Vec<u8> {
        serde_json::to_vec(&json!({"choices":[{"index":0,"message":{"role":"assistant","content":"synthetic-ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":4,"completion_tokens":2,"total_tokens":6}})).unwrap()
    }
    fn content_response(status: &str, headers: &str, body: &[u8]) -> Vec<u8> {
        let mut response = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n{headers}\r\n",
            body.len()
        )
        .into_bytes();
        response.extend_from_slice(body);
        response
    }
    fn ok_response() -> Vec<u8> {
        content_response(
            "200 OK",
            "Content-Type: application/json; charset=UTF-8\r\n",
            &raw_ok(),
        )
    }
    #[derive(Clone, Debug)]
    struct Seen {
        post_ok: bool,
        auth_count: usize,
        auth_ok: bool,
        replacement_auth_ok: bool,
        key_in_body: bool,
        model_ok: bool,
        identity: bool,
        context_ok: bool,
    }
    // Synthetic fixture diagnostics contain only a static stage and portable
    // I/O error kind. Never capture raw headers, bodies or TLS error messages.
    type FixtureIssue = (&'static str, Option<io::ErrorKind>);
    fn receive(stream: &mut impl Read) -> std::result::Result<Seen, FixtureIssue> {
        let mut header_buf = Vec::new();
        let mut byte = [0; 1];
        while !header_buf.ends_with(b"\r\n\r\n") {
            if header_buf.len() >= 32768 {
                return Err(("header-limit", None));
            }
            stream
                .read_exact(&mut byte)
                .map_err(|e| ("read-header", Some(e.kind())))?;
            header_buf.push(byte[0]);
        }
        let head = std::str::from_utf8(&header_buf).map_err(|_| ("header-format", None))?;
        let mut lines = head.split("\r\n");
        let post_ok = lines
            .next()
            .ok_or(("missing-start-line", None))?
            .eq("POST /v1/chat/completions HTTP/1.1");
        let mut auth_count = 0;
        let mut auth_ok = false;
        let mut replacement_auth_ok = false;
        let mut length = None;
        let mut identity = false;
        for line in lines.filter(|s| !s.is_empty()) {
            let (name, value) = line.split_once(':').ok_or(("header-format", None))?;
            let value = value.trim();
            if name.eq_ignore_ascii_case("authorization") {
                auth_count += 1;
                auth_ok = value == format!("Bearer {DUMMY_SECRET}");
                replacement_auth_ok = value == format!("Bearer {REPLACEMENT_SECRET}");
            }
            if name.eq_ignore_ascii_case("content-length") {
                length = value.parse::<usize>().ok();
            }
            if name.eq_ignore_ascii_case("accept-encoding") {
                identity = value.eq_ignore_ascii_case("identity");
            }
        }
        let len = length.ok_or(("missing-content-length", None))?;
        if len > 32768 {
            return Err(("body-limit", None));
        }
        let mut body = vec![0; len];
        stream
            .read_exact(&mut body)
            .map_err(|e| ("read-body", Some(e.kind())))?;
        let text = String::from_utf8_lossy(&body);
        let key_in_body = text.contains(DUMMY_SECRET) || text.contains(REPLACEMENT_SECRET);
        let value: Value = serde_json::from_slice(&body).map_err(|_| ("body-format", None))?;
        let model_ok = value["model"] == "synthetic-model";
        let expected = prepared(&synthetic_catalog(), 1);
        let context_ok = value["messages"].as_array().is_some_and(|messages| {
            messages.len() == 2
                && messages[0]["role"] == "system"
                && messages[1]["role"] == "user"
                && messages[1]["content"].as_str() == Some(expected.payload())
                && value.get("tools").is_none()
                && value.get("functions").is_none()
                && value["stream"] == false
                && value["max_tokens"] == 16
        });
        Ok(Seen {
            post_ok,
            auth_count,
            auth_ok,
            replacement_auth_ok,
            key_in_body,
            model_ok,
            identity,
            context_ok,
        })
    }
    trait ReadWrite: Read + Write {}
    impl<T: Read + Write> ReadWrite for T {}

    fn configure_mock_stream(stream: &TcpStream) {
        // The listener is nonblocking so the test thread can shut down
        // promptly. Winsock accept inherits the listener's socket properties;
        // Linux accept need not inherit O_NONBLOCK. Normalize the accepted
        // stream before using synchronous Read/Write (including Rustls).
        // Read/write timeouts bound the blocking I/O; setting a timeout alone
        // does not turn off nonblocking mode.
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(1)))
            .unwrap();
    }
    struct Server {
        address: SocketAddr,
        seen: Arc<Mutex<Vec<Seen>>>,
        issues: Arc<Mutex<Vec<FixtureIssue>>>,
        connections: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }
    impl Server {
        fn spawn(steps: Vec<(Duration, Vec<u8>)>, tls: Option<Arc<rustls::ServerConfig>>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let done = stop.clone();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let records = seen.clone();
            let issues = Arc::new(Mutex::new(Vec::new()));
            let errors = issues.clone();
            let connections = Arc::new(AtomicUsize::new(0));
            let active = connections.clone();
            let handle = thread::spawn(move || {
                while !done.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            active.fetch_add(1, Ordering::AcqRel);
                            configure_mock_stream(&stream);
                            let mut stream: Box<dyn ReadWrite> = if let Some(conf) = &tls {
                                let conn = rustls::ServerConnection::new(conf.clone()).unwrap();
                                Box::new(rustls::StreamOwned::new(conn, stream))
                            } else {
                                Box::new(stream)
                            };
                            match receive(&mut stream) {
                                Ok(record) => {
                                    records.lock().unwrap().push(record);
                                    for (delay, bytes) in &steps {
                                        let until = Instant::now() + *delay;
                                        while !done.load(Ordering::Acquire)
                                            && Instant::now() < until
                                        {
                                            thread::sleep(Duration::from_millis(3));
                                        }
                                        if done.load(Ordering::Acquire) {
                                            break;
                                        }
                                        if let Err(e) =
                                            stream.write_all(bytes).and_then(|()| stream.flush())
                                        {
                                            let mut issues = errors.lock().unwrap();
                                            if issues.len() < 16 {
                                                issues.push(("write-reply", Some(e.kind())));
                                            }
                                            break;
                                        }
                                    }
                                }
                                Err(issue) => {
                                    let mut issues = errors.lock().unwrap();
                                    if issues.len() < 16 {
                                        issues.push(issue);
                                    }
                                }
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(3))
                        }
                        Err(e) => {
                            let mut issues = errors.lock().unwrap();
                            if issues.len() < 16 {
                                issues.push(("accept", Some(e.kind())));
                            }
                            break;
                        }
                    }
                }
            });
            Self {
                address,
                seen,
                issues,
                connections,
                stop,
                handle: Some(handle),
            }
        }
        fn http(response: Vec<u8>) -> Self {
            Self::spawn(vec![(Duration::ZERO, response)], None)
        }
        fn endpoint(&self, protocol: &str) -> String {
            format!("{protocol}://{}/v1", self.address)
        }
        fn count(&self) -> usize {
            self.connections.load(Ordering::Acquire)
        }
        fn expect_response(
            &self,
            response: std::result::Result<TextResponse, Failure>,
        ) -> TextResponse {
            response.unwrap_or_else(|failure| {
                panic!("synthetic transport failed: {failure:?}; connections: {}; fixture issues: {:?}",self.count(),self.issues.lock().unwrap())
            })
        }
        fn assert_single_secret_delivery(&self) {
            let seen = self.seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert!(seen[0].post_ok);
            assert_eq!(seen[0].auth_count, 1);
            assert!(seen[0].auth_ok);
            assert!(!seen[0].key_in_body);
            assert!(seen[0].model_ok);
            assert!(seen[0].identity);
            assert!(seen[0].context_ok);
            assert_eq!(self.count(), 1);
        }
    }
    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(handle) = self.handle.take() {
                handle.join().unwrap();
            }
        }
    }
    #[test]
    fn configure_mock_stream_normalizes_nonblocking_socket() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut accepted, _) = listener.accept().unwrap();
        // Force the inherited Winsock-style state on every platform. No data
        // is written until after the reader attempts to read. Without explicit
        // normalization this can fail with WouldBlock instead of waiting.
        accepted.set_nonblocking(true).unwrap();
        let mut byte = [0];
        assert_eq!(
            accepted.read_exact(&mut byte).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        configure_mock_stream(&accepted);
        let writer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            client.write_all(b"x").unwrap();
        });
        assert!(accepted.read_exact(&mut byte).is_ok());
        writer.join().unwrap();
        assert_eq!(byte, [b'x']);
    }
    #[test]
    fn accepted_mock_connection_waits_for_delayed_request_bytes() {
        let server = Server::http(ok_response());
        let mut client = TcpStream::connect(server.address).unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
            .set_write_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let start = Instant::now();
        while server.count() == 0 && start.elapsed() < Duration::from_secs(2) {
            thread::sleep(Duration::from_millis(3));
        }
        assert_eq!(server.count(), 1);
        // The server has accepted this socket but has not received an HTTP
        // request. A blocking reader must tolerate the normal idle interval.
        thread::sleep(Duration::from_millis(100));
        let expected = prepared(&synthetic_catalog(), 1);
        let body = serde_json::to_vec(&json!({
            "model": "synthetic-model",
            "stream": false,
            "max_tokens": 16,
            "messages": [
                {"role":"system","content":"synthetic"},
                {"role":"user","content":expected.payload()}
            ]
        }))
        .unwrap();
        let header = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nAccept-Encoding: identity\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            server.address,
            DUMMY_SECRET,
            body.len(),
        );
        assert!(client.write_all(header.as_bytes()).is_ok());
        // Delay the entity body separately; mock read_exact must also wait.
        thread::sleep(Duration::from_millis(30));
        assert!(client.write_all(&body).is_ok());
        let mut response = Vec::new();
        assert!(client.read_to_end(&mut response).is_ok());
        assert!(response.starts_with(b"HTTP/1.1 200 OK\r\n"));
        server.assert_single_secret_delivery();
    }
    #[test]
    fn direct_http_synthetic_and_bearer_only_to_exact_literal_peer() {
        let server = Server::http(ok_response());
        let response = server.expect_response(invoke(&server.endpoint("http"), 128, 3));
        assert_eq!(response.text(), "synthetic-ok");
        server.assert_single_secret_delivery();
        assert!(!format!("{response:?}").contains(DUMMY_SECRET));
        let count = server.count();
        let endpoint = format!("http://localhost:{}/v1", server.address.port());
        assert_eq!(
            invoke(&endpoint, 128, 3).unwrap_err(),
            after(ProviderError::ConnectionPolicyRejected)
        );
        assert_eq!(server.count(), count);
    }
    #[test]
    fn reject_ambiguous_nonloopback_and_downgrades_without_dns() {
        for raw in [
            "http://localhost/v1/chat/completions",
            "http://2130706433/v1/chat/completions",
            "http://127.0.0.01/v1/chat/completions",
            "http://10.0.0.1/v1/chat/completions",
            "http://[::ffff:127.0.0.1]/v1/chat/completions",
            "http://u:p@127.0.0.1/v1/chat/completions",
            "http://127.0.0.1/v1/chat/completions?secret=x",
        ] {
            assert!(validate_destination(raw, ConnectionSecurity::HttpVerifiedLoopback).is_err());
        }
        assert!(
            validate_destination(
                "http://127.0.0.1/v1/chat/completions",
                ConnectionSecurity::HttpsVerified
            )
            .is_err()
        );
        assert!(
            validate_destination(
                "https://127.0.0.1/v1/chat/completions",
                ConnectionSecurity::HttpVerifiedLoopback
            )
            .is_err()
        );
        assert_eq!(
            validate_destination(
                "http://[::1]:8123/v1/chat/completions",
                ConnectionSecurity::HttpVerifiedLoopback
            )
            .unwrap()
            .1,
            Some("[::1]:8123".parse().unwrap())
        );
    }
    #[test]
    fn redirect_target_never_received_and_status_not_retried() {
        let target = Server::http(ok_response());
        let response = content_response(
            "307 Temporary Redirect",
            &format!("Location: {}/chat/completions\r\n", target.endpoint("http")),
            b"",
        );
        let first = Server::http(response);
        assert_eq!(
            invoke(&first.endpoint("http"), 128, 3).unwrap_err(),
            after(ProviderError::RedirectRejected)
        );
        first.assert_single_secret_delivery();
        thread::sleep(Duration::from_millis(50));
        assert_eq!(target.count(), 0);
        for (status, error) in [
            ("429 Too Many Requests", ProviderError::RateLimited),
            ("503 Unavailable", ProviderError::ServerError),
            ("401 Unauthorized", ProviderError::AuthenticationFailed),
        ] {
            let server = Server::http(content_response(
                status,
                "Content-Type: application/json\r\n",
                DUMMY_SECRET.as_bytes(),
            ));
            let e = invoke(&server.endpoint("http"), 128, 3).unwrap_err();
            assert_eq!(e, after(error));
            assert!(!format!("{e:?} {e}").contains(DUMMY_SECRET));
            server.assert_single_secret_delivery();
        }
    }
    #[test]
    fn reject_status_media_compression_limits_and_truncated_body() {
        for (header, kind) in [
            ("Content-Type: text/html\r\n", ProviderError::WrongMediaType),
            (
                "Content-Type: application/json; charset=latin1\r\n",
                ProviderError::WrongMediaType,
            ),
            (
                "Content-Type: application/json\r\nContent-Type: text/html\r\n",
                ProviderError::WrongMediaType,
            ),
            (
                "Content-Type: application/json\r\nContent-Encoding: gzip\r\n",
                ProviderError::TransportUnavailable,
            ),
        ] {
            let server = Server::http(content_response("200 OK", header, &raw_ok()));
            assert_eq!(
                invoke(&server.endpoint("http"), 128, 3).unwrap_err(),
                after(kind)
            );
        }
        let oversized=Server::http(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100000000\r\nConnection: close\r\n\r\n".to_vec());
        assert_eq!(
            invoke(&oversized.endpoint("http"), 128, 3).unwrap_err(),
            after(ProviderError::ResponseTooLarge)
        );
        let mut chunked=b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
        for _ in 0..3 {
            chunked.extend_from_slice(b"2000\r\n");
            chunked.extend_from_slice(&[b'x'; 8192]);
            chunked.extend_from_slice(b"\r\n");
        }
        chunked.extend_from_slice(b"0\r\n\r\n");
        let server = Server::http(chunked);
        assert_eq!(
            invoke(&server.endpoint("http"), 128, 3).unwrap_err(),
            after(ProviderError::ResponseTooLarge)
        );
        let bad = Server::http(b"HTTP/1.1 xyz BAD\r\n\r\n".to_vec());
        assert_eq!(
            invoke(&bad.endpoint("http"), 128, 3).unwrap_err(),
            after(ProviderError::TransportUnavailable)
        );
        let truncated=Server::http(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{}".to_vec());
        assert_eq!(
            invoke(&truncated.endpoint("http"), 128, 3).unwrap_err(),
            after(ProviderError::TransportUnavailable)
        );
    }
    const PARTIAL: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n2\r\n{\"\r\n";
    #[test]
    fn timeout_covers_headers_and_cancellation_interrupts_stream() {
        let slow = Server::spawn(vec![(Duration::from_millis(1400), ok_response())], None);
        let start = Instant::now();
        assert_eq!(
            invoke(&slow.endpoint("http"), 128, 1).unwrap_err(),
            after(ProviderError::Timeout)
        );
        assert!(start.elapsed() < Duration::from_millis(1800));
        let hanging = Server::spawn(
            vec![
                (Duration::ZERO, PARTIAL.to_vec()),
                (Duration::from_millis(1300), b"0\r\n\r\n".to_vec()),
            ],
            None,
        );
        let seen = hanging.seen.clone();
        let c = Cancellation::new();
        let c2 = c.clone();
        let worker = thread::spawn(move || {
            let started = Instant::now();
            while seen.lock().unwrap().is_empty() && started.elapsed() < Duration::from_secs(1) {
                thread::sleep(Duration::from_millis(5));
            }
            thread::sleep(Duration::from_millis(30));
            c2.cancel();
        });
        let start = Instant::now();
        assert_eq!(
            invoke_with(
                &hanging.endpoint("http"),
                128,
                3,
                &mut HttpTransport::new(),
                &c
            )
            .unwrap_err(),
            after(ProviderError::Cancelled)
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        worker.join().unwrap();
        hanging.assert_single_secret_delivery();
        let pre = Cancellation::new();
        pre.cancel();
        let unvisited = Server::http(ok_response());
        assert_eq!(
            invoke_with(
                &unvisited.endpoint("http"),
                128,
                3,
                &mut HttpTransport::new(),
                &pre
            )
            .unwrap_err()
            .kind,
            ProviderError::Cancelled
        );
        assert_eq!(unvisited.count(), 0);
    }
    #[test]
    fn revoked_plan_never_connects_and_body_has_absolute_deadline() {
        let server = Server::http(ok_response());
        let (mut policy, plan, credential) = fixture(&server.endpoint("http"), 128, 3);
        policy.revoke_provider(Provider::Api).unwrap();
        assert_eq!(
            invoke_api(
                &mut policy,
                &plan,
                16,
                &credential,
                &mut HttpTransport::new(),
                &Cancellation::new()
            )
            .unwrap_err(),
            before(ProviderError::PolicyDenied)
        );
        assert_eq!(server.count(), 0);
        let slow = Server::spawn(
            vec![
                (Duration::ZERO, PARTIAL.to_vec()),
                (Duration::from_millis(1400), b"0\r\n\r\n".to_vec()),
            ],
            None,
        );
        let start = Instant::now();
        assert_eq!(
            invoke(&slow.endpoint("http"), 128, 1).unwrap_err(),
            after(ProviderError::Timeout)
        );
        assert!(start.elapsed() < Duration::from_millis(1800));
    }
    #[test]
    fn revoked_and_regranted_endpoint_blocks_cached_key_without_a_connection() {
        let server = Server::http(ok_response());
        let (mut p, old_plan, stale, catalog) =
            fixture_with_mode(&server.endpoint("http"), 128, 3, ApiAuthMode::Bearer);
        let request = request_of(&old_plan);
        p.revoke_provider(Provider::Api).unwrap();
        p.cancel_unstarted(&old_plan).unwrap();
        p.authorize_provider(ProviderGrant {
            provider: Provider::Api,
            endpoint: request.endpoint.clone(),
            api_auth: Some(ApiAuthMode::Bearer),
            max_sensitivity: Sensitivity::Public,
            usage: UsageLimit {
                calls: 3,
                cost_micros: 100,
            },
        })
        .unwrap();
        let plan = p
            .authorize_context_and_reserve(&request, Step::Work, 2, prepared(&catalog, 2))
            .unwrap();
        assert_eq!(
            invoke_api(
                &mut p,
                &plan,
                16,
                &stale,
                &mut HttpTransport::new(),
                &Cancellation::new()
            )
            .unwrap_err(),
            before(ProviderError::CredentialScope)
        );
        assert_eq!(server.count(), 0);
        let fresh = ScopedCredential::bearer(
            p.api_credential_scope("member").unwrap(),
            REPLACEMENT_SECRET.into(),
        )
        .unwrap();
        assert_eq!(
            server
                .expect_response(invoke_api(
                    &mut p,
                    &plan,
                    16,
                    &fresh,
                    &mut HttpTransport::new(),
                    &Cancellation::new()
                ))
                .text(),
            "synthetic-ok"
        );
        let seen = server.seen.lock().unwrap();
        assert_eq!(server.count(), 1);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].auth_count, 1);
        assert!(
            seen[0].replacement_auth_ok
                && !seen[0].auth_ok
                && !seen[0].key_in_body
                && seen[0].context_ok
        );
    }
    #[test]
    fn explicit_anonymous_mode_omits_authorization_and_rejects_bearer_enrollment() {
        let server = Server::http(ok_response());
        let (mut p, plan, anonymous, _) =
            fixture_with_mode(&server.endpoint("http"), 128, 3, ApiAuthMode::Anonymous);
        assert_eq!(
            ScopedCredential::bearer(
                p.api_credential_scope("member").unwrap(),
                DUMMY_SECRET.into()
            )
            .unwrap_err(),
            ProviderError::CredentialScope
        );
        assert_eq!(
            invoke_api(
                &mut p,
                &plan,
                16,
                &anonymous,
                &mut HttpTransport::new(),
                &Cancellation::new()
            )
            .unwrap()
            .text(),
            "synthetic-ok"
        );
        let seen = server.seen.lock().unwrap();
        assert_eq!(server.count(), 1);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].auth_count, 0);
        assert!(!seen[0].key_in_body && seen[0].context_ok);
    }
    #[test]
    fn metadata_only_plan_cannot_transmit_and_remains_unstarted() {
        let server = Server::http(ok_response());
        let (mut p, prior, credential) = fixture(&server.endpoint("http"), 128, 3);
        let request = request_of(&prior);
        p.cancel_unstarted(&prior).unwrap();
        let plan = p.authorize_and_reserve(&request).unwrap();
        assert_eq!(
            invoke_api(
                &mut p,
                &plan,
                16,
                &credential,
                &mut HttpTransport::new(),
                &Cancellation::new()
            )
            .unwrap_err(),
            before(ProviderError::SourceMismatch)
        );
        assert_eq!(server.count(), 0);
        assert!(p.cancel_unstarted(&plan).is_ok());
    }
    fn local_tls(san: &str) -> (reqwest::Certificate, Arc<rustls::ServerConfig>) {
        use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
        use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let ca_key = KeyPair::generate().unwrap();
        let ca = params.self_signed(&ca_key).unwrap();
        let leaf_key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec![san.into()])
            .unwrap()
            .signed_by(&leaf_key, &ca, &ca_key)
            .unwrap();
        #[allow(deprecated)]
        let crypto = rustls::crypto::ring::default_provider();
        let server = rustls::ServerConfig::builder_with_provider(Arc::new(crypto))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(leaf_key.serialize_der())),
            )
            .unwrap();
        (
            reqwest::Certificate::from_der(ca.der().as_ref()).unwrap(),
            Arc::new(server),
        )
    }
    #[test]
    fn tls_certificate_and_hostname_must_verify_before_authorization() {
        let (root, conf) = local_tls("127.0.0.1");
        let untrusted = Server::spawn(vec![(Duration::ZERO, ok_response())], Some(conf.clone()));
        assert_eq!(
            invoke(&untrusted.endpoint("https"), 128, 3).unwrap_err(),
            after(ProviderError::TlsRejected)
        );
        assert!(untrusted.seen.lock().unwrap().is_empty());
        assert_eq!(untrusted.count(), 1);
        let valid = Server::spawn(vec![(Duration::ZERO, ok_response())], Some(conf));
        assert_eq!(
            valid
                .expect_response(invoke_with(
                    &valid.endpoint("https"),
                    128,
                    3,
                    &mut HttpTransport {
                        test_root: Some(root)
                    },
                    &Cancellation::new()
                ))
                .text(),
            "synthetic-ok"
        );
        valid.assert_single_secret_delivery();
        let (root, conf) = local_tls("localhost");
        let mismatch = Server::spawn(vec![(Duration::ZERO, ok_response())], Some(conf));
        assert_eq!(
            invoke_with(
                &mismatch.endpoint("https"),
                128,
                3,
                &mut HttpTransport {
                    test_root: Some(root)
                },
                &Cancellation::new()
            )
            .unwrap_err(),
            after(ProviderError::TlsRejected)
        );
        assert!(mismatch.seen.lock().unwrap().is_empty());
        assert_eq!(mismatch.count(), 1);
    }
    #[test]
    fn environment_proxy_is_ignored() {
        const CHILD: &str = "AW_HTTP_SYNTHETIC_PROXY_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let target = Server::http(ok_response());
            assert_eq!(
                invoke(&target.endpoint("http"), 128, 3).unwrap().text(),
                "synthetic-ok"
            );
            target.assert_single_secret_delivery();
            return;
        }
        let trap = Server::http(ok_response());
        let url = format!("http://{}", trap.address);
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::environment_proxy_is_ignored",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("HTTP_PROXY", &url)
            .env("http_proxy", &url)
            .env("HTTPS_PROXY", &url)
            .env("https_proxy", &url)
            .env("ALL_PROXY", &url)
            .env("all_proxy", &url)
            .env("NO_PROXY", "")
            .env("no_proxy", "")
            .output()
            .unwrap();
        assert!(output.status.success(), "isolated proxy test failed");
        thread::sleep(Duration::from_millis(50));
        assert_eq!(trap.count(), 0);
    }
}
