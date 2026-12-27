use agent_workbench::{
    legacy,
    milestones::{Edit, Milestone},
    store::Store,
    team::Team,
    workspace::{Workspace, load_workspace, transact},
};
use serde::Deserialize;
use std::{
    io::Read,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

const MAX_BODY: usize = 32 * 1024;
const MAX_TEAM_BODY: usize = 1536 * 1024;
fn json_error(message: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"error":message})).expect("JSON string")
}
fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("valid static header")
}
fn respond(req: Request, status: u16, mime: &str, data: Vec<u8>) {
    let response = Response::from_data(data)
        .with_status_code(StatusCode(status))
        .with_header(header("Content-Type",mime))
        .with_header(header("Cache-Control","no-store"))
        .with_header(header("X-Content-Type-Options","nosniff"))
        .with_header(header("X-Frame-Options","DENY"))
        .with_header(header("Referrer-Policy","no-referrer"))
        .with_header(header("Content-Security-Policy","default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'"));
    let _ = req.respond(response);
}
fn error(req: Request, status: u16, message: &str) {
    respond(
        req,
        status,
        "application/json; charset=utf-8",
        json_error(message),
    )
}
fn get_header<'a>(req: &'a Request, key: &str) -> Option<&'a str> {
    let mut matching = req
        .headers()
        .iter()
        .filter(|x| x.field.as_str().as_str().eq_ignore_ascii_case(key));
    let first = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    Some(first.value.as_str())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewGoal {
    title: String,
    mode: Option<String>,
    group: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunDemo {
    goal_id: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    id: u32,
    decision: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TeamRequest {
    team: Team,
    expected_version: Option<u32>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum MilestoneRequest {
    Upsert {
        expected_version: u32,
        item: Milestone,
    },
    Remove {
        expected_version: u32,
        id: u32,
    },
}
fn now_ms() -> Result<i64, String> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "系统时间无效".to_owned())?;
    i64::try_from(elapsed.as_millis()).map_err(|_| "系统时间超出范围".to_owned())
}

fn route(mut req: Request, store: &mut Store, state: &mut Workspace, authority: &str) {
    if get_header(&req, "Host") != Some(authority) {
        return error(req, 403, "Invalid local host");
    }
    let url = req.url().to_owned();
    let method = req.method().clone();
    const JSON: &str = "application/json; charset=utf-8";
    match (&method, url.as_str()) {
        (&Method::Get, "/") | (&Method::Get, "/index.html") => {
            return respond(
                req,
                200,
                "text/html; charset=utf-8",
                include_bytes!("../web/index.html").to_vec(),
            );
        }
        (&Method::Get, "/styles.css") => {
            return respond(
                req,
                200,
                "text/css; charset=utf-8",
                include_bytes!("../web/styles.css").to_vec(),
            );
        }
        (&Method::Get, "/app.js") => {
            return respond(
                req,
                200,
                "text/javascript; charset=utf-8",
                include_bytes!("../web/app.js").to_vec(),
            );
        }
        (&Method::Get, "/api/state") => {
            return match serde_json::to_vec(&state) {
                Ok(b) => respond(req, 200, JSON, b),
                Err(_) => error(req, 500, "Unable to serialize state"),
            };
        }
        (
            &Method::Post,
            "/api/goals" | "/api/demo/run" | "/api/approvals" | "/api/team" | "/api/milestones",
        ) => (),
        _ => return error(req, 404, "Not found"),
    };
    // No CORS, remote binding, or cross-origin mutations; this is a demo only.
    let expected = format!("http://{authority}");
    if req
        .headers()
        .iter()
        .any(|h| h.field.as_str().as_str().eq_ignore_ascii_case("Origin"))
        && get_header(&req, "Origin") != Some(expected.as_str())
    {
        return error(req, 403, "Cross-origin write rejected");
    }
    if get_header(&req, "Content-Type")
        .and_then(|s| s.split(';').next())
        .map(str::trim)
        != Some("application/json")
    {
        return error(req, 415, "Content-Type must be application/json");
    }
    let max_body = if url == "/api/team" {
        MAX_TEAM_BODY
    } else {
        MAX_BODY
    };
    if req.body_length().is_some_and(|n| n > max_body) {
        return error(req, 413, "Request body too large");
    }
    let mut body = Vec::new();
    if req
        .as_reader()
        .take((max_body + 1) as u64)
        .read_to_end(&mut body)
        .is_err()
    {
        return error(req, 400, "Cannot read request");
    }
    if body.len() > max_body {
        return error(req, 413, "Request body too large");
    }
    let result = match url.as_str() {
        "/api/goals" => serde_json::from_slice::<NewGoal>(&body)
            .map_err(|_| "Invalid goal request".into())
            .and_then(|v| {
                transact(store, state, |s| {
                    match (v.mode.as_deref(), v.group.as_deref()) {
                        (None, None) => s.add_goal(&v.title).map(|_| ()),
                        (Some(mode), group) => {
                            s.add_goal_with_mode(&v.title, mode, group).map(|_| ())
                        }
                        _ => Err("group requires dispatch mode".into()),
                    }
                })
            }),
        "/api/demo/run" => serde_json::from_slice::<RunDemo>(&body)
            .map_err(|_| "Invalid demo request".into())
            .and_then(|v| transact(store, state, |s| s.run_demo(v.goal_id))),
        "/api/approvals" => serde_json::from_slice::<Decision>(&body)
            .map_err(|_| "Invalid approval request".into())
            .and_then(|v| transact(store, state, |s| s.decide(v.id, &v.decision))),
        "/api/team" => serde_json::from_slice::<TeamRequest>(&body)
            .map_err(|_| "Invalid team request".into())
            .and_then(|v| {
                transact(store, state, |s| {
                    s.configure_team_at(v.team, v.expected_version.unwrap_or(s.team_version))
                })
            }),
        "/api/milestones" => serde_json::from_slice::<MilestoneRequest>(&body)
            .map_err(|_| "Invalid milestone request".into())
            .and_then(|v| {
                let ts = now_ms()?;
                transact(store, state, |s| match v {
                    MilestoneRequest::Upsert {
                        expected_version,
                        item,
                    } => {
                        if item.source_job != 0 || item.source_row != 0 || item.recheck {
                            return Err("不能伪造里程碑来源或复核标记".into());
                        }
                        s.edit_milestone(expected_version, Edit::Upsert(&item), ts)
                    }
                    MilestoneRequest::Remove {
                        expected_version,
                        id,
                    } => s.edit_milestone(expected_version, Edit::Remove(id), ts),
                })
            }),
        _ => unreachable!(),
    };
    match result {
        Ok(()) => match serde_json::to_vec(&state) {
            Ok(b) => respond(req, 200, JSON, b),
            Err(_) => error(req, 500, "Unable to serialize state"),
        },
        Err(e) => error(
            req,
            if e.starts_with("另一实例已更新") || e.contains("StaleVersion") {
                409
            } else {
                400
            },
            &e,
        ),
    }
}
fn usage() -> String {
    "Usage: agent-workbench serve --port 12789 --db <new-rust-workspace.db>\n       agent-workbench legacy-preview <closed-backup.db>".into()
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    match args.next().and_then(|s| s.into_string().ok()).as_deref() {
        Some("legacy-preview") => {
            let path = PathBuf::from(args.next().ok_or_else(usage)?);
            if args.next().is_some() {
                return Err(usage().into());
            }
            let info = legacy::inspect(path)?;
            println!("{}", serde_json::to_string_pretty(&info)?);
        }
        Some("serve") => {
            let mut port = None;
            let mut db = None;
            while let Some(arg) = args.next() {
                match arg.to_str() {
                    Some("--port") if port.is_none() => {
                        let value = args.next().ok_or_else(usage)?;
                        let p = value.to_str().ok_or_else(usage)?.parse::<u16>()?;
                        if p == 0 {
                            return Err("Choose a nonzero loopback port".into());
                        }
                        port = Some(p);
                    }
                    Some("--db") if db.is_none() => {
                        db = Some(PathBuf::from(args.next().ok_or_else(usage)?))
                    }
                    _ => return Err(usage().into()),
                }
            }
            let port = port.unwrap_or(12789);
            let db = db.ok_or_else(usage)?;
            let authority = format!("127.0.0.1:{port}");
            let server = Server::http(&authority).map_err(|_| "Cannot bind local port")?;
            let mut store = Store::open(db)?;
            let mut state = load_workspace(&store)?;
            println!("Agent Workbench Rust preview: http://{authority} (local offline demo)");
            for req in server.incoming_requests() {
                route(req, &mut store, &mut state, &authority);
            }
        }
        _ => return Err(usage().into()),
    };
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("Error: {e}");
        std::process::exit(1);
    }
}
