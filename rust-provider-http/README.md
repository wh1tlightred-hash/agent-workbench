# Agent Workbench — direct HTTP provider transport preview

This **standalone opt-in Rust library** implements the text-only core's Transport trait. It is not connected to the desktop preview or its demo command, does not load keys, and is not a real-provider acceptance result. Tests use only generated local certificates, literal loopback HTTP/TLS servers and dummy tokens.

## Run the tests

```sh
cargo test --locked
cargo test --offline --locked
cargo fmt --check
cargo clippy --locked --offline --all-targets -- -D warnings
```

The separate lockfile pins the matching core dependency. Review dependency changes before release; successful tests and a lockfile alone do not audit third-party dependencies.

## Boundary and controls

- A trusted host registers immutable catalog sources and calls authorize_context_and_reserve with an attempt-bound VerifiedContext. Metadata-only plans cannot dispatch HTTP. Credential enrollment uses a policy-issued ApiCredentialScope bound to policy instance, project, API grant generation, member/model generation, endpoint, credential revision and explicit authentication mode. Never restamp an unversioned cached secret. The host must persist reservations before transmission.
- One new direct reqwest client/runtime per invocation: no environment proxies, redirects, referrer, retries, automatic decompression, shared credentials or idle connections. HTTP/1.1 and TLS >=1.2 with WebPKI roots; no custom trust in production. Plain HTTP accepts exact canonical numeric loopback only, not localhost or alternate encodings. HTTPS uses normal DNS and hostname/certificate validation, not certificate pinning or DNS authorization.
- One absolute deadline covers DNS, connect, TLS, writes, headers and response body. A 20 ms cancellation poll races the request future. A synchronous dedicated worker must not already be in Tokio. An error after activation can be billable and cannot be automatically retried.
- 200 responses must declare unambiguous application/json optional UTF-8 charset and absent/identity Content-Encoding. Known and streamed body length checked against cap. Remote error and redirect bodies are not read or surfaced; malformed replies, TLS rejection and truncated responses fail closed. Core validates role, text, usage, output and exact credential echo.
- Request/response Debug and errors do not log credentials, URL, payload or remote excerpts. No OS credential store, cross-process accounting, automatic in-flight revocation, actual provider acceptance or desktop integration. Rust allocations are not a guarantee of memory zeroization.

The 11 local synthetic-server cases include credential regrant (stale key produces zero connections, fresh replacement exactly one request), explicit anonymous mode (no Authorization), metadata-only plan (no connection), exact sealed user role bytes, redirects, proxy trap, TLS, known/chunked body caps, malformed/truncated response, timeout and cancellation. CI tests stable Linux and Windows and the declared minimum Rust 1.85 on Linux; format and strict Clippy on stable.

## Primary implementation references

- https://docs.rs/reqwest/0.12.28/reqwest/struct.ClientBuilder.html
- https://docs.rs/reqwest/0.12.28/reqwest/retry/fn.never.html
- https://docs.rs/tokio/1.55.0/tokio/time/fn.timeout_at.html
- https://docs.rs/rustls/0.23.49/rustls/
