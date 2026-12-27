//! Benign fixture executable: one root and one cooperative child, no command
//! execution beyond spawning this same compiled Rust fixture. No providers.
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::Path,
    process::Command,
    thread,
    time::Duration,
};
fn marker(name: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().create_new(true).write(true).open(name)?;
    writeln!(file, "{}", std::process::id())?;
    file.sync_all()
}
fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [] => {
            let mut input = String::new();
            io::stdin().take(16).read_to_string(&mut input)?;
            if input != "fixture" {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "fixture input expected",
                ));
            }
            let early = fs::read("mode")? == b"early";
            marker("root.ready")?;
            // Intentionally inherit stdout/stderr: test that owning the
            // group closes inherited pipes even when root exits first.
            let mut grand = Command::new(std::env::current_exe()?)
                .arg("grand")
                .env_clear()
                .spawn()?;
            println!("fixture-root");
            eprintln!("fixture-status");
            io::stdout().flush()?;
            if early {
                for _ in 0..500 {
                    if Path::new("grand.heartbeat").is_file() {
                        return Ok(());
                    }
                    if grand.try_wait()?.is_some() {
                        return Err(io::Error::other("unexpected grandchild exit"));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                let _ = grand.kill();
                let _ = grand.wait();
                Err(io::Error::other("grandchild readiness timeout"))
            } else {
                grand.wait().map(|_| ())
            }
        }
        [flag] if flag == "grand" => {
            marker("grand.ready")?;
            let mut file = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open("grand.heartbeat")?;
            loop {
                file.write_all(b"x")?;
                file.flush()?;
                thread::sleep(Duration::from_millis(20));
            }
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "synthetic fixture modes only",
        )),
    }
}
