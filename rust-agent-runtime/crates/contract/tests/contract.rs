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
    e.launch_sha256 = sha256(&serde_json::to_vec(&(&e.identity, &e.connector, &e.work)).unwrap());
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
