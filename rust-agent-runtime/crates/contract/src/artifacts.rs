//! Catalog-verified synthetic text handoffs. Wire references and Agent
//! declarations are not authority to read files, publish, merge or widen scope.
use super::*;

impl ReviewCatalog {
    // A member cannot certify a revision of their own deliverable just because
    // a different member emitted an intermediate artifact. Check the flattened
    // trusted ancestry, not merely the immediate producer in a wire reference.
    pub(super) fn check_review_independence(&self, work: &WireWorkOrder) -> Result<()> {
        if work.role != Role::Reviewer {
            return Ok(());
        }
        for key in artifact_lineage(work) {
            let entry = self.artifacts.get(&key).ok_or(Error::Missing)?;
            if entry.selection.reference.producer.member_id == work.scope.member_id {
                return Err(Error::Role);
            }
        }
        Ok(())
    }

    /// Explicit handoff approval by trusted host. Validate the real synthetic
    /// bytes against a completed attempt's exact artifact declaration; this is
    /// not a final product approval and cannot be created from model prose.
    pub fn approve_handoff(
        &mut self,
        receipt: &CompletionReceipt,
        name: &str,
        text: String,
        readers: BTreeSet<String>,
    ) -> Result<ArtifactRef> {
        if !Arc::ptr_eq(&self.identity, &receipt.catalog) || receipt.revision != self.revision {
            return Err(Error::StaleReview);
        }
        let scope = receipt.identity.scope();
        self.check_scope(&scope)?;
        if self
            .attempt_watermarks
            .get(&(scope.run_id.clone(), scope.job_id))
            != Some(&scope.attempt)
        {
            return Err(Error::StaleAttempt);
        }
        if !wire::basename(name) || !wire::text(&text, MAX_ARTIFACT, false) || !readers_ok(&readers)
        {
            return Err(Error::Input);
        }
        if scope.step == AgentStep::Chat
            && (readers.len() != 1 || !readers.contains(&scope.member_id))
        {
            return Err(Error::Denied);
        }
        let declaration = receipt.artifacts.get(name).ok_or(Error::Artifact)?;
        if declaration.bytes != text.len() as u64 || declaration.sha256 != sha256(text.as_bytes()) {
            return Err(Error::Artifact);
        }
        let key = ArtifactKey {
            run_id: scope.run_id.clone(),
            job_id: scope.job_id,
            attempt: scope.attempt,
            name: name.into(),
        };
        if self.artifacts.contains_key(&key) {
            return Err(Error::Duplicate);
        }
        if self.artifacts.len() >= MAX_CATALOG {
            return Err(Error::Limit);
        }
        for reader in &readers {
            for src in &receipt.inherited_sources {
                if self.source(&src.key, reader)?.selection.reference != *src {
                    return Err(Error::Denied);
                }
            }
            for ancestor in &receipt.upstream_artifacts {
                self.artifact(ancestor, reader)?;
            }
        }
        let reference = ArtifactRef {
            producer: scope,
            producer_dispatch_id: receipt.identity.dispatch_id.clone(),
            producer_work_sha256: receipt.identity.work_sha256.clone(),
            producer_launch_sha256: receipt.launch_sha256.clone(),
            producer_event_sha256: receipt.event_sha256.clone(),
            key: key.clone(),
            bytes: declaration.bytes,
            sha256: declaration.sha256.clone(),
            sensitivity: receipt.sensitivity,
            inherited_sources: receipt.inherited_sources.clone(),
            upstream_artifacts: receipt.upstream_artifacts.clone(),
        };
        self.artifacts.insert(
            key,
            ArtifactEntry {
                selection: SelectedArtifact {
                    reference: reference.clone(),
                    text,
                },
                readers,
                revoked: false,
            },
        );
        Ok(reference)
    }
}
pub(super) fn artifact_lineage(work: &WireWorkOrder) -> BTreeSet<ArtifactKey> {
    work.handoffs
        .iter()
        .flat_map(|h| {
            std::iter::once(h.reference.key.clone())
                .chain(h.reference.upstream_artifacts.iter().cloned())
        })
        .collect()
}
