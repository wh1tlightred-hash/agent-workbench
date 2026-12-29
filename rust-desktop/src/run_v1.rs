//! Native workbench run v1. This boundary is intentionally separate from the
//! legacy preview actor. It starts no threads/processes, reads no local state,
//! and never uses demo work as a substitute for a disconnected backend.
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

const VERSION: u8 = 1;

#[derive(Clone, Copy, Debug)]
pub(super) enum Endpoint {
    Status,
    Start,
    Cancel,
    Decide,
}

#[derive(Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub(super) enum Error {
    ActionNotAllowed,
    InvalidRequest,
    Unavailable,
}

pub(super) type Reply = Result<Snapshot, Error>;

// Only the disconnected response is representable in this first binding.
// A later IPC connector must validate its own revision, role snapshots, allowed
// actions and outcome evidence before providing any *other* status variant.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Snapshot {
    version: u8,
    revision: &'static str,
    mode: &'static str,
    supported_roles: [(); 0],
    allowed_actions: [(); 0],
    reason: &'static str,
    run: (),
}

impl Snapshot {
    fn unavailable() -> Self {
        Self {
            version: VERSION,
            revision: "v1.offline",
            mode: "unavailable",
            supported_roles: [],
            allowed_actions: [],
            reason: "runtime_not_connected",
            run: (),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope<T> {
    request: T,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Status {
    version: u8,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Start<'a> {
    version: u8,
    request_id: &'a str,
    expected_revision: &'a str,
    role: &'a str,
    brief: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cancel<'a> {
    version: u8,
    request_id: &'a str,
    expected_revision: &'a str,
    run_id: &'a str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Decide<'a> {
    version: u8,
    request_id: &'a str,
    expected_revision: &'a str,
    run_id: &'a str,
    decision: &'a str,
    worker_artifact: &'a str,
    // An absent reviewerArtifact is *not* an explicit handoff to the reviewer.
    #[serde(borrow, deserialize_with = "required_nullable")]
    reviewer_artifact: Option<&'a str>,
}

fn required_nullable<'de, D: Deserializer<'de>>(d: D) -> Result<Option<&'de str>, D::Error> {
    Option::<&str>::deserialize(d)
}

fn envelope<'a, T: Deserialize<'a>>(body: &'a Value) -> Result<T, Error> {
    // Named DTOs must not also accept positional arrays through Serde.
    if !body.is_object() || !body.get("request").is_some_and(Value::is_object) {
        return Err(Error::InvalidRequest);
    }
    Envelope::<T>::deserialize(body)
        .map(|value| value.request)
        .map_err(|_| Error::InvalidRequest)
}

fn lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn revision(value: &str) -> bool {
    (1..=96).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

fn write_header(version: u8, request_id: &str, expected_revision: &str) -> bool {
    version == VERSION && lower_hex(request_id, 32) && revision(expected_revision)
}

fn brief(value: &str) -> bool {
    (1..=1024).contains(&value.len())
        && !value.trim().is_empty()
        && value
            .chars()
            .all(|c| !c.is_control() || matches!(c, '\n' | '\t'))
}

// All methods are terminal within this call: no polling, in-memory job state,
// effect retries, or stale/unknown recovery. In S1 we only read the fixed
// disconnected snapshot. A well-formed write still cannot change anything.
pub(super) fn handle(endpoint: Endpoint, main: bool, body: Option<&Value>) -> Reply {
    if !main {
        return Err(Error::ActionNotAllowed);
    }
    let body = body.ok_or(Error::InvalidRequest)?;
    let valid = match endpoint {
        Endpoint::Status => {
            return match envelope::<Status>(body)?.version {
                VERSION => Ok(Snapshot::unavailable()),
                _ => Err(Error::InvalidRequest),
            };
        }
        Endpoint::Start => {
            let req: Start<'_> = envelope(body)?;
            write_header(req.version, req.request_id, req.expected_revision)
                && req.role == "worker"
                && brief(req.brief)
        }
        Endpoint::Cancel => {
            let req: Cancel<'_> = envelope(body)?;
            write_header(req.version, req.request_id, req.expected_revision)
                && lower_hex(req.run_id, 32)
        }
        Endpoint::Decide => {
            let req: Decide<'_> = envelope(body)?;
            write_header(req.version, req.request_id, req.expected_revision)
                && lower_hex(req.run_id, 32)
                && lower_hex(req.worker_artifact, 64)
                && match req.decision {
                    "handoff" => req.reviewer_artifact.is_none(),
                    "accept" | "request_changes" => {
                        req.reviewer_artifact.is_some_and(|v| lower_hex(v, 64))
                    }
                    _ => false,
                }
        }
    };
    Err(if valid {
        Error::Unavailable
    } else {
        Error::InvalidRequest
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "0123456789abcdef0123456789abcdef";
    const RUN: &str = "deadcafe01234567deadcafe01234567";
    const DIGEST: &str = "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";
    const REV: &str = "R:0a.-_b";

    fn start() -> Value {
        json!({"version":1,"requestId":ID,"expectedRevision":REV,"role":"worker","brief":"审查任务分派。"})
    }
    fn cancel() -> Value {
        json!({"version":1,"requestId":ID,"expectedRevision":REV,"runId":RUN})
    }
    fn decide(action: &str, reviewer: Option<&str>) -> Value {
        json!({"version":1,"requestId":ID,"expectedRevision":REV,"runId":RUN,"decision":action,
            "workerArtifact":DIGEST,"reviewerArtifact":reviewer})
    }
    fn call(endpoint: Endpoint, request: &Value) -> Reply {
        handle(endpoint, true, Some(&json!({"request":request})))
    }
    fn set(obj: &Value, key: &str, value: Value) -> Value {
        let mut obj = obj.clone();
        obj[key] = value;
        obj
    }

    #[test]
    fn only_a_disconnected_snapshot_no_roles_actions_or_sample_run() {
        let status = || {
            serde_json::to_value(call(Endpoint::Status, &json!({"version":1})).unwrap()).unwrap()
        };
        let initial = status();
        assert_eq!(
            initial,
            json!({"version":1,"revision":"v1.offline","mode":"unavailable",
            "supportedRoles":[],"allowedActions":[],"reason":"runtime_not_connected","run":null})
        );
        for (endpoint, request) in [
            (Endpoint::Start, start()),
            (Endpoint::Cancel, cancel()),
            (Endpoint::Decide, decide("handoff", None)),
            (Endpoint::Decide, decide("accept", Some(DIGEST))),
            (Endpoint::Decide, decide("request_changes", Some(DIGEST))),
        ] {
            // Repeated calls or a different syntactically valid revision do not
            // create, cancel, queue, or invent a reviewer/receipt.
            for revision in ["v1.offline", "client.opaque"] {
                let err = call(
                    endpoint,
                    &set(&request, "expectedRevision", json!(revision)),
                )
                .unwrap_err();
                assert_eq!(
                    serde_json::to_value(err).unwrap(),
                    json!({"code":"unavailable"})
                );
            }
        }
        assert_eq!(status(), initial);
    }

    #[test]
    fn rejects_unauthorized_context_before_inspecting_payload_for_all_commands() {
        for e in [
            Endpoint::Status,
            Endpoint::Start,
            Endpoint::Cancel,
            Endpoint::Decide,
        ] {
            for v in [
                None,
                Some(json!({"request":{"version":1}})),
                Some(json!(false)),
            ] {
                let err = handle(e, false, v.as_ref()).unwrap_err();
                assert_eq!(
                    serde_json::to_value(err).unwrap(),
                    json!({"code":"action_not_allowed"})
                );
            }
        }
    }

    #[test]
    fn exact_object_envelope_and_version_required() {
        for body in [
            None,
            Some(json!(null)),
            Some(json!({})),
            Some(json!({"version":1})),
            Some(json!([{"version":1}])),
            Some(json!({"request":[1]})),
            Some(json!({"request":{}})),
            Some(json!({"request":{"version":1},"role":"worker"})),
            Some(json!({"request":{"version":1,"id":0}})),
        ] {
            assert_eq!(
                handle(Endpoint::Status, true, body.as_ref()).unwrap_err(),
                Error::InvalidRequest
            );
        }
        for version in [
            json!(0),
            json!(2),
            json!(1.0),
            json!("1"),
            json!(-1),
            json!(true),
            json!(null),
        ] {
            let err = call(Endpoint::Status, &json!({"version":version})).unwrap_err();
            assert_eq!(
                serde_json::to_value(err).unwrap(),
                json!({"code":"invalid_request"})
            );
        }
    }

    #[test]
    fn writes_reject_unknown_missing_and_wrongly_typed_fields() {
        for (endpoint, req) in [
            (Endpoint::Start, start()),
            (Endpoint::Cancel, cancel()),
            (Endpoint::Decide, decide("handoff", None)),
        ] {
            // Also checks that reviewerArtifact is required even when nullable.
            for name in req.as_object().unwrap().keys() {
                let mut missing = req.clone();
                missing.as_object_mut().unwrap().remove(name);
                assert_eq!(
                    call(endpoint, &missing).unwrap_err(),
                    Error::InvalidRequest,
                    "{name}"
                );
                assert_eq!(
                    call(endpoint, &set(&req, name, json!([]))).unwrap_err(),
                    Error::InvalidRequest,
                    "{name}"
                );
            }
            assert_eq!(
                call(endpoint, &set(&req, "extra", json!(true))).unwrap_err(),
                Error::InvalidRequest
            );
            assert_eq!(
                call(endpoint, &set(&req, "version", json!(2))).unwrap_err(),
                Error::InvalidRequest
            );
        }
    }

    #[test]
    fn only_worker_starts_with_a_bounded_utf8_brief() {
        let req = start();
        for role in [json!("reviewer"), json!("unknown"), json!({"worker":null})] {
            assert_eq!(
                call(Endpoint::Start, &set(&req, "role", role)).unwrap_err(),
                Error::InvalidRequest
            );
        }
        for brief in [
            "  ",
            "\t\n",
            "x\ry",
            "x\0",
            "x\u{85}",
            &"a".repeat(1025),
            &"字".repeat(342),
        ] {
            assert_eq!(
                call(Endpoint::Start, &set(&req, "brief", json!(brief))).unwrap_err(),
                Error::InvalidRequest
            );
        }
        for brief in ["a\n\t中文", &"a".repeat(1024), &("字".repeat(341) + "x")] {
            assert_eq!(
                call(Endpoint::Start, &set(&req, "brief", json!(brief))).unwrap_err(),
                Error::Unavailable
            );
        }
    }

    #[test]
    fn exact_lowercase_ids_and_opaque_bounded_revision() {
        for (endpoint, req, name) in [
            (Endpoint::Start, start(), "requestId"),
            (Endpoint::Cancel, cancel(), "runId"),
            (Endpoint::Decide, decide("handoff", None), "runId"),
        ] {
            for invalid in [
                "",
                &"a".repeat(31),
                &"a".repeat(33),
                &ID.to_uppercase(),
                &"g".repeat(32),
                &"é".repeat(16),
            ] {
                assert_eq!(
                    call(endpoint, &set(&req, name, json!(invalid))).unwrap_err(),
                    Error::InvalidRequest
                );
            }
        }
        for invalid in [
            json!(0),
            json!(""),
            json!("a/b"),
            json!("非 ASCII"),
            json!("a b"),
            json!("a".repeat(97)),
        ] {
            assert_eq!(
                call(Endpoint::Start, &set(&start(), "expectedRevision", invalid)).unwrap_err(),
                Error::InvalidRequest
            );
        }
        for valid in ["0", "r.V_1-Q:next", &"b".repeat(96)] {
            assert_eq!(
                call(
                    Endpoint::Start,
                    &set(&start(), "expectedRevision", json!(valid))
                )
                .unwrap_err(),
                Error::Unavailable
            );
        }
    }

    #[test]
    fn decisions_bind_the_artifacts_for_the_named_roles() {
        for bad in [
            decide("handoff", Some(DIGEST)),
            decide("accept", None),
            decide("request_changes", None),
            decide("anything", None),
            decide("accept", Some("")),
            decide("accept", Some(&"0".repeat(63))),
            decide("request_changes", Some(&DIGEST.to_uppercase())),
            set(&decide("handoff", None), "workerArtifact", json!(null)),
            set(
                &decide("accept", Some(DIGEST)),
                "workerArtifact",
                json!("x".repeat(64)),
            ),
            set(
                &decide("handoff", None),
                "workerArtifact",
                json!("0".repeat(65)),
            ),
        ] {
            assert_eq!(
                call(Endpoint::Decide, &bad).unwrap_err(),
                Error::InvalidRequest
            );
        }
    }
}
