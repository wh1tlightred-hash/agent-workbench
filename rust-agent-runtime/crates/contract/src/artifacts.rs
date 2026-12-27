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

    // Validate an actual completion receipt and exact declaration/body,
    // without inserting an artifact or reader grant yet.
    fn checked_handoff_reference(
        &self,
        receipt: &CompletionReceipt,
        name: &str,
        text: &str,
        readers: &BTreeSet<String>,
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
        if !wire::basename(name) || !wire::text(text, MAX_ARTIFACT, false) || !readers_ok(readers) {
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
        Ok(ArtifactRef {
            producer: scope,
            producer_dispatch_id: receipt.identity.dispatch_id.clone(),
            producer_work_sha256: receipt.identity.work_sha256.clone(),
            producer_launch_sha256: receipt.launch_sha256.clone(),
            producer_event_sha256: receipt.event_sha256.clone(),
            key,
            bytes: declaration.bytes,
            sha256: declaration.sha256.clone(),
            sensitivity: receipt.sensitivity,
            inherited_sources: receipt.inherited_sources.clone(),
            upstream_artifacts: receipt.upstream_artifacts.clone(),
        })
    }

    fn check_handoff_readers(
        &self,
        receipt: &CompletionReceipt,
        readers: &BTreeSet<String>,
    ) -> Result<()> {
        for reader in readers {
            for src in &receipt.inherited_sources {
                if self.source(&src.key, reader)?.selection.reference != *src {
                    return Err(Error::Denied);
                }
            }
            for ancestor in &receipt.upstream_artifacts {
                self.artifact(ancestor, reader)?;
            }
        }
        Ok(())
    }

    /// Explicit handoff approval by trusted host. Validate the real synthetic
    /// bytes against a completed attempt's exact artifact declaration; this is
    /// not a final product approval and cannot be created from model prose.
    /// Legacy single/fixed graph behavior retains duplicate-key rejection.
    pub fn approve_handoff(
        &mut self,
        receipt: &CompletionReceipt,
        name: &str,
        text: String,
        readers: BTreeSet<String>,
    ) -> Result<ArtifactRef> {
        if self.fanout_graph.is_some() {
            // Never bypass per-edge consent using the legacy broad reader
            // set API in a catalog pinned to a configurable fanout graph.
            return Err(Error::Denied);
        }
        let reference = self.checked_handoff_reference(receipt, name, &text, &readers)?;
        if self.artifacts.contains_key(&reference.key) {
            return Err(Error::Duplicate);
        }
        if self.artifacts.len() >= MAX_CATALOG {
            return Err(Error::Limit);
        }
        self.check_handoff_readers(receipt, &readers)?;
        self.artifacts.insert(
            reference.key.clone(),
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

    /// Trusted host-only per-edge approval after explicit user consent.
    /// The exact graph must already be pinned in this fresh catalog; derive
    /// the reader from the target reviewer node, never arbitrary input ACL.
    /// An existing artifact is NOT replaced: only the one exact target
    /// reader can be appended, after verifying genuine live completion,
    /// immutable producer identity, declaration and exact body again.
    pub fn approve_fanout_handoff(
        &mut self,
        graph: &FanoutReviewGraph,
        receipt: &CompletionReceipt,
        name: &str,
        text: String,
        reviewer_job_id: u32,
    ) -> Result<ArtifactRef> {
        if self.fanout_graph.as_ref() != Some(graph)
            || receipt.graph_sha256() != Some(graph.digest()?.as_str())
        {
            return Err(Error::StaleReview);
        }
        let worker_job_id = graph
            .predecessor(reviewer_job_id)?
            .ok_or(Error::Dependency)?;
        if receipt.identity.job_id != worker_job_id {
            return Err(Error::Dependency);
        }
        let reader = graph.task_scope(reviewer_job_id, 1)?.member_id;
        let readers = BTreeSet::from([reader.clone()]);
        let reference = self.checked_handoff_reference(receipt, name, &text, &readers)?;
        graph.validate_handoff_reference_for(reviewer_job_id, &reference)?;
        self.check_handoff_readers(receipt, &readers)?;

        if let Some(entry) = self.artifacts.get_mut(&reference.key) {
            if entry.revoked {
                return Err(Error::Denied);
            }
            if entry.selection.reference != reference || entry.selection.text != text {
                return Err(Error::Artifact);
            }
            if entry.readers.contains(&reader) {
                // The host may replay only an exact, already approved edge.
                // This returns the immutable reference, not a new authority.
                return Ok(reference);
            }
            if entry.readers.len() >= MAX_FANOUT_REVIEWERS {
                return Err(Error::Limit);
            }
            // Monotonic additional recipient; never alter prior content or
            // grant other graph members. No global revision bump: earlier
            // explicit approved reader previews remain valid, and the genuine
            // producer receipt can be checked for the next explicit target.
            entry.readers.insert(reader);
        } else {
            if self.artifacts.len() >= MAX_CATALOG {
                return Err(Error::Limit);
            }
            self.artifacts.insert(
                reference.key.clone(),
                ArtifactEntry {
                    selection: SelectedArtifact {
                        reference: reference.clone(),
                        text,
                    },
                    readers,
                    revoked: false,
                },
            );
        }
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
