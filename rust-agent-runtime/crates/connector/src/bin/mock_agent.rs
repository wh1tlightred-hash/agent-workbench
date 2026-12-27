//! Known synthetic fixture only. No tools, file access, shell, network,
//! credentials or descendant processes. Instruction markers select deterministic
//! failure modes solely to exercise the supervisor against public test inputs.
use awb_agent_contract::{
    AgentEvent, DispatchIdentity, EventKind, FailureReason, MAX_PAYLOAD, Outcome, OutputChannel,
    WireEnvelope, sha256,
};
use awb_synthetic_agent_cli::{
    FIXTURE_MARKER, FixtureRoute, MAX_STDERR, MAX_STDOUT, RESULT_ARTIFACT_NAME, REVIEW_FAIL_MARKER,
    Verdict, expected_review_verdict, validate_fixture_envelope,
};
use std::{
    io::{self, Read, Write},
    time::Duration,
};
fn emit(out: &mut impl Write, id: &DispatchIdentity, seq: u64, kind: EventKind) -> io::Result<()> {
    serde_json::to_writer(
        &mut *out,
        &AgentEvent {
            identity: id.clone(),
            seq,
            kind,
        },
    )
    .map_err(io::Error::other)?;
    out.write_all(b"\n")?;
    out.flush()
}
fn run() -> io::Result<bool> {
    if std::env::args_os().count() != 1 {
        return Ok(false);
    }
    let mut input = Vec::new();
    io::stdin()
        .lock()
        .take((MAX_PAYLOAD + 1) as u64)
        .read_to_end(&mut input)?;
    let Ok(envelope) = WireEnvelope::decode_bounded(&input) else {
        return Ok(false);
    };
    let Ok(route) = validate_fixture_envelope(&envelope) else {
        return Ok(false);
    };
    let scenario = &envelope.work.instruction;
    let mut id = envelope.identity.clone();
    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    match scenario.as_str() {
        "fixture:timeout" => {
            std::thread::sleep(Duration::from_secs(30));
            return Ok(false);
        }
        "fixture:oversized-stdout" => {
            out.write_all(&vec![b'x'; MAX_STDOUT + 1])?;
            return Ok(false);
        }
        "fixture:oversized-stderr" => {
            err.write_all(&vec![b'x'; MAX_STDERR + 1])?;
            return Ok(false);
        }
        "fixture:malformed" => {
            out.write_all(b"not-json\n")?;
            return Ok(true);
        }
        "fixture:wrong-identity" => id.attempt = id.attempt.wrapping_add(1),
        _ => {}
    }
    emit(
        &mut out,
        &id,
        1,
        EventKind::Session {
            session_id: format!("synthetic-session-{}", std::process::id()),
        },
    )?;
    match scenario.as_str() {
        "fixture:fake-tool" => {
            out.write_all(b"{\"kind\":{\"type\":\"tool_call\"}}\n")?;
            return Ok(true);
        }
        "fixture:artifact" => {
            emit(
                &mut out,
                &id,
                2,
                EventKind::Artifact {
                    name: "synthetic.txt".into(),
                    bytes: 1,
                    sha256: "0".repeat(64),
                },
            )?;
            return Ok(true);
        }
        "fixture:wrong-channel" => {
            emit(
                &mut out,
                &id,
                2,
                EventKind::Output {
                    channel: OutputChannel::Stderr,
                    text: "synthetic".into(),
                },
            )?;
            return Ok(true);
        }
        _ => {}
    }
    if route == FixtureRoute::ArtifactWorker && scenario.starts_with("fixture:artifact-") {
        let text = if scenario == "fixture:artifact-review-fail" {
            REVIEW_FAIL_MARKER
        } else if scenario == "fixture:artifact-wrong-body" {
            "UNEXPECTED_SYNTHETIC_BODY"
        } else {
            FIXTURE_MARKER
        };
        emit(
            &mut out,
            &id,
            2,
            EventKind::Output {
                channel: OutputChannel::Agent,
                text: text.into(),
            },
        )?;
        let mut seq = 3;
        if scenario != "fixture:artifact-missing" {
            let name = if scenario == "fixture:artifact-wrong-name" {
                "other.txt"
            } else {
                RESULT_ARTIFACT_NAME
            };
            let hash = if scenario == "fixture:artifact-wrong-hash" {
                "0".repeat(64)
            } else {
                sha256(text.as_bytes())
            };
            let size = text.len() as u64 + u64::from(scenario == "fixture:artifact-wrong-size");
            emit(
                &mut out,
                &id,
                seq,
                EventKind::Artifact {
                    name: name.into(),
                    bytes: size,
                    sha256: hash.clone(),
                },
            )?;
            seq += 1;
            if scenario == "fixture:artifact-duplicate" {
                emit(
                    &mut out,
                    &id,
                    seq,
                    EventKind::Artifact {
                        name: name.into(),
                        bytes: size,
                        sha256: hash,
                    },
                )?;
                seq += 1;
            }
        }
        emit(
            &mut out,
            &id,
            seq,
            EventKind::Final {
                outcome: Outcome::Completed,
            },
        )?;
        return Ok(true);
    }
    if route == FixtureRoute::Reviewer {
        let mut verdict = expected_review_verdict(&envelope).map_err(io::Error::other)?;
        match scenario.as_str() {
            "fixture:review-wrong-hash" => verdict.reviewed_sha256 = "0".repeat(64),
            "fixture:review-wrong-producer" => {
                verdict.producer.attempt = verdict.producer.attempt.wrapping_add(1)
            }
            "fixture:review-wrong-event" => verdict.producer_event_sha256 = "0".repeat(64),
            "fixture:review-wrong-launch" => verdict.producer_launch_sha256 = "0".repeat(64),
            "fixture:review-wrong-artifact" => verdict.reviewed_artifact.name = "other.txt".into(),
            "fixture:review-wrong-verdict" => {
                verdict.verdict = if verdict.verdict == Verdict::Pass {
                    Verdict::Fail
                } else {
                    Verdict::Pass
                }
            }
            _ => {}
        }
        let mut text = serde_json::to_string(&verdict).map_err(io::Error::other)?;
        if scenario == "fixture:review-extra-field" {
            text.insert_str(text.len() - 1, r#","unexpected":true"#);
        }
        if scenario == "fixture:review-duplicate-field" {
            text.insert_str(text.len() - 1, r#","verdict":"pass""#);
        }
        emit(
            &mut out,
            &id,
            2,
            EventKind::Output {
                channel: OutputChannel::Agent,
                text,
            },
        )?;
        let mut seq = 3;
        if scenario == "fixture:review-artifact" {
            emit(
                &mut out,
                &id,
                seq,
                EventKind::Artifact {
                    name: RESULT_ARTIFACT_NAME.into(),
                    bytes: 1,
                    sha256: "0".repeat(64),
                },
            )?;
            seq += 1;
        }
        emit(
            &mut out,
            &id,
            seq,
            EventKind::Final {
                outcome: Outcome::Completed,
            },
        )?;
        return Ok(true);
    }
    let seq = if scenario == "fixture:wrong-sequence" {
        3
    } else {
        2
    };
    emit(
        &mut out,
        &id,
        seq,
        EventKind::Output {
            channel: OutputChannel::Agent,
            text: FIXTURE_MARKER.into(),
        },
    )?;
    if scenario == "fixture:no-final" {
        return Ok(true);
    }
    if scenario == "fixture:partial-line" {
        out.write_all(b"{\"kind\":")?;
        return Ok(true);
    }
    let outcome = if scenario == "fixture:failed" {
        Outcome::Failed {
            reason: FailureReason::AgentError,
        }
    } else {
        Outcome::Completed
    };
    emit(&mut out, &id, 3, EventKind::Final { outcome })?;
    if scenario == "fixture:trailing" {
        emit(
            &mut out,
            &id,
            4,
            EventKind::Output {
                channel: OutputChannel::Agent,
                text: "late".into(),
            },
        )?;
    }
    if scenario == "fixture:duplicate-final" {
        emit(
            &mut out,
            &id,
            4,
            EventKind::Final {
                outcome: Outcome::Completed,
            },
        )?;
    }
    if matches!(scenario.as_str(), "fixture:nonzero" | "fixture:failed") {
        err.write_all(b"SYNTHETIC_PRIVATE_DIAGNOSTIC")?;
        return Ok(false);
    }
    Ok(true)
}
fn main() {
    if !matches!(run(), Ok(true)) {
        std::process::exit(1);
    }
}
