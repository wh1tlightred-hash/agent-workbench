# Alpha.6 contract integration: developer verification

Base: reviewed/published Alpha.5 commit d94bf0ec28d96def66bdf8eacbcf47f27b6a0ea9,
detached Alpha.6 worktree; this crate is new. Inputs restored from the exact
verified standalone contract archive (SHA-256
a0f998ca856c0f701aafc9a09654bc602ef8ae70ebd4db357003a7cbf537e3a1).
Wire types and public API remain compatible. Added a catalog-authorized
pristine-gate revalidation before the ledger Running commitment and
conservative independent reviewer checking across trusted artifact ancestry.

Actual Linux Rust 1.101.0 verification:
- cargo fmt --check: passed after formatting.
- cargo test --locked --offline: **10/10 integration tests passed**.
- cargo clippy --locked --offline --all-targets -- -D warnings: passed.
- Existing contract tests cover wrong scope/body/catalog/role/source version,
  disabled connector, stale/replayed attempts, revocation, addressed Chat,
  immutable handoff and transitive audience, hostile event streams, duplicate
  terminal/artifact declarations and process/terminal agreement.
- New tests cover pre-start catalog revalidation including a fully rehashed
  enrolled-route substitution, altered selected body, other issuer, consumed
  event stream, newer attempt, revoked source, revoked and re-enrolled route;
  and laundering a self-authored artifact through a second member, rejected
  while an unrelated independent reviewer can still review.

No actual model, external Agent, shell, network, file-backed artifact, or
paid call. Tests exercise the pure in-memory contract, not the separate
SQLite ledger, supervised subprocess, Windows confinement, real authentication
or product acceptance. No independent 6.3 Max acceptance claimed here.
