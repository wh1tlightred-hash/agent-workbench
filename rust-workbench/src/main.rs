use agent_workbench::{
    host_lock::HostOwnership,
    legacy,
    service::{
        MutationRoute, ServiceError, WorkspaceInstance, apply_json_idempotent,
        lookup_receipt_current, state_response, state_response_current,
    },
    store::Store,
    workspace::{Workspace, load_workspace_recover},
};
use std::{
    io::Read,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

fn json_error(message: &str, definitive_rejection: bool) -> Vec<u8> {
    serde_json::to_vec(
        &serde_json::json!({"error":message,"definitive_rejection":definitive_rejection}),
    )
    .expect("JSON error")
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
        json_error(message, false),
    )
}
fn service_error(req: Request, e: ServiceError) {
    respond(
        req,
        e.status_code(),
        "application/json; charset=utf-8",
        json_error(e.message(), e.is_definitive_rejection()),
    )
}
fn get_header<'a>(req: &'a Request, key: &str) -> Option<&'a str> {
    unique_header(req.headers(), key)
}
fn unique_header<'a>(headers: &'a [Header], key: &str) -> Option<&'a str> {
    let mut matching = headers
        .iter()
        .filter(|x| x.field.as_str().as_str().eq_ignore_ascii_case(key));
    let first = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    Some(first.value.as_str())
}

fn receipt_query(url: &str) -> Option<(&str, u64)> {
    let query = url.strip_prefix("/api/mutation-receipt?")?;
    let mut client = None;
    let mut seq = None;
    for field in query.split('&') {
        let (key, value) = field.split_once('=')?;
        match key {
            "client_id"
                if client.is_none()
                    && value.len() == 32
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f')) =>
            {
                client = Some(value)
            }
            "request_seq"
                if seq.is_none()
                    && !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_digit()) =>
            {
                seq = Some(value.parse::<u64>().ok().filter(|n| *n != 0)?);
            }
            _ => return None,
        }
    }
    Some((client?, seq?))
}

fn now_ms() -> Result<i64, String> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "系统时间无效".to_owned())?;
    i64::try_from(elapsed.as_millis()).map_err(|_| "系统时间超出范围".to_owned())
}

fn route(
    mut req: Request,
    store: &mut Store,
    state: &mut Workspace,
    authority: &str,
    instance: &WorkspaceInstance,
) {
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
            return match state_response_current(store, state, instance) {
                Ok(view) => match serde_json::to_vec(&view) {
                    Ok(b) => respond(req, 200, JSON, b),
                    Err(_) => error(req, 500, "Unable to serialize state"),
                },
                Err(e) => service_error(req, e),
            };
        }
        (&Method::Get, _) if url.starts_with("/api/mutation-receipt?") => {
            let expected = format!("http://{authority}");
            if req
                .headers()
                .iter()
                .any(|h| h.field.as_str().as_str().eq_ignore_ascii_case("Origin"))
                && get_header(&req, "Origin") != Some(expected.as_str())
            {
                return error(req, 403, "Cross-origin lookup rejected");
            }
            if let Err(e) = instance.require(get_header(&req, "X-Workbench-Instance")) {
                return service_error(req, e);
            }
            let Some((client, seq)) = receipt_query(&url) else {
                return error(req, 400, "Invalid receipt query");
            };
            return match lookup_receipt_current(store, state, client, seq) {
                Ok(receipt) => match serde_json::to_vec(&receipt) {
                    Ok(b) => respond(req, 200, JSON, b),
                    Err(_) => error(req, 500, "Unable to serialize receipt"),
                },
                Err(e) => service_error(req, e),
            };
        }
        (&Method::Post, _) if MutationRoute::from_path(&url).is_some() => (),
        _ => return error(req, 404, "Not found"),
    };
    let Some(mutation) = MutationRoute::from_path(&url) else {
        return error(req, 404, "Not found");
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
    if let Err(e) = instance.require(get_header(&req, "X-Workbench-Instance")) {
        return service_error(req, e);
    }
    let max_body = mutation.max_body();
    if req.body_length().is_some_and(|n| n > max_body) {
        return service_error(req, ServiceError::BodyTooLargeUnknown);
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
        return service_error(req, ServiceError::BodyTooLargeUnknown);
    }
    let ts = if mutation == MutationRoute::MilestoneEdit {
        match now_ms() {
            Ok(value) => value,
            Err(e) => return error(req, 400, &e),
        }
    } else {
        0
    };
    let Some(client) = get_header(&req, "X-Workbench-Client").map(str::to_owned) else {
        return error(req, 400, "Missing unique client ID");
    };
    let Some(seq) = get_header(&req, "X-Workbench-Request-Seq")
        .filter(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|x| x.parse::<u64>().ok())
        .filter(|n| *n != 0)
    else {
        return error(req, 400, "Missing valid request sequence");
    };
    let result = apply_json_idempotent(store, state, mutation, &body, ts, &client, seq);
    match result {
        Ok(receipt) => {
            match serde_json::to_vec(&state_response(state, instance).with_receipt(receipt)) {
                Ok(b) => respond(req, 200, JSON, b),
                Err(_) => error(req, 500, "Unable to serialize state"),
            }
        }
        Err(e) => service_error(req, e),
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
            let instance = WorkspaceInstance::new()
                .map_err(|_| "Cannot initialize local workspace instance")?;
            let server = Server::http(&authority).map_err(|_| "Cannot bind local port")?;
            // Lifetime owner is separate from Store CAS. Acquire before any
            // SQLite open or recovery, and drop only after Store closes.
            let owner = HostOwnership::acquire(db)?;
            let mut store = Store::open(owner.db_path())?;
            let mut state = load_workspace_recover(&mut store)?;
            println!("Agent Workbench Rust preview: http://{authority} (local offline demo)");
            for req in server.incoming_requests() {
                route(req, &mut store, &mut state, &authority, &instance);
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_receipt_query() {
        let good = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            receipt_query(&format!(
                "/api/mutation-receipt?client_id={good}&request_seq=3"
            )),
            Some((good, 3))
        );
        for q in [
            "request_seq=1&request_seq=0",
            "request_seq=0",
            "request_seq=0&request_seq=1",
            "request_seq=18446744073709551616&request_seq=1",
            "request_seq=1&body=private",
        ] {
            assert!(
                receipt_query(&format!("/api/mutation-receipt?client_id={good}&{q}")).is_none()
            );
        }
    }
    #[test]
    fn host_requires_one_exact_instance_header() {
        let instance = WorkspaceInstance::new().unwrap();
        let id = instance.as_str();
        let key = "X-Workbench-Instance";
        for headers in [
            vec![],
            vec![header(key, "bad")],
            vec![header(key, id), header("x-workbench-instance", id)],
            vec![header(key, id), header(key, "bad")],
        ] {
            assert_eq!(
                instance
                    .require(unique_header(&headers, key))
                    .unwrap_err()
                    .status_code(),
                409
            );
        }
        assert!(
            instance
                .require(unique_header(&[header("x-WORKBENCH-instance", id)], key))
                .is_ok()
        );
    }
}
