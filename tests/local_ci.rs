//! Runs the local CI scripts against throwaway repositories and a stub `cargo`.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const SCRIPTS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts");
// Stands in for scripts/ci.sh in a fixture commit: record the revision, then pass or fail.
const STUB_CI: &str =
    "#!/bin/sh\ngit rev-parse HEAD >> \"$CI_LOG\"\ncat >/dev/null\ngrep -qx good state\n";

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("local-ci-{name}"));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        fs::create_dir_all(repo.join("scripts")).unwrap();
        let fixture = Self { root, repo };
        fixture.ok(&["init", "-q", "--bare", "../remote.git"]);
        fixture.ok(&["init", "-q", "-b", "main"]);
        fixture.ok(&["remote", "add", "origin", "../remote.git"]);
        write_executable(&fixture.repo.join("scripts/ci.sh"), STUB_CI);
        fixture
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.repo)
            .env("CI_LOG", self.root.join("ci.log"))
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid");
        command
    }

    fn git(&self, args: &[&str]) -> Output {
        self.command("git").args(args).output().unwrap()
    }

    fn ok(&self, args: &[&str]) -> String {
        let output = self.git(args);
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn install(&self) -> Output {
        self.command(&format!("{SCRIPTS}/install-hook.sh"))
            .output()
            .unwrap()
    }

    fn installed(name: &str) -> Self {
        let fixture = Self::new(name);
        let output = fixture.install();
        assert!(output.status.success(), "{output:?}");
        fixture
    }

    fn set_state(&self, state: &str) {
        fs::write(self.repo.join("state"), format!("{state}\n")).unwrap();
    }

    fn commit(&self, state: &str) -> String {
        self.set_state(state);
        self.ok(&["add", "-A"]);
        self.ok(&["commit", "-q", "--allow-empty", "-m", state]);
        self.ok(&["rev-parse", "HEAD"])
    }

    fn tested(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("ci.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn remote_refs(&self) -> String {
        self.ok(&["ls-remote", "origin"])
    }
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn push_checks_the_pushed_commit_and_ignores_the_dirty_checkout() {
    let fixture = Fixture::installed("dirty");
    let good = fixture.commit("good");
    fixture.set_state("bad");
    fixture.ok(&["push", "origin", "main"]);
    assert_eq!(fixture.tested(), [good.as_str()]);

    fixture.commit("bad");
    fixture.set_state("good");
    let output = fixture.git(&["push", "origin", "main"]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(fixture.ok(&["ls-remote", "origin", "main"])[..40], good);
}

#[test]
fn one_failing_ref_refuses_the_whole_push() {
    let fixture = Fixture::installed("multi");
    let good = fixture.commit("good");
    fixture.ok(&["tag", "-a", "v1", "-m", "v1"]);
    fixture.ok(&["checkout", "-q", "-b", "other"]);
    let bad = fixture.commit("bad");
    let output = fixture.git(&["push", "origin", "main", "v1", "other"]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(fixture.remote_refs(), "");
    // The tag and the branch share one commit, which runs at most once.
    let tested = fixture.tested();
    assert!(tested.contains(&bad), "{tested:?}");
    assert!(tested.iter().filter(|sha| **sha == good).count() <= 1);
}

#[test]
fn deletion_runs_no_checks() {
    let fixture = Fixture::installed("delete");
    fixture.commit("good");
    fixture.ok(&["push", "origin", "main:gone"]);
    let before = fixture.tested();
    fixture.ok(&["push", "origin", "--delete", "gone"]);
    assert_eq!(fixture.remote_refs(), "");
    assert_eq!(fixture.tested(), before);
}

#[test]
fn a_commit_without_the_entry_point_is_refused() {
    let fixture = Fixture::installed("missing");
    fs::remove_file(fixture.repo.join("scripts/ci.sh")).unwrap();
    fixture.commit("good");
    let output = fixture.git(&["push", "origin", "main"]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(fixture.remote_refs(), "");
}

#[test]
fn installer_is_repeatable_and_preserves_existing_hooks_and_config() {
    let fixture = Fixture::installed("install");
    let config = fs::read(fixture.repo.join(".git/config")).unwrap();
    assert!(fixture.install().status.success());
    assert_eq!(fs::read(fixture.repo.join(".git/config")).unwrap(), config);

    let hook = fixture.repo.join(".git/hooks/pre-push");
    write_executable(&hook, "#!/bin/sh\n# existing\n");
    assert!(!fixture.install().status.success());
    assert_eq!(
        fs::read_to_string(&hook).unwrap(),
        "#!/bin/sh\n# existing\n"
    );

    fs::remove_file(&hook).unwrap();
    fixture.ok(&["config", "core.hooksPath", "elsewhere"]);
    assert!(!fixture.install().status.success());
    assert!(!hook.exists());
    assert!(!fixture.repo.join("elsewhere").exists());
}

#[test]
fn entry_point_runs_every_check_and_propagates_each_failure() {
    let fixture = Fixture::new("entry");
    fs::copy(
        format!("{SCRIPTS}/ci.sh"),
        fixture.repo.join("scripts/ci.sh"),
    )
    .unwrap();
    fs::create_dir_all(fixture.repo.join("examples")).unwrap();
    fs::write(fixture.repo.join("examples/mcp-session.jsonl"), "{}\n").unwrap();
    fixture.commit("good");

    let bin = fixture.root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_executable(
        &bin.join("cargo"),
        "#!/bin/sh\necho \"$*\" >> \"$CI_LOG\"\n[ \"$2\" != \"$FAIL\" ]\n",
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let run = |fail: &str| {
        fixture
            .command("scripts/ci.sh")
            .env("PATH", &path)
            .env("FAIL", fail)
            .output()
            .unwrap()
    };

    let output = run("none");
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fixture.tested(),
        [
            "+stable fmt --all -- --check",
            "+stable clippy --all-targets --all-features --locked -- -D warnings",
            "+stable test --all-targets --all-features --locked",
            "+stable build --locked",
            "+stable run --quiet --locked -- mcp --stdio --fixture",
        ]
    );
    for step in ["fmt", "clippy", "test", "build", "run"] {
        assert!(!run(step).status.success(), "{step} failure was hidden");
    }

    fs::write(fixture.repo.join("state"), "trailing \n").unwrap();
    assert!(!run("none").status.success(), "whitespace error was hidden");
}
