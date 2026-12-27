use awb_agent_contract::*;
use std::collections::BTreeSet;
const EPOCH: &str = "0123456789abcdef0123456789abcdef";
fn id(n: u32) -> String {
    format!("{n:032x}")
}
fn scope(job: u32, member: &str, step: AgentStep, attempt: u32) -> AttemptScope {
    AttemptScope {
        workspace_epoch: EPOCH.into(),
        project_id: "p".into(),
        goal_id: "g".into(),
        run_id: "run".into(),
        job_id: job,
        member_id: member.into(),
        step,
        attempt,
    }
}
fn readers(ms: &[&str]) -> BTreeSet<String> {
    ms.iter().map(|m| (*m).into()).collect()
}
fn connector(name: &str, mode: ConnectorMode) -> ConnectorDescriptor {
    ConnectorDescriptor {
        id: name.into(),
        version: "v1".into(),
        profile: "synthetic".into(),
        capabilities: CapabilityManifest {
            mode,
            structured_events: true,
            supports_cancel: true,
            allowed_channels: BTreeSet::from([OutputChannel::Agent]),
            max_sensitivity: Sensitivity::Restricted,
            max_events: 12,
            max_output_bytes: 4096,
            max_artifacts: 4,
            timeout_ms: 1000,
        },
    }
}
fn cat() -> ReviewCatalog {
    let mut c = ReviewCatalog::new(EPOCH, "p", "g").unwrap();
    c.register_connector(connector("fake-a", ConnectorMode::Fake))
        .unwrap();
    c.register_connector(connector("fake-b", ConnectorMode::Fake))
        .unwrap();
    c
}
fn source() -> SourceKey {
    SourceKey {
        id: "notes".into(),
        version: "v1".into(),
    }
}
fn draft(
    s: &AttemptScope,
    role: Role,
    source_keys: Vec<SourceKey>,
    handoff_keys: Vec<ArtifactKey>,
    depends: Vec<u32>,
) -> WorkOrderDraft {
    WorkOrderDraft {
        scope: s.clone(),
        role,
        title: "synthetic work".into(),
        instruction: "do assigned job".into(),
        acceptance: "provide evidence".into(),
        depends,
        source_keys,
        handoff_keys,
    }
}
#[allow(clippy::too_many_arguments)]
fn launch(
    c: &mut ReviewCatalog,
    s: &AttemptScope,
    role: Role,
    route: &str,
    seq: u32,
    keys: Vec<SourceKey>,
    handoff: Vec<ArtifactKey>,
    deps: Vec<u32>,
) -> LaunchSpec {
    let w = c
        .review_work_order(draft(s, role, keys, handoff, deps))
        .unwrap();
    c.approve_launch(w, s, (route, "v1", "synthetic"), &id(seq))
        .unwrap()
}
fn event(w: &WireEnvelope, seq: u64, kind: EventKind) -> Vec<u8> {
    serde_json::to_vec(&AgentEvent {
        identity: w.identity.clone(),
        seq,
        kind,
    })
    .unwrap()
}
fn start(c: &mut ReviewCatalog, s: &AttemptScope, seq: u32) -> (WireEnvelope, EventGate) {
    let spec = launch(c, s, Role::Worker, "fake-a", seq, vec![], vec![], vec![]);
    c.start_synthetic(spec, s).unwrap()
}
#[test]
fn wrong_scope_role_source_version_and_catalog_are_rejected() {
    let mut c = cat();
    let mut alt = cat();
    let k = source();
    c.register_source(
        k.clone(),
        "approved source".into(),
        Sensitivity::ProjectPrivate,
        readers(&["alice"]),
    )
    .unwrap();
    alt.register_source(
        k.clone(),
        "replaced source".into(),
        Sensitivity::ProjectPrivate,
        readers(&["alice"]),
    )
    .unwrap();
    assert!(matches!(
        c.register_source(
            k.clone(),
            "wrong body".into(),
            Sensitivity::Public,
            readers(&["alice"])
        ),
        Err(Error::Duplicate)
    ));
    let valid = scope(1, "alice", AgentStep::Work, 1);
    let mut wrong = valid.clone();
    wrong.project_id = "other".into();
    assert!(matches!(
        c.review_work_order(draft(&wrong, Role::Worker, vec![k.clone()], vec![], vec![])),
        Err(Error::Scope)
    ));
    let mut wrong = valid.clone();
    wrong.goal_id = "other".into();
    assert!(matches!(
        c.review_work_order(draft(&wrong, Role::Worker, vec![], vec![], vec![])),
        Err(Error::Scope)
    ));
    let mut wrong = valid.clone();
    wrong.workspace_epoch = id(3);
    assert!(matches!(
        c.review_work_order(draft(&wrong, Role::Worker, vec![], vec![], vec![])),
        Err(Error::Scope)
    ));
    let mut wrong = valid.clone();
    wrong.attempt = 0;
    assert!(wrong.validate().is_err());
    let mut wrong = valid.clone();
    wrong.member_id = "../path".into();
    assert!(wrong.validate().is_err());
    assert!(matches!(
        c.review_work_order(draft(
            &scope(1, "bob", AgentStep::Work, 1),
            Role::Worker,
            vec![k.clone()],
            vec![],
            vec![]
        )),
        Err(Error::Denied)
    ));
    assert!(matches!(
        c.review_work_order(draft(&valid, Role::Reviewer, vec![], vec![], vec![])),
        Err(Error::Role)
    ));
    assert!(matches!(
        c.review_work_order(draft(
            &valid,
            Role::Worker,
            vec![k.clone(), k.clone()],
            vec![],
            vec![]
        )),
        Err(Error::Duplicate)
    ));
    let other = alt
        .review_work_order(draft(&valid, Role::Worker, vec![k.clone()], vec![], vec![]))
        .unwrap();
    assert!(matches!(
        c.approve_launch(other, &valid, ("fake-a", "v1", "synthetic"), &id(10)),
        Err(Error::StaleReview)
    ));
    let correct = c
        .review_work_order(draft(&valid, Role::Worker, vec![k], vec![], vec![]))
        .unwrap();
    let spec = c
        .approve_launch(correct, &valid, ("fake-a", "v1", "synthetic"), &id(10))
        .unwrap();
    assert_eq!(spec.envelope().work.sources[0].text, "approved source");
    assert!(!format!("{spec:?}").contains("approved source"));
    let encoded = serde_json::to_vec(spec.envelope()).unwrap();
    assert!(WireEnvelope::decode_bounded(&encoded).is_ok());
    let mut bad = spec.envelope().clone();
    bad.work.sources[0].text = "replaced source".into();
    assert_eq!(bad.validate(), Err(Error::Body));
}
#[test]
fn connectors_attempts_and_pre_activation_revocation_fail_closed() {
    let mut c = cat();
    let k = source();
    c.register_source(
        k.clone(),
        "public sample".into(),
        Sensitivity::Public,
        readers(&["alice"]),
    )
    .unwrap();
    let s = scope(1, "alice", AgentStep::Work, 1);
    let w = c
        .review_work_order(draft(&s, Role::Worker, vec![k.clone()], vec![], vec![]))
        .unwrap();
    c.register_connector(connector("disabled", ConnectorMode::ExternalDisabled))
        .unwrap();
    assert!(matches!(
        c.approve_launch(w, &s, ("disabled", "v1", "synthetic"), &id(1)),
        Err(Error::Connector)
    ));
    // A reviewed preview from before the first approval must also fail
    // when the corresponding attempt is consumed by another approval.
    let same = c
        .review_work_order(draft(&s, Role::Worker, vec![k.clone()], vec![], vec![]))
        .unwrap();
    let spec = launch(
        &mut c,
        &s,
        Role::Worker,
        "fake-a",
        1,
        vec![k.clone()],
        vec![],
        vec![],
    );
    assert!(matches!(
        c.approve_launch(same, &s, ("fake-b", "v1", "synthetic"), &id(2)),
        Err(Error::StaleAttempt)
    ));
    c.revoke_source(&k).unwrap();
    assert!(matches!(
        c.start_synthetic(spec, &s),
        Err(Error::StaleReview)
    ));
    let next = scope(1, "alice", AgentStep::Work, 2);
    let spec = launch(
        &mut c,
        &next,
        Role::Worker,
        "fake-b",
        2,
        vec![],
        vec![],
        vec![],
    );
    let third = scope(1, "alice", AgentStep::Work, 3);
    let later = launch(
        &mut c,
        &third,
        Role::Worker,
        "fake-b",
        3,
        vec![],
        vec![],
        vec![],
    );
    assert!(matches!(
        c.start_synthetic(spec, &next),
        Err(Error::StaleAttempt)
    ));
    c.revoke_connector("fake-b", "v1", "synthetic").unwrap();
    c.register_connector(connector("fake-b", ConnectorMode::Fake))
        .unwrap();
    assert!(matches!(
        c.start_synthetic(later, &third),
        Err(Error::StaleReview)
    ));
}
#[test]
fn two_fake_connectors_handoff_immutable_review_and_transitive_revocation() {
    let mut c = cat();
    let k = source();
    c.register_source(
        k.clone(),
        "only synthetic source".into(),
        Sensitivity::Restricted,
        readers(&["alice", "bob", "leader"]),
    )
    .unwrap();
    let a = scope(1, "alice", AgentStep::Work, 1);
    let spec = launch(
        &mut c,
        &a,
        Role::Worker,
        "fake-a",
        1,
        vec![k.clone()],
        vec![],
        vec![],
    );
    let report = run_fake(
        &c,
        spec,
        &a,
        "artifact generated",
        Some(("draft.txt", "draft evidence")),
    )
    .unwrap();
    assert_eq!(report.outcome(), Outcome::Completed);
    let receipt = report.completion().unwrap();
    assert!(matches!(
        c.approve_handoff(
            receipt,
            "draft.txt",
            "forged evidence".into(),
            readers(&["bob", "leader"])
        ),
        Err(Error::Artifact)
    ));
    assert!(matches!(
        c.approve_handoff(
            receipt,
            "draft.txt",
            "draft evidence".into(),
            readers(&["outsider"])
        ),
        Err(Error::Denied)
    ));
    let draft_ref = c
        .approve_handoff(
            receipt,
            "draft.txt",
            "draft evidence".into(),
            readers(&["alice", "bob", "leader"]),
        )
        .unwrap();
    assert_eq!(draft_ref.sensitivity, Sensitivity::Restricted);
    assert!(matches!(
        c.approve_handoff(
            receipt,
            "draft.txt",
            "draft evidence".into(),
            readers(&["bob"])
        ),
        Err(Error::Duplicate)
    ));
    let same = scope(2, "alice", AgentStep::Review, 1);
    assert!(matches!(
        c.review_work_order(draft(
            &same,
            Role::Reviewer,
            vec![],
            vec![draft_ref.key.clone()],
            vec![1]
        )),
        Err(Error::Role)
    ));
    let b = scope(2, "bob", AgentStep::Review, 1);
    assert!(matches!(
        c.review_work_order(draft(
            &b,
            Role::Reviewer,
            vec![],
            vec![draft_ref.key.clone()],
            vec![]
        )),
        Err(Error::Dependency)
    ));
    let spec = launch(
        &mut c,
        &b,
        Role::Reviewer,
        "fake-b",
        2,
        vec![],
        vec![draft_ref.key.clone()],
        vec![1],
    );
    assert_eq!(spec.envelope().work.handoffs[0].text, "draft evidence");
    let report = run_fake(
        &c,
        spec,
        &b,
        "reviewed",
        Some(("review.txt", "review evidence")),
    )
    .unwrap();
    let review_ref = c
        .approve_handoff(
            report.completion().unwrap(),
            "review.txt",
            "review evidence".into(),
            readers(&["leader"]),
        )
        .unwrap();
    assert_eq!(review_ref.sensitivity, Sensitivity::Restricted);
    assert!(review_ref.upstream_artifacts.contains(&draft_ref.key));
    let final_scope = scope(3, "leader", AgentStep::Summary, 1);
    let final_order = c
        .review_work_order(draft(
            &final_scope,
            Role::Integrator,
            vec![],
            vec![review_ref.key.clone()],
            vec![2],
        ))
        .unwrap();
    c.revoke_artifact(&draft_ref.key).unwrap();
    assert!(matches!(
        c.approve_launch(
            final_order,
            &final_scope,
            ("fake-a", "v1", "synthetic"),
            &id(3)
        ),
        Err(Error::StaleReview)
    ));
    assert!(matches!(
        c.review_work_order(draft(
            &final_scope,
            Role::Integrator,
            vec![],
            vec![review_ref.key],
            vec![2]
        )),
        Err(Error::Denied)
    ));
    let direct = scope(4, "leader", AgentStep::Work, 1);
    c.revoke_source(&k).unwrap();
    assert!(matches!(
        c.review_work_order(draft(&direct, Role::Worker, vec![k], vec![], vec![])),
        Err(Error::Denied)
    ));
}
#[test]
fn old_completion_cannot_export_artifact_after_new_attempt() {
    let mut c = cat();
    let s = scope(7, "alice", AgentStep::Work, 1);
    let spec = launch(
        &mut c,
        &s,
        Role::Worker,
        "fake-a",
        1,
        vec![],
        vec![],
        vec![],
    );
    let report = run_fake(&c, spec, &s, "one", Some(("file.txt", "one"))).unwrap();
    let next = scope(7, "alice", AgentStep::Work, 2);
    let _ = launch(
        &mut c,
        &next,
        Role::Worker,
        "fake-b",
        2,
        vec![],
        vec![],
        vec![],
    );
    assert!(matches!(
        c.approve_handoff(
            report.completion().unwrap(),
            "file.txt",
            "one".into(),
            readers(&["bob"])
        ),
        Err(Error::StaleAttempt)
    ));
}
#[test]
fn hostile_events_poison_attempt_and_cannot_gain_authority() {
    for fault in 0..7 {
        let mut c = cat();
        let s = scope(1, "alice", AgentStep::Work, 1);
        let (w, mut g) = start(&mut c, &s, 1);
        if fault != 0 {
            g.push_line(&event(
                &w,
                1,
                EventKind::Session {
                    session_id: "session".into(),
                },
            ))
            .unwrap();
        }
        let bad=match fault{
            0=>event(&w,1,EventKind::Output{channel:OutputChannel::Agent,text:"premature".into()}),
            1=>{let mut e:AgentEvent=serde_json::from_slice(&event(&w,2,EventKind::Output{channel:OutputChannel::Agent,text:"wrong".into()})).unwrap();
                e.identity.attempt=2;serde_json::to_vec(&e).unwrap()},
            2=>event(&w,1,EventKind::Output{channel:OutputChannel::Agent,text:"duplicate".into()}),
            3=>serde_json::to_vec(&serde_json::json!({"identity":w.identity,"seq":2,"kind":{"type":"approve","target":"shell"}})).unwrap(),
            4=>event(&w,2,EventKind::Artifact{name:"../private".into(),bytes:1,sha256:sha256(b"x")}),
            5=>event(&w,2,EventKind::Output{channel:OutputChannel::Agent,text:"x".repeat(4097)}),
            _=>event(&w,2,EventKind::Output{channel:OutputChannel::Agent,text:"\u{001b}[31mspoof".into()}),
        };
        assert!(g.push_line(&bad).is_err(), "fault {fault}");
        assert!(
            g.push_line(&event(
                &w,
                2,
                EventKind::Final {
                    outcome: Outcome::Completed
                }
            ))
            .is_err()
        );
        let report = g.finish(ProcessObservation::ExitSuccess);
        assert_eq!(
            report.outcome(),
            Outcome::Unknown {
                reason: UnknownReason::ProtocolViolation
            }
        );
        assert!(report.completion().is_none());
    }
}
#[test]
fn exit_and_terminal_event_must_both_agree() {
    for (observed, expected) in [
        (ProcessObservation::ExitSuccess, Outcome::Completed),
        (
            ProcessObservation::ExitFailure,
            Outcome::Unknown {
                reason: UnknownReason::ExitMismatch,
            },
        ),
        (
            ProcessObservation::Interrupted,
            Outcome::Unknown {
                reason: UnknownReason::CancelledUnconfirmed,
            },
        ),
        (
            ProcessObservation::TimedOut,
            Outcome::Unknown {
                reason: UnknownReason::TimedOut,
            },
        ),
    ] {
        let mut c = cat();
        let s = scope(1, "alice", AgentStep::Work, 1);
        let (w, mut g) = start(&mut c, &s, 1);
        g.push_line(&event(
            &w,
            1,
            EventKind::Session {
                session_id: "s".into(),
            },
        ))
        .unwrap();
        g.push_line(&event(
            &w,
            2,
            EventKind::Output {
                channel: OutputChannel::Agent,
                text: "done".into(),
            },
        ))
        .unwrap();
        let final_json = event(
            &w,
            3,
            EventKind::Final {
                outcome: Outcome::Completed,
            },
        );
        let v: serde_json::Value = serde_json::from_slice(&final_json).unwrap();
        assert_eq!(v["kind"]["type"], "final");
        assert_eq!(v["kind"]["outcome"]["status"], "completed");
        assert_eq!(v["identity"]["step"], "work");
        assert!(v["identity"]["work_sha256"].as_str().unwrap().len() == 64);
        g.push_line(&final_json).unwrap();
        let r = g.finish(observed);
        assert_eq!(r.outcome(), expected);
        assert_eq!(r.completion().is_some(), expected == Outcome::Completed);
    }
    let mut c = cat();
    let s = scope(1, "alice", AgentStep::Work, 1);
    let (w, mut g) = start(&mut c, &s, 1);
    g.push_line(&event(
        &w,
        1,
        EventKind::Session {
            session_id: "s".into(),
        },
    ))
    .unwrap();
    g.push_line(&event(
        &w,
        2,
        EventKind::Final {
            outcome: Outcome::Completed,
        },
    ))
    .unwrap();
    assert_eq!(
        g.finish(ProcessObservation::ExitSuccess).outcome(),
        Outcome::Unknown {
            reason: UnknownReason::ProtocolViolation
        }
    );
}
#[test]
fn duplicate_final_or_duplicate_artifact_names_is_invalid_even_when_case_differs() {
    let mut c = cat();
    let s = scope(1, "alice", AgentStep::Work, 1);
    let (w, mut g) = start(&mut c, &s, 1);
    g.push_line(&event(
        &w,
        1,
        EventKind::Session {
            session_id: "s".into(),
        },
    ))
    .unwrap();
    g.push_line(&event(
        &w,
        2,
        EventKind::Artifact {
            name: "Draft.txt".into(),
            bytes: 1,
            sha256: sha256(b"x"),
        },
    ))
    .unwrap();
    assert!(
        g.push_line(&event(
            &w,
            3,
            EventKind::Artifact {
                name: "draft.txt".into(),
                bytes: 1,
                sha256: sha256(b"x")
            }
        ))
        .is_err()
    );
    assert!(
        g.finish(ProcessObservation::ExitSuccess)
            .completion()
            .is_none()
    );
    let next = scope(1, "alice", AgentStep::Work, 2);
    let (w, mut g) = start(&mut c, &next, 2);
    g.push_line(&event(
        &w,
        1,
        EventKind::Session {
            session_id: "s".into(),
        },
    ))
    .unwrap();
    g.push_line(&event(
        &w,
        2,
        EventKind::Output {
            channel: OutputChannel::Agent,
            text: "ok".into(),
        },
    ))
    .unwrap();
    g.push_line(&event(
        &w,
        3,
        EventKind::Final {
            outcome: Outcome::Completed,
        },
    ))
    .unwrap();
    assert!(
        g.push_line(&event(
            &w,
            4,
            EventKind::Final {
                outcome: Outcome::Completed
            }
        ))
        .is_err()
    );
    assert!(
        g.finish(ProcessObservation::ExitSuccess)
            .completion()
            .is_none()
    );
}

#[test]
fn chat_handoff_stays_with_the_addressed_member_and_out_of_common_work() {
    let mut c = cat();
    let chat = scope(1, "alice", AgentStep::Chat, 1);
    let spec = launch(
        &mut c,
        &chat,
        Role::Worker,
        "fake-a",
        1,
        vec![],
        vec![],
        vec![],
    );
    let report = run_fake(
        &c,
        spec,
        &chat,
        "reply",
        Some(("chat.txt", "synthetic addressed reply")),
    )
    .unwrap();
    let receipt = report.completion().unwrap();
    assert!(matches!(
        c.approve_handoff(
            receipt,
            "chat.txt",
            "synthetic addressed reply".into(),
            readers(&["alice", "bob"])
        ),
        Err(Error::Denied)
    ));
    let artifact = c
        .approve_handoff(
            receipt,
            "chat.txt",
            "synthetic addressed reply".into(),
            readers(&["alice"]),
        )
        .unwrap();
    let ordinary = scope(2, "alice", AgentStep::Work, 1);
    assert!(matches!(
        c.review_work_order(draft(
            &ordinary,
            Role::Worker,
            vec![],
            vec![artifact.key.clone()],
            vec![1]
        )),
        Err(Error::Denied)
    ));
    let other = scope(2, "bob", AgentStep::Chat, 1);
    assert!(matches!(
        c.review_work_order(draft(
            &other,
            Role::Worker,
            vec![],
            vec![artifact.key.clone()],
            vec![1]
        )),
        Err(Error::Denied)
    ));
    let own = scope(2, "alice", AgentStep::Chat, 1);
    assert!(
        c.review_work_order(draft(
            &own,
            Role::Worker,
            vec![],
            vec![artifact.key],
            vec![1]
        ))
        .is_ok()
    );
}

#[test]
fn begin_revalidates_bound_pristine_gate_after_activation() {
    let mut c = cat();
    let k = source();
    c.register_source(
        k.clone(),
        "source approved for alice".into(),
        Sensitivity::ProjectPrivate,
        readers(&["alice"]),
    )
    .unwrap();
    let s = scope(1, "alice", AgentStep::Work, 1);
    let spec = launch(
        &mut c,
        &s,
        Role::Worker,
        "fake-a",
        1,
        vec![k.clone()],
        vec![],
        vec![],
    );
    let (w, mut gate) = c.start_synthetic(spec, &s).unwrap();
    assert!(c.revalidate_started(&gate, &w).is_ok());

    // Re-hash an otherwise valid, enrolled route substitution. Integrity of
    // arbitrary wire data is insufficient to match the private activated gate.
    let mut substituted = w.clone();
    substituted.connector = connector("fake-b", ConnectorMode::Fake);
    substituted.launch_sha256 = sha256(
        &serde_json::to_vec(&(
            &substituted.identity,
            &substituted.connector,
            &substituted.work,
        ))
        .unwrap(),
    );
    assert!(substituted.validate().is_ok());
    assert_eq!(c.revalidate_started(&gate, &substituted), Err(Error::Body));
    let unrelated = cat();
    assert_eq!(
        unrelated.revalidate_started(&gate, &w),
        Err(Error::StaleReview)
    );
    let mut tampered = w.clone();
    tampered.work.sources[0].text = "different body".into();
    assert_eq!(c.revalidate_started(&gate, &tampered), Err(Error::Body));
    gate.push_line(&event(
        &w,
        1,
        EventKind::Session {
            session_id: "s".into(),
        },
    ))
    .unwrap();
    assert_eq!(c.revalidate_started(&gate, &w), Err(Error::Transition));

    let s2 = scope(1, "alice", AgentStep::Work, 2);
    let spec2 = launch(
        &mut c,
        &s2,
        Role::Worker,
        "fake-a",
        2,
        vec![k.clone()],
        vec![],
        vec![],
    );
    let (w2, gate2) = c.start_synthetic(spec2, &s2).unwrap();
    let s3 = scope(1, "alice", AgentStep::Work, 3);
    let spec3 = launch(
        &mut c,
        &s3,
        Role::Worker,
        "fake-a",
        3,
        vec![k.clone()],
        vec![],
        vec![],
    );
    let (w3, gate3) = c.start_synthetic(spec3, &s3).unwrap();
    assert_eq!(c.revalidate_started(&gate2, &w2), Err(Error::StaleAttempt));
    c.revoke_source(&k).unwrap();
    assert_eq!(c.revalidate_started(&gate3, &w3), Err(Error::StaleReview));

    let s4 = scope(1, "alice", AgentStep::Work, 4);
    let (w4, gate4) = start(&mut c, &s4, 4);
    c.revoke_connector("fake-a", "v1", "synthetic").unwrap();
    c.register_connector(connector("fake-a", ConnectorMode::Fake))
        .unwrap();
    assert_eq!(c.revalidate_started(&gate4, &w4), Err(Error::StaleReview));
}

#[test]
fn reviewer_cannot_launder_own_work_through_intermediate_handoff() {
    let mut c = cat();
    let a = scope(1, "alice", AgentStep::Work, 1);
    let spec = launch(
        &mut c,
        &a,
        Role::Worker,
        "fake-a",
        1,
        vec![],
        vec![],
        vec![],
    );
    let first = run_fake(&c, spec, &a, "draft", Some(("draft.txt", "draft"))).unwrap();
    let draft_ref = c
        .approve_handoff(
            first.completion().unwrap(),
            "draft.txt",
            "draft".into(),
            readers(&["alice", "bob", "charlie"]),
        )
        .unwrap();
    let b = scope(2, "bob", AgentStep::Revision, 1);
    let spec = launch(
        &mut c,
        &b,
        Role::Worker,
        "fake-b",
        2,
        vec![],
        vec![draft_ref.key],
        vec![1],
    );
    let revised = run_fake(&c, spec, &b, "revised", Some(("revision.txt", "revised"))).unwrap();
    let revision = c
        .approve_handoff(
            revised.completion().unwrap(),
            "revision.txt",
            "revised".into(),
            readers(&["alice", "charlie"]),
        )
        .unwrap();
    let review = scope(3, "alice", AgentStep::Review, 1);
    assert!(matches!(
        c.review_work_order(draft(
            &review,
            Role::Reviewer,
            vec![],
            vec![revision.key.clone()],
            vec![2]
        )),
        Err(Error::Role)
    ));
    let independent = scope(3, "charlie", AgentStep::Review, 1);
    assert!(
        c.review_work_order(draft(
            &independent,
            Role::Reviewer,
            vec![],
            vec![revision.key],
            vec![2]
        ))
        .is_ok()
    );
}

#[test]
fn consumed_attempt_cannot_be_presented_for_review_again() {
    let mut c = cat();
    let attempted = scope(1, "alice", AgentStep::Work, 2);
    let draft_for = |s: &AttemptScope| draft(s, Role::Worker, vec![], vec![], vec![]);
    let first = c.review_work_order(draft_for(&attempted)).unwrap();
    // Multiple previews are harmless before a launch approval is consumed.
    let reviewed_later = c.review_work_order(draft_for(&attempted)).unwrap();
    assert_eq!(first.work_sha256(), reviewed_later.work_sha256());
    let spec = c
        .approve_launch(first, &attempted, ("fake-a", "v1", "synthetic"), &id(1))
        .unwrap();
    // Losing the sealed spec after reservation rejection/ambiguity must not
    // rewind the catalog. A new preview of this attempt would be misleading.
    drop(spec);
    assert!(matches!(
        c.review_work_order(draft_for(&attempted)),
        Err(Error::StaleAttempt)
    ));
    assert!(matches!(
        c.approve_launch(
            reviewed_later,
            &attempted,
            ("fake-a", "v1", "synthetic"),
            &id(2)
        ),
        Err(Error::StaleAttempt)
    ));
    let older = scope(1, "alice", AgentStep::Work, 1);
    assert!(matches!(
        c.review_work_order(draft_for(&older)),
        Err(Error::StaleAttempt)
    ));
    let next = scope(1, "alice", AgentStep::Work, 3);
    assert!(c.review_work_order(draft_for(&next)).is_ok());
    let other_job = scope(2, "alice", AgentStep::Work, 1);
    assert!(c.review_work_order(draft_for(&other_job)).is_ok());
    let mut other_run = attempted;
    other_run.run_id = "second-run".into();
    assert!(c.review_work_order(draft_for(&other_run)).is_ok());
}

fn graph_connector(name: &str, artifacts: u16) -> ConnectorDescriptor {
    let mut d = connector(name, ConnectorMode::SyntheticProcess);
    d.capabilities.max_sensitivity = Sensitivity::Public;
    d.capabilities.max_artifacts = artifacts;
    d
}
fn fixed_graph() -> FixedReviewGraph {
    FixedReviewGraph::new(
        EPOCH,
        "p",
        "g",
        "run",
        "alice",
        "bob",
        graph_connector("worker-route", 1),
        graph_connector("reviewer-route", 0),
        &sha256(b"synthetic fixture"),
    )
    .unwrap()
}
fn graph_draft(
    s: &AttemptScope,
    role: Role,
    instruction: &str,
    handoffs: Vec<ArtifactKey>,
    depends: Vec<u32>,
) -> WorkOrderDraft {
    let mut d = draft(s, role, vec![], handoffs, depends);
    d.instruction = instruction.into();
    d
}
fn recompute_envelope(e: &mut WireEnvelope) {
    e.identity.work_sha256 = sha256(&serde_json::to_vec(&e.work).unwrap());
    e.launch_sha256 = e.computed_launch_sha256().unwrap();
}

#[test]
fn fixed_graph_is_immutable_strictly_decoded_and_acyclic_by_construction() {
    let graph = fixed_graph();
    let worker = graph.task_scope(WORKER_JOB, 1).unwrap();
    let reviewer = graph.task_scope(REVIEWER_JOB, 1).unwrap();
    assert_eq!(worker.member_id, "alice");
    assert_eq!(worker.step, AgentStep::Work);
    assert_eq!(reviewer.member_id, "bob");
    assert_eq!(reviewer.step, AgentStep::Review);
    assert!(graph.task_scope(0, 1).is_err());
    assert!(graph.task_scope(3, 1).is_err());
    assert!(graph.task_scope(REVIEWER_JOB, 0).is_err());

    let encoded = serde_json::to_vec(&graph).unwrap();
    let restored: FixedReviewGraph = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(graph, restored);
    assert_eq!(graph.digest().unwrap(), restored.digest().unwrap());

    // The fixed topology is not untrusted user graph input. An injected edge,
    // cycle, invalid ID or role alias cannot get decoded into a graph.
    let original: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    for (field, value) in [
        ("depends", serde_json::json!([2, 1])),
        ("reviewer_member", serde_json::json!("alice")),
        ("reviewer_member", serde_json::json!("ALICE")),
        ("run_id", serde_json::json!("../invalid")),
        ("fixture_sha256", serde_json::json!("not-sha")),
        ("format", serde_json::json!("other")),
    ] {
        let mut forged = original.clone();
        forged[field] = value;
        assert!(
            serde_json::from_value::<FixedReviewGraph>(forged).is_err(),
            "{field}"
        );
    }
    let mut forged = original.clone();
    forged["reviewer_descriptor"] = forged["worker_descriptor"].clone();
    assert!(serde_json::from_value::<FixedReviewGraph>(forged).is_err());
    let mut forged = original.clone();
    forged["worker_descriptor"]["capabilities"]["mode"] = serde_json::json!("external_disabled");
    assert!(serde_json::from_value::<FixedReviewGraph>(forged).is_err());
    let mut forged = original.clone();
    forged["worker_descriptor"]["capabilities"]["max_sensitivity"] =
        serde_json::json!("restricted");
    assert!(serde_json::from_value::<FixedReviewGraph>(forged).is_err());
    let mut forged = original;
    forged["fixture_sha256"] = serde_json::json!(sha256(b"other fixture"));
    let changed: FixedReviewGraph = serde_json::from_value(forged).unwrap();
    assert_ne!(graph.digest().unwrap(), changed.digest().unwrap());
    let duplicate = format!(
        "{{\"format\":\"awb-fixed-review-graph-v1\",{}",
        &String::from_utf8(encoded).unwrap()[1..]
    );
    assert!(serde_json::from_str::<FixedReviewGraph>(&duplicate).is_err());
}

#[test]
fn fixed_graph_exact_artifact_provenance_uses_accepted_dispatch_event_digest() {
    let graph = fixed_graph();
    let mut c = ReviewCatalog::new(EPOCH, "p", "g").unwrap();
    c.register_connector(graph.worker_descriptor().clone())
        .unwrap();
    c.register_connector(graph.reviewer_descriptor().clone())
        .unwrap();
    let w = graph.task_scope(WORKER_JOB, 1).unwrap();
    let order = c
        .review_work_order(graph_draft(
            &w,
            Role::Worker,
            "fixture:artifact-success",
            vec![],
            vec![],
        ))
        .unwrap();
    assert!(graph.validate_order(order.wire()).is_ok());
    // Untrusted arbitrary instructions and extra edges are invalid graph
    // data even though a general trusted-host workorder can carry text.
    let mut bad = order.wire().clone();
    bad.instruction = "arbitrary command".into();
    assert_eq!(graph.validate_order(&bad), Err(Error::Input));
    let mut bad = order.wire().clone();
    bad.depends = vec![REVIEWER_JOB];
    assert_eq!(graph.validate_order(&bad), Err(Error::Dependency));
    let mut bad = order.wire().clone();
    bad.scope.member_id = "other-worker".into();
    assert_eq!(graph.validate_order(&bad), Err(Error::Scope));

    let route = graph.worker_descriptor();
    let spec = c
        .approve_launch(
            order,
            &w,
            (&route.id, &route.version, &route.profile),
            &id(1),
        )
        .unwrap();
    assert!(graph.validate_envelope(spec.envelope()).is_ok());
    let (wire, mut gate) = c.start_synthetic(spec, &w).unwrap();
    let body = "approved exact synthetic result";
    let kinds = [
        EventKind::Session {
            session_id: "session".into(),
        },
        EventKind::Output {
            channel: OutputChannel::Agent,
            text: body.into(),
        },
        EventKind::Artifact {
            name: "result.txt".into(),
            bytes: body.len() as u64,
            sha256: sha256(body.as_bytes()),
        },
        EventKind::Final {
            outcome: Outcome::Completed,
        },
    ];
    let mut framed = Vec::new();
    for (i, kind) in kinds.into_iter().enumerate() {
        let mut line = event(&wire, i as u64 + 1, kind);
        if i == 1 {
            // Verify the exact raw accepted line is hashed, not reserialized
            // JSON whose whitespace could otherwise disappear.
            line.insert(0, b' ');
        }
        framed.extend_from_slice(&(line.len() as u64).to_be_bytes());
        framed.extend_from_slice(&line);
        gate.push_line(&line).unwrap();
    }
    let report = gate.finish(ProcessObservation::ExitSuccess);
    let receipt = report.completion().unwrap();
    assert_eq!(receipt.identity(), &wire.identity);
    assert_eq!(receipt.launch_sha256(), wire.launch_sha256);
    assert_eq!(receipt.event_sha256(), sha256(&framed));
    assert_eq!(
        receipt.artifact_declaration("result.txt"),
        Some((body.len() as u64, sha256(body.as_bytes()).as_str()))
    );
    assert_eq!(receipt.artifact_declaration("other.txt"), None);
    assert!(matches!(
        c.approve_handoff(
            receipt,
            "result.txt",
            "wrong bytes".into(),
            readers(&["bob"])
        ),
        Err(Error::Artifact)
    ));
    let artifact = c
        .approve_handoff(receipt, "result.txt", body.into(), readers(&["bob"]))
        .unwrap();
    assert_eq!(artifact.producer_identity().unwrap(), wire.identity);
    assert_eq!(artifact.producer_launch_sha256, wire.launch_sha256);
    assert_eq!(artifact.producer_event_sha256, sha256(&framed));
    assert!(graph.validate_handoff_reference(&artifact).is_ok());

    let mut bad = artifact.clone();
    bad.producer_event_sha256 = "not-a-digest".into();
    assert_eq!(graph.validate_handoff_reference(&bad), Err(Error::Artifact));
    let mut bad = artifact.clone();
    bad.key.attempt += 1;
    assert_eq!(graph.validate_handoff_reference(&bad), Err(Error::Artifact));
    let mut bad = artifact.clone();
    bad.producer.member_id = "other-worker".into();
    assert_eq!(graph.validate_handoff_reference(&bad), Err(Error::Artifact));
    let mut bad = artifact.clone();
    bad.bytes = u64::from(graph.worker_descriptor().capabilities.max_output_bytes) + 1;
    assert_eq!(graph.validate_handoff_reference(&bad), Err(Error::Artifact));
    let mut bad = artifact.clone();
    bad.sensitivity = Sensitivity::ProjectPrivate;
    assert_eq!(graph.validate_handoff_reference(&bad), Err(Error::Artifact));

    let r = graph.task_scope(REVIEWER_JOB, 1).unwrap();
    let reviewed = c
        .review_work_order(graph_draft(
            &r,
            Role::Reviewer,
            "fixture:review",
            vec![artifact.key.clone()],
            vec![WORKER_JOB],
        ))
        .unwrap();
    assert!(graph.validate_order(reviewed.wire()).is_ok());
    assert_eq!(reviewed.wire().handoffs[0].text, body);
    let route = graph.reviewer_descriptor();
    let spec = c
        .approve_launch(
            reviewed,
            &r,
            (&route.id, &route.version, &route.profile),
            &id(2),
        )
        .unwrap();
    assert!(graph.validate_envelope(spec.envelope()).is_ok());
    // Rehashing an otherwise internally valid alternate route does not
    // match the immutable graph's designated reviewer connector.
    let mut wrong_route = spec.envelope().clone();
    wrong_route.connector = graph.worker_descriptor().clone();
    recompute_envelope(&mut wrong_route);
    assert!(wrong_route.validate().is_ok());
    assert_eq!(graph.validate_envelope(&wrong_route), Err(Error::Connector));
    let mut wrong_body = spec.envelope().clone();
    wrong_body.work.handoffs[0].text = "tampered".into();
    recompute_envelope(&mut wrong_body);
    assert!(graph.validate_envelope(&wrong_body).is_err());

    // A syntactically plausible digest can be encoded as untrusted wire
    // data. It cannot create a catalog grant or prove a committed predecessor.
    let mut relabeled = spec.envelope().clone();
    relabeled.work.handoffs[0].reference.producer_event_sha256 = sha256(b"other events");
    recompute_envelope(&mut relabeled);
    assert!(relabeled.validate().is_ok());
    let other = ReviewCatalog::new(EPOCH, "p", "g").unwrap();
    assert!(matches!(
        other.review_work_order(graph_draft(
            &r,
            Role::Reviewer,
            "fixture:review",
            vec![artifact.key],
            vec![WORKER_JOB]
        )),
        Err(Error::Missing)
    ));
    let (real_envelope, gate) = c.start_synthetic(spec, &r).unwrap();
    assert_eq!(c.revalidate_started(&gate, &relabeled), Err(Error::Body));
    assert!(c.revalidate_started(&gate, &real_envelope).is_ok());
}

fn fanout_descriptor(worker: bool) -> ConnectorDescriptor {
    ConnectorDescriptor {
        id: if worker {
            "awb-synthetic-artifact-worker".into()
        } else {
            "awb-synthetic-reviewer".into()
        },
        version: "v2".into(),
        profile: "isolated-fixture".into(),
        capabilities: CapabilityManifest {
            mode: ConnectorMode::SyntheticProcess,
            structured_events: true,
            supports_cancel: true,
            allowed_channels: BTreeSet::from([OutputChannel::Agent]),
            max_sensitivity: Sensitivity::Public,
            max_events: 64,
            max_output_bytes: 8192,
            max_artifacts: u16::from(worker),
            timeout_ms: 3000,
        },
    }
}
fn fanout_draft() -> FanoutGraphDraft {
    // Intentionally unsorted, including reviewer job 2 < worker job 10.
    FanoutGraphDraft {
        workers: vec![
            WorkerNode {
                job_id: 20,
                member_id: "dave".into(),
            },
            WorkerNode {
                job_id: 10,
                member_id: "alice".into(),
            },
        ],
        reviewers: vec![
            ReviewerNode {
                job_id: 40,
                member_id: "erin".into(),
                worker_job_id: 20,
            },
            ReviewerNode {
                job_id: 30,
                member_id: "charlie".into(),
                worker_job_id: 10,
            },
            ReviewerNode {
                job_id: 2,
                member_id: "bob".into(),
                worker_job_id: 10,
            },
        ],
    }
}
fn fanout_graph(d: FanoutGraphDraft) -> Result<FanoutReviewGraph> {
    FanoutReviewGraph::new(
        EPOCH,
        "p",
        "g",
        "run",
        d,
        fanout_descriptor(true),
        fanout_descriptor(false),
        &sha256(b"fixture v2"),
    )
}
fn fanout_cat(graph: &FanoutReviewGraph) -> ReviewCatalog {
    let mut cat = ReviewCatalog::new(EPOCH, "p", "g").unwrap();
    cat.register_connector(graph.worker_descriptor().clone())
        .unwrap();
    cat.register_connector(graph.reviewer_descriptor().clone())
        .unwrap();
    cat.register_fanout_graph(graph).unwrap();
    cat
}
fn complete_fanout_worker(
    cat: &mut ReviewCatalog,
    graph: &FanoutReviewGraph,
    job: u32,
    attempt: u32,
    dispatch: u32,
    body: &str,
) -> RunReport {
    let scope = graph.task_scope(job, attempt).unwrap();
    let order = cat
        .review_work_order(graph_draft(
            &scope,
            Role::Worker,
            "fixture:artifact-success",
            vec![],
            vec![],
        ))
        .unwrap();
    let route = graph.worker_descriptor();
    let spec = cat
        .approve_launch(
            order,
            &scope,
            (&route.id, &route.version, &route.profile),
            &id(dispatch),
        )
        .unwrap();
    assert!(graph.validate_envelope(spec.envelope()).is_ok());
    let (wire, mut gate) = cat.start_synthetic(spec, &scope).unwrap();
    for (seq, kind) in [
        EventKind::Session {
            session_id: "session".into(),
        },
        EventKind::Output {
            channel: OutputChannel::Agent,
            text: body.into(),
        },
        EventKind::Artifact {
            name: "result.txt".into(),
            bytes: body.len() as u64,
            sha256: sha256(body.as_bytes()),
        },
        EventKind::Final {
            outcome: Outcome::Completed,
        },
    ]
    .into_iter()
    .enumerate()
    {
        gate.push_line(&event(&wire, seq as u64 + 1, kind)).unwrap();
    }
    gate.finish(ProcessObservation::ExitSuccess)
}

#[test]
fn bounded_fanout_topology_roster_and_plan_serialization_fail_closed() {
    let graph = fanout_graph(fanout_draft()).unwrap();
    assert_eq!(graph.job_ids(), vec![2, 10, 20, 30, 40]);
    assert_eq!(graph.predecessor(2), Ok(Some(10)));
    assert_eq!(graph.predecessor(10), Ok(None));
    assert_eq!(graph.successors(10), Ok(vec![2, 30]));
    assert_eq!(graph.successors(20), Ok(vec![40]));
    assert_eq!(graph.successors(2), Err(Error::Dependency));
    assert_eq!(graph.task_scope(2, 1).unwrap().member_id, "bob");
    assert_eq!(graph.task_scope(2, 0), Err(Error::Scope));
    assert_eq!(graph.role_for(10), Ok(Role::Worker));
    assert_eq!(graph.role_for(2), Ok(Role::Reviewer));
    assert_eq!(graph.members().len(), 5);
    assert_eq!(graph.members()[0].member_id, "alice");
    assert_eq!(graph.members()[0].role, TeamRole::Worker);
    let mut reordered = fanout_draft();
    reordered.workers.reverse();
    reordered.reviewers.reverse();
    assert_eq!(graph, fanout_graph(reordered).unwrap());

    // A worker may have no outgoing edge as long as the overall graph
    // includes a reviewer; it cannot generate an unrelated handoff grant.
    let mut standalone = fanout_draft();
    standalone.workers.push(WorkerNode {
        job_id: 80,
        member_id: "zed".into(),
    });
    assert_eq!(fanout_graph(standalone).unwrap().successors(80), Ok(vec![]));

    let encoded = serde_json::to_vec(&graph).unwrap();
    let plan = ReviewPlan::Fanout(graph.clone());
    assert_eq!(serde_json::to_vec(&plan).unwrap(), encoded);
    let decoded: ReviewPlan = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded, plan);
    assert_eq!(decoded.digest().unwrap(), graph.digest().unwrap());

    // Legacy graph serialization/digest is unchanged by the union.
    let fixed = fixed_graph();
    let fixed_bytes = serde_json::to_vec(&fixed).unwrap();
    let fixed_plan = ReviewPlan::Fixed(fixed.clone());
    assert_eq!(serde_json::to_vec(&fixed_plan).unwrap(), fixed_bytes);
    let parsed: ReviewPlan = serde_json::from_slice(&fixed_bytes).unwrap();
    assert_eq!(parsed, fixed_plan);
    assert_eq!(parsed.digest().unwrap(), fixed.digest().unwrap());
    assert_eq!(parsed.predecessor(REVIEWER_JOB), Ok(Some(WORKER_JOB)));
    assert_eq!(parsed.job_ids(), vec![WORKER_JOB, REVIEWER_JOB]);

    // Both raw duplicate known fields and unknown/mixed shape data are denied.
    // Test untagged union's Content deserializer, not a lossy Value round trip.
    for input in [&encoded, &fixed_bytes] {
        let text = String::from_utf8(input.clone()).unwrap();
        let duplicate = format!("{{\"format\":\"garbage\",{}", &text[1..]);
        assert!(serde_json::from_str::<ReviewPlan>(&duplicate).is_err());
        let duplicate = text.replacen(
            "\"max_artifacts\":1",
            "\"max_artifacts\":1,\"max_artifacts\":1",
            1,
        );
        assert_ne!(duplicate, text);
        assert!(serde_json::from_str::<ReviewPlan>(&duplicate).is_err());
    }
    let original: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    for (field, value) in [
        ("format", serde_json::json!("awb-fixed-review-graph-v1")),
        ("worker_member", serde_json::json!("alice")),
        ("extra_instruction", serde_json::json!("shell")),
        ("members", serde_json::json!([])),
    ] {
        let mut invalid = original.clone();
        invalid[field] = value;
        assert!(serde_json::from_value::<ReviewPlan>(invalid).is_err());
    }
    let mut invalid = original.clone();
    invalid["workers"].as_array_mut().unwrap().reverse();
    assert!(serde_json::from_value::<ReviewPlan>(invalid).is_err());
    let mut invalid = original.clone();
    invalid["members"][0]["role"] = serde_json::json!("reviewer");
    assert!(serde_json::from_value::<ReviewPlan>(invalid).is_err());
    let mut invalid = original.clone();
    invalid["worker_descriptor"]["version"] = serde_json::json!("v1");
    assert!(serde_json::from_value::<ReviewPlan>(invalid).is_err());
    let mut invalid = original;
    invalid["reviewers"][0]["worker_job_id"] = serde_json::json!(30);
    assert!(serde_json::from_value::<ReviewPlan>(invalid).is_err());

    let mut d = fanout_draft();
    d.workers[0].job_id = 0;
    assert!(fanout_graph(d).is_err());
    let mut d = fanout_draft();
    d.reviewers[0].job_id = 10;
    assert!(fanout_graph(d).is_err());
    let mut d = fanout_draft();
    d.reviewers[0].member_id = "ALICE".into();
    assert!(fanout_graph(d).is_err());
    let mut d = fanout_draft();
    d.reviewers[0].worker_job_id = 2;
    assert!(fanout_graph(d).is_err());
    let mut d = fanout_draft();
    d.reviewers[0].worker_job_id = 999;
    assert!(fanout_graph(d).is_err());
    let mut d = fanout_draft();
    d.workers.clear();
    assert!(fanout_graph(d).is_err());
    let mut d = fanout_draft();
    d.reviewers.clear();
    assert!(fanout_graph(d).is_err());
    let mut d = fanout_draft();
    for i in 0..=MAX_FANOUT_WORKERS {
        d.workers.push(WorkerNode {
            job_id: 100 + i as u32,
            member_id: format!("worker-{i}"),
        });
    }
    assert!(fanout_graph(d).is_err());
    let mut d = fanout_draft();
    for i in 0..=MAX_FANOUT_REVIEWERS {
        d.reviewers.push(ReviewerNode {
            job_id: 100 + i as u32,
            member_id: format!("reviewer-{i}"),
            worker_job_id: 10,
        });
    }
    assert!(fanout_graph(d).is_err());
    assert!(
        serde_json::from_str::<FanoutGraphDraft>(r#"{"workers":[],"reviewers":[],"members":[]}"#)
            .is_err()
    );
}

#[test]
fn fanout_separate_reader_approvals_cannot_swap_worker_or_expand_legacy_acl() {
    let graph = fanout_graph(fanout_draft()).unwrap();
    let mut c = fanout_cat(&graph);
    let body = "identical synthetic body for different workers";
    let a = complete_fanout_worker(&mut c, &graph, 10, 1, 1, body);
    let a_receipt = a.completion().unwrap();
    let b = complete_fanout_worker(&mut c, &graph, 20, 1, 2, body);
    let b_receipt = b.completion().unwrap();
    let key_a = ArtifactKey {
        run_id: "run".into(),
        job_id: 10,
        attempt: 1,
        name: "result.txt".into(),
    };
    let key_b = ArtifactKey {
        run_id: "run".into(),
        job_id: 20,
        attempt: 1,
        name: "result.txt".into(),
    };
    let reviewer_a = graph.task_scope(2, 1).unwrap();
    let reviewer_b = graph.task_scope(30, 1).unwrap();
    let reviewer_c = graph.task_scope(40, 1).unwrap();
    let review = |s: &AttemptScope, key, pred: u32| {
        graph_draft(s, Role::Reviewer, "fixture:review", vec![key], vec![pred])
    };
    assert!(matches!(
        c.review_work_order(review(&reviewer_a, key_a.clone(), 10)),
        Err(Error::Missing)
    ));
    assert!(matches!(
        c.approve_handoff(
            a_receipt,
            "result.txt",
            body.into(),
            readers(&["bob", "charlie"])
        ),
        Err(Error::Denied)
    ));
    assert!(matches!(
        c.approve_fanout_handoff(&graph, a_receipt, "result.txt", body.into(), 40),
        Err(Error::Dependency)
    ));
    let reference_a = c
        .approve_fanout_handoff(&graph, a_receipt, "result.txt", body.into(), 2)
        .unwrap();
    let approved_a = c
        .review_work_order(review(&reviewer_a, key_a.clone(), 10))
        .unwrap();
    assert!(matches!(
        c.review_work_order(review(&reviewer_b, key_a.clone(), 10)),
        Err(Error::Denied)
    ));
    assert!(matches!(
        c.approve_fanout_handoff(&graph, a_receipt, "result.txt", "different".into(), 30),
        Err(Error::Artifact)
    ));
    assert!(matches!(
        c.review_work_order(review(&reviewer_b, key_a.clone(), 10)),
        Err(Error::Denied)
    ));
    let mut changed = fanout_draft();
    changed
        .reviewers
        .iter_mut()
        .find(|n| n.job_id == 40)
        .unwrap()
        .worker_job_id = 10;
    let other_graph = fanout_graph(changed).unwrap();
    assert!(matches!(
        c.approve_fanout_handoff(&other_graph, a_receipt, "result.txt", body.into(), 40),
        Err(Error::StaleReview)
    ));

    // Another catalog can create the same wire identity and even same events,
    // but it cannot grant reader authority in this pinned catalog.
    let mut foreign = fanout_cat(&graph);
    let fake_a = complete_fanout_worker(&mut foreign, &graph, 10, 1, 1, body);
    assert_eq!(
        fake_a.completion().unwrap().identity(),
        a_receipt.identity()
    );
    assert_eq!(
        fake_a.completion().unwrap().event_sha256(),
        a_receipt.event_sha256()
    );
    assert!(matches!(
        c.approve_fanout_handoff(
            &graph,
            fake_a.completion().unwrap(),
            "result.txt",
            body.into(),
            30
        ),
        Err(Error::StaleReview)
    ));

    let reference_b = c
        .approve_fanout_handoff(&graph, b_receipt, "result.txt", body.into(), 40)
        .unwrap();
    assert_eq!(reference_a.sha256, reference_b.sha256);
    assert_ne!(
        reference_a.producer_dispatch_id,
        reference_b.producer_dispatch_id
    );
    assert_eq!(
        graph.validate_handoff_reference_for(40, &reference_a),
        Err(Error::Artifact)
    );
    assert_eq!(
        graph.validate_handoff_reference_for(2, &reference_b),
        Err(Error::Artifact)
    );
    let approved_c = c
        .review_work_order(review(&reviewer_c, key_b.clone(), 20))
        .unwrap();
    assert!(approved_c.wire().handoffs[0].reference == reference_b);
    assert!(matches!(
        c.review_work_order(review(&reviewer_c, key_a.clone(), 10)),
        Err(Error::Denied)
    ));

    // Second explicit A→reviewer edge, same artifact record. First reviewed
    // preview remains valid because an additive exact reader grant doesn't
    // revoke or replace its immutable content.
    let same_a = c
        .approve_fanout_handoff(&graph, a_receipt, "result.txt", body.into(), 30)
        .unwrap();
    assert!(same_a == reference_a);
    let same_again = c
        .approve_fanout_handoff(&graph, a_receipt, "result.txt", body.into(), 30)
        .unwrap();
    assert!(same_again == reference_a);
    let approved_b = c
        .review_work_order(review(&reviewer_b, key_a.clone(), 10))
        .unwrap();
    assert!(approved_b.wire().handoffs[0].reference == reference_a);
    assert!(approved_a.wire().handoffs[0].reference == reference_a);

    let route = graph.reviewer_descriptor();
    let spec = c
        .approve_launch(
            approved_a,
            &reviewer_a,
            (&route.id, &route.version, &route.profile),
            &id(3),
        )
        .unwrap();
    assert!(graph.validate_envelope(spec.envelope()).is_ok());
    let (wire, gate) = c.start_synthetic(spec, &reviewer_a).unwrap();
    assert!(c.revalidate_started(&gate, &wire).is_ok());
    let mut swapped = wire.clone();
    swapped.work.handoffs[0].reference = reference_b;
    recompute_envelope(&mut swapped);
    assert!(graph.validate_envelope(&swapped).is_err());
    assert_eq!(c.revalidate_started(&gate, &swapped), Err(Error::Body));
    let spec_b = c
        .approve_launch(
            approved_b,
            &reviewer_b,
            (&route.id, &route.version, &route.profile),
            &id(4),
        )
        .unwrap();
    assert!(graph.validate_envelope(spec_b.envelope()).is_ok());
    let spec_c = c
        .approve_launch(
            approved_c,
            &reviewer_c,
            (&route.id, &route.version, &route.profile),
            &id(5),
        )
        .unwrap();
    assert!(graph.validate_envelope(spec_c.envelope()).is_ok());

    // Reopening a graph in a fresh catalog does not reconstruct the grant.
    let fresh = fanout_cat(&graph);
    assert!(matches!(
        fresh.review_work_order(review(&reviewer_a, key_a.clone(), 10)),
        Err(Error::Missing)
    ));
    c.revoke_artifact(&key_a).unwrap();
    assert!(matches!(
        c.approve_fanout_handoff(&graph, a_receipt, "result.txt", body.into(), 30),
        Err(Error::StaleReview)
    ));
    assert!(c.revalidate_started(&gate, &wire).is_err());
}

#[test]
fn pinned_fanout_catalog_rejects_retroactive_graph_and_non_graph_orders() {
    let graph = fanout_graph(fanout_draft()).unwrap();
    let mut c = ReviewCatalog::new(EPOCH, "p", "g").unwrap();
    c.register_connector(graph.worker_descriptor().clone())
        .unwrap();
    c.register_connector(graph.reviewer_descriptor().clone())
        .unwrap();
    let w = graph.task_scope(10, 1).unwrap();
    let draft_for = |s: &AttemptScope, instruction: &str| {
        graph_draft(s, Role::Worker, instruction, vec![], vec![])
    };
    let before_pin = c
        .review_work_order(draft_for(&w, "fixture:artifact-success"))
        .unwrap();
    c.register_fanout_graph(&graph).unwrap();
    assert_eq!(c.register_fanout_graph(&graph), Err(Error::Transition));
    let route = graph.worker_descriptor();
    assert!(matches!(
        c.approve_launch(
            before_pin,
            &w,
            (&route.id, &route.version, &route.profile),
            &id(1)
        ),
        Err(Error::StaleReview)
    ));
    assert!(matches!(
        c.register_source(
            source(),
            "unapproved private data".into(),
            Sensitivity::ProjectPrivate,
            readers(&["alice"])
        ),
        Err(Error::Denied)
    ));
    assert_eq!(
        c.register_connector(connector("other", ConnectorMode::Fake)),
        Err(Error::Connector)
    );
    assert!(matches!(
        c.review_work_order(draft_for(&w, "arbitrary command")),
        Err(Error::Input)
    ));
    let mut wrong = w.clone();
    wrong.run_id = "other-run".into();
    assert!(matches!(
        c.review_work_order(draft_for(&wrong, "fixture:artifact-success")),
        Err(Error::Scope)
    ));
    let mut wrong = w.clone();
    wrong.member_id = "dave".into();
    assert!(matches!(
        c.review_work_order(draft_for(&wrong, "fixture:artifact-success")),
        Err(Error::Scope)
    ));
    let review = c
        .review_work_order(draft_for(&w, "fixture:artifact-success"))
        .unwrap();
    let bad_route = graph.reviewer_descriptor();
    assert!(matches!(
        c.approve_launch(
            review,
            &w,
            (&bad_route.id, &bad_route.version, &bad_route.profile),
            &id(1)
        ),
        Err(Error::Connector)
    ));
    // Wrong route failed before consuming attempt. A genuine later launch
    // may consume it, and old receipts still cannot be re-approved afterward.
    let done = complete_fanout_worker(&mut c, &graph, 10, 1, 1, "body");
    let _next = complete_fanout_worker(&mut c, &graph, 10, 2, 2, "body");
    assert!(matches!(
        c.approve_fanout_handoff(
            &graph,
            done.completion().unwrap(),
            "result.txt",
            "body".into(),
            2
        ),
        Err(Error::StaleAttempt)
    ));
    // A catalog with already consumed launches cannot be pinned later.
    let mut no_plan = ReviewCatalog::new(EPOCH, "p", "g").unwrap();
    no_plan
        .register_connector(graph.worker_descriptor().clone())
        .unwrap();
    no_plan
        .register_connector(graph.reviewer_descriptor().clone())
        .unwrap();
    // An ordinary legacy authority can consume an attempt, but the v2
    // route itself can no longer be used without its graph pin.
    no_plan
        .register_connector(connector("legacy-fake", ConnectorMode::Fake))
        .unwrap();
    let prior = no_plan
        .review_work_order(draft_for(&w, "fixture:artifact-success"))
        .unwrap();
    let _prior = no_plan
        .approve_launch(prior, &w, ("legacy-fake", "v1", "synthetic"), &id(1))
        .unwrap();
    assert_eq!(
        no_plan.register_fanout_graph(&graph),
        Err(Error::Transition)
    );
}

#[test]
fn reserved_fanout_v2_route_cannot_authorize_without_graph_pin() {
    let graph = fanout_graph(fanout_draft()).unwrap();
    let mut unpinned = ReviewCatalog::new(EPOCH, "p", "g").unwrap();
    unpinned
        .register_connector(graph.worker_descriptor().clone())
        .unwrap();
    unpinned
        .register_connector(graph.reviewer_descriptor().clone())
        .unwrap();
    let w = graph.task_scope(10, 1).unwrap();
    let order = unpinned
        .review_work_order(graph_draft(
            &w,
            Role::Worker,
            "fixture:artifact-success",
            vec![],
            vec![],
        ))
        .unwrap();
    let route = graph.worker_descriptor();
    assert!(matches!(
        unpinned.approve_launch(
            order,
            &w,
            (&route.id, &route.version, &route.profile),
            &id(20)
        ),
        Err(Error::Denied)
    ));
    // The known-denied approval did not consume the attempt. The same
    // correctly pinned graph may now produce a new genuine reviewed order.
    unpinned.register_fanout_graph(&graph).unwrap();
    let order = unpinned
        .review_work_order(graph_draft(
            &w,
            Role::Worker,
            "fixture:artifact-success",
            vec![],
            vec![],
        ))
        .unwrap();
    assert!(
        unpinned
            .approve_launch(
                order,
                &w,
                (&route.id, &route.version, &route.profile),
                &id(20)
            )
            .is_ok()
    );
}

#[test]
fn sealed_fanout_launch_rejects_another_graph_with_the_same_current_slot() {
    let graph_a = fanout_graph(fanout_draft()).unwrap();
    let mut changed = fanout_draft();
    // Only the unrelated reviewer edge changes; current worker job10 scope,
    // role, route and task text can be identical in both valid graphs.
    changed
        .reviewers
        .iter_mut()
        .find(|n| n.job_id == 40)
        .unwrap()
        .worker_job_id = 10;
    let graph_b = fanout_graph(changed).unwrap();
    assert_ne!(graph_a.digest().unwrap(), graph_b.digest().unwrap());
    let scope = graph_a.task_scope(10, 1).unwrap();
    assert_eq!(scope, graph_b.task_scope(10, 1).unwrap());
    let mut c = fanout_cat(&graph_a);
    let order = c
        .review_work_order(graph_draft(
            &scope,
            Role::Worker,
            "fixture:artifact-success",
            vec![],
            vec![],
        ))
        .unwrap();
    assert!(graph_b.validate_order(order.wire()).is_ok());
    let route = graph_a.worker_descriptor();
    let spec = c
        .approve_launch(
            order,
            &scope,
            (&route.id, &route.version, &route.profile),
            &id(21),
        )
        .unwrap();
    assert!(graph_a.validate_envelope(spec.envelope()).is_ok());
    assert!(graph_b.validate_envelope(spec.envelope()).is_err());
    let digest_a = graph_a.digest().unwrap();
    let digest_b = graph_b.digest().unwrap();
    assert_eq!(spec.graph_sha256(), Some(digest_a.as_str()));
    assert_eq!(
        spec.envelope().graph_sha256.as_deref(),
        Some(digest_a.as_str())
    );
    let mut c_b = fanout_cat(&graph_b);
    let order_b = c_b
        .review_work_order(graph_draft(
            &scope,
            Role::Worker,
            "fixture:artifact-success",
            vec![],
            vec![],
        ))
        .unwrap();
    let spec_b = c_b
        .approve_launch(
            order_b,
            &scope,
            (&route.id, &route.version, &route.profile),
            &id(21),
        )
        .unwrap();
    assert_eq!(spec_b.envelope().identity, spec.envelope().identity);
    assert_eq!(spec_b.graph_sha256(), Some(digest_b.as_str()));
    assert_ne!(
        spec_b.envelope().launch_sha256,
        spec.envelope().launch_sha256
    );
    let (wire, gate) = c.start_synthetic(spec, &scope).unwrap();
    assert_eq!(gate.graph_sha256(), Some(digest_a.as_str()));
    assert!(c.revalidate_started(&gate, &wire).is_ok());

    // Untrusted data may recalculate a coherent v2 hash for another graph,
    // but that never changes the sealed gate/catalog issued authority.
    let mut forged = wire.clone();
    forged.graph_sha256 = Some(digest_b);
    recompute_envelope(&mut forged);
    assert!(forged.validate().is_ok());
    assert!(graph_b.validate_envelope(&forged).is_ok());
    assert!(graph_a.validate_envelope(&forged).is_err());
    assert_eq!(c.revalidate_started(&gate, &forged), Err(Error::Body));

    // Missing or explicitly-null graph hash is not a valid v2 envelope.
    forged.graph_sha256 = None;
    recompute_envelope(&mut forged);
    assert_eq!(forged.validate(), Err(Error::Body));
    let mut raw = serde_json::to_value(&wire).unwrap();
    raw["graph_sha256"] = serde_json::Value::Null;
    assert!(serde_json::from_value::<WireEnvelope>(raw).is_err());
}

#[test]
fn legacy_envelope_preserves_v1_wire_shape_and_launch_digest() {
    let mut c = cat();
    let scope = scope(1, "alice", AgentStep::Work, 1);
    let spec = launch(
        &mut c,
        &scope,
        Role::Worker,
        "fake-a",
        22,
        vec![],
        vec![],
        vec![],
    );
    let wire = spec.envelope();
    assert_eq!(spec.graph_sha256(), None);
    assert_eq!(
        wire.launch_sha256,
        sha256(&serde_json::to_vec(&(&wire.identity, &wire.connector, &wire.work)).unwrap())
    );
    let value = serde_json::to_value(wire).unwrap();
    assert!(value.get("graph_sha256").is_none());
    let encoded = serde_json::to_vec(wire).unwrap();
    let decoded = WireEnvelope::decode_bounded(&encoded).unwrap();
    assert_eq!(serde_json::to_vec(&decoded).unwrap(), encoded);
    let mut forged = wire.clone();
    forged.graph_sha256 = Some(sha256(b"fake plan"));
    recompute_envelope(&mut forged);
    assert_eq!(forged.validate(), Err(Error::Body));
    let (wire, gate) = c.start_synthetic(spec, &scope).unwrap();
    assert_eq!(gate.graph_sha256(), None);
    assert!(c.revalidate_started(&gate, &wire).is_ok());
}

#[test]
fn fanout_configuration_requires_objects_not_serde_positional_arrays() {
    for input in [
        r#"[[[17,"worker-a"]],[[101,"reviewer-a",17]]]"#,
        r#"{"workers":[[17,"worker-a"]],"reviewers":[{"job_id":101,"member_id":"reviewer-a","worker_job_id":17}]}"#,
        r#"{"workers":[{"job_id":17,"member_id":"worker-a"}],"reviewers":[[101,"reviewer-a",17]]}"#,
        r#"{"workers":[{"job_id":17,"job_id":19,"member_id":"worker-a"}],"reviewers":[{"job_id":101,"member_id":"reviewer-a","worker_job_id":17}]}"#,
    ] {
        assert!(
            serde_json::from_str::<FanoutGraphDraft>(input).is_err(),
            "{input}"
        );
    }
    assert!(serde_json::from_str::<FanoutGraphDraft>(
        r#"{"workers":[{"job_id":17,"member_id":"worker-a"}],"reviewers":[{"job_id":101,"member_id":"reviewer-a","worker_job_id":17}]}"#
    ).is_ok());

    // The new persisted graph keeps the same named canonical layout, but
    // positional top-level/nested arrays and descriptor/capability arrays
    // are also rejected, including on the untagged Plan decoder.
    let graph = fanout_graph(fanout_draft()).unwrap();
    let value = serde_json::to_value(&graph).unwrap();
    let positional: Vec<_> = [
        "format",
        "workspace_epoch",
        "project_id",
        "goal_id",
        "run_id",
        "members",
        "workers",
        "reviewers",
        "worker_descriptor",
        "reviewer_descriptor",
        "fixture_sha256",
    ]
    .into_iter()
    .map(|key| value[key].clone())
    .collect();
    assert!(serde_json::from_value::<FanoutReviewGraph>(serde_json::json!(positional)).is_err());
    assert!(serde_json::from_value::<ReviewPlan>(serde_json::json!(positional)).is_err());
    let mut bad = value.clone();
    bad["workers"][0] = serde_json::json!([10, "alice"]);
    assert!(serde_json::from_value::<ReviewPlan>(bad).is_err());
    let mut bad = value.clone();
    bad["members"][0] = serde_json::json!(["alice", "worker"]);
    assert!(serde_json::from_value::<ReviewPlan>(bad).is_err());
    let mut bad = value.clone();
    let descriptor = &value["worker_descriptor"];
    bad["worker_descriptor"] = serde_json::json!([
        descriptor["id"],
        descriptor["version"],
        descriptor["profile"],
        descriptor["capabilities"]
    ]);
    assert!(serde_json::from_value::<ReviewPlan>(bad).is_err());
    let mut bad = value;
    let caps = bad["worker_descriptor"]["capabilities"].clone();
    bad["worker_descriptor"]["capabilities"] = serde_json::json!([
        caps["mode"],
        caps["structured_events"],
        caps["supports_cancel"],
        caps["allowed_channels"],
        caps["max_sensitivity"],
        caps["max_events"],
        caps["max_output_bytes"],
        caps["max_artifacts"],
        caps["timeout_ms"]
    ]);
    assert!(serde_json::from_value::<ReviewPlan>(bad).is_err());
}
