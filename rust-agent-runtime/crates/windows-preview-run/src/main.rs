//! Dedicated, bounded QA front door. No path, command, prompt, model,
//! environment-controlled opt-in or caller-supplied observation is accepted.
#![forbid(unsafe_code)]
#[cfg(all(windows, feature = "windows-pair-preview"))]
mod native;

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Pair,
    RejectedPair,
    Malformed,
    #[cfg(feature = "checkpoint-refusal-fixture")]
    CheckpointRefusal,
    Inspect(String, String),
}
fn safe_id(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}
fn parse(args: &[String]) -> Option<Action> {
    match args {
        [op] if op == "--run-synthetic-pair" => Some(Action::Pair),
        [op] if op == "--run-synthetic-review-rejection" => Some(Action::RejectedPair),
        [op] if op == "--run-synthetic-malformed" => Some(Action::Malformed),
        #[cfg(feature = "checkpoint-refusal-fixture")]
        [op] if op == "--run-synthetic-checkpoint-refusal" => Some(Action::CheckpointRefusal),
        [op, base, ws] if op == "--inspect-synthetic-pair" && safe_id(base) && safe_id(ws) => {
            Some(Action::Inspect(base.clone(), ws.clone()))
        }
        _ => None,
    }
}
fn main() -> std::process::ExitCode {
    let args = std::env::args_os()
        .skip(1)
        .take(4)
        .map(|a| a.into_string().ok())
        .collect::<Option<Vec<_>>>();
    let Some(action) = args.as_deref().and_then(parse) else {
        eprintln!("unsupported: explicit fixed synthetic QA command required");
        return 2.into();
    };
    #[cfg(all(windows, feature = "windows-pair-preview"))]
    match native::run(action) {
        Ok(value) => {
            println!("{value}");
            std::process::ExitCode::SUCCESS
        }
        Err(failure) => {
            let (code, record) = failure.reply();
            println!("{record}");
            code.into()
        }
    }
    #[cfg(not(all(windows, feature = "windows-pair-preview")))]
    {
        let _ = action;
        eprintln!("unsupported: Windows synthetic-pair preview is OFF");
        2.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse_s(a: &[&str]) -> Option<Action> {
        parse(&a.iter().map(|x| x.to_string()).collect::<Vec<_>>())
    }
    #[test]
    fn actions_are_explicit_and_closed() {
        assert_eq!(parse_s(&["--run-synthetic-pair"]), Some(Action::Pair));
        assert_eq!(
            parse_s(&["--run-synthetic-review-rejection"]),
            Some(Action::RejectedPair)
        );
        assert_eq!(
            parse_s(&["--run-synthetic-malformed"]),
            Some(Action::Malformed)
        );
        #[cfg(feature = "checkpoint-refusal-fixture")]
        assert_eq!(
            parse_s(&["--run-synthetic-checkpoint-refusal"]),
            Some(Action::CheckpointRefusal)
        );
        #[cfg(not(feature = "checkpoint-refusal-fixture"))]
        assert!(parse_s(&["--run-synthetic-checkpoint-refusal"]).is_none());
        for a in [
            vec![],
            vec!["--run-synthetic-pair", "x"],
            vec!["run"],
            vec!["--shell", "dir"],
        ] {
            assert_eq!(parse_s(&a), None);
        }
    }
    #[test]
    fn inspect_accepts_only_canonical_ids_not_paths() {
        let a = "0123456789abcdef0123456789abcdef";
        let b = "32103210321032103210321032103210";
        assert_eq!(
            parse_s(&["--inspect-synthetic-pair", a, b]),
            Some(Action::Inspect(a.into(), b.into()))
        );
        for bad in [
            "",
            "../workspace",
            r"C:\Users",
            "１２３",
            "0123456789ABCDEF0123456789ABCDEF",
        ] {
            assert!(parse_s(&["--inspect-synthetic-pair", a, bad]).is_none());
        }
    }
}
