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

// Records which process supervises the check of which revision.
const SUPERVISED_CI: &str = "#!/bin/sh\necho \"$PPID $(git rev-parse HEAD)\" >> \"$CI_LOG\"\n";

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

/// Puts the real entry point and a stub `cargo` into the fixture. Returns the stub's `PATH`.
fn real_entry_point(fixture: &Fixture, cargo: &str) -> String {
    let script = fs::read_to_string(format!("{SCRIPTS}/ci.sh")).unwrap();
    write_executable(&fixture.repo.join("scripts/ci.sh"), &script);
    fs::create_dir_all(fixture.repo.join("examples")).unwrap();
    fs::write(fixture.repo.join("examples/mcp-session.jsonl"), "{}\n").unwrap();
    let bin = fixture.root.join("bin");
    fs::create_dir_all(&bin).unwrap();
    write_executable(&bin.join("cargo"), cargo);
    format!("{}:{}", bin.display(), std::env::var("PATH").unwrap())
}

// Ignores TERM and leaves a child, so only a group KILL ends both. Logs both process IDs.
// Drops its output so that a survivor cannot hold the test's pipes open until it ends.
const HANG: &str = "#!/bin/sh\nexec > /dev/null 2>&1\ntrap '' TERM\nsleep 300 &\necho $! >> \"$CI_LOG\"\necho $$ >> \"$CI_LOG\"\nwait\n";

// Loaded into the supervisor's Perl. It records its process ID and the requested
// limit. With EXPIRE it also waits until HANG has logged both processes, and then lets the
// real timer expire. A slow start cannot lose the race against the limit. The wait is
// bounded so that a check that never starts fails.
const GATED_ALARM: &str = r#"package GatedAlarm;
sub lines { open(my $log, "<", $ENV{CI_LOG}) or return 0; my @lines = <$log>; return scalar @lines }
BEGIN {
    *CORE::GLOBAL::alarm = sub {
        open(my $log, ">>", $ENV{ALARM_LOG}) or die "alarm log: $!";
        print $log "$$ $_[0]\n";
        close $log;
        return CORE::alarm($_[0]) unless $ENV{EXPIRE};
        my $deadline = time + 120;
        select(undef, undef, undef, 0.02) while lines() < 2 && time < $deadline;
        CORE::alarm(1);
    };
}
1;
"#;

/// Loads `GatedAlarm` into the supervisor's Perl. Returns its log of process IDs and limits.
fn record_alarms(fixture: &Fixture, command: &mut Command) -> PathBuf {
    let library = fixture.root.join("perl");
    let alarms = fixture.root.join("alarm.log");
    fs::create_dir_all(&library).unwrap();
    fs::write(library.join("GatedAlarm.pm"), GATED_ALARM).unwrap();
    command
        .env("ALARM_LOG", &alarms)
        .env("PERL5LIB", &library)
        .env("PERL5OPT", "-MGatedAlarm");
    alarms
}

/// Reads a log of `<process ID> <value>` lines, sorted by process ID.
fn by_process(log: &Path) -> Vec<(String, String)> {
    let content = fs::read_to_string(log).unwrap();
    let pair = |line: &str| {
        let (pid, value) = line.split_once(' ').unwrap();
        (pid.to_owned(), value.to_owned())
    };
    let mut pairs: Vec<_> = content.lines().map(pair).collect();
    pairs.sort();
    pairs
}

/// Runs a command whose check hangs, and requires that the unmodified 600-second limit of
/// exactly one supervisor stops it and every process it started.
fn assert_stopped_by_limit(fixture: &Fixture, command: &mut Command) {
    let alarms = record_alarms(fixture, command);
    let output = command.env("EXPIRE", "1").output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr.matches("stopped after 600 seconds").count(),
        1,
        "{stderr}"
    );
    let alarms = by_process(&alarms);
    assert_eq!(alarms.len(), 1, "{alarms:?}");
    assert_eq!(alarms[0].1, "600");
    let pids = fixture.tested();
    assert_eq!(pids.len(), 2);
    for pid in pids {
        let alive = || {
            let probe = Command::new("kill").args(["-0", &pid]).output().unwrap();
            probe.status.success()
        };
        // The system reaps an orphan shortly after it is killed.
        let gone = (0..50).any(|_| {
            !alive() || {
                std::thread::sleep(std::time::Duration::from_millis(100));
                false
            }
        });
        assert!(gone, "process {pid} survived the time limit");
    }
}

#[test]
fn time_limit_stops_every_process_of_a_manual_run() {
    let fixture = Fixture::new("limit-manual");
    let path = real_entry_point(&fixture, HANG);
    fixture.commit("good");
    let mut command = fixture.command("scripts/ci.sh");
    assert_stopped_by_limit(&fixture, command.env("PATH", path));
}

#[test]
fn hook_time_limit_stops_every_process_of_the_current_entry_point() {
    let fixture = Fixture::installed("limit-hook");
    // The script has its own limit for manual runs. Only the limit of the hook may start.
    let path = real_entry_point(&fixture, HANG);
    fixture.commit("good");
    let mut command = fixture.command("git");
    command.args(["push", "origin", "main"]).env("PATH", path);
    assert_stopped_by_limit(&fixture, &mut command);
    assert_eq!(fixture.remote_refs(), "");
}

#[test]
fn hook_time_limit_stops_every_process_of_an_entry_point_without_a_limit() {
    let fixture = Fixture::installed("limit-prior");
    write_executable(&fixture.repo.join("scripts/ci.sh"), HANG);
    fixture.commit("good");
    let mut command = fixture.command("git");
    assert_stopped_by_limit(&fixture, command.args(["push", "origin", "main"]));
    assert_eq!(fixture.remote_refs(), "");
}

#[test]
fn time_limit_applies_to_each_commit_and_not_to_the_push() {
    let fixture = Fixture::installed("limit-each");
    write_executable(&fixture.repo.join("scripts/ci.sh"), SUPERVISED_CI);
    let first = fixture.commit("good");
    fixture.ok(&["checkout", "-q", "-b", "other"]);
    let second = fixture.commit("good");
    let mut command = fixture.command("git");
    // Two refs share the first commit, which runs once.
    command.args(["push", "origin", "main", "main:same", "other"]);
    let alarms = record_alarms(&fixture, &mut command);
    let output = command.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let checks = by_process(&fixture.root.join("ci.log"));
    let mut tested: Vec<_> = checks.iter().map(|(_, sha)| sha.clone()).collect();
    let mut expected = [first, second];
    tested.sort();
    expected.sort();
    assert_eq!(tested, expected);
    assert_ne!(checks[0].0, checks[1].0, "one process ran both checks");
    // The parent of each check is a supervisor of its own with one full limit. Any other
    // limit, such as one for the whole push, has no matching check.
    let limits: Vec<_> = checks
        .iter()
        .map(|(supervisor, _)| (supervisor.clone(), "600".to_owned()))
        .collect();
    assert_eq!(by_process(&alarms), limits);
}

#[test]
fn hook_and_entry_point_share_one_supervisor_implementation() {
    let supervisor = |name: &str| {
        let script = fs::read_to_string(format!("{SCRIPTS}/{name}")).unwrap();
        let (_, rest) = script.split_once("perl -e '\n").expect(name);
        rest.split_once("\n  '").expect(name).0.to_owned()
    };
    assert_eq!(supervisor("pre-push"), supervisor("ci.sh"));
}

/// Branch `legacy` predates the entry point. `main` adopted it and is on the remote.
fn adopted(name: &str) -> Fixture {
    let fixture = Fixture::installed(name);
    fs::remove_file(fixture.repo.join("scripts/ci.sh")).unwrap();
    fixture.commit("good");
    fixture.ok(&["branch", "legacy"]);
    fs::create_dir_all(fixture.repo.join("scripts")).unwrap();
    write_executable(&fixture.repo.join("scripts/ci.sh"), STUB_CI);
    fixture.commit("good");
    fixture.ok(&["push", "origin", "main"]);
    fixture
}

#[test]
fn a_legacy_commit_is_checked_with_the_entry_point_from_main() {
    let fixture = adopted("legacy");
    fixture.ok(&["checkout", "-q", "legacy"]);
    let good = fixture.commit("good");
    fixture.ok(&["push", "origin", "legacy"]);
    assert_eq!(fixture.tested().last(), Some(&good));

    let bad = fixture.commit("bad");
    let output = fixture.git(&["push", "origin", "legacy"]);
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(fixture.tested().last(), Some(&bad));
    assert_eq!(fixture.ok(&["ls-remote", "origin", "legacy"])[..40], good);
}

#[test]
fn removing_the_entry_point_after_adoption_is_refused() {
    let fixture = adopted("removed");
    let before = (fixture.tested(), fixture.remote_refs());
    let refused = |branch: &str| {
        let output = fixture.git(&["push", "origin", branch]);
        assert!(!output.status.success(), "{branch}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("removed scripts/ci.sh"), "{stderr}");
        assert_eq!((fixture.tested(), fixture.remote_refs()), before);
    };

    fixture.ok(&["checkout", "-q", "-b", "removal"]);
    fixture.ok(&["rm", "-q", "scripts/ci.sh"]);
    fixture.commit("good");
    refused("removal");

    // A merge that discards the script also counts as a removal.
    fixture.ok(&["checkout", "-q", "legacy"]);
    fixture.ok(&["merge", "-q", "-s", "ours", "-m", "merge", "main"]);
    refused("legacy");
}

#[test]
fn truncated_history_is_refused_instead_of_treated_as_legacy() {
    let fixture = adopted("shallow");
    fixture.ok(&["checkout", "-q", "-b", "removal"]);
    fixture.ok(&["rm", "-q", "scripts/ci.sh"]);
    fixture.commit("good");
    fixture.commit("good");
    let before = fixture.tested();

    let source = format!("file://{}", fixture.repo.display());
    fixture.ok(&["clone", "-q", "--depth=1", &source, "../shallow"]);
    let shallow = Fixture {
        repo: fixture.root.join("shallow"),
        root: fixture.root.clone(),
    };
    let main = "main:refs/remotes/origin/main";
    shallow.ok(&["fetch", "-q", "--depth=1", "origin", main]);
    assert!(shallow.install().status.success());
    let refused = |reason: &str| {
        let output = shallow.git(&["push", "origin", "HEAD:refs/heads/new"]);
        assert!(!output.status.success(), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(reason), "{stderr}");
        assert_eq!(shallow.tested(), before);
    };
    refused("git fetch --unshallow");
    shallow.ok(&["fetch", "-q", "--unshallow"]);
    refused("removed scripts/ci.sh");
}

/// Runs a command with the real rustup proxy, an empty home, and a closed local port
/// instead of the network.
fn assert_no_install_attempt(fixture: &Fixture, command: &mut Command) {
    let home = fixture.root.join("rustup");
    fs::create_dir_all(&home).unwrap();
    let output = command
        .env_remove("RUSTUP_AUTO_INSTALL")
        .env("RUSTUP_HOME", &home)
        .env("RUSTUP_DIST_SERVER", "http://127.0.0.1:9")
        .env("RUSTUP_UPDATE_ROOT", "http://127.0.0.1:9")
        .env("RUSTUP_MAX_RETRIES", "0")
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("is not installed"), "{stderr}");
    assert!(!stderr.contains("127.0.0.1"), "{stderr}");
}

#[test]
fn a_missing_toolchain_fails_without_an_install_attempt() {
    let fixture = Fixture::new("toolchain");
    real_entry_point(&fixture, "");
    fixture.commit("good");
    assert_no_install_attempt(&fixture, &mut fixture.command("scripts/ci.sh"));
}

#[test]
fn hook_prevents_an_install_attempt_by_an_entry_point_without_the_setting() {
    let fixture = Fixture::installed("toolchain-prior");
    let script = "#!/bin/sh\nexec cargo +stable --version\n";
    write_executable(&fixture.repo.join("scripts/ci.sh"), script);
    fixture.commit("good");
    let mut command = fixture.command("git");
    command.args(["push", "origin", "main"]);
    assert_no_install_attempt(&fixture, &mut command);
    assert_eq!(fixture.remote_refs(), "");
}

#[test]
fn installer_rejects_an_inactive_copy_and_leaves_it_unchanged() {
    let fixture = Fixture::installed("inactive");
    let hook = fixture.repo.join(".git/hooks/pre-push");
    let content = fs::read(&hook).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o644)).unwrap();
    let output = fixture.install();
    assert!(!output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("chmod +x"));
    assert_eq!(fs::read(&hook).unwrap(), content);
    let mode = fs::metadata(&hook).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o644);

    let target = fixture.root.join("linked");
    fs::rename(&hook, &target).unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    std::os::unix::fs::symlink(&target, &hook).unwrap();
    assert!(!fixture.install().status.success());
    assert!(fs::symlink_metadata(&hook).unwrap().is_symlink());
}

#[test]
fn hidden_untracked_files_still_mark_the_checkout_as_dirty() {
    let fixture = Fixture::new("untracked");
    let path = real_entry_point(&fixture, "#!/bin/sh\n");
    fixture.commit("good");
    fixture.ok(&["config", "status.showUntrackedFiles", "no"]);
    let passed = || {
        let mut command = fixture.command("scripts/ci.sh");
        let output = command.env("PATH", &path).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    assert!(!passed().contains("with uncommitted changes"));
    fs::write(fixture.repo.join("untracked.rs"), "").unwrap();
    assert!(passed().contains("with uncommitted changes"));
}
