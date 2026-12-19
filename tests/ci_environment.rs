//! The options that narrow the generated tests must not reach the required checks.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

/// Stands in for `cargo`. It records each call and every option that it can see.
const STUB: &str =
    "#!/bin/sh\necho \"cargo $2\" >> \"$CI_LOG\"\nenv | grep '^AGENTCTL_' >> \"$CI_LOG\"\nexit 0\n";

#[test]
fn the_entry_point_ignores_the_options_of_a_single_seed_run() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ci-environment");
    let _ = fs::remove_dir_all(&root);
    let (repo, bin) = (root.join("repo"), root.join("bin"));
    for directory in [repo.join("scripts"), repo.join("examples"), bin.clone()] {
        fs::create_dir_all(directory).unwrap();
    }
    let entry_point = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/ci.sh");
    fs::copy(entry_point, repo.join("scripts/ci.sh")).unwrap();
    fs::write(repo.join("examples/mcp-session.jsonl"), "").unwrap();
    fs::write(bin.join("cargo"), STUB).unwrap();
    fs::set_permissions(bin.join("cargo"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let log = root.join("ci.log");
    let run = |program: &str, args: &[&str]| {
        let output = Command::new(program)
            .args(args)
            .current_dir(&repo)
            .env("PATH", &path)
            .env("CI_LOG", &log)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("AGENTCTL_SEED", "1")
            .env("AGENTCTL_CASES", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
    };
    let name = "user.name=Fixture";
    let email = "user.email=fixture@example.invalid";
    run("git", &["init", "-q"]);
    run("git", &["add", "-A"]);
    run(
        "git",
        &["-c", name, "-c", email, "commit", "-qm", "fixture"],
    );
    run("scripts/ci.sh", &[]);
    let log = fs::read_to_string(log).unwrap();
    assert!(log.lines().any(|line| line == "cargo test"), "{log}");
    assert!(!log.contains("AGENTCTL_"), "{log}");
}
