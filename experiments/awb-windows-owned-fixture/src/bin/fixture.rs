//! Benign bundled fixture for local process/pipe tests only.
#[cfg(all(windows, feature = "windows-fixture"))]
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
        let mut marker = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open("grand.pid")?;
        writeln!(&mut marker, "{}", std::process::id())?;
        marker.sync_all()?;
        drop(marker);
        let mut heartbeat = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open("grand.heartbeat")?;
        loop {
            heartbeat.write_all(b"x")?;
            heartbeat.flush()?;
            thread::sleep(Duration::from_millis(20));
        }
    }
    if !args.is_empty() || std::env::var_os("AWB_TEST_PARENT_SENTINEL").is_some() {
        return Err(io::Error::other(
            "fixture refuses unexpected argument or host environment",
        ));
    }
    let mode = fs::read_to_string("mode")?;
    // This handle number is a dedicated inert event from the synthetic
    // supervisor, never a real resource. It must not be inherited.
    let handle: usize = fs::read_to_string("sentinel-handle")?
        .parse()
        .map_err(|_| io::Error::other("invalid fixture sentinel"))?;
    // SAFETY: test-only borrowed numeric handle probe. No CloseHandle,
    // no ownership transfer; an invalid handle is an ordinary API failure.
    let _ = unsafe { SetEvent(handle as _) };
    fs::write("root.ready", b"fixture-ready")?;
    if mode == "blocked" {
        loop {
            thread::sleep(Duration::from_millis(100));
        }
    }
    let mut input = Vec::new();
    io::stdin().take(128 * 1024 + 1).read_to_end(&mut input)?;
    if input != b"AWB_FIXTURE_INPUT" {
        return Err(io::Error::other("input mismatch"));
    }
    match mode.as_str() {
        "stdout-limit" => {
            io::stdout().write_all(&vec![b'x'; 160 * 1024])?;
            Ok(())
        }
        "stderr-limit" => {
            io::stderr().write_all(&vec![b'x'; 32 * 1024])?;
            Ok(())
        }
        "failed" => {
            eprintln!("synthetic failure");
            std::process::exit(7)
        }
        "ok" => {
            println!("AWB_FIXTURE_OK");
            eprintln!("AWB_FIXTURE_DIAG");
            Ok(())
        }
        "early" | "cancel" | "wait" => {
            // Fixed same synthetic fixture; no shell, no external CLI.
            let mut grand = Command::new(std::env::current_exe()?)
                .arg("--grand")
                .env_clear()
                .spawn()?;
            let deadline = Instant::now() + Duration::from_secs(2);
            while !Path::new("grand.heartbeat").is_file() {
                if grand.try_wait()?.is_some() || Instant::now() >= deadline {
                    return Err(io::Error::other("grandchild readiness failure"));
                }
                thread::sleep(Duration::from_millis(10));
            }
            println!("AWB_FIXTURE_OK");
            eprintln!("AWB_FIXTURE_DIAG");
            if mode == "early" {
                return Ok(());
            }
            let _ = grand.wait()?;
            Ok(())
        }
        _ => Err(io::Error::other("unknown synthetic scenario")),
    }
}
#[cfg(not(all(windows, feature = "windows-fixture")))]
fn main() {
    std::process::exit(2);
}
