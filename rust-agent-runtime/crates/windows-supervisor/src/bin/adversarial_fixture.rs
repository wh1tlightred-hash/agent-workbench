//! Separate opt-in synthetic QA artifact. Never a real/mock production agent.
//! Same-binary benign grandchild for owned-tree and inherited-pipe evidence.
#[cfg(all(windows, feature = "windows-qa-fixture"))]
fn main() -> std::io::Result<()> {
    use std::{
        fs::{self, OpenOptions},
        io::{self, Read, Write},
        path::Path,
        process::Command,
        thread,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::System::Threading::SetEvent;
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args == ["--grand"] {
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open("grand.pid")?;
        // Deliberately separate prefix and rest to exercise incomplete marker read.
        let pid = std::process::id().to_string();
        f.write_all(&pid.as_bytes()[..1])?;
        f.flush()?;
        thread::sleep(Duration::from_millis(35));
        f.write_all(&pid.as_bytes()[1..])?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        drop(f);
        let mut heart = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open("grand.heartbeat")?;
        loop {
            heart.write_all(b"x")?;
            heart.flush()?;
            thread::sleep(Duration::from_millis(20));
        }
    }
    if !args.is_empty() || std::env::var_os("AWB_TEST_PARENT_SENTINEL").is_some() {
        return Err(io::Error::other("unexpected QA authority"));
    }
    let mode = fs::read_to_string("mode")?;
    // Only this helper-created inert sentinel event; no real user handles.
    let raw: usize = fs::read_to_string("sentinel")?
        .parse()
        .map_err(io::Error::other)?;
    // SAFETY: numeric observation probe in separate QA-only fixed artifact.
    let _ = unsafe { SetEvent(raw as _) };
    if mode == "root-marker-oversize" {
        fs::write("root.ready", [b'x'; 17])?;
        loop {
            thread::sleep(Duration::from_millis(100));
        }
    }
    fs::write("root.ready", b"fixture-ready")?;
    if mode == "blocked" {
        // Intentionally NEVER read stdin; helper must prove actual pending write.
        loop {
            thread::sleep(Duration::from_millis(100));
        }
    }
    let mut input = Vec::new();
    io::stdin().take(256 * 1024 + 1).read_to_end(&mut input)?;
    let expected = format!("AWBQA:{mode}");
    if input != expected.as_bytes() {
        return Err(io::Error::other("wrong fixed QA scenario"));
    }
    match mode.as_str() {
        "stdout-limit" => {
            io::stdout().write_all(b"qa-prefix")?;
            io::stdout().write_all(&vec![b'x'; 128 * 1024])?;
            Ok(())
        }
        "stderr-limit" => {
            io::stderr().write_all(b"qa-private-prefix")?;
            io::stderr().write_all(&vec![0xff; 16 * 1024])?;
            Ok(())
        }
        "marker-oversize" => {
            fs::write("grand.pid", [b'1'; 13])?;
            loop {
                thread::sleep(Duration::from_millis(100));
            }
        }
        "wait" => loop {
            thread::sleep(Duration::from_millis(100));
        },
        "early" | "observe" => {
            let mut grand = Command::new(std::env::current_exe()?)
                .arg("--grand")
                .env_clear()
                .spawn()?;
            let end = Instant::now() + Duration::from_secs(2);
            while !Path::new("grand.heartbeat").is_file() {
                if grand.try_wait()?.is_some() || Instant::now() >= end {
                    return Err(io::Error::other("QA grand readiness failed"));
                }
                thread::sleep(Duration::from_millis(10));
            }
            if mode == "observe" {
                // Parent-death observer obtains distinct real retained handles
                // while this fixed root and grandchild stay alive.
                grand.wait()?;
                return Ok(());
            }
            // Natural root exit while grandchild deliberately holds pipes.
            println!("AWB_QA_MARKER");
            eprintln!("QA_COUNT_ONLY");
            Ok(())
        }
        "normal" | "env" | "delayed" => {
            if mode == "delayed" {
                thread::sleep(Duration::from_millis(450));
            }
            println!("AWB_QA_MARKER");
            eprintln!("QA_COUNT_ONLY");
            Ok(())
        }
        _ => Err(io::Error::other("unknown fixed QA mode")),
    }
}
#[cfg(not(all(windows, feature = "windows-qa-fixture")))]
fn main() {
    std::process::exit(2)
}
