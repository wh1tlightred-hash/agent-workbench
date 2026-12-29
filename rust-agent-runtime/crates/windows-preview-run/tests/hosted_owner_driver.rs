//! Explicit GitHub-hosted synthetic acceptance driver only. The shipped
//! preview process, storage API, token policy and normal parser stay intact.
#![cfg(all(windows, feature = "windows-pair-preview"))]
#![deny(unsafe_op_in_unsafe_fn)]

#[path = "../../windows-private-store/tests/common/mod.rs"]
mod common;

use std::{env, path::Path, process::Command};

const SELF_CHILD: &str = "AWB_S1_HOSTED_OWNER_CHILD";
const EXACT_TEST: &str = "actual_hosted_owner_driver";

fn hosted() {
    assert!(
        env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
            && env::var("RUNNER_OS").as_deref() == Ok("Windows"),
        "hosted Windows QA required"
    );
}

fn run_child(parent: &common::TestTokenContext, kind: &str) {
    let status = Command::new(env::current_exe().expect("hosted QA self executable"))
        .args([
            "--ignored",
            "--exact",
            EXACT_TEST,
            "--nocapture",
            "--test-threads=1",
        ])
        .env(SELF_CHILD, kind)
        .env(common::PARENT_TOKEN_ID_ENV, parent.token_id())
        .status()
        .expect("hosted QA exact child launch");
    assert!(
        common::checked_test_token_context() == *parent,
        "hosted QA parent token or default owner changed"
    );
    assert!(status.success(), "hosted QA child failed");
}

#[test]
#[ignore = "explicit isolated hosted QA driver; never normal cargo test"]
fn actual_hosted_owner_driver() {
    // libtest --nocapture may print a test-name prefix without a newline.
    // Keep every acceptance marker on its own complete line.
    println!();
    hosted();
    let initial = common::checked_test_token_context();
    match env::var(SELF_CHILD).as_deref() {
        Err(env::VarError::NotPresent) => {
            // Fresh negative sacrificial child preserves actual mismatch
            // denial even when the positive test's initial owner matches.
            run_child(&initial, "negative");
            run_child(&initial, "positive");
            println!("PASS S1 hosted owner driver and unchanged parent");
        }
        Ok(kind @ ("negative" | "positive")) => {
            let parent = env::var(common::PARENT_TOKEN_ID_ENV)
                .expect("hosted child requires original parent token identity");
            assert!(initial.token_id() != parent, "shared parent token");
            println!(
                "DIAGNOSTIC S1 hosted owner case={kind} original_owner_matches={} thread_token=false",
                initial.owner_equals_user()
            );
            if kind == "negative" {
                // Existing reviewed native storage regression attempts an
                // actual mismatched TokenOwner refusal; if unavailable it
                // records that, not a pass. This child never runs preview.
                assert!(
                    common::set_test_token_owner(),
                    "independent genuine owner mismatch denial unavailable"
                );
                let readback = common::checked_test_token_context();
                assert!(
                    readback.token_id() == initial.token_id()
                        && readback.same_user_as(&initial)
                        && readback.owner_equals_user(),
                    "negative child token readback refused"
                );
                println!("PASS S1 hosted genuine owner denial role=negative");
                println!("PASS S1 hosted negative owner child exited");
                return;
            }
            if !initial.owner_equals_user() {
                // Existing B fixture first proves exact UnsafeAcl on the
                // actual storage API, then adjusts only this distinct child
                // token's default-owner field to the existing TokenUser.
                assert!(
                    common::set_test_token_owner(),
                    "positive original owner mismatch denial unavailable"
                );
                println!("PASS S1 hosted genuine owner denial role=positive");
            } else {
                println!("DIAGNOSTIC S1 hosted owner normalization_not_needed");
            }
            let ready = common::checked_test_token_context();
            assert!(
                ready.token_id() == initial.token_id() && ready.same_user_as(&initial),
                "child token identity changed"
            );
            assert!(
                ready.owner_equals_user(),
                "child default owner did not verify"
            );
            if initial.owner_equals_user() {
                assert!(ready == initial, "matching positive child token changed");
            }
            println!("PASS S1 hosted positive child owner verified");
            let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
            let repository = crate_root
                .ancestors()
                .nth(3)
                .expect("exact hosted checkout root");
            // Fixed source script and fixed executable/argv, no caller-selected
            // commands. No profile or global setting change. The outer hosted
            // step owns the fixed-duration process-tree timeout and capture.
            let status = Command::new("pwsh.exe")
                .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
                .arg(crate_root.join("check-native.ps1"))
                .current_dir(repository)
                .env_remove(SELF_CHILD)
                .env_remove(common::PARENT_TOKEN_ID_ENV)
                .status()
                .expect("hosted QA fixed native script launch");
            assert!(
                status.success(),
                "mandatory native acceptance script failed"
            );
            assert!(
                common::checked_test_token_context() == ready,
                "hosted QA positive child token changed during native checks"
            );
        }
        _ => panic!("invalid hosted QA child selector"),
    }
}
