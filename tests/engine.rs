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
        fs::write(lab.ticket(), TICKET).unwrap();
        let checks = r#"{"checks": ["test ! -e BROKEN"], "check_seconds": 30}"#;
        fs::write(lab.repo.join(".agentctl.json"), checks).unwrap();
        lab.git(&lab.repo, &["init", "-q", "-b", "main"]);
        lab.git(&lab.repo, &["add", "-A"]);
        lab.git(&lab.repo, &["commit", "-qm", "base"]);
        let config = format!(
            r#"{{"tickets": "{}", "implementer": {{{implementer} "command": "{}"}},
                "reviewer": {{"command": "{}"}}}}"#,
            lab.root.join("tickets").display(),
            lab.fake.join("claude").display(),
            lab.fake.join("codex").display(),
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
        assert!(start.elapsed() < Duration::from_secs(10), "timed out");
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

fn assert_ready(lab: &Lab, record: &Value) {
    assert_eq!(record["state"], "ready", "{record:#}");
    let head = lab.git(&lab.worktree(), &["rev-parse", "HEAD"]);
    assert_eq!(record["head"], head);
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
    assert_eq!(lab.status()["state"], "ready");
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
    assert_eq!(lab.run().0, 0);
    let wt = lab.worktree();
    fs::write(wt.join("late.txt"), "late").unwrap();
    lab.git(&wt, &["add", "late.txt"]);
    lab.git(&wt, &["commit", "-qm", "late"]);
    assert_eq!(lab.status()["state"], "stale");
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
fn token_and_time_limits_stop_the_whole_process_group() {
    let lab = Lab::new("tokens", r#""max_tokens": 1000,"#);
    let big = r#"{"type":"assistant","message":{"id":"big","usage":{"input_tokens":5000}}}"#;
    lab.hook("impl-1", &format!("printf '%s\\n' '{big}'\n{SLEEP}"));
    let start = Instant::now();
    let (code, record) = lab.run();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(code, 1);
    assert!(record["blocked"].as_str().unwrap().contains("token limit"));
    assert_eq!(record["ai_runs"][0]["tokens"]["total"], 5000);
    assert!(!alive(&lab.pid("sleep")));

    let lab = Lab::new("time", r#""max_seconds": 1,"#);
    lab.hook("impl-1", SLEEP);
    let (code, record) = lab.run();
    assert!(start.elapsed() < Duration::from_secs(20));
    assert_eq!(code, 1);
    assert!(record["blocked"].as_str().unwrap().contains("time limit"));
    assert!(!alive(&lab.pid("sleep")));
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
    let lab = Lab::new("ours", r#""max_tokens": 1000,"#);
    fs::create_dir_all(lab.worktree()).unwrap();
    let output = lab.agentctl("run").output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("already exists"), "{output:?}");
    assert_eq!(fs::read_to_string(lab.ticket()).unwrap(), TICKET);
    assert!(!lab.repo.join(".git/agentctl/DEMO-1.json").exists());
    fs::remove_dir(lab.worktree()).unwrap();

    // The implementer stops at its token limit; a person then moves the worktree to another branch.
    let big = r#"{"type":"assistant","message":{"id":"big","usage":{"input_tokens":5000}}}"#;
    lab.hook("impl-1", &format!("printf '%s\\n' '{big}'\n"));
    assert!(blocked(&lab.run().1).contains("token limit"));
    lab.git(&lab.worktree(), &["checkout", "-q", "-b", "other"]);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("refs/heads/other"), "{record:#}");
    assert_eq!(lab.count("impl"), 1);
}

#[test]
fn a_dirty_worktree_is_not_ready_and_blocks_the_checks() {
    let lab = Lab::new("dirty", "");
    assert_eq!(lab.run().0, 0);
    let wt = lab.worktree();
    fs::write(wt.join("scratch.txt"), "x").unwrap();
    assert_eq!(lab.status()["state"], "stale");
    lab.git(&wt, &["commit", "-q", "--allow-empty", "-m", "late"]);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("scratch.txt"), "{record:#}");
    assert_eq!(lab.count("review"), 1);

    fs::remove_file(wt.join("scratch.txt")).unwrap();
    assert_eq!(lab.run().0, 0);
    assert_eq!(lab.count("review"), 2);
    lab.git(&wt, &["checkout", "-q", "-b", "other"]);
    assert_eq!(lab.status()["state"], "stale");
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
fn an_empty_budget_blocks_before_the_ai_and_unknown_tokens_are_null() {
    let lab = Lab::new("budget", "");
    lab.config(r#""max_ticket_tokens": 460,"#);
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("budget"), "{record:#}");
    assert_eq!(lab.count("review"), 0);

    let lab = Lab::new("unknown-tokens", "");
    lab.hook("review-1", "rm \"$s/rollout-x-fake-$n.jsonl\"\n");
    let (code, record) = lab.run();
    assert_eq!(code, 0, "{record:#}");
    assert!(record["ai_runs"][1]["tokens"].is_null(), "{record:#}");
}

#[test]
fn descendants_in_another_process_group_are_stopped() {
    let lab = Lab::new("setpgrp", r#""max_seconds": 1,"#);
    lab.hook("impl-1", &stubborn("setpgrp(0, 0);"));
    let (code, record) = lab.run();
    assert_eq!(code, 1);
    assert!(blocked(&record).contains("time limit"));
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
