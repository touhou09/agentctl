//! Runs `agentctl run` end to end in temporary repositories with fake `claude` and `codex`.
#![cfg(unix)]

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread::sleep;
use std::time::{Duration, Instant};

// Each call counts itself, commits one file, then sources `$FAKE/impl-<n>.sh` if it exists.
// A hook can change EVIDENCE, commit more, print more stream lines or sleep.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
n=$(($(cat "$FAKE/impl.n" 2>/dev/null || echo 0) + 1)); echo $n > "$FAKE/impl.n"
echo $$ > "$FAKE/impl.pid"
printf '%s' "$2" > "$FAKE/impl-$n.prompt"
printf '%s\n' '{"type":"system","subtype":"init","model":"fake-opus"}'
echo "change $n" > "change-$n.txt"; git add -A; git commit -qm "change $n"
EVIDENCE='{\"A1\": \"test a1 passed\", \"A2\": \"test a2 passed\"}'
if [ -f "$FAKE/impl-$n.sh" ]; then . "$FAKE/impl-$n.sh"; fi
printf '%s\n' '{"type":"assistant","message":{"id":"m1","model":"fake-opus","usage":{"input_tokens":10,"cache_creation_input_tokens":20,"cache_read_input_tokens":30,"output_tokens":40}}}'
usage='"modelUsage":{"fake-opus":{"inputTokens":10,"outputTokens":400,"cacheReadInputTokens":30,"cacheCreationInputTokens":20}}'
printf '%s\n' "{\"type\":\"result\",\"is_error\":false,\"result\":\"Done. $EVIDENCE\",$usage}"
"#;

// Writes a session file with the model and the token use, then answers VERDICT.
const FAKE_CODEX: &str = r#"#!/bin/sh
n=$(($(cat "$FAKE/review.n" 2>/dev/null || echo 0) + 1)); echo $n > "$FAKE/review.n"
s="$CODEX_HOME/sessions/2026/01/01"; mkdir -p "$s"
printf '%s\n' '{"type":"turn_context","payload":{"model":"fake-astra"}}' \
  '{"type":"event_msg","payload":{"info":{"total_token_usage":{"input_tokens":50,"cached_input_tokens":40,"output_tokens":7,"total_tokens":57}}}}' \
  > "$s/rollout-x-fake-$n.jsonl"
printf '%s\n' "{\"type\":\"thread.started\",\"thread_id\":\"fake-$n\"}"
VERDICT='PASS'
if [ -f "$FAKE/review-$n.sh" ]; then . "$FAKE/review-$n.sh"; fi
printf '%s\n' "{\"type\":\"item.completed\",\"item\":{\"type\":\"agent_message\",\"text\":\"$VERDICT\"}}" \
  '{"type":"turn.completed","usage":{"input_tokens":50,"cached_input_tokens":40,"output_tokens":7}}'
"#;

// Answers like gh 2.87, for the bare repository that `-R <url>` (or `repo view <url>`) names, and
// fails without one. Logs each call, counts each subcommand, and sources `$FAKE/<sub>.sh` and
// `$FAKE/<sub>-<n>.sh` if they exist. The PR is `$FAKE/pr-state` (OPEN, CLOSED or MERGED); its
// head is the branch in that repository. The k-th head of the branch has the checks in
// `$FAKE/checks-<k>.json`, else `$FAKE/checks.json`, else one passed check. `run list` knows the
// runs of the head only, at most `--limit` (20) of them. `pr list` also gives a PR of a fork with
// the same branch name.
const FAKE_GH: &str = r#"#!/bin/sh
echo "$*" >> "$FAKE/gh.log"
sub="$1-$2"; n=$(($(cat "$FAKE/$sub.n" 2>/dev/null || echo 0) + 1)); echo $n > "$FAKE/$sub.n"
R=$3; [ "$R" = -R ] && R=$4
[ -d "$R/refs" ] || { echo "fake gh: no repository at '$R'" >&2; exit 1; }
while [ $# -gt 0 ]; do case "$1" in --body-file) body=$2;; --base) base=$2;; --commit) commit=$2;; --limit) limit=$2;; esac; shift; done
tip=$(git --git-dir="$R" rev-parse -q --verify refs/heads/agentctl/demo-1)
[ -z "$tip" ] || grep -qx "$tip" "$FAKE/tips" 2>/dev/null || echo "$tip" >> "$FAKE/tips"
k=$(grep -nx "$tip" "$FAKE/tips" 2>/dev/null | cut -d: -f1)
first() { for f; do [ -f "$f" ] && { cat "$f"; return; }; done; return 1; }
CHECKS=$(first "$FAKE/checks-$k.json" "$FAKE/checks.json" || echo '[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"SUCCESS","detailsUrl":"https://github.invalid/o/r/actions/runs/7/job/8","workflowName":"ci"}]')
RUNS='[{"databaseId":7,"status":"completed","conclusion":"success"}]'
STATE=$(cat "$FAKE/pr-state" 2>/dev/null); MERGED=$(cat "$FAKE/merged-head" 2>/dev/null || echo "$tip")
BASE=$(cat "$FAKE/pr-base" 2>/dev/null); VISIBILITY=$(cat "$FAKE/visibility" 2>/dev/null || echo PRIVATE)
MERGEABLE=MERGEABLE; LOG=$(printf 'test\tRun tests\terror: greet printed hi')
url=https://github.invalid/o/r/pull/1
for hook in "$FAKE/$sub.sh" "$FAKE/$sub-$n.sh"; do if [ -f "$hook" ]; then . "$hook"; fi; done
case $sub in
repo-view) echo "{\"visibility\":\"$VISIBILITY\"}";;
pr-list) ours=; [ "$STATE" = OPEN ] && [ "$base" = "$BASE" ] && ours=",{\"headRefOid\":\"$tip\",\"isCrossRepository\":false,\"number\":1,\"url\":\"$url\"}"
  echo "[{\"headRefOid\":\"f00d\",\"isCrossRepository\":true,\"number\":9,\"url\":\"https://github.invalid/fork/r/pull/9\"}$ours]";;
pr-create) echo OPEN > "$FAKE/pr-state"; echo "$base" > "$FAKE/pr-base"; cp "$body" "$FAKE/pr-body.md"; echo "$url";;
pr-edit) cp "$body" "$FAKE/pr-body.md"; echo "$url";;
pr-merge) echo MERGED > "$FAKE/pr-state";;
pr-view) [ "$STATE" = MERGED ] && tip=$MERGED
  echo "{\"baseRefName\":\"$BASE\",\"headRefOid\":\"$tip\",\"mergeable\":\"$MERGEABLE\",\"state\":\"$STATE\",\"statusCheckRollup\":$CHECKS}";;
run-list) [ "$commit" = "$tip" ] || RUNS='[]'
  printf '%s' "$RUNS" | perl -MJSON::PP -e '$r = decode_json(join "", <STDIN>); $#$r = $ARGV[0] - 1 if @$r > $ARGV[0]; print encode_json($r)' "${limit:-20}";;
run-view) printf '%s\n' "$LOG";;
*) echo "fake gh: unknown $sub" >&2; exit 1;;
esac
"#;

/// A check run as `gh pr view --json statusCheckRollup` gives it.
fn check(name: &str, status: &str, conclusion: &str) -> String {
    format!(
        r#"{{"__typename":"CheckRun","name":"{name}","status":"{status}","conclusion":"{conclusion}","detailsUrl":"https://github.invalid/o/r/actions/runs/7/job/8","workflowName":"ci"}}"#
    )
}

fn failed() -> String {
    format!("[{}]", check("test", "COMPLETED", "FAILURE"))
}

const RUNNING: &str = r#"RUNS='[{"databaseId":7,"status":"in_progress","conclusion":""}]'"#;
const GH_DOWN: &str = "echo 'HTTP 502: Bad Gateway' >&2; exit 1\n";

const TICKET: &str = "---\nid: DEMO-1\ntitle: \"Add a greeting\"\nstate: todo\n---\n\
Say hello.\n\n## Acceptance\n\n- greet prints hello\n- [ ] greet exits 0\n\n## Notes\n\n- not a criterion\n";

// A hook that starts a long sleep in the AI's process group and waits for it.
const SLEEP: &str = "sleep 30 & echo $! > \"$FAKE/sleep.pid\"; wait\n";

// A process that ignores TERM and writes its PID to `$FAKE/sleep.pid`; with `setpgrp`, it also
// leaves the AI's process group.
fn stubborn(setpgrp: &str) -> String {
    format!(
        "perl -e '$SIG{{TERM}}=\"IGNORE\"; {setpgrp} open my $f, \">\", \"$ENV{{FAKE}}/sleep.pid\"; print $f $$; close $f; sleep 30' & wait\n"
    )
}

struct Lab {
    root: PathBuf,
    repo: PathBuf,
    fake: PathBuf,
}

impl Lab {
    /// `implementer` holds extra fields of the implementer configuration, each with a comma.
    fn new(name: &str, implementer: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("engine-{name}"));
        let _ = fs::remove_dir_all(&root);
        let (repo, fake) = (root.join("repo"), root.join("fake"));
        for dir in [
            &repo,
            &fake,
            &root.join("tickets/demo"),
            &root.join("codex"),
        ] {
            fs::create_dir_all(dir).unwrap();
        }
        let lab = Self { root, repo, fake };
        write_executable(&lab.fake.join("claude"), FAKE_CLAUDE);
        write_executable(&lab.fake.join("codex"), FAKE_CODEX);
        write_executable(&lab.fake.join("gh"), FAKE_GH);
        fs::write(lab.ticket(), TICKET).unwrap();
        let checks = r#"{"checks": ["test ! -e BROKEN"], "check_seconds": 30}"#;
        fs::write(lab.repo.join(".agentctl.json"), checks).unwrap();
        lab.git(&lab.repo, &["init", "-q", "-b", "main"]);
        lab.git(&lab.repo, &["add", "-A"]);
        lab.git(&lab.repo, &["commit", "-qm", "base"]);
        let remote = lab.remote().to_string_lossy().into_owned();
        lab.git(&lab.root, &["init", "-q", "--bare", "-b", "main", &remote]);
        lab.git(&lab.repo, &["remote", "add", "origin", &remote]);
        lab.git(&lab.repo, &["push", "-q", "-u", "origin", "main"]);
        let config = format!(
            r#"{{"tickets": "{}", "implementer": {{{implementer} "command": "{}"}},
                "reviewer": {{"command": "{}"}}, "gh": "{}", "poll_seconds": 0}}"#,
            lab.root.join("tickets").display(),
            lab.fake.join("claude").display(),
            lab.fake.join("codex").display(),
            lab.fake.join("gh").display(),
        );
        fs::write(lab.root.join("engine.json"), config).unwrap();
        lab
    }

    /// Adds top-level fields, each with a comma, to the engine configuration.
    fn config(&self, fields: &str) {
        let path = self.root.join("engine.json");
        let text = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            text.replacen("{\"tickets\"", &format!("{{{fields} \"tickets\""), 1),
        )
        .unwrap();
    }

    fn ticket(&self) -> PathBuf {
        self.root.join("tickets/demo/DEMO-1.md")
    }

    fn remote(&self) -> PathBuf {
        self.root.join("remote.git")
    }

    /// The commit of the branch in the remote, or "" without one.
    fn pushed(&self) -> String {
        let mut git = self.command("git");
        git.arg("--git-dir").arg(self.remote());
        git.args(["rev-parse", "-q", "--verify", "refs/heads/agentctl/demo-1"]);
        String::from_utf8(git.output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_owned()
    }

    /// Writes a file of the fake gh, such as `pr-state` or a hook `pr-list-1.sh`.
    fn gh(&self, name: &str, text: &str) {
        fs::write(self.fake.join(name), text).unwrap();
    }

    /// Commits `.agentctl.json` with these fields before the run, so it is in the base commit.
    fn settings(&self, fields: &str) {
        let text = format!(r#"{{"checks": ["test ! -e BROKEN"], "check_seconds": 30, {fields}}}"#);
        fs::write(self.repo.join(".agentctl.json"), text).unwrap();
        self.git(&self.repo, &["commit", "-qam", "settings"]);
    }

    fn worktree(&self) -> PathBuf {
        self.root.join("repo-worktrees/DEMO-1")
    }

    fn hook(&self, name: &str, body: &str) {
        fs::write(self.fake.join(format!("{name}.sh")), body).unwrap();
    }

    fn count(&self, role: &str) -> u32 {
        let text = fs::read_to_string(self.fake.join(format!("{role}.n")));
        text.map_or(0, |text| text.trim().parse().unwrap())
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.repo)
            .env("AGENTCTL_ENGINE_CONFIG", self.root.join("engine.json"))
            .env("FAKE", &self.fake)
            .env("CODEX_HOME", self.root.join("codex"))
            // Git stops at the lab and never finds the repository around the target directory.
            .env(
                "GIT_CEILING_DIRECTORIES",
                fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap(),
            )
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Fixture")
            .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
            .env("GIT_COMMITTER_NAME", "Fixture")
            .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid");
        command
    }

    fn git(&self, dir: &Path, args: &[&str]) -> String {
        let output = self.command("git").current_dir(dir).args(args).output();
        let output = output.unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn agentctl(&self, verb: &str) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_agentctl"));
        command.args([verb, "DEMO-1"]);
        command
    }

    /// The exit code and the JSON that `agentctl run` printed.
    fn run(&self) -> (i32, Value) {
        let output = self.agentctl("run").output().unwrap();
        (output.status.code().unwrap(), parsed(&output))
    }

    fn status(&self) -> Value {
        parsed(&self.agentctl("status").output().unwrap())
    }

    /// Waits until the supervisors of a killed engine have stopped and let the lock go.
    fn wait_for_the_lock(&self) {
        let lock = self.repo.join(".git/agentctl/DEMO-1.lock");
        wait_until(|| !lock.exists() || fs::File::open(&lock).is_ok_and(|f| f.try_lock().is_ok()));
    }

    fn pid(&self, name: &str) -> String {
        let path = self.fake.join(format!("{name}.pid"));
        wait_until(|| path.exists());
        sleep(Duration::from_millis(200));
        fs::read_to_string(path).unwrap().trim().to_owned()
    }
}

fn blocked(record: &Value) -> &str {
    record["blocked"]
        .as_str()
        .unwrap_or_else(|| panic!("not blocked: {record:#}"))
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn parsed(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|_| panic!("not JSON: {output:?}"))
}

fn write_executable(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn wait_until(done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(30), "timed out");
        sleep(Duration::from_millis(50));
    }
}

fn alive(pid: &str) -> bool {
    Command::new("kill")
        .args(["-0", pid])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// Checked and reviewed at HEAD, pushed, with green CI and an open PR.
fn assert_ready(lab: &Lab, record: &Value) {
    assert_eq!(record["state"], "waiting for merge", "{record:#}");
    let head = lab.git(&lab.worktree(), &["rev-parse", "HEAD"]);
    assert_eq!(record["head"], head);
    assert_eq!(lab.pushed(), head);
    assert_eq!(record["ci"]["head"], head);
    assert_eq!(record["check"]["head"], head);
    assert_eq!(record["review"]["head"], head);
}

#[test]
fn a_ticket_goes_to_ready_with_a_record_and_a_pr_draft() {
    let lab = Lab::new("happy", "");
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!(record["fixes"], 0);
    assert_eq!(record["branch"], "agentctl/demo-1");
    assert_eq!(record["criteria"][1], "greet exits 0");
    assert_eq!(
        record["check"]["commands"][0]["command"],
        "test ! -e BROKEN"
    );
    assert!(
        fs::read_to_string(lab.ticket())
            .unwrap()
            .contains("state: \"started\"")
    );

    let runs = record["ai_runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0]["role"], "implement");
    assert_eq!(runs[0]["models"][0], "fake-opus");
    // The result's count wins over the streamed one, which can miss output tokens.
    assert_eq!(runs[0]["tokens"]["total"], 460);
    assert_eq!(runs[0]["tokens"]["output"], 400);
    assert_eq!(runs[1]["models"][0], "fake-astra");
    assert_eq!(runs[1]["tokens"]["total"], 57);

    let common = lab.repo.join(".git/agentctl");
    let body = fs::read_to_string(common.join("DEMO-1.pr-body.md")).unwrap();
    assert!(body.contains("greet prints hello") && body.contains("test a1 passed"));
    let title = fs::read_to_string(common.join("DEMO-1.pr-title.txt")).unwrap();
    assert_eq!(title.trim(), "DEMO-1: Add a greeting");

    // PR and CI: one PR on main with the draft, green checks, then the person merges.
    assert_eq!(record["pr"]["url"], "https://github.invalid/o/r/pull/1");
    assert_eq!(
        fs::read_to_string(lab.fake.join("pr-body.md")).unwrap(),
        body
    );
    assert_eq!(
        fs::read_to_string(lab.fake.join("pr-base")).unwrap().trim(),
        "main"
    );
    let status = lab.status();
    assert_eq!(status["state"], "waiting for merge", "{status:#}");
    lab.gh("pr-state", "MERGED");
    assert_eq!(lab.status()["state"], "merged");
    assert!(lab.worktree().exists() && lab.status()["phase"] == "merge");

    // Close: ticket completed, worktree and local branch gone, remote branch and record kept.
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_eq!(record["state"], "done");
    assert!(
        fs::read_to_string(lab.ticket())
            .unwrap()
            .contains("state: \"completed\"")
    );
    assert!(!lab.worktree().exists());
    let mut branch = lab.command("git");
    branch.args(["rev-parse", "-q", "--verify", "agentctl/demo-1"]);
    assert!(!branch.status().unwrap().success());
    assert_eq!(lab.pushed(), record["head"].as_str().unwrap());
    assert!(common.join("DEMO-1.json").exists());
    assert_eq!(lab.run().0, 0);
    assert_eq!(lab.count("pr-create"), 1);
    let log = fs::read_to_string(lab.fake.join("gh.log")).unwrap();
    let forbidden = ["merge", "--auto", "--admin", "--approve", "review"];
    assert!(
        !log.split_whitespace().any(|w| forbidden.contains(&w)),
        "{log}"
    );
}

#[test]
fn unusable_tickets_and_stale_bases_are_refused() {
    let lab = Lab::new("refuse", "");
    fs::write(
        lab.ticket(),
        TICKET.replace("state: todo", "state: completed"),
    )
    .unwrap();
    assert_eq!(lab.agentctl("run").output().unwrap().status.code(), Some(1));
    fs::write(lab.ticket(), TICKET.replace("## Acceptance", "## Other")).unwrap();
    let output = lab.agentctl("run").output().unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("acceptance"));

    fs::write(lab.ticket(), TICKET).unwrap();
    lab.git(&lab.repo, &["checkout", "-q", "-b", "upstream"]);
    lab.git(&lab.repo, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
    lab.git(&lab.repo, &["checkout", "-q", "main"]);
    lab.git(&lab.repo, &["branch", "--set-upstream-to", "upstream"]);
    let output = lab.agentctl("run").output().unwrap();
    assert!(String::from_utf8_lossy(&output.stderr).contains("behind"));
    assert!(!lab.worktree().exists() && lab.count("impl") == 0);
}

#[test]
fn a_base_behind_its_remote_after_the_fetch_is_refused() {
    let lab = Lab::new("fetch", "");
    let other = lab.root.join("other");
    let remote = lab.remote().to_string_lossy().into_owned();
    lab.git(
        &lab.root,
        &["clone", "-q", &remote, &other.to_string_lossy()],
    );
    lab.git(&other, &["commit", "-q", "--allow-empty", "-m", "later"]);
    lab.git(&other, &["push", "-q"]);
    let before = lab.git(&lab.repo, &["rev-parse", "HEAD"]);
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("behind"), "{output:?}");
    assert_eq!(lab.git(&lab.repo, &["rev-parse", "HEAD"]), before);
    assert!(!lab.worktree().exists() && lab.count("impl") == 0);
}

#[test]
fn missing_evidence_is_refused_and_fixed() {
    let lab = Lab::new("evidence", "");
    lab.hook("impl-1", "EVIDENCE='{\\\"A1\\\": \\\"ok\\\"}'\n");
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!(record["fixes"], 1);
    let prompt = fs::read_to_string(lab.fake.join("impl-2.prompt")).unwrap();
    assert!(prompt.contains("no evidence for A2"), "{prompt}");
    assert_eq!(lab.count("review"), 1);
}

#[test]
fn a_failed_check_goes_back_to_the_implementer() {
    let lab = Lab::new("check", "");
    lab.hook(
        "impl-1",
        "touch BROKEN; git add BROKEN; git commit -qm broken\n",
    );
    lab.hook("impl-2", "git rm -q BROKEN; git commit -qm fixed\n");
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!(record["fixes"], 1);
    let prompt = fs::read_to_string(lab.fake.join("impl-2.prompt")).unwrap();
    assert!(prompt.contains("test ! -e BROKEN"), "{prompt}");
}

#[test]
fn the_reviewer_has_the_login_but_not_the_personal_instructions() {
    let lab = Lab::new("codex-home", "");
    let home = lab.root.join("codex");
    fs::write(home.join("AGENTS.md"), "personal\n").unwrap();
    fs::write(home.join("auth.json"), "login\n").unwrap();
    let probe = r#"test -e "$CODEX_HOME/AGENTS.md" && touch "$FAKE/personal"
cat "$CODEX_HOME/auth.json" > "$FAKE/login"
"#;
    lab.hook("review-1", probe);
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert!(!lab.fake.join("personal").exists());
    assert_eq!(
        fs::read_to_string(lab.fake.join("login")).unwrap(),
        "login\n"
    );
    assert_eq!(record["ai_runs"][1]["tokens"]["total"], 57);
}

/// A plain `auth.json` in the engine's `CODEX_HOME` may be the only new login: it stays, and
/// the review stops with its path.
#[test]
fn a_plain_login_file_in_the_engine_codex_home_is_kept() {
    let lab = Lab::new("codex-home-plain", "");
    let home = lab.repo.join(".git/agentctl/codex");
    fs::create_dir_all(&home).unwrap();
    fs::write(home.join("auth.json"), "new login\n").unwrap();
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(lab.count("review"), 0);
    // Only the end of the path: git resolves a symlinked temporary directory.
    let path = "/repo/.git/agentctl/codex/auth.json is not a link";
    assert!(stderr(&output).contains(path), "{output:?}");
    assert_eq!(
        fs::read_to_string(home.join("auth.json")).unwrap(),
        "new login\n"
    );
}

#[test]
fn review_changes_go_back_to_the_implementer() {
    let lab = Lab::new("changes", "");
    lab.hook(
        "review-1",
        "VERDICT='CHANGES\\n- greet.rs:3 print hello, not hi'\n",
    );
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!(record["fixes"], 1);
    assert_eq!(lab.count("review"), 2);
    let prompt = fs::read_to_string(lab.fake.join("impl-2.prompt")).unwrap();
    assert!(prompt.contains("print hello, not hi"), "{prompt}");
}

#[test]
fn three_fixes_then_blocked() {
    let lab = Lab::new("limit", "");
    for n in 1..=5 {
        lab.hook(
            &format!("review-{n}"),
            "VERDICT='CHANGES\\n- still wrong'\n",
        );
    }
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert_eq!(record["state"], "blocked");
    assert_eq!(record["fixes"], 3);
    assert!(record["blocked"].as_str().unwrap().contains("still wrong"));
    assert_eq!((lab.count("impl"), lab.count("review")), (4, 4));
    // Another run does not start more AI work.
    assert_eq!(lab.run().0, 1);
    assert_eq!((lab.count("impl"), lab.count("review")), (4, 4));
}

#[test]
fn a_new_commit_after_ready_is_checked_and_reviewed_again() {
    let lab = Lab::new("stale", "");
    lab.gh("visibility", "PUBLIC");
    assert_eq!(lab.run().0, 1);
    let wt = lab.worktree();
    fs::write(wt.join("late.txt"), "late").unwrap();
    lab.git(&wt, &["add", "late.txt"]);
    lab.git(&wt, &["commit", "-qm", "late"]);
    fs::remove_file(lab.fake.join("visibility")).unwrap();
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!((lab.count("impl"), lab.count("review")), (1, 2));
}

#[test]
fn a_change_during_review_voids_the_review() {
    let lab = Lab::new("void", "");
    lab.hook("review-1", "git commit -q --allow-empty -m sneaky\n");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert_eq!(record["state"], "blocked");
    assert!(
        record["blocked"]
            .as_str()
            .unwrap()
            .contains("changed during")
    );
}

#[test]
fn checks_come_from_the_base_commit() {
    let lab = Lab::new("base-checks", "");
    let skip = r#"echo '{"checks": ["true"]}' > .agentctl.json"#;
    lab.hook(
        "impl-1",
        &format!("{skip}; touch BROKEN; git add -A; git commit -qm skip\n"),
    );
    lab.hook("impl-2", "git rm -q BROKEN; git commit -qm fixed\n");
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_eq!(record["fixes"], 1);
    assert_eq!(
        record["check"]["commands"][0]["command"],
        "test ! -e BROKEN"
    );
}

#[test]
fn an_interrupted_run_leaves_no_children_and_resumes() {
    let lab = Lab::new("resume", "");
    lab.hook("impl-1", SLEEP);
    lab.hook("impl-2", SLEEP);

    // Ctrl+C reaches the foreground process group: the engine and its supervisor.
    let mut engine = lab.agentctl("run").process_group(0).spawn().unwrap();
    let (fake, sleeper) = (lab.pid("impl"), lab.pid("sleep"));
    let group = format!("-{}", engine.id());
    Command::new("kill")
        .args(["-INT", &group])
        .status()
        .unwrap();
    engine.wait().unwrap();
    wait_until(|| !alive(&fake) && !alive(&sleeper));
    fs::remove_file(lab.fake.join("sleep.pid")).unwrap();

    // A killed engine cannot clean up; its supervisor stops the AI.
    let mut engine = lab.agentctl("run").spawn().unwrap();
    wait_until(|| lab.count("impl") == 2);
    let (fake, sleeper) = (lab.pid("impl"), lab.pid("sleep"));
    engine.kill().unwrap();
    engine.wait().unwrap();
    wait_until(|| !alive(&fake) && !alive(&sleeper));
    assert_eq!(lab.status()["phase"], "implement");

    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!(lab.count("impl"), 3);
}

#[test]
fn old_limit_keys_stop_no_ai_run_and_a_run_blocked_at_a_limit_goes_on() {
    let lab = Lab::new("no-limits", r#""max_tokens": 1000, "max_seconds": 1,"#);
    lab.config(r#""max_ticket_tokens": 100,"#);
    let path = lab.root.join("engine.json");
    let text = fs::read_to_string(&path).unwrap();
    let old = r#""reviewer": {"max_tokens": 10, "max_seconds": 1,"#;
    fs::write(&path, text.replacen(r#""reviewer": {"#, old, 1)).unwrap();
    let error = r#"{"type":"result","is_error":true,"result":"API Error: 500"}"#;
    lab.hook("impl-1", &format!("printf '%s\\n' '{error}'; exit 1\n"));
    assert_eq!(lab.run().0, 1);

    // An older engine blocked the run at a token limit.
    let file = lab.repo.join(".git/agentctl/DEMO-1.json");
    let mut record: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    record["blocked"] = "implement stopped: token limit of 1000 (used 5000)".into();
    fs::write(&file, record.to_string()).unwrap();

    let big = r#"{"type":"assistant","message":{"id":"big","usage":{"input_tokens":5000}}}"#;
    lab.hook("impl-2", &format!("printf '%s\\n' '{big}'; sleep 2\n"));
    lab.hook("review-1", "sleep 3\n");
    let output = lab.agentctl("retry").output().unwrap();
    let record = parsed(&output);
    assert_eq!(output.status.code(), Some(0), "{record:#}");
    assert_ready(&lab, &record);
    let runs = &record["ai_runs"];
    assert_eq!(runs[1]["tokens"]["total"], 460, "{record:#}");
    assert!(runs[1]["seconds"].as_f64().unwrap() >= 2.0, "{record:#}");
    assert_eq!(runs[2]["tokens"]["total"], 57, "{record:#}");
    assert!(runs[2]["seconds"].as_f64().unwrap() >= 3.0, "{record:#}");
}

#[test]
fn the_same_ticket_cannot_run_twice_at_once() {
    let lab = Lab::new("twice", "");
    lab.hook(
        "impl-1",
        "while [ ! -e \"$FAKE/go\" ]; do sleep 0.1; done\n",
    );
    let first = lab
        .agentctl("run")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    lab.pid("impl");
    let second = lab.agentctl("run").output().unwrap();
    assert_eq!(second.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&second.stderr).contains("already running"));
    fs::write(lab.fake.join("go"), "").unwrap();
    let first = first.wait_with_output().unwrap();
    assert!(first.status.success(), "{first:?}");
    assert_eq!(lab.count("impl"), 1);
}

#[test]
fn the_worktree_must_be_ours_before_the_ai_runs() {
    let lab = Lab::new("ours", "");
    fs::create_dir_all(lab.worktree()).unwrap();
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("already exists"), "{output:?}");
    assert_eq!(fs::read_to_string(lab.ticket()).unwrap(), TICKET);
    assert!(!lab.repo.join(".git/agentctl/DEMO-1.json").exists());
    fs::remove_dir(lab.worktree()).unwrap();

    // The implementer fails; a person then moves the worktree to another branch.
    let error = r#"{"type":"result","is_error":true,"result":"API Error: 500"}"#;
    lab.hook("impl-1", &format!("printf '%s\\n' '{error}'; exit 1\n"));
    assert!(blocked(&lab.run().1).contains("API Error: 500"));
    lab.git(&lab.worktree(), &["checkout", "-q", "-b", "other"]);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("refs/heads/other"), "{record:#}");
    assert_eq!(lab.count("impl"), 1);
}

#[test]
fn a_dirty_worktree_is_not_ready_and_blocks_the_checks() {
    let lab = Lab::new("dirty", "");
    lab.gh("visibility", "PUBLIC");
    assert_eq!(lab.run().0, 1);
    let wt = lab.worktree();
    fs::write(wt.join("scratch.txt"), "x").unwrap();
    lab.git(&wt, &["commit", "-q", "--allow-empty", "-m", "late"]);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("scratch.txt"), "{record:#}");
    assert_eq!(lab.count("review"), 1);

    fs::remove_file(wt.join("scratch.txt")).unwrap();
    assert_eq!(lab.run().0, 1);
    assert_eq!(lab.count("review"), 2);
    lab.git(&wt, &["checkout", "-q", "-b", "other"]);
    assert!(blocked(&lab.run().1).contains("refs/heads/other"));
    assert_eq!((lab.count("review"), lab.pushed().as_str()), (2, ""));
}

#[test]
fn checks_that_leave_files_block_and_name_them() {
    let lab = Lab::new("build-output", "");
    let checks = r#"{"checks": ["touch build.out"]}"#;
    fs::write(lab.repo.join(".agentctl.json"), checks).unwrap();
    lab.git(&lab.repo, &["commit", "-qam", "checks"]);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("build.out"), "{record:#}");
    assert_eq!(lab.count("review"), 0);
}

#[test]
fn a_failed_ai_run_blocks_without_using_a_fix() {
    let lab = Lab::new("ai-error", "");
    let error =
        r#"{"type":"result","is_error":true,"result":"API Error: 401 authentication failed"}"#;
    lab.hook("impl-1", &format!("printf '%s\\n' '{error}'; exit 1\n"));
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(
        blocked(&record).contains("401 authentication failed"),
        "{record:#}"
    );
    assert_eq!(record["fixes"], 0);

    let error = r#"{"type":"turn.failed","error":{"message":"usage limit reached"}}"#;
    lab.hook("review-1", &format!("printf '%s\\n' '{error}'; exit 1\n"));
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(
        blocked(&record).contains("usage limit reached"),
        "{record:#}"
    );
    assert_eq!(
        (record["fixes"].as_u64(), record["phase"].as_str()),
        (Some(0), Some("review"))
    );

    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_eq!(record["fixes"], 0);
    assert_eq!((lab.count("impl"), lab.count("review")), (2, 2));
}

#[test]
fn unknown_tokens_are_null() {
    let lab = Lab::new("unknown-tokens", "");
    lab.hook("review-1", "rm \"$s/rollout-x-fake-$n.jsonl\"\n");
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert!(record["ai_runs"][1]["tokens"].is_null(), "{record:#}");
}

#[test]
fn descendants_in_another_process_group_are_stopped() {
    let lab = Lab::new("setpgrp", "");
    lab.hook("impl-1", &stubborn("setpgrp(0, 0);"));
    let mut engine = lab.agentctl("run").spawn().unwrap();
    let escaped = lab.pid("sleep");
    engine.kill().unwrap();
    engine.wait().unwrap();
    wait_until(|| !alive(&escaped));
}

#[test]
fn an_ai_run_ends_when_its_cli_ends_even_if_an_orphan_keeps_writing_to_its_stdout() {
    let lab = Lab::new("orphan", "");
    let orphan = "perl -MPOSIX -e 'POSIX::setsid(); open my $f, \">\", \"$ENV{FAKE}/sleep.pid\"; print $f $$; close $f; $| = 1; for (1..1200) { print qq(x\\n); select undef, undef, undef, 0.05 }' &\n\
        while [ ! -e \"$FAKE/sleep.pid\" ]; do sleep 0.1; done\n";
    lab.hook("impl-1", orphan);
    let start = Instant::now();
    let (code, record) = lab.run();
    let orphan = lab.pid("sleep");
    let _ = Command::new("kill").arg(&orphan).status();
    assert!(start.elapsed() < Duration::from_secs(30), "{record:#}");
    assert_eq!(code, 0, "{record:#}");
    assert_eq!(record["ai_runs"][0]["tokens"]["total"], 460, "{record:#}");
}

#[test]
fn a_check_over_its_time_limit_blocks_and_stops_its_descendants() {
    let lab = Lab::new("check-time", "");
    lab.hook("slow", &stubborn("setpgrp(0, 0);"));
    let checks = r#"{"checks": ["sh \"$FAKE/slow.sh\""], "check_seconds": 1}"#;
    fs::write(lab.repo.join(".agentctl.json"), checks).unwrap();
    lab.git(&lab.repo, &["commit", "-qam", "checks"]);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("time limit of 1 s"), "{record:#}");
    let escaped = lab.pid("sleep");
    wait_until(|| !alive(&escaped));
}

#[test]
fn a_killed_engine_keeps_the_lock_until_its_ai_is_stopped() {
    let lab = Lab::new("lock", "");
    lab.hook("impl-1", &stubborn(""));
    let mut engine = lab.agentctl("run").spawn().unwrap();
    let sleeper = lab.pid("sleep");
    engine.kill().unwrap();
    engine.wait().unwrap();
    let second = lab.agentctl("run").output().unwrap();
    assert!(stderr(&second).contains("already running"), "{second:?}");
    wait_until(|| !alive(&sleeper));
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
}

#[test]
fn evidence_is_the_first_object_with_a1() {
    let lab = Lab::new("pretty", "");
    lab.hook(
        "impl-1",
        r#"EVIDENCE='{x} {\n  \"A1\": \"pretty\",\n  \"A2\": \"ends with {\"\n}'"#,
    );
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_eq!(record["fixes"], 0);
    assert_eq!(record["evidence"]["A2"], "ends with {");
}

#[test]
fn pass_with_findings_is_invalid() {
    let lab = Lab::new("pass-findings", "");
    lab.hook("review-1", "VERDICT='PASS\\n- rename greet'\n");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert_eq!(record["review"]["verdict"], "invalid");
    assert!(blocked(&record).contains("rename greet"), "{record:#}");
}

#[test]
fn writing_the_ticket_and_the_record_keeps_their_neighbours() {
    let lab = Lab::new("neighbour", "");
    let near_ticket = lab.ticket().with_extension("tmp");
    let near_record = lab.repo.join(".git/agentctl/DEMO-1.tmp");
    fs::create_dir_all(near_record.parent().unwrap()).unwrap();
    for path in [&near_ticket, &near_record] {
        fs::write(path, "keep").unwrap();
    }
    assert_eq!(lab.run().0, 0);
    for path in [&near_ticket, &near_record] {
        assert_eq!(fs::read_to_string(path).unwrap(), "keep");
    }
}

#[test]
fn a_resumed_run_checks_the_ticket_again() {
    let lab = Lab::new("resume-ticket", "");
    lab.hook("review-1", "VERDICT='nonsense'\n");
    assert_eq!(lab.run().0, 1);

    let other = lab.root.join("tickets/other/DEMO-1.md");
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::write(&other, TICKET).unwrap();
    let mut command = lab.command(env!("CARGO_BIN_EXE_agentctl"));
    let output = command.arg("run").arg(&other).output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("not the ticket"), "{output:?}");

    let text = fs::read_to_string(lab.ticket()).unwrap();
    let changed = text.replace("- [ ] greet exits 0", "- [ ] greet exits 0 at once");
    fs::write(lab.ticket(), &changed).unwrap();
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(
        blocked(&record).contains("agentctl retry DEMO-1"),
        "{record:#}"
    );

    let closed = changed.replace("state: \"started\"", "state: completed");
    fs::write(lab.ticket(), &closed).unwrap();
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("completed"), "{output:?}");
    assert_eq!(fs::read_to_string(lab.ticket()).unwrap(), closed);
    assert_eq!(lab.count("review"), 1);
}

#[test]
fn retry_resets_the_fixes_and_reads_the_items_again() {
    let lab = Lab::new("retry", "");
    for n in 1..=4 {
        lab.hook(
            &format!("review-{n}"),
            "VERDICT='CHANGES\\n- still wrong'\n",
        );
    }
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(
        blocked(&record).contains("agentctl retry DEMO-1"),
        "{record:#}"
    );

    let text = fs::read_to_string(lab.ticket()).unwrap();
    let added = "- [ ] greet exits 0\n- greet takes no arguments";
    fs::write(lab.ticket(), text.replace("- [ ] greet exits 0", added)).unwrap();
    lab.hook(
        "impl-5",
        r#"EVIDENCE='{\"A1\": \"a\", \"A2\": \"b\", \"A3\": \"c\"}'"#,
    );
    let output = lab.agentctl("retry").output().unwrap();
    let record = parsed(&output);
    assert_eq!(output.status.code(), Some(0), "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!(record["fixes"], 0);
    assert_eq!(record["criteria"][2], "greet takes no arguments");
    let prompt = fs::read_to_string(lab.fake.join("impl-5.prompt")).unwrap();
    assert!(prompt.contains("A3: greet takes no arguments"), "{prompt}");
    let base = record["base"].as_str().unwrap();
    let commits = lab.git(
        &lab.worktree(),
        &["rev-list", "--count", &format!("{base}..HEAD")],
    );
    assert_eq!(commits, "5");
}

#[test]
fn a_killed_run_between_push_and_create_makes_one_pr() {
    let lab = Lab::new("one-pr", "");
    // Killed after the push, before the PR; then killed after the PR, before the record.
    let stop = "touch \"$FAKE/kill\"; sleep 30\n";
    lab.gh("pr-list-1.sh", stop);
    let create = "echo OPEN > \"$FAKE/pr-state\"; echo \"$base\" > \"$FAKE/pr-base\"; ";
    lab.gh("pr-create-1.sh", &format!("{create}{stop}"));
    for _ in 0..2 {
        lab.wait_for_the_lock();
        let mut engine = lab.agentctl("run").spawn().unwrap();
        wait_until(|| lab.fake.join("kill").exists());
        engine.kill().unwrap();
        engine.wait().unwrap();
        fs::remove_file(lab.fake.join("kill")).unwrap();
    }
    lab.wait_for_the_lock();
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!((lab.count("pr-create"), lab.count("review")), (1, 1));
}

#[test]
fn a_ci_failure_goes_to_the_implementer_and_the_fix_goes_to_the_same_pr() {
    let lab = Lab::new("ci-fix", "");
    lab.gh("checks-1.json", &failed());
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!(record["fixes"], 1);
    let prompt = fs::read_to_string(lab.fake.join("impl-2.prompt")).unwrap();
    assert!(
        prompt.contains("CI failed") && prompt.contains("greet printed hi"),
        "{prompt}"
    );
    assert_eq!((lab.count("review"), lab.count("pr-create")), (2, 1));
    assert_eq!(lab.count("pr-edit"), 1);
    let body = fs::read_to_string(lab.fake.join("pr-body.md")).unwrap();
    assert!(body.contains(record["head"].as_str().unwrap()), "{body}");
}

#[test]
fn a_ci_failure_without_a_log_blocks_without_a_fix() {
    let lab = Lab::new("ci-no-log", "");
    lab.gh("checks.json", &failed());
    lab.gh("run-view-1.sh", "LOG=''\n");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("without a log"), "{record:#}");
    assert_eq!((record["fixes"].as_u64(), lab.count("impl")), (Some(0), 1));
}

#[test]
fn no_checks_block_unless_ci_is_off() {
    let lab = Lab::new("no-checks", "");
    lab.config(r#""ci_seconds": 0,"#);
    lab.gh("checks.json", "[]");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("no checks"), "{record:#}");

    let lab = Lab::new("ci-off", "");
    lab.settings(r#""ci": false"#);
    lab.gh("checks.json", "[]");
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
}

#[test]
fn a_refused_push_blocks_with_the_reason() {
    let lab = Lab::new("push-refused", "");
    let hook = lab.remote().join("hooks/pre-receive");
    write_executable(&hook, "#!/bin/sh\necho refused by the remote >&2\nexit 1\n");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(
        blocked(&record).contains("refused by the remote"),
        "{record:#}"
    );
    assert_eq!((lab.count("pr-create"), lab.pushed().as_str()), (0, ""));
    fs::remove_file(hook).unwrap();
    assert_ready(&lab, &lab.run().1);
}

#[test]
fn a_public_repository_blocks_before_the_push() {
    let lab = Lab::new("public", "");
    lab.gh("visibility", "PUBLIC");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("PUBLIC"), "{record:#}");
    assert_eq!((lab.count("pr-create"), lab.pushed().as_str()), (0, ""));

    let lab = Lab::new("public-ok", "");
    lab.gh("visibility", "PUBLIC");
    lab.settings(r#""public": true"#);
    assert_ready(&lab, &lab.run().1);
}

#[test]
fn a_merge_of_another_head_or_a_closed_pr_blocks() {
    let lab = Lab::new("merged-other", "");
    assert_eq!(lab.run().0, 0);
    lab.gh("pr-state", "MERGED");
    let base = lab.git(&lab.repo, &["rev-parse", "HEAD"]);
    lab.gh("merged-head", &base);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(
        blocked(&record).contains("not at the reviewed commit"),
        "{record:#}"
    );
    assert!(lab.worktree().exists());
    assert!(
        fs::read_to_string(lab.ticket())
            .unwrap()
            .contains("state: \"started\"")
    );

    lab.gh("pr-state", "CLOSED");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("CLOSED"), "{record:#}");
    assert_eq!(lab.status()["state"], "blocked");
}

#[test]
fn a_dirty_worktree_is_kept_at_close() {
    let lab = Lab::new("close-dirty", "");
    assert_eq!(lab.run().0, 0);
    lab.gh("pr-view-3.sh", "MERGEABLE=CONFLICTING\n");
    let output = lab.agentctl("run").output().unwrap();
    assert!(stderr(&output).contains("conflicts"), "{output:?}");
    fs::write(lab.worktree().join("notes.txt"), "mine").unwrap();
    lab.gh("pr-state", "MERGED");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("notes.txt"), "{record:#}");
    assert!(lab.worktree().join("notes.txt").exists());

    fs::remove_file(lab.worktree().join("notes.txt")).unwrap();
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_eq!(record["state"], "done");
    assert!(!lab.worktree().exists());
}

/// A: the push URL names the repository of the push and of every `gh` call; the PR is ours, on
/// the base branch, and its head is checked before its body changes.
#[test]
fn one_repository_url_for_the_push_the_pr_and_ci() {
    let lab = Lab::new("fork", "");
    let fork = lab.root.join("fork.git").to_string_lossy().into_owned();
    lab.git(&lab.root, &["init", "-q", "--bare", "-b", "main", &fork]);
    lab.git(&lab.repo, &["remote", "set-url", "--push", "origin", &fork]);
    lab.gh("checks-1.json", &failed());
    lab.gh(
        "pr-list-3.sh",
        "tip=0123456789012345678901234567890123456789\n",
    );
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(
        blocked(&record).contains("not the reviewed commit"),
        "{record:#}"
    );
    assert_eq!((lab.count("pr-edit"), lab.pushed().as_str()), (0, ""));

    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_eq!(record["state"], "waiting for merge");
    assert_eq!(
        (record["pr"]["number"].as_u64(), lab.count("pr-edit")),
        (Some(1), 1)
    );
    let tip = lab.git(
        &lab.root,
        &["--git-dir", &fork, "rev-parse", "agentctl/demo-1"],
    );
    assert_eq!(record["head"], tip);
    let log = fs::read_to_string(lab.fake.join("gh.log")).unwrap();
    assert!(log.lines().all(|line| line.contains(&fork)), "{log}");
}

/// B: pending, then green; a run that goes on holds the merge until its late job has a check.
#[test]
fn ci_waits_for_pending_checks_and_a_late_job_up_to_its_time_limit() {
    let lab = Lab::new("ci-wait", "");
    let deploy = |state: &str| {
        format!(
            r#"{{"__typename":"StatusContext","context":"deploy","state":"{state}","targetUrl":"https://github.invalid/d"}}"#
        )
    };
    let (pass, late) = (
        check("test", "COMPLETED", "SUCCESS"),
        check("late", "COMPLETED", "SKIPPED"),
    );
    let running = check("test", "IN_PROGRESS", "");
    let pending = deploy("PENDING");
    lab.gh("pr-view-1.sh", &format!("CHECKS='[{running},{pending}]'\n"));
    let green = deploy("SUCCESS");
    lab.gh("pr-view-2.sh", &format!("CHECKS='[{pass},{green}]'\n"));
    lab.gh(
        "pr-view-3.sh",
        &format!("CHECKS='[{pass},{green},{late}]'\n"),
    );
    for n in 1..=2 {
        lab.gh(&format!("run-list-{n}.sh"), RUNNING);
    }
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    let checks = record["ci"]["checks"].as_array().unwrap();
    let names: Vec<&str> = checks.iter().filter_map(|c| c["name"].as_str()).collect();
    assert_eq!(names, ["test", "deploy", "late"]);
    assert_eq!(lab.count("run-list"), 4);

    let lab = Lab::new("ci-time", "");
    lab.config(r#""ci_seconds": 1,"#);
    lab.gh("run-list.sh", RUNNING);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(
        blocked(&record).contains("did not finish in 1 s"),
        "{record:#}"
    );
    assert_eq!(record["phase"], "ci");
}

/// B: a `gh` error does not end the wait; at the time limit the run stops with it.
#[test]
fn a_gh_error_while_waiting_is_tried_again_until_the_time_limit() {
    let lab = Lab::new("gh-retry", "");
    lab.gh("pr-view-1.sh", GH_DOWN);
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);

    let lab = Lab::new("gh-down", "");
    lab.config(r#""ci_seconds": 1,"#);
    lab.gh("pr-view.sh", GH_DOWN);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("HTTP 502"), "{record:#}");
    assert!(lab.count("pr-view") > 1);
}

/// B: in phase merge the PR is read again: its head, its checks, and the base of the merge.
#[test]
fn the_merge_phase_reads_the_head_the_checks_and_the_base_again() {
    let lab = Lab::new("merge-read", "");
    assert_eq!(lab.run().0, 0);
    // A person reruns a job: its check is queued again.
    lab.gh("checks.json", &format!("[{}]", check("test", "QUEUED", "")));
    let status = lab.status();
    assert_eq!(status["state"], "ci", "{status:#}");
    assert!(status["note"].as_str().unwrap().contains("no longer green"));
    lab.config(r#""ci_seconds": 1,"#);
    let (code, record) = lab.run();
    assert_eq!((code, record["phase"].as_str()), (1, Some("ci")));
    assert!(blocked(&record).contains("did not finish"), "{record:#}");
    fs::remove_file(lab.fake.join("checks.json")).unwrap();
    assert_eq!(lab.run().1["state"], "waiting for merge");

    lab.gh(
        "pr-view.sh",
        "tip=0123456789012345678901234567890123456789\n",
    );
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("0123456789"), "{record:#}");
    fs::remove_file(lab.fake.join("pr-view.sh")).unwrap();

    lab.gh("pr-state", "MERGED");
    lab.gh("pr-base", "release");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("release"), "{record:#}");
    assert!(lab.worktree().exists());
    lab.gh("pr-base", "main");
    assert_eq!(lab.run().1["state"], "done");
}

/// C
#[test]
fn status_that_cannot_read_the_pr_says_unknown() {
    let lab = Lab::new("status-unknown", "");
    assert_eq!(lab.run().0, 0);
    lab.gh("pr-view.sh", GH_DOWN);
    let output = lab.agentctl("status").output().unwrap();
    let status = parsed(&output);
    assert_eq!(output.status.code(), Some(1), "{status:#}");
    assert_eq!(status["state"], "unknown");
    assert!(status["note"].as_str().unwrap().contains("HTTP 502"));
}

/// D: the worktree goes only when it is ours, at the merged head, and clean; a canceled ticket
/// stays as it is.
#[test]
fn close_keeps_a_moved_worktree_and_leaves_a_canceled_ticket() {
    let lab = Lab::new("close-guards", "");
    assert_eq!(lab.run().0, 0);
    lab.gh("pr-state", "MERGED");
    let wt = lab.worktree();
    lab.git(&wt, &["checkout", "-q", "-b", "other"]);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("refs/heads/other"), "{record:#}");
    assert!(wt.exists());

    lab.git(&wt, &["checkout", "-q", "agentctl/demo-1"]);
    lab.git(&wt, &["commit", "-q", "--allow-empty", "-m", "late"]);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("not the merged"), "{record:#}");
    assert!(wt.exists());

    lab.git(&wt, &["reset", "-q", "--hard", "HEAD~1"]);
    let canceled = TICKET.replace("state: todo", "state: canceled");
    fs::write(lab.ticket(), &canceled).unwrap();
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(parsed(&output)["state"], "done");
    assert!(stderr(&output).contains("canceled"), "{output:?}");
    assert_eq!(fs::read_to_string(lab.ticket()).unwrap(), canceled);
    assert!(!wt.exists());
}

/// D: Git refuses to delete a branch that a worktree uses; changed items keep the ticket as it is.
#[test]
fn close_leaves_changed_items_and_a_branch_that_a_worktree_uses() {
    let lab = Lab::new("close-branch", "");
    assert_eq!(lab.run().0, 0);
    lab.gh("pr-state", "MERGED");
    let wt = lab.worktree().to_string_lossy().into_owned();
    lab.git(&lab.repo, &["worktree", "remove", &wt]);
    lab.git(&lab.repo, &["checkout", "-q", "agentctl/demo-1"]);
    let text = fs::read_to_string(lab.ticket()).unwrap();
    let changed = text.replace("- [ ] greet exits 0", "- [ ] greet exits 0 at once");
    fs::write(lab.ticket(), &changed).unwrap();
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(stderr(&output).contains("acceptance items"), "{output:?}");
    assert!(stderr(&output).contains("new ticket"), "{output:?}");
    let tip = ["rev-parse", "-q", "--verify", "refs/heads/agentctl/demo-1"];
    assert!(lab.command("git").args(tip).status().unwrap().success());

    lab.git(&lab.repo, &["checkout", "-q", "main"]);
    assert_eq!(lab.run().1["state"], "done");
    assert!(!lab.command("git").args(tip).status().unwrap().success());
    assert_eq!(fs::read_to_string(lab.ticket()).unwrap(), changed);
}

/// E
#[test]
fn writing_the_ticket_keeps_its_permissions() {
    let lab = Lab::new("mode", "");
    fs::set_permissions(lab.ticket(), fs::Permissions::from_mode(0o600)).unwrap();
    lab.gh("visibility", "PUBLIC");
    assert_eq!(lab.run().0, 1);
    assert!(
        fs::read_to_string(lab.ticket())
            .unwrap()
            .contains("started")
    );
    let mode = fs::metadata(lab.ticket()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

/// F: refused before any write and any AI run.
#[test]
fn a_base_without_an_upstream_or_one_push_url_is_refused() {
    let lab = Lab::new("no-upstream", "");
    lab.git(&lab.repo, &["branch", "--unset-upstream"]);
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("no upstream"), "{output:?}");

    lab.git(&lab.repo, &["branch", "--set-upstream-to", "origin/main"]);
    let remote = lab.remote().to_string_lossy().into_owned();
    for url in [remote.as_str(), "/elsewhere.git"] {
        lab.git(
            &lab.repo,
            &["remote", "set-url", "--add", "--push", "origin", url],
        );
    }
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("push URL"), "{output:?}");
    assert!(!lab.worktree().exists() && lab.count("impl") == 0);
    assert_eq!(fs::read_to_string(lab.ticket()).unwrap(), TICKET);
    assert!(!lab.repo.join(".git/agentctl/DEMO-1.json").exists());
}

/// G: `gh` runs under the supervisor, which stops what it started.
#[test]
fn a_gh_call_leaves_no_process() {
    let lab = Lab::new("gh-children", "");
    let hook = "sleep 30 >/dev/null 2>&1 & echo $! > \"$FAKE/sleep.pid\"\n";
    lab.gh("pr-list-1.sh", hook);
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    let sleeper = lab.pid("sleep");
    wait_until(|| !alive(&sleeper));
}

/// H
#[test]
fn pass_with_any_list_item_is_invalid_and_changes_count_each_item() {
    let lab = Lab::new("list-items", "");
    let invalid = ["PASS\\n* rename", "PASS\\n1. rename", "PASS\\n2) rename"];
    for (n, verdict) in invalid.iter().enumerate() {
        lab.hook(
            &format!("review-{}", n + 1),
            &format!("VERDICT='{verdict}'\n"),
        );
        let (code, record) = lab.run();
        assert_eq!(code, 1);
        assert_eq!(
            record["review"]["verdict"], "invalid",
            "{verdict}: {record:#}"
        );
    }
    lab.hook("review-4", "VERDICT='CHANGES\\n3. print hello, not hi'\n");
    lab.hook(
        "review-5",
        "VERDICT='PASS\\nThe change meets both items.'\n",
    );
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_eq!(record["fixes"], 1);
    let prompt = fs::read_to_string(lab.fake.join("impl-2.prompt")).unwrap();
    assert!(prompt.contains("3. print hello, not hi"), "{prompt}");
}

/// I: a fix without a commit stops; the next run checks the same commit again.
#[test]
fn a_fix_without_a_commit_blocks_and_checks_the_same_commit_again() {
    let lab = Lab::new("no-commit", "");
    lab.gh("checks-1.json", &failed());
    lab.hook("impl-2", "git reset -q --hard HEAD~1\n");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(
        blocked(&record).contains("the fix made no commit"),
        "{record:#}"
    );
    assert!(blocked(&record).contains("test a2 passed"), "{record:#}");
    assert_eq!(record["phase"], "check");
    let first = record["head"].clone();

    // A person reran the flaky job, and it passed.
    fs::remove_file(lab.fake.join("checks-1.json")).unwrap();
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!((record["head"].clone(), lab.count("impl")), (first, 2));
}

/// A workflow run that ended without success and without a check, such as `startup_failure`,
/// holds the merge while another workflow is green; without a log it blocks.
#[test]
fn a_failed_run_without_a_check_holds_the_merge() {
    let lab = Lab::new("run-failed", "");
    let runs = r#"RUNS='[{"databaseId":7,"status":"completed","conclusion":"success","url":"https://github.invalid/o/r/actions/runs/7"},{"databaseId":8,"status":"completed","conclusion":"startup_failure","url":"https://github.invalid/o/r/actions/runs/8"}]'"#;
    lab.gh("run-list.sh", runs);
    lab.gh("run-view.sh", "LOG=''\n");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("without a log"), "{record:#}");
    assert!(blocked(&record).contains("run 8"), "{record:#}");
    assert_eq!(
        (record["phase"].as_str(), lab.count("run-view")),
        (Some("ci"), 1)
    );
    assert!(
        fs::read_to_string(lab.fake.join("gh.log"))
            .unwrap()
            .contains("run view -R")
    );
}

/// `gh run list` gives 20 runs unless asked for more; 100 runs are too many to judge.
#[test]
fn a_failed_run_after_the_first_20_counts_and_100_runs_are_too_many() {
    let run = |id: u32, conclusion: &str| {
        format!(
            r#"{{"databaseId":{id},"status":"completed","conclusion":"{conclusion}","url":"https://github.invalid/o/r/actions/runs/{id}"}}"#
        )
    };
    let runs = |n: u32| (1..=n).map(|id| run(id, "success")).collect::<Vec<_>>();
    let lab = Lab::new("runs-21", "");
    let mut list = runs(20);
    list.push(run(21, "startup_failure"));
    lab.gh("run-list.sh", &format!("RUNS='[{}]'\n", list.join(",")));
    lab.gh("run-view.sh", "LOG=''\n");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("run 21"), "{record:#}");

    let lab = Lab::new("runs-100", "");
    lab.config(r#""ci_seconds": 0,"#);
    lab.gh(
        "run-list.sh",
        &format!("RUNS='[{}]'\n", runs(100).join(",")),
    );
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("too many runs"), "{record:#}");
}

/// In phase ci a PR on another base, closed or merged goes to phase merge, which judges it.
#[test]
fn ci_leaves_a_pr_on_another_base_closed_or_merged_to_the_merge_phase() {
    let lab = Lab::new("ci-base", "");
    lab.gh("pr-view.sh", "BASE=release\n");
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    let reason = blocked(&record);
    assert!(
        reason.contains("release") && reason.contains("main"),
        "{record:#}"
    );

    let lab = Lab::new("ci-closed", "");
    lab.gh("checks.json", &failed());
    lab.gh(
        "pr-view.sh",
        "STATE=CLOSED; echo CLOSED > \"$FAKE/pr-state\"\n",
    );
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("CLOSED"), "{record:#}");
    assert_eq!((lab.count("impl"), lab.count("pr-create")), (1, 1));

    let lab = Lab::new("ci-merged", "");
    let checks = [
        check("test", "COMPLETED", "SUCCESS"),
        check("optional", "COMPLETED", "FAILURE"),
    ];
    lab.gh("checks.json", &format!("[{}]", checks.join(",")));
    lab.gh(
        "pr-view.sh",
        "STATE=MERGED; echo MERGED > \"$FAKE/pr-state\"\n",
    );
    let (code, record) = lab.run();
    assert_eq!(
        (code, record["state"].as_str()),
        (0, Some("done")),
        "{record:#}"
    );
    assert_eq!(lab.count("impl"), 1);
}

/// `retry` in phase merge checks and reviews a new head of the worktree, without the
/// implementer: a commit pulled from the PR branch, or a conflict resolved in the worktree.
#[test]
fn retry_in_phase_merge_checks_and_reviews_a_new_head_of_the_worktree() {
    let lab = Lab::new("retry-pulled", "");
    assert_eq!(lab.run().0, 0);
    let (wt, person) = (lab.worktree(), lab.root.join("person"));
    let remote = lab.remote().to_string_lossy().into_owned();
    let to = person.to_string_lossy().into_owned();
    lab.git(
        &lab.root,
        &["clone", "-q", "-b", "agentctl/demo-1", &remote, &to],
    );
    fs::write(person.join("person.txt"), "update\n").unwrap();
    lab.git(&person, &["add", "-A"]);
    lab.git(&person, &["commit", "-qm", "update"]);
    lab.git(&person, &["push", "-q", "origin", "HEAD"]);
    let output = lab.agentctl("retry").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    let record = parsed(&output);
    assert!(blocked(&record).contains("into the worktree"), "{record:#}");

    lab.git(
        &wt,
        &["pull", "-q", "--ff-only", "origin", "agentctl/demo-1"],
    );
    let record = parsed(&lab.agentctl("retry").output().unwrap());
    assert_ready(&lab, &record);
    assert_eq!(record["head"], lab.git(&person, &["rev-parse", "HEAD"]));
    assert_eq!((lab.count("impl"), lab.count("review")), (1, 2));

    let lab = Lab::new("retry-resolved", "");
    assert_eq!(lab.run().0, 0);
    fs::write(lab.repo.join("change-1.txt"), "main\n").unwrap();
    lab.git(&lab.repo, &["add", "-A"]);
    lab.git(&lab.repo, &["commit", "-qm", "main moves"]);
    lab.git(&lab.repo, &["push", "-q"]);
    let wt = lab.worktree();
    let mut merge = lab.command("git");
    merge.current_dir(&wt).args(["merge", "-q", "main"]);
    assert!(!merge.output().unwrap().status.success());
    fs::write(wt.join("change-1.txt"), "both\n").unwrap();
    lab.git(&wt, &["add", "-A"]);
    lab.git(&wt, &["commit", "-qm", "resolve"]);
    assert_eq!(lab.run().1["state"], "waiting for merge");
    assert_eq!(lab.count("review"), 1);
    let record = parsed(&lab.agentctl("retry").output().unwrap());
    assert_ready(&lab, &record);
    assert_eq!((lab.count("impl"), lab.count("review")), (1, 2));
}

/// An error of `gh run view --log-failed` is tried again in the wait loop, 3 times for one
/// failure; the implementer never gets a partial log.
#[test]
fn a_log_error_is_tried_again_then_blocks_with_the_error() {
    let lab = Lab::new("log-retry", "");
    lab.gh("checks-1.json", &failed());
    lab.gh("run-view-1.sh", GH_DOWN);
    lab.gh("run-view-2.sh", GH_DOWN);
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert_ready(&lab, &record);
    assert_eq!((lab.count("impl"), lab.count("run-view")), (2, 3));

    let lab = Lab::new("log-down", "");
    lab.gh("checks.json", &failed());
    lab.gh("run-view.sh", GH_DOWN);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("HTTP 502"), "{record:#}");
    assert_eq!((lab.count("impl"), lab.count("run-view")), (1, 3));
}

#[test]
fn a_deleted_upstream_branch_is_refused() {
    let lab = Lab::new("upstream-gone", "");
    let remote = lab.remote().to_string_lossy().into_owned();
    let delete = ["--git-dir", &remote, "update-ref", "-d", "refs/heads/main"];
    lab.git(&lab.root, &delete);
    lab.git(&lab.repo, &["fetch", "-q", "--prune", "origin"]);
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("compare HEAD with its upstream"),
        "{output:?}"
    );
    assert!(!lab.worktree().exists() && lab.count("impl") == 0);
}

/// Git never leaves a lab: a lab directory without `.git` is in no repository, and the engine
/// passes the ceiling on to the implementer.
#[test]
fn git_does_not_leave_the_lab() {
    let lab = Lab::new("ceiling", "");
    let mut git = lab.command("git");
    git.current_dir(&lab.root)
        .args(["rev-parse", "--show-toplevel"]);
    let output = git.output().unwrap();
    assert!(!output.status.success(), "{output:?}");
    let save = "printf '%s' \"$GIT_CEILING_DIRECTORIES\" > \"$FAKE/ceiling\"\n";
    lab.hook("impl-1", save);
    assert_eq!(lab.run().0, 0);
    let ceiling = fs::read_to_string(lab.fake.join("ceiling")).unwrap();
    let target = fs::canonicalize(env!("CARGO_TARGET_TMPDIR")).unwrap();
    assert_eq!(Path::new(&ceiling), target);
}

/// With `auto_merge`, `run` merges only an open PR at the reviewed head, on the recorded base,
/// with green checks, that GitHub can merge; `status` never merges.
#[test]
fn auto_merge_merges_only_an_open_green_mergeable_pr_at_its_head() {
    let lab = Lab::new("auto-merge", "");
    lab.settings(r#""auto_merge": "squash""#);
    lab.gh("pr-view.sh", "MERGEABLE=CONFLICTING\n");
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(stderr(&output).contains("conflicts"), "{output:?}");
    fs::remove_file(lab.fake.join("pr-view.sh")).unwrap();
    assert_eq!(lab.status()["state"], "waiting for merge");

    lab.gh(
        "pr-view.sh",
        "tip=0123456789012345678901234567890123456789\n",
    );
    assert!(blocked(&lab.run().1).contains("0123456789"));
    fs::remove_file(lab.fake.join("pr-view.sh")).unwrap();
    lab.gh("pr-base", "release");
    assert!(blocked(&lab.run().1).contains("release"));
    lab.gh("pr-base", "main");
    lab.gh("checks.json", &format!("[{}]", check("test", "QUEUED", "")));
    lab.config(r#""ci_seconds": 1,"#);
    assert!(blocked(&lab.run().1).contains("did not finish"));
    fs::remove_file(lab.fake.join("checks.json")).unwrap();
    // GitHub has not computed whether the PR can merge: read again up to `ci_seconds`.
    lab.gh("pr-view.sh", "MERGEABLE=UNKNOWN\n");
    let (code, record) = lab.run();
    assert_eq!((code, record["phase"].as_str()), (1, Some("merge")));
    assert!(blocked(&record).contains("computed"), "{record:#}");
    assert_eq!(lab.count("pr-merge"), 0);

    let once = "[ -f \"$FAKE/computed\" ] || { touch \"$FAKE/computed\"; MERGEABLE=UNKNOWN; }\n";
    lab.gh("pr-view.sh", once);
    let (code, record) = lab.run();
    assert_eq!(
        (code, record["state"].as_str()),
        (0, Some("done")),
        "{record:#}"
    );
    assert_eq!(lab.count("pr-merge"), 1);
    assert!(!lab.worktree().exists());
    assert!(
        fs::read_to_string(lab.ticket())
            .unwrap()
            .contains("state: \"completed\"")
    );
    let log = fs::read_to_string(lab.fake.join("gh.log")).unwrap();
    let head = record["head"].as_str().unwrap();
    let remote = lab.remote().display().to_string();
    let call = format!("pr merge -R {remote} 1 --squash --match-head-commit {head}");
    assert!(log.contains(&call), "{log}");
    let forbidden = ["--auto", "--admin", "--delete-branch", "--approve"];
    assert!(
        !log.split_whitespace().any(|w| forbidden.contains(&w)),
        "{log}"
    );
}

/// The PR state after `gh pr merge` decides, not its exit code.
#[test]
fn a_merge_error_blocks_an_open_pr_and_closes_a_merged_one() {
    let lab = Lab::new("auto-merge-error", "");
    lab.settings(r#""auto_merge": "rebase""#);
    lab.gh(
        "pr-merge.sh",
        "echo 'the base branch policy prohibits the merge' >&2; exit 1\n",
    );
    let (code, record) = lab.run();
    assert_eq!((code, record["phase"].as_str()), (1, Some("merge")));
    assert!(blocked(&record).contains("policy prohibits"), "{record:#}");
    assert!(lab.worktree().exists());

    let lost = "echo MERGED > \"$FAKE/pr-state\"; echo 'HTTP 502: Bad Gateway' >&2; exit 1\n";
    lab.gh("pr-merge.sh", lost);
    let (code, record) = lab.run();
    assert_eq!(
        (code, record["state"].as_str()),
        (0, Some("done")),
        "{record:#}"
    );
    assert_eq!(lab.count("pr-merge"), 2);
    assert!(!lab.worktree().exists());
    let log = fs::read_to_string(lab.fake.join("gh.log")).unwrap();
    assert!(log.contains(" --rebase --match-head-commit "), "{log}");
}

#[test]
fn an_unknown_auto_merge_or_one_without_ci_is_refused_before_any_write() {
    for (name, fields) in [
        ("auto-merge-bad", r#""auto_merge": "fast""#),
        ("auto-merge-no-ci", r#""auto_merge": "squash", "ci": false"#),
    ] {
        let lab = Lab::new(name, "");
        lab.settings(fields);
        let output = lab.agentctl("run").output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(stderr(&output).contains("auto_merge"), "{output:?}");
        assert!(!lab.worktree().exists() && lab.count("impl") == 0);
        assert!(
            fs::read_to_string(lab.ticket())
                .unwrap()
                .contains("state: todo")
        );
    }
}

/// With `auto_merge`, a ticket that a person canceled or whose items they changed while CI ran
/// is not merged: `blocked`, until they set it back and `run` again. A quoted state and a
/// changed line under an item count too.
#[test]
fn auto_merge_does_not_merge_a_canceled_or_changed_ticket() {
    for (name, word, before, change, back) in [
        (
            "auto-merge-canceled",
            "canceled",
            "",
            r"s/^state: .*/state: canceled/",
            r#"s/^state: .*/state: "started"/"#,
        ),
        (
            "auto-merge-quoted",
            "canceled",
            "",
            r"s/^state: .*/state: \x27canceled\x27/",
            r#"s/^state: .*/state: "started"/"#,
        ),
        (
            "auto-merge-changed",
            "changed",
            "",
            r"s/greet exits 0$/greet exits 0 at once/",
            r"s/ at once$//",
        ),
        (
            "auto-merge-continued",
            "changed",
            r"s/greet exits 0$/greet exits 0\n  and quietly\n  - in one second/",
            r"s/in one second$/in two seconds/",
            r"s/in two seconds$/in one second/",
        ),
    ] {
        let lab = Lab::new(name, "");
        lab.settings(r#""auto_merge": "squash""#);
        let edit = |rule: &str| {
            let mut perl = lab.command("perl");
            perl.args(["-pi", "-e", rule]).arg(lab.ticket());
            assert!(perl.status().unwrap().success());
        };
        edit(before);
        let ticket = lab.ticket().display().to_string();
        lab.gh(
            "pr-view-1.sh",
            &format!("perl -pi -e '{change}' '{ticket}'\n"),
        );
        for _ in 0..2 {
            let (code, record) = lab.run();
            assert_eq!((code, record["phase"].as_str()), (1, Some("merge")));
            let reason = blocked(&record);
            assert!(reason.contains(word), "{record:#}");
            assert!(reason.contains("agentctl run DEMO-1"), "{record:#}");
            assert_eq!(lab.count("pr-merge"), 0);
        }
        edit(back);
        let (code, record) = lab.run();
        assert_eq!(
            (code, record["state"].as_str()),
            (0, Some("done")),
            "{record:#}"
        );
        if name == "auto-merge-continued" {
            let item = "greet exits 0 and quietly - in one second";
            assert_eq!(record["criteria"][1], item, "{record:#}");
        }
        assert_eq!(lab.count("pr-merge"), 1);
        assert!(
            fs::read_to_string(lab.ticket())
                .unwrap()
                .contains("state: \"completed\"")
        );
    }
}
