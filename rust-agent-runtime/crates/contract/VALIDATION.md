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

## Fixed two-node synthetic graph milestone (separate Stage2)

Base: isolated Stage1 commit d4fddfdc4295e4c945c6b87c6a9f2a51779cd021,
tree c7f63fada02a1292901676cf106fd9160d66c3ee. Actual shared Rust 1.101.0
Linux locked/offline developer validation:
- cargo test --locked --offline: **13/13 integration tests passed**.
- cargo fmt --check: passed.
- cargo clippy --locked --offline --all-targets -- -D warnings: passed.
- Previous stale-attempt review regression remains passing.
- New fixed graph tests check exact stable job/role/member scope, no
  alternate job/edge/DSL, strict invalid/duplicate/unknown serialized
  fields, same-member/case aliases, invalid routes/private capability,
  fixture hash changes graph digest, and exact digest round-trip.
- New actual accepted-event test hashes raw length-framed lines (including
  whitespace), derives receipt and artifact producer dispatch/work/
  launch/event digests, verifies exact artifact declaration size/hash,
  rejects wrong body, wrong member, mismatched attempt, invalid hash,
  oversized or nonpublic artifact, rejects alternate valid rehashed
  connector and wrong body, and denies handoff reconstruction from a
  fresh catalog. Valid rehashed wire metadata remains data, not authority;
  unchanged activated gate rejects it.

This is pure contract verification, not end-to-end process execution,
ledger predecessor CAS, crash/restart handoff reconstruction or a true
external Agent review. The new graph is fixed Worker job1 → Reviewer
job2 only, no arbitrary graph DSL/cycles can be supplied. No real Agent,
model, shell, tool, private source or network call. Exact predecessor
terminal evidence comparison is the separate ledger's responsibility.

## Stage4 bounded configurable Worker→Reviewer fanout (separate worktree)

Base exact isolated Stage3 commit d101e108d97a1a2a2d668351b262be43f4094ba9,
tree 5b2dc20ddda4a1ddc37b0fa90402022335b52331. Actual shared Rust 1.101.0
Linux verification:
- cargo test --locked --offline: **16/16 integration tests passed**.
- cargo fmt --check: passed.
- cargo clippy --locked --offline --all-targets -- -D warnings: passed.
- Previous fixed two-node, source, artifact, event, scope and stale-review
  tests unchanged/pass.
- New bounded topology test covers canonical sorted construction with
  reviewer numeric ID less than Worker ID, derived roster, optional
  zero-fanout Worker, duplicate/case-alias/member/role/job/predecessor/
  size rejection, exact v2 descriptor and schema constraints, strict
  nested duplicate/unknown and cross-format decoding through untagged
  ReviewPlan, exact fixed graph serialization and digest preservation.
- New live fanout test covers two equal-content Workers with separate
  actual accepted-event identities, only one of two partner reviewers
  after explicit grant, exact second grant without replacing artifact
  or revoking prior preview, denial of wrong edge/body/foreign issuer/
  rehashed alternate predecessor and broad legacy grant, reader-specific
  live catalog, graph substitution, revoked and fresh catalog loss.
- New pin test covers graph pinned only in fresh catalog with exact two
  registered descriptors, before/after-review order/route/scope guards,
  no source registration, no post-hoc pin, no same/older stale receipt.

No real Agent/model, shell, tool, credential, network, paid call or file-backed
artifact access. Pure contract tests use synthetic event streams. Actual
bundled-process fanout, durable ledger causal predecessor/owner epoch,
host per-edge UI approval, artifact file verification and restart status are
separate integration owners' responsibilities. No independent 6.3 acceptance
or production performance/sandbox claim is made here.

## Stage4 independent-review P1/P2 remediation

Exact reviewed base ce2e275d1eca90250d7243b82634eb4a1c3ed7ca,
tree a7038c2222beec697299c0dbf1933abea12a94d4. Actual local independent
6.3 report identified unpinned v2 catalog authority, same-local-slot
different whole graph, and positional arrays accepted as object graph input.

Actual red reproduction on unmodified production base, only added tests:
- reserved_fanout_v2_route_cannot_authorize_without_graph_pin: exit 101.
- sealed_fanout_launch_rejects_another_graph_with_the_same_current_slot:
  exit 101.
- fanout_configuration_requires_objects_not_serde_positional_arrays:
  exit 101, specifically exact review input
  [[[17,"worker-a"]],[[101,"reviewer-a",17]]].

Actual green Linux Rust 1.101.0:
- cargo test --locked --offline: **20/20 contract integration tests passed**,
  including all three red tests.
- cargo fmt --check: passed.
- cargo clippy --locked --offline --all-targets -- -D warnings: passed.
- New private seal tests show same local identity/role/edge across valid
  different full graphs cannot authorize same launch; launch digest differs;
  untrusted graph substitution with recomputed valid hash cannot pass the
  activated gate. No graph pin means v2 approval rejected without attempt
  consumption; legitimate later pin/fresh review succeeds.
- Legacy wire shape omits optional graph_sha256, exact original tuple hash
  and serialization round trip unchanged; v2 missing/null and legacy
  unexpected graph hash rejected. Current catalog, LaunchSpec, EventGate,
  CompletionReceipt and fanout handoff retain exact whole graph binding.
- Exact object-only graph draft/nodes and new persisted fanout metadata
  reject positional sequences including descriptor/capability structures;
  duplicate/unknown fields remain denied. Prior fixed Plan compatibility,
  prior strict event/provenance/fanout tests passed.

This is the contract slice only. Ledger separately compares the actual
catalog-issued graph seal versus admitted plan *before* reservation/replay,
rechecks activation/begin and exact owner epoch, and propagates exact
fixture pin to booked supervisor. Actual integration rejection and
independent 6.3 re-review are separate gates, not claimed here. No real
DSH/model/provider, credentials, private source or network call.
