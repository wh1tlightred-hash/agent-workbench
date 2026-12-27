use awb_agent_runtime::{Command, RuntimeSession, initialize, initialize_dag, initialize_fanout};
use serde_json::{Value, json};
use std::{
    io::{self, BufRead, Read, Write},
    path::Path,
};
const MAX_REQUEST: usize = 32 * 1024;
fn write(out: &mut impl Write, value: &Value) -> io::Result<()> {
    serde_json::to_writer(&mut *out, value).map_err(io::Error::other)?;
    out.write_all(b"\n")?;
    out.flush()
}
fn error(e: &str) -> Value {
    json!({"ok":false,"event":"error","error":e})
}
fn serve(root: &Path) -> Result<(), ()> {
    let mut out = io::stdout().lock();
    let mut session = match RuntimeSession::open(root) {
        Ok(s) => s,
        Err(e) => {
            let _ = write(&mut out, &error(e));
            return Err(());
        }
    };
    let ready = session.ready().map_err(|_| ())?;
    write(&mut out, &ready).map_err(|_| ())?;
    let mut input = io::stdin().lock();
    loop {
        let mut line = Vec::new();
        let n = (&mut input)
            .take((MAX_REQUEST + 1) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|_| ())?;
        if n == 0 {
            return Ok(());
        }
        if n > MAX_REQUEST || line.last() != Some(&b'\n') {
            let _ = write(&mut out, &error("request_too_large_or_unterminated"));
            return Err(());
        }
        let cmd: Command = match serde_json::from_slice(&line) {
            Ok(c) => c,
            Err(_) => {
                write(&mut out, &error("invalid_command")).map_err(|_| ())?;
                continue;
            }
        };
        let exit = matches!(&cmd, Command::Exit);
        let reply = session.handle(cmd).unwrap_or_else(error);
        write(&mut out, &reply).map_err(|_| ())?;
        if exit {
            return Ok(());
        }
    }
}
fn main() -> std::process::ExitCode {
    let args: Vec<_> = std::env::args_os().collect();
    if args.len() != 3 {
        eprintln!(
            "Usage: awb-agent-runtime init-synthetic NEW_DIR | init-synthetic-dag NEW_DIR | init-synthetic-fanout NEW_DIR < GRAPH.json | synthetic-session DIR"
        );
        return std::process::ExitCode::FAILURE;
    }
    let root = Path::new(&args[2]);
    let result = match args[1].to_str() {
        Some("init-synthetic" | "init-synthetic-dag") => match if args[1] == "init-synthetic-dag" {
            initialize_dag(root)
        } else {
            initialize(root)
        } {
            Ok(marker) => write(
                &mut io::stdout().lock(),
                &json!({"ok":true,"event":"initialized","marker":marker}),
            )
            .map_err(|_| ()),
            Err(e) => {
                let _ = write(&mut io::stdout().lock(), &error(&e.to_string()));
                Err(())
            }
        },
        Some("init-synthetic-fanout") => {
            // Require an explicitly supplied bounded graph JSON followed by EOF,
            // without accepting a filesystem path or command in its body.
            if !cfg!(target_os = "linux") {
                let _ = write(&mut io::stdout().lock(), &error("unsupported_platform"));
                Err(())
            } else {
                let mut bytes = Vec::new();
                let input = io::stdin()
                    .lock()
                    .take((MAX_REQUEST + 1) as u64)
                    .read_to_end(&mut bytes);
                let draft = if input.is_ok() && bytes.len() <= MAX_REQUEST {
                    serde_json::from_slice::<awb_agent_contract::FanoutGraphDraft>(&bytes).ok()
                } else {
                    None
                };
                match draft {
                    Some(draft) => match initialize_fanout(root, draft) {
                        Ok(marker) => write(
                            &mut io::stdout().lock(),
                            &json!({"ok":true,"event":"initialized","marker":marker}),
                        )
                        .map_err(|_| ()),
                        Err(e) => {
                            let _ = write(&mut io::stdout().lock(), &error(&e.to_string()));
                            Err(())
                        }
                    },
                    None => {
                        let _ = write(&mut io::stdout().lock(), &error("invalid_fanout_graph"));
                        Err(())
                    }
                }
            }
        }
        Some("synthetic-session") => serve(root),
        _ => {
            eprintln!("Unknown synthetic command");
            Err(())
        }
    };
    if result.is_ok() {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}
