//! Runs `agentctl dev pr` against a throwaway Git repository with a bare `origin` and a stub
//! `gh`. Nothing reaches GitHub. The stub proves the logic around `gh`, not `gh` itself.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const ME: &str = "claude:session-1";
const EPIC: &str = "# Greeting\n\n## Acceptance\n\n- A1: greet returns hello\n\n\
## Out of scope\n\n- docs/\n";

// `pass NAME` in src/lib.rs makes the named test pass. Every other check passes.
const CARGO: &str = r#"#!/bin/sh
[ "$1" = --version ] && { echo "cargo 1"; exit 0; }
case "$*" in
  *--exact*)
    while [ "$1" != --exact ]; do shift; done
    shift
    for name; do
      if grep -q "pass $name\$" src/lib.rs; then echo "test $name ... ok"
      else echo "test $name ... FAILED"; exit 101; fi
    done ;;
esac
"#;

// Stands in for gh. A PR is the file $GH_STUB/gh/<repo>/<head>/<number>.json. `pr list` prints
// the PRs of `--head` (all branches without it), newest first, only open ones unless
// `--state all`. Like gh, without `-R` the repository is GH_REPO, then an `upstream` remote or
// `gh repo set-default`, then origin. GH_MODE=down fails every call, GH_MODE=lost creates the
// PR and then fails as if the answer was lost.
const GH: &str = r#"#!/bin/sh
echo "$*" >> "$GH_STUB/gh.log"
[ "$GH_MODE" = down ] && exit 1
cmd="$1 $2"
shift 2
repo= head= base= state=open
while [ $# -gt 0 ]; do
  case $1 in
    -R|--repo) repo=$2; shift ;;
    --head) head=$2; shift ;;
    --base) base=$2; shift ;;
    --state) state=$2; shift ;;
  esac
  shift
done
if [ -z "$repo" ]; then
  repo=$GH_REPO
  if [ -z "$repo" ] && { git remote get-url upstream || git config --get-regexp '[.]gh-resolved$'; } > /dev/null 2>&1; then
    repo=github.invalid/up/r
  fi
  repo=${repo:-github.invalid/o/r}
fi
dir=$GH_STUB/gh/$repo
case $cmd in
  "pr list")
    printf '['
    for f in "$dir"/${head:-*}/*.json; do [ -e "$f" ] && echo "${f##*/} $f"; done | sort -rn |
      while read -r _ f; do
        [ "$state" = all ] || grep -q '"state":"OPEN"' "$f" || continue
        printf '%s%s' "${sep-}" "$(cat "$f")"
        sep=,
      done
    echo ']' ;;
  "pr create")
    [ -n "$head" ] && [ -n "$base" ] || exit 9
    n=$((7 + $(find "$dir" -name '*.json' 2> /dev/null | wc -l)))
    mkdir -p "$dir/$head"
    printf '{"number":%s,"url":"https://%s/pull/%s","state":"OPEN","isCrossRepository":false,"headRefOid":"%s","statusCheckRollup":[],"reviewDecision":"","mergeable":"MERGEABLE","mergeCommit":null}' "$n" "$repo" "$n" "$(git rev-parse HEAD)" > "$dir/$head/$n.json"
    [ "$GH_MODE" = lost ] && exit 1
    echo "https://$repo/pull/$n" ;;
  *) exit 8 ;;
esac
"#;

// Stands in for ssh: runs the Git command (the last argument) in $GH_STUB/hosts/<host>, so
// `git@github.invalid:o/r.git` is the bare repository hosts/github.invalid/o/r.git.
const SSH: &str = r#"#!/bin/sh
for arg; do host=$cmd; cmd=$arg; done
cd "$GH_STUB/hosts/${host#*@}" || exit 128
eval "$(printf '%s' "$cmd" | sed "s/^git-/git /; s|'/|'|")"
"#;

/// The repository of `origin`, as `gh -R` names it.
const REPO: &str = "github.invalid/o/r";
const UPSTREAM: &str = "github.invalid/up/r";

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
    path: String,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("pr-{name}"));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        for dir in ["scripts", "src", "tests"] {
            fs::create_dir_all(repo.join(dir)).unwrap();
        }
        fs::create_dir_all(root.join("bin")).unwrap();
        write_executable(&root.join("bin/cargo"), CARGO);
        write_executable(&root.join("bin/gh"), GH);
        write_executable(&root.join("bin/ssh"), SSH);
        let path = format!(
            "{}:{}",
            root.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let fixture = Self { root, repo, path };
        fixture.remote(&["init", "-q", "--bare", "-b", "main", "."]);
        fixture.git(&["init", "-q", "-b", "main"]);
        write_executable(&fixture.repo.join("scripts/ci.sh"), "#!/bin/sh\n");
        fixture.write(
            "Cargo.toml",
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        );
        fixture.commit("src/lib.rs", "// base\n");
        fixture.git(&["remote", "add", "origin", "git@github.invalid:o/r.git"]);
        fixture.git(&["push", "-q", "origin", "main"]);
        fixture.git(&["switch", "-q", "-c", "work"]);
        fs::write(fixture.root.join("epic.md"), EPIC).unwrap();
        fixture
    }

    /// Every check passed. The candidate waits for the owner's approval.
    fn finished(name: &str) -> Self {
        let fixture = Self::new(name);
        fixture.ok(&["start", "../epic.md"]);
        fixture.ok(&["claim", ME]);
        let plan = json!({"stories": [{"id": "S1", "title": "Greet", "tasks": [
            {"id": "S1-T1", "title": "greet", "subtasks": [{
                "id": "S1-T1-a", "title": "do it", "covers": ["A1"],
                "acceptance": "Given a crate, when called, then hello is returned",
                "test_file": "tests/greets.rs", "tests": ["greets"], "paths": ["src/"]}]}]}]});
        fs::write(fixture.root.join("plan.json"), plan.to_string()).unwrap();
        fixture.ok(&["plan", ME, "../plan.json"]);
        fixture.commit("tests/greets.rs", "fn greets() {}\n");
        fixture.ok(&["check", ME]);
        fixture.commit("src/lib.rs", "// base\n// pass greets\n");
        let result = fixture.ok(&["check", ME]);
        assert_eq!(result["next"]["action"], "await_owner", "{result}");
        fixture
    }

    #[cfg(target_os = "macos")]
    fn approved(name: &str) -> Self {
        let fixture = Self::finished(name);
        fixture.approve();
        fixture
    }

    /// Runs `approve` in a pseudo-terminal and types the confirmation.
    #[cfg(target_os = "macos")]
    fn approve(&self) {
        let head = self.head();
        self.in_terminal(&["approve", &head], &head[..12]);
        let status = self.ok(&["status"]);
        assert_eq!(status["next"]["action"], "owner_merge", "{status}");
    }

    /// Runs an owner command in a pseudo-terminal and types `answer`.
    #[cfg(target_os = "macos")]
    fn in_terminal(&self, args: &[&str], answer: &str) {
        let mut child = self
            .command("script")
            .args(["-q", "/dev/null", env!("CARGO_BIN_EXE_agentctl"), "dev"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        // The pipe stays open until the command ends; an early EOF ends the terminal session.
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{answer}").unwrap();
        child.wait().unwrap();
        drop(stdin);
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.repo)
            .stdin(Stdio::null())
            .env("PATH", &self.path)
            .env("GH_STUB", &self.root)
            .env_remove("GH_MODE")
            .env_remove("GH_REPO")
            .env_remove("GIT_SSH")
            .env_remove("GIT_SSH_COMMAND")
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("ORCA_TERMINAL_HANDLE")
            .env_remove("ORCA_PANE_KEY")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid");
        command
    }

    fn git(&self, args: &[&str]) -> String {
        let output = self.command("git").args(args).output().unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    /// A Git command in the bare `origin`.
    fn remote(&self, args: &[&str]) -> Output {
        let dir = self.root.join("hosts/github.invalid/o/r.git");
        fs::create_dir_all(&dir).unwrap();
        let output = self.command("git").args(args).current_dir(dir).output();
        output.unwrap()
    }

    /// The commit of a branch in `origin`, if the branch exists.
    fn remote_branch(&self, branch: &str) -> Option<String> {
        let output = self.remote(&[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}"),
        ]);
        output
            .status
            .success()
            .then(|| String::from_utf8(output.stdout).unwrap().trim().to_owned())
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn write(&self, path: &str, content: &str) {
        fs::write(self.repo.join(path), content).unwrap();
    }

    fn commit(&self, path: &str, content: &str) {
        self.write(path, content);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", path]);
    }

    fn dev(&self, args: &[&str]) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_agentctl"));
        command.arg("dev").args(args);
        command
    }

    fn ok(&self, args: &[&str]) -> Value {
        success(&self.dev(args).output().unwrap(), args)
    }

    fn with_gh(&self, mode: &str, args: &[&str]) -> Output {
        self.dev(args).env("GH_MODE", mode).output().unwrap()
    }

    fn refused(&self, args: &[&str], code: &str) {
        refusal(&self.dev(args).output().unwrap(), code);
    }

    fn gh_calls(&self, prefix: &str) -> usize {
        fs::read_to_string(self.root.join("gh.log"))
            .unwrap_or_default()
            .lines()
            .filter(|line| line.starts_with(prefix))
            .count()
    }

    /// Runs a command that must succeed with one more environment variable.
    #[cfg(target_os = "macos")]
    fn ok_with(&self, args: &[&str], name: &str, value: &str) -> Value {
        success(&self.dev(args).env(name, value).output().unwrap(), args)
    }

    /// Stores a PR of `branch` in `repo` for the stub `gh`. `fields` replace the defaults.
    fn add_pr(&self, repo: &str, branch: &str, number: u64, fields: Value) {
        let dir = self.root.join("gh").join(repo).join(branch);
        fs::create_dir_all(&dir).unwrap();
        let mut pr = json!({"number": number, "url": format!("https://{repo}/pull/{number}"),
            "state": "OPEN", "isCrossRepository": false, "headRefOid": self.head(),
            "statusCheckRollup": [], "reviewDecision": "", "mergeable": "MERGEABLE",
            "mergeCommit": null});
        for (key, value) in fields.as_object().unwrap() {
            pr[key] = value.clone();
        }
        fs::write(dir.join(format!("{number}.json")), pr.to_string()).unwrap();
    }

    /// Replaces fields of PR 7 of `work` that the stub `gh` reports.
    #[cfg(target_os = "macos")]
    fn set_pr(&self, fields: Value) {
        let path = self.root.join("gh").join(REPO).join("work/7.json");
        let mut pr: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for (key, value) in fields.as_object().unwrap() {
            pr[key] = value.clone();
        }
        fs::write(path, pr.to_string()).unwrap();
    }
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn success(output: &Output, args: &[&str]) -> Value {
    assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Exit 2, nothing on stdout, a typed error on stderr.
fn refusal(output: &Output, code: &str) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], code, "{error}");
    assert!(error["message"].is_string());
}

#[test]
fn pr_open_without_an_approval_pushes_nothing() {
    let fixture = Fixture::finished("unapproved");
    let head = fixture.head();
    fixture.refused(&["pr", "open", &head], "not_approved");
    fixture.refused(&["pr", "open", &head[..12]], "wrong_revision");
    assert_eq!(fixture.remote_branch("work"), None);
    assert_eq!(fixture.gh_calls("pr create"), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn pr_open_needs_the_approval_of_the_exact_head_and_a_clean_tree() {
    let fixture = Fixture::approved("exact-head");
    let approved = fixture.head();

    fixture.write("notes.txt", "draft\n");
    fixture.refused(&["pr", "open", &approved], "dirty_worktree");
    fs::remove_file(fixture.repo.join("notes.txt")).unwrap();

    fixture.commit("src/lib.rs", "// base\n// pass greets\n// later\n");
    fixture.refused(&["pr", "open", &approved], "wrong_revision");
    fixture.refused(&["pr", "open", &fixture.head()], "not_approved");

    assert_eq!(fixture.remote_branch("work"), None);
    assert_eq!(fixture.gh_calls("pr create"), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn pr_open_pushes_only_the_work_branch_without_force_and_never_merges() {
    let fixture = Fixture::approved("only-work");
    let head = fixture.head();
    let main = fixture.remote_branch("main");
    for extra in [
        &["--force"][..],
        &["--base", "work"],
        &["--merge"],
        &["origin"],
    ] {
        let mut args = vec!["pr", "open", head.as_str()];
        args.extend_from_slice(extra);
        fixture.refused(&args, "invalid_usage");
    }
    fixture.refused(&["pr", "merge", &head], "invalid_usage");

    // A commit outside the approved history sits on the remote branch: only a force push
    // could replace it.
    let other = fixture.git(&["commit-tree", "main^{tree}", "-p", "main", "-m", "other"]);
    fixture.git(&["push", "-q", "origin", &format!("{other}:refs/heads/work")]);
    fixture.refused(&["pr", "open", &head], "push_rejected");
    assert_eq!(
        fixture.remote_branch("work").as_deref(),
        Some(other.as_str())
    );
    fixture.git(&["push", "-q", "origin", "--delete", "work"]);

    let opened = fixture.ok(&["pr", "open", &head]);
    assert_eq!(opened["created"], true, "{opened}");
    assert_eq!(opened["pr"]["number"], 7);
    assert_eq!(opened["revision"], head);
    assert_eq!(
        fixture.remote_branch("work").as_deref(),
        Some(head.as_str())
    );
    assert_eq!(fixture.remote_branch("main"), main);
    let log = fs::read_to_string(fixture.root.join("gh.log")).unwrap();
    assert!(log.contains("pr create --base main --head work"), "{log}");
    assert!(!log.contains("merge "), "{log}");
}

#[cfg(target_os = "macos")]
#[test]
fn pr_open_refuses_the_default_branch_of_the_remote() {
    let fixture = Fixture::approved("default-branch");
    fixture.git(&["push", "-q", "origin", "main:refs/heads/work"]);
    fixture.remote(&["symbolic-ref", "HEAD", "refs/heads/work"]);
    fixture.refused(&["pr", "open", &fixture.head()], "default_branch");
    assert_eq!(fixture.remote_branch("work"), fixture.remote_branch("main"));
    assert_eq!(fixture.gh_calls("pr "), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn pr_open_again_or_after_a_lost_answer_keeps_one_pr() {
    let fixture = Fixture::approved("one-pr");
    let head = fixture.head();

    // The lookup fails: nothing is pushed or created.
    refusal(
        &fixture.with_gh("down", &["pr", "open", &head]),
        "pr_unknown",
    );
    assert_eq!(fixture.remote_branch("work"), None);

    // The PR is created, but its answer is lost.
    refusal(
        &fixture.with_gh("lost", &["pr", "open", &head]),
        "pr_unknown",
    );
    assert_eq!(
        fixture.remote_branch("work").as_deref(),
        Some(head.as_str())
    );
    for _ in 0..2 {
        let again = fixture.ok(&["pr", "open", &head]);
        assert_eq!(again["created"], false, "{again}");
        assert_eq!(again["pr"]["number"], 7);
        assert_eq!(again["pr"]["url"], "https://github.invalid/o/r/pull/7");
    }
    assert_eq!(fixture.gh_calls("pr create"), 1);

    // Merged and its branch deleted: found by the lookup, nothing pushed again.
    fixture.set_pr(json!({"state": "MERGED"}));
    fixture.git(&["push", "-q", "origin", "--delete", "work"]);
    let merged = fixture.ok(&["pr", "open", &head]);
    assert_eq!(merged["created"], false, "{merged}");
    assert_eq!(merged["pr"]["state"], "MERGED");
    assert_eq!(fixture.remote_branch("work"), None);
    assert_eq!(fixture.gh_calls("pr create"), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn pr_open_after_an_interruption_between_push_and_create_opens_one_pr() {
    let fixture = Fixture::approved("interrupted");
    let head = fixture.head();
    fixture.git(&["push", "-q", "origin", &format!("{head}:refs/heads/work")]);
    let opened = fixture.ok(&["pr", "open", &head]);
    assert_eq!(opened["created"], true, "{opened}");
    assert_eq!(fixture.ok(&["pr", "open", &head])["created"], false);
    assert_eq!(fixture.gh_calls("pr create"), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn pr_status_reports_head_checks_review_and_merge_as_short_json() {
    let fixture = Fixture::approved("status");
    let head = fixture.head();
    fixture.ok(&["pr", "open", &head]);

    let status = fixture.ok(&["pr", "status"]);
    assert_eq!(
        status,
        json!({
            "pr": {"number": 7, "url": "https://github.invalid/o/r/pull/7", "state": "OPEN"},
            "approved_revision": head, "head": head, "head_approved": true,
            "ci": "none", "review": "none", "mergeable": "yes", "merge_commit": null,
            "next": {"action": "owner_merge", "reason": "ready"}
        })
    );

    // A head that the owner did not approve: its checks do not count as a pass.
    fixture.set_pr(json!({"headRefOid": "0".repeat(40),
        "statusCheckRollup": [{"status": "COMPLETED", "conclusion": "SUCCESS"}],
        "reviewDecision": "APPROVED"}));
    let status = fixture.ok(&["pr", "status"]);
    assert_eq!(status["head_approved"], false, "{status}");
    assert_eq!(status["head"], "0".repeat(40));
    assert_eq!(status["ci"], "passed");
    assert_eq!(status["next"]["action"], "reapprove");

    // A failed lookup is unknown, never a pass.
    let output = fixture.with_gh("down", &["pr", "status"]);
    let status = success(&output, &["pr", "status"]);
    for field in ["ci", "review", "mergeable"] {
        assert_eq!(status[field], "unknown", "{status}");
    }
    assert_eq!(status["pr"], Value::Null);
    assert_eq!(status["head_approved"], false);
    assert_eq!(status["next"]["action"], "recheck");
    assert_eq!(status["next"]["reason"], "lookup_failed");
}

#[cfg(target_os = "macos")]
#[test]
fn pr_status_names_one_next_action() {
    let fixture = Fixture::approved("next");
    let head = fixture.head();
    assert_eq!(fixture.ok(&["pr", "status"])["next"]["action"], "open_pr");
    fixture.ok(&["pr", "open", &head]);

    let pending = json!([{"status": "IN_PROGRESS", "conclusion": ""}]);
    let failed = json!([{"status": "COMPLETED", "conclusion": "FAILURE"},
        {"status": "IN_PROGRESS", "conclusion": ""}]);
    let passed = json!([{"state": "SUCCESS"}, {"status": "COMPLETED", "conclusion": "SKIPPED"}]);
    let cases = [
        (json!({"statusCheckRollup": pending}), "wait_ci", None),
        (
            json!({"statusCheckRollup": failed}),
            "fix_needed",
            Some("ci_failed"),
        ),
        (
            json!({"statusCheckRollup": [{"status": "COMPLETED", "conclusion": "NEW"}]}),
            "recheck",
            Some("ci_unknown"),
        ),
        (
            json!({"statusCheckRollup": passed, "reviewDecision": "CHANGES_REQUESTED"}),
            "fix_needed",
            Some("changes_requested"),
        ),
        (
            json!({"reviewDecision": "REVIEW_REQUIRED"}),
            "await_review",
            None,
        ),
        (
            json!({"reviewDecision": "", "mergeable": "CONFLICTING"}),
            "fix_needed",
            Some("conflict"),
        ),
        (
            json!({"mergeable": "UNKNOWN"}),
            "recheck",
            Some("mergeable_unknown"),
        ),
        (
            json!({"mergeable": "MERGEABLE"}),
            "owner_merge",
            Some("ready"),
        ),
        (json!({"state": "CLOSED"}), "closed", None),
        (
            json!({"state": "MERGED", "mergeable": "UNKNOWN", "mergeCommit": {"oid": "a".repeat(40)}}),
            "merged",
            None,
        ),
    ];
    for (fields, action, reason) in cases {
        fixture.set_pr(fields.clone());
        let status = fixture.ok(&["pr", "status"]);
        assert_eq!(status["next"]["action"], action, "{fields}: {status}");
        if let Some(reason) = reason {
            assert_eq!(status["next"]["reason"], reason, "{fields}: {status}");
        }
    }
    let status = fixture.ok(&["pr", "status"]);
    assert_eq!(status["merge_commit"], "a".repeat(40));
    assert_eq!(fixture.gh_calls("pr merge"), 0);
}

#[test]
fn pr_status_without_an_approval_awaits_it() {
    let fixture = Fixture::finished("await");
    let status = fixture.ok(&["pr", "status"]);
    assert_eq!(
        status["next"],
        json!({"action": "await_approval", "reason": "no_pr"}),
        "{status}"
    );
}

#[test]
fn pr_status_reads_the_repository_from_https_ssh_and_scp_urls_of_origin() {
    let fixture = Fixture::finished("url-forms");
    fixture.add_pr(REPO, "work", 7, json!({}));
    fixture.add_pr("github.invalid/o/.github", "work", 7, json!({}));
    for url in [
        "https://github.invalid/o/r.git",
        "https://user@GitHub.invalid/O/r/",
        "ssh://git@github.invalid:22/o/r",
        "git@github.invalid:o/r.git",
        "github.invalid:o/r",
        "https://github.invalid/o/.github",
    ] {
        fixture.git(&["remote", "set-url", "origin", url]);
        let status = fixture.ok(&["pr", "status"]);
        assert_eq!(status["pr"]["number"], 7, "{url}: {status}");
    }
    let calls = fixture.gh_calls("pr ");
    for url in [
        "../hosts/github.invalid/o/r.git",
        "file:///tmp/o/r.git",
        "https://github.invalid/o",
        "https://github.invalid/o/r/pulls",
        "git://github.invalid/o/r.git",
    ] {
        fixture.git(&["remote", "set-url", "origin", url]);
        fixture.refused(&["pr", "status"], "remote_unknown");
    }
    assert_eq!(fixture.gh_calls("pr "), calls);
}

/// Each of an `upstream` remote, `gh repo set-default` and GH_REPO alone would make a bare `gh`
/// read another repository, which has an open PR of the same branch name.
#[cfg(target_os = "macos")]
#[test]
fn pr_open_and_status_use_only_the_repository_of_origin() {
    let fixture = Fixture::approved("one-repo");
    let head = fixture.head();
    fixture.add_pr(UPSTREAM, "work", 3, json!({"headRefOid": "0".repeat(40)}));
    let cases = [
        (
            &[&["remote", "add", "upstream", "git@github.invalid:up/r.git"][..]][..],
            None,
        ),
        (
            &[
                &["remote", "add", "base", "git@github.invalid:up/r.git"][..],
                &["config", "remote.base.gh-resolved", "base"],
            ],
            None,
        ),
        (&[], Some(UPSTREAM)),
    ];
    for (index, (setup, gh_repo)) in cases.into_iter().enumerate() {
        for args in setup {
            fixture.git(args);
        }
        let run = |args: &[&str]| match gh_repo {
            Some(repo) => fixture.ok_with(args, "GH_REPO", repo),
            None => fixture.ok(args),
        };
        if index == 0 {
            let status = run(&["pr", "status"]);
            assert_eq!(status["pr"], Value::Null, "{status}");
            assert_eq!(status["next"]["action"], "open_pr", "{status}");
        }
        let opened = run(&["pr", "open", &head]);
        assert_eq!(opened["created"], index == 0, "{opened}");
        assert_eq!(opened["pr"]["url"], "https://github.invalid/o/r/pull/7");
        let status = run(&["pr", "status"]);
        assert_eq!(status["pr"]["url"], "https://github.invalid/o/r/pull/7");
        assert_eq!(status["next"]["action"], "owner_merge", "{status}");
        for remote in ["upstream", "base"] {
            let _ = fixture
                .command("git")
                .args(["remote", "remove", remote])
                .output();
        }
    }
    assert_eq!(
        fixture.remote_branch("work").as_deref(),
        Some(head.as_str())
    );
    let other = fixture.root.join("gh").join(UPSTREAM).join("work");
    assert_eq!(fs::read_dir(other).unwrap().count(), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn pr_open_refuses_before_pushing_when_the_push_url_leads_elsewhere() {
    let fixture = Fixture::approved("push-url");
    let head = fixture.head();
    let other = "git@github.invalid:other/r.git";
    let cases: [&[(&str, &str)]; 5] = [
        &[("remote.origin.pushurl", other)],
        &[
            ("remote.origin.pushurl", "ssh://git@github.invalid/o/r.git"),
            ("remote.origin.pushurl", other),
        ],
        // The configured push URL names origin's repository; the rewritten one does not.
        &[
            ("remote.origin.pushurl", "https://github.invalid/o/r.git"),
            (
                "url.git@github.invalid:other/.insteadOf",
                "https://github.invalid/o/",
            ),
        ],
        &[(
            "url.git@github.invalid:other/.pushInsteadOf",
            "git@github.invalid:o/",
        )],
        // A local path to the same bare repository: its GitHub repository is unknown.
        &[("remote.origin.pushurl", "../hosts/github.invalid/o/r.git")],
    ];
    for case in cases {
        for (key, value) in case {
            fixture.git(&["config", "--add", key, value]);
        }
        fixture.refused(&["pr", "open", &head], "remote_mismatch");
        for (key, _) in case {
            let _ = fixture
                .command("git")
                .args(["config", "--unset-all", key])
                .output();
        }
    }
    fixture.git(&[
        "remote",
        "set-url",
        "origin",
        "../hosts/github.invalid/o/r.git",
    ]);
    fixture.refused(&["pr", "open", &head], "remote_unknown");
    assert_eq!(fixture.remote_branch("work"), None);
    assert_eq!(fixture.gh_calls("pr "), 0);

    // Another form of the same repository is the same push target.
    fixture.git(&[
        "remote",
        "set-url",
        "origin",
        "https://github.invalid/o/r.git",
    ]);
    fixture.git(&[
        "config",
        "remote.origin.pushurl",
        "ssh://git@github.invalid/o/r.git",
    ]);
    fixture.git(&[
        "config",
        "url.git@github.invalid:.insteadOf",
        "https://github.invalid/",
    ]);
    let opened = fixture.ok(&["pr", "open", &head]);
    assert_eq!(opened["created"], true, "{opened}");
    assert_eq!(
        fixture.remote_branch("work").as_deref(),
        Some(head.as_str())
    );
}

/// A fork PR, a PR of another branch, an older merged PR, a closed PR of this revision and an
/// open PR: `pr status` and `pr open` take the same one.
#[cfg(target_os = "macos")]
#[test]
fn pr_open_and_status_pick_the_same_pr_of_this_branch() {
    let fixture = Fixture::approved("pick");
    let head = fixture.head();
    fixture.add_pr(REPO, "work", 3, json!({"isCrossRepository": true}));
    fixture.add_pr(REPO, "other", 4, json!({}));
    fixture.add_pr(
        REPO,
        "work",
        5,
        json!({"state": "MERGED", "headRefOid": "1".repeat(40)}),
    );
    let status = fixture.ok(&["pr", "status"]);
    assert_eq!(status["pr"], Value::Null, "{status}");
    assert_eq!(status["next"]["action"], "open_pr", "{status}");

    fixture.add_pr(REPO, "work", 6, json!({"state": "CLOSED"}));
    let status = fixture.ok(&["pr", "status"]);
    assert_eq!(status["pr"]["number"], 6, "{status}");
    assert_eq!(status["next"]["action"], "closed", "{status}");
    let closed = fixture.ok(&["pr", "open", &head]);
    assert_eq!(closed["created"], false, "{closed}");
    assert_eq!(closed["pr"]["number"], 6);
    assert_eq!(closed["pr"]["state"], "CLOSED");
    assert_eq!(fixture.remote_branch("work"), None);

    fixture.add_pr(REPO, "work", 9, json!({}));
    let status = fixture.ok(&["pr", "status"]);
    assert_eq!(status["pr"]["number"], 9, "{status}");
    assert_eq!(status["next"]["action"], "owner_merge", "{status}");
    let opened = fixture.ok(&["pr", "open", &head]);
    assert_eq!(opened["created"], false, "{opened}");
    assert_eq!(opened["pr"]["number"], 9);
    assert_eq!(
        fixture.remote_branch("work").as_deref(),
        Some(head.as_str())
    );
    assert_eq!(fixture.gh_calls("pr create"), 0);
}

#[cfg(target_os = "macos")]
#[test]
fn a_new_approval_after_a_merged_or_closed_pr_leads_to_a_new_pr() {
    for state in ["MERGED", "CLOSED"] {
        let fixture = Fixture::approved(&format!("after-{state}"));
        fixture.ok(&["pr", "open", &fixture.head()]);
        fixture.set_pr(json!({"state": state}));
        fixture.commit("src/lib.rs", "// base\n// pass greets\n// more\n");
        fixture.ok(&["check", ME]);
        fixture.approve();
        let head = fixture.head();

        let status = fixture.ok(&["pr", "status"]);
        assert_eq!(status["pr"], Value::Null, "{state}: {status}");
        assert_eq!(
            status["next"],
            json!({"action": "open_pr", "reason": "no_pr",
                "then": format!("agentctl dev pr open {head}")}),
            "{state}: {status}"
        );
        let opened = fixture.ok(&["pr", "open", &head]);
        assert_eq!(opened["created"], true, "{state}: {opened}");
        assert_eq!(opened["pr"]["number"], 8);
        let status = fixture.ok(&["pr", "status"]);
        assert_eq!(status["pr"]["number"], 8, "{state}: {status}");
        assert_eq!(status["next"]["action"], "owner_merge", "{state}: {status}");
    }
}

/// A review of the open PR found a defect in a test file. Only the owner's reopen lets the
/// test change, and the open PR gets the new approved revision by a normal push.
#[cfg(target_os = "macos")]
#[test]
fn a_reopened_subtask_goes_through_red_again_and_pr_open_updates_the_open_pr() {
    let fixture = Fixture::approved("reopen");
    let first = fixture.head();
    assert_eq!(fixture.ok(&["pr", "open", &first])["created"], true);
    fixture.refused(&["retry"], "retry_not_needed");

    // Integration does not take a change of a Subtask's test file.
    fixture.commit("tests/greets.rs", "// corrected\nfn greets() {}\n");
    let output = fixture.dev(&["check", ME]).output().unwrap();
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let failed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(failed["step"], "epic:integrate", "{failed}");
    assert_eq!(failed["next"]["failure"]["check"], "scope", "{failed}");

    fixture.in_terminal(&["retry", "S1-T1-a"], "S1-T1-a");
    assert_eq!(fixture.ok(&["status"])["next"]["step"], "S1-T1-a:red");
    fixture.refused(&["pr", "open", &fixture.head()], "not_approved");
    fixture.commit("src/lib.rs", "// base\n");
    assert_eq!(fixture.ok(&["check", ME])["next"]["action"], "implement");
    fixture.commit("src/lib.rs", "// base\n// pass greets\n");
    let checked = fixture.ok(&["check", ME]);
    assert_eq!(checked["next"]["action"], "await_owner", "{checked}");
    fixture.approve();

    let second = fixture.head();
    let updated = fixture.ok(&["pr", "open", &second]);
    assert_eq!(updated["created"], false, "{updated}");
    assert_eq!(updated["pr"]["number"], 7);
    assert_eq!(
        fixture.remote_branch("work").as_deref(),
        Some(second.as_str())
    );
    assert_eq!(fixture.gh_calls("pr create"), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn pr_status_offers_open_pr_only_for_an_approval_of_the_current_head() {
    let fixture = Fixture::approved("stale-approval");
    fixture.commit("src/lib.rs", "// base\n// pass greets\n// later\n");
    let status = fixture.ok(&["pr", "status"]);
    assert_eq!(
        status["next"],
        json!({"action": "await_approval", "reason": "no_pr"}),
        "{status}"
    );
}

#[test]
fn mcp_exposes_no_pr_or_finish_command() {
    let fixture = Fixture::new("mcp");
    let mut child = fixture
        .command(env!("CARGO_BIN_EXE_agentctl"))
        .args(["mcp", "--stdio", "--worktree"])
        .arg(&fixture.repo)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for message in [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-11-25", "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}}),
        json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": "open_pull_request", "arguments": {}}}),
    ] {
        writeln!(stdin, "{message}").unwrap();
    }
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    let replies: Vec<Value> = output
        .stdout
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    let names: Vec<&str> = replies[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(!names.is_empty());
    for name in names {
        for word in ["pull", "pr_", "push", "merge", "finish", "worktree"] {
            assert!(!name.contains(word), "{name}");
        }
    }
    assert_eq!(replies[2]["error"]["code"], -32602, "{}", replies[2]);
    assert_eq!(fixture.gh_calls(""), 0);
}
