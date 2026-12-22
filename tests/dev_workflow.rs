//! Runs `agentctl dev` against throwaway Git repositories. A stub `cargo` keeps most cases
//! fast. `a_real_crate_goes_from_epic_to_owner_decision` uses the actual toolchain.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const ME: &str = "claude:session-1";
const EPIC: &str = "# Greeting\n\nUsers want a greeting.\n\n## Acceptance\n\n\
- A1: greet returns hello\n- A2: part returns bye\n\n## Out of scope\n\n- docs/\n";

// Stands in for cargo. `pass NAME` in src/lib.rs makes a test pass, BAD* makes a check fail.
const CARGO: &str = r#"#!/bin/sh
[ "$1" = --version ] && [ -n "$STUB_NO_VERSION" ] && exit 1
[ "$1" = --version ] && { echo "cargo ${STUB_VERSION:-1}"; exit 0; }
echo "$*" >> "$STUB_LOG"
[ -z "$STUB_MOVE" ] || git commit -q --allow-empty -m moved
[ -z "$STUB_KILL" ] || kill -KILL $$
[ -z "$STUB_SLEEP" ] || sleep 2
case $1 in
  fmt) if grep -rq BADFMT src tests; then echo "Diff in src/lib.rs"; exit 1; fi ;;
  clippy) if grep -rq BADLINT src tests; then echo "error: stub lint"; exit 101; fi ;;
  test)
    case "$*" in
      *--exact*)
        while [ "$1" != --test ]; do shift; done
        file=tests/$2.rs
        while [ "$1" != --exact ]; do shift; done
        shift
        code=0
        for name; do
          grep -q "fn $name" "$file" || continue
          if grep -q "pass $name\$" src/lib.rs; then echo "test $name ... ok"
          else echo "test $name ... FAILED"; code=101; fi
        done
        exit $code ;;
      *) if grep -q BADALL src/lib.rs; then echo "test old ... FAILED"; exit 101; fi ;;
    esac ;;
esac
"#;

// Stands in for the Orca CLI. The shapes are those of Orca 1.4.271. It creates a real Git
// worktree and records each call. ORCA_MODE selects what goes wrong. It proves nothing about
// a live dispatch.
const ORCA: &str = r#"#!/bin/sh
echo "$*" >> "$ORCA_STUB/orca.log"
[ -z "$ORCA_ENVIRONMENT$ORCA_PAIRING_CODE" ] || exit 9
child="$ORCA_STUB/child"
home=$(git rev-parse --show-toplevel)
case "$1 $2" in
  "terminal show")
    echo "{\"ok\":true,\"result\":{\"terminal\":{\"handle\":\"$4\",\"connected\":true,\"worktreePath\":\"$home\",\"executionHostId\":\"local\",\"tabId\":\"tab\",\"leafId\":\"leaf\"}}}" ;;
  "orchestration request-show")
    if [ -e "$child" ]; then echo '{"ok":true,"result":{"state":"completed"}}'
    else echo '{"ok":true,"result":{"state":"absent"}}'; fi ;;
  "orchestration worker-start")
    case $ORCA_MODE in
      refused) echo '{"ok":false,"error":{"code":"invalid_argument","message":"no"}}'; exit 1 ;;
      lost) exit 1 ;;
      failed) echo '{"ok":true,"result":{"state":"failed","dispatchId":"ctx_1","taskId":"task_1","runId":"run_1","lastError":"agent_readiness"}}'; exit 1 ;;
    esac
    if [ ! -e "$child" ]; then
      echo started >> "$ORCA_STUB/workers"
      git worktree add -q -b child "$child" HEAD
    fi
    [ "$ORCA_MODE" != lost_after ] || exit 1
    echo '{"ok":true,"result":{"state":"ready","dispatchId":"ctx_1","taskId":"task_1","runId":"run_1"}}' ;;
  "orchestration worker-show")
    model='"model-x"'; effort=high; path=$child
    [ "$ORCA_MODE" != other_model ] || model='"model-y"'
    [ "$ORCA_MODE" != other_effort ] || effort=low
    [ "$ORCA_MODE" != same_worktree ] || path=$home
    # The model is observed only after the first turn started.
    [ -e "$ORCA_STUB/shown" ] || { touch "$ORCA_STUB/shown"; model=null; }
    echo "{\"ok\":true,\"result\":{\"dispatch\":{\"id\":\"ctx_1\",\"taskId\":\"task_1\",\"status\":\"dispatched\",\"hostScope\":{\"kind\":\"local\"}},\"worker\":{\"state\":\"ready\",\"stage\":\"input_accepted\",\"startOptions\":{\"launch\":{\"effective\":{\"agent\":\"claude\",\"model\":\"model-x\",\"effort\":\"$effort\"}}}},\"projection\":{\"provider\":{\"id\":\"claude\",\"model\":$model},\"stage\":{\"activity\":\"working\"}},\"terminal\":{\"handle\":\"term_child\",\"worktreePath\":\"$path\"}}}" ;;
  *) exit 8 ;;
esac
"#;

fn subtask(id: &str, covers: &str, test: &str) -> Value {
    json!({
        "id": id, "title": format!("do {id}"), "covers": [covers],
        "acceptance": "Given a crate, when called, then the text is returned",
        "test_file": format!("tests/{test}.rs"), "tests": [test], "paths": ["src/"]
    })
}

fn plan() -> Value {
    json!({"stories": [
        {"id": "S1", "title": "Greet", "tasks": [
            {"id": "S1-T1", "title": "greet", "subtasks": [subtask("S1-T1-a", "A1", "greets")]}]},
        {"id": "S2", "title": "Part", "depends_on": ["S1"], "tasks": [
            {"id": "S2-T1", "title": "part", "subtasks": [subtask("S2-T1-a", "A2", "parts")]}]}
    ]})
}

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
    path: String,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("dev-{name}"));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        for dir in ["scripts", "src", "tests"] {
            fs::create_dir_all(repo.join(dir)).unwrap();
        }
        fs::create_dir_all(root.join("bin")).unwrap();
        write_executable(&root.join("bin/cargo"), CARGO);
        write_executable(&root.join("bin/orca"), ORCA);
        let path = format!(
            "{}:{}",
            root.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let fixture = Self { root, repo, path };
        fixture.git(&["init", "-q", "-b", "main"]);
        write_executable(
            &fixture.repo.join("scripts/ci.sh"),
            "#!/bin/sh\necho ci >> \"$STUB_LOG\"\n! grep -q BADCI src/lib.rs\n",
        );
        fixture.write(
            "Cargo.toml",
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        );
        fixture.commit("src/lib.rs", "// base\n");
        fixture.git(&["switch", "-q", "-c", "work"]);
        fs::write(fixture.root.join("epic.md"), EPIC).unwrap();
        fixture
    }

    /// A repository with an accepted plan. The next step is RED for `S1-T1-a`.
    fn planned(name: &str) -> Self {
        Self::with_plan(name, &plan())
    }

    fn with_plan(name: &str, plan: &Value) -> Self {
        let fixture = Self::new(name);
        fixture.ok(&["start", "../epic.md"]);
        fixture.ok(&["claim", ME]);
        fixture.submit(plan);
        fixture
    }

    /// Every step passed. The candidate waits for the owner.
    fn finished(name: &str) -> Self {
        let fixture = Self::planned(name);
        fixture.red("greets");
        fixture.green("greets");
        fixture.red("parts");
        let result = fixture.green("parts");
        assert_eq!(result["next"]["action"], "await_owner", "{result}");
        fixture
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.repo)
            .stdin(Stdio::null())
            .env("PATH", &self.path)
            .env("STUB_LOG", self.root.join("cargo.log"))
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("ORCA_TERMINAL_HANDLE")
            .env_remove("ORCA_PANE_KEY")
            .env("ORCA_STUB", &self.root)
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

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.repo.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    fn commit(&self, path: &str, content: &str) {
        self.write(path, content);
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", path]);
    }

    /// Commits an executable file: Git mode `100755`.
    fn commit_script(&self, path: &str, content: &str) {
        self.write(path, content);
        fs::set_permissions(self.repo.join(path), fs::Permissions::from_mode(0o755)).unwrap();
        self.commit(path, content);
    }

    fn append(&self, line: &str) {
        let old = fs::read_to_string(self.repo.join("src/lib.rs")).unwrap();
        self.commit("src/lib.rs", &format!("{old}{line}\n"));
    }

    fn dev(&self, args: &[&str]) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_agentctl"));
        command.arg("dev").args(args);
        command
    }

    fn ok(&self, args: &[&str]) -> Value {
        let output = self.dev(args).output().unwrap();
        assert_eq!(output.status.code(), Some(0), "{args:?}: {output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    /// The command is refused: exit 2, nothing on stdout, a typed error on stderr.
    fn refused(&self, args: &[&str], code: &str) {
        refusal(&self.dev(args).output().unwrap(), code);
    }

    /// Runs a command as the terminal `handle` of Orca.
    fn as_terminal(&self, handle: &str, args: &[&str], mode: &str) -> Output {
        self.dev(args)
            .env("ORCA_TERMINAL_HANDLE", handle)
            .env("ORCA_PANE_KEY", "tab:leaf")
            .env("ORCA_MODE", mode)
            .output()
            .unwrap()
    }

    /// An Epic with a derived plan. Returns the arguments that dispatch it.
    fn derived(name: &str, epic: &str) -> (Self, Vec<String>) {
        let fixture = Self::new(name);
        fs::write(fixture.root.join("epic.md"), epic).unwrap();
        fixture.ok(&["start", "../epic.md"]);
        let digest = fixture.ok(&["derive"])["next"]["plan_digest"].clone();
        let digest = digest.as_str().unwrap();
        let args = ["dispatch", digest, "claude", "model-x", "high"];
        (fixture, args.map(str::to_owned).to_vec())
    }

    fn workers(&self) -> usize {
        fs::read_to_string(self.root.join("workers")).map_or(0, |log| log.lines().count())
    }

    fn submit(&self, plan: &Value) -> Value {
        fs::write(self.root.join("plan.json"), plan.to_string()).unwrap();
        self.ok(&["plan", ME, "../plan.json"])
    }

    /// A check that did not pass: exit 3 and a repair brief.
    fn fails(&self) -> Value {
        not_passed(&self.dev(&["check", ME]).output().unwrap())
    }

    fn red(&self, test: &str) -> Value {
        self.commit(&format!("tests/{test}.rs"), &format!("fn {test}() {{}}\n"));
        self.ok(&["check", ME])
    }

    fn green(&self, test: &str) -> Value {
        self.append(&format!("// pass {test}"));
        self.ok(&["check", ME])
    }

    fn step(&self) -> Value {
        self.ok(&["status"])["next"]["step"].clone()
    }

    fn cargo_log(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("cargo.log"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn refusal(output: &Output, code: &str) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], code, "{error}");
    assert!(error["message"].is_string());
}

fn not_passed(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn an_epic_goes_through_red_green_and_ci_and_stops_for_the_owner() {
    let fixture = Fixture::new("happy");
    let started = fixture.ok(&["start", "../epic.md"]);
    assert_eq!(started["next"]["action"], "claim");
    let claimed = fixture.ok(&["claim", ME]);
    assert_eq!(claimed["next"]["action"], "write_plan");
    assert_eq!(claimed["next"]["implementer"], ME);

    let brief = fixture.submit(&plan())["next"].clone();
    assert_eq!(brief["action"], "write_failing_test");
    assert_eq!(brief["step"], "S1-T1-a:red");
    assert_eq!(brief["acceptance"], json!(["A1: greet returns hello"]));
    assert_eq!(brief["allowed_paths"], json!(["tests/greets.rs", "src/"]));
    assert!(
        brief["out_of_scope"]
            .as_array()
            .unwrap()
            .contains(&json!("docs/"))
    );

    let after_red = fixture.red("greets");
    assert_eq!(after_red["outcome"], "passed");
    assert_eq!(after_red["next"]["action"], "implement");
    assert_eq!(after_red["next"]["allowed_paths"], json!(["src/"]));
    assert_eq!(fixture.green("greets")["next"]["step"], "S2-T1-a:red");
    assert!(
        !fixture.cargo_log().contains(&"ci".to_owned()),
        "CI ran early"
    );
    fixture.red("parts");
    let done = fixture.green("parts");
    assert_eq!(done["next"]["action"], "await_owner");
    assert_eq!(done["next"]["revision"], fixture.head());
    assert_eq!(
        fixture.cargo_log().iter().filter(|l| *l == "ci").count(),
        1,
        "the integrated revision gets one complete CI run"
    );

    let status = fixture.ok(&["status"]);
    assert_eq!(status["progress"], json!({"done": 2, "total": 2}));
    let allocations = &status["allocations"];
    assert_eq!(allocations["implementers"], json!([ME]));
    for role in [
        "test_designers",
        "architecture_assessors",
        "pr_reviewers",
        "agents_started_by_agentctl",
    ] {
        assert_eq!(allocations[role], 0, "{role}");
    }
    assert_eq!(status["costs"]["model_tokens"], "not_measured");
    assert!(status["costs"]["check_ms"].as_u64().is_some());
    assert_eq!(
        fixture.git(&["status", "--porcelain"]),
        "",
        "state is not in the worktree"
    );
    fixture.refused(&["check", ME], "awaiting_owner");
}

#[test]
fn a_failed_check_returns_a_scoped_repair_brief_and_needs_a_new_revision() {
    let fixture = Fixture::planned("repair");
    fixture.red("greets");
    fixture.append("// pass greets\n// BADLINT");
    let repair = fixture.fails();
    assert_eq!(repair["outcome"], "failed");
    let brief = &repair["next"];
    assert_eq!(brief["action"], "repair");
    assert_eq!(brief["step"], "S1-T1-a:green");
    assert_eq!(brief["failure"]["check"], "clippy");
    assert_eq!(brief["failure"]["excerpt"], json!(["error: stub lint"]));
    assert_eq!(brief["failure"]["attempts_left"], 2);
    assert!(Path::new(brief["failure"]["log"].as_str().unwrap()).exists());

    // A fresh process returns the same brief, and the failed revision is not checked twice.
    assert_eq!(&fixture.ok(&["claim", ME])["next"], brief);
    let before = fixture.cargo_log().len();
    fixture.refused(&["check", ME], "no_new_revision");
    assert_eq!(fixture.cargo_log().len(), before);

    fixture.commit("src/lib.rs", "// base\n// pass greets\n");
    let repaired = fixture.ok(&["check", ME]);
    assert_eq!(repaired["next"]["step"], "S2-T1-a:red");
    assert!(repaired["next"]["failure"].is_null());
}

#[test]
fn red_needs_the_named_test_to_run_and_fail() {
    let fixture = Fixture::planned("red");
    fixture.refused(&["check", ME], "no_new_revision");
    fixture.commit("tests/greets.rs", "fn another() {}\n");
    assert_eq!(fixture.fails()["next"]["failure"]["check"], "red_test");
    fixture.write("src/lib.rs", "// pass greets\n");
    fixture.commit("tests/greets.rs", "fn another() {}\nfn greets() {}\n");
    assert_eq!(fixture.fails()["next"]["failure"]["check"], "red_test");
    fixture.commit("src/lib.rs", "// base\n");
    assert_eq!(fixture.ok(&["check", ME])["next"]["step"], "S1-T1-a:green");
}

#[test]
fn changes_outside_the_subtask_are_refused_before_any_command_runs() {
    let fixture = Fixture::planned("scope");
    fixture.red("greets");
    let ran = fixture.cargo_log().len();
    fixture.append("// pass greets");
    // The test is fixed once it was seen to fail.
    fixture.commit("tests/greets.rs", "fn greets() {} // weaker\n");
    let failure = fixture.fails()["next"]["failure"].clone();
    assert_eq!(failure["check"], "scope");
    assert_eq!(failure["excerpt"], json!(["tests/greets.rs"]));
    fixture.commit("tests/greets.rs", "fn greets() {}\n");
    fixture.commit("docs/new.md", "x\n");
    assert_eq!(
        fixture.fails()["next"]["failure"]["excerpt"],
        json!(["docs/new.md"])
    );
    assert_eq!(fixture.cargo_log().len(), ran);
}

#[test]
fn red_may_add_to_an_existing_test_file_but_not_change_it() {
    let fixture = Fixture::new("existing-test");
    fixture.commit("tests/greets.rs", "fn old() {}\n");
    fixture.ok(&["start", "../epic.md"]);
    fixture.ok(&["claim", ME]);
    fixture.submit(&plan());
    fixture.commit("tests/greets.rs", "fn greets() {}\n");
    assert_eq!(fixture.fails()["next"]["failure"]["check"], "existing_test");
    fixture.commit("tests/greets.rs", "fn old() {}\nfn greets() {}\n");
    fixture.ok(&["check", ME]);
}

#[test]
fn an_epic_without_acceptance_or_scope_is_refused() {
    let fixture = Fixture::new("epic");
    for text in [
        "no title\n\n## Acceptance\n- A1: x\n\n## Out of scope\n- none\n",
        "# T\n\n## Out of scope\n- none\n",
        "# T\n\n## Acceptance\n- A1: x\n",
        "# T\n\n## Acceptance\n- A1: x\n- A1: y\n\n## Out of scope\n- none\n",
        "# T\n\n## Acceptance\n- just text\n\n## Out of scope\n- none\n",
        "# T\n\n## Acceptance\n- A1: x\n\n## Out of scope\n- ../other\n",
    ] {
        fs::write(fixture.root.join("bad.md"), text).unwrap();
        fixture.refused(&["start", "../bad.md"], "invalid_epic");
    }
    fixture.refused(&["status"], "no_epic");
}

#[test]
fn start_needs_a_clean_work_branch_with_trusted_checks() {
    let fixture = Fixture::new("start");
    fixture.write("src/new.rs", "");
    fixture.refused(&["start", "../epic.md"], "dirty_worktree");
    fs::remove_file(fixture.repo.join("src/new.rs")).unwrap();
    fixture.git(&["switch", "-q", "main"]);
    fixture.refused(&["start", "../epic.md"], "wrong_branch");
    fixture.git(&["switch", "-q", "work"]);
    fixture.git(&["rm", "-q", "scripts/ci.sh"]);
    fixture.git(&["commit", "-q", "-m", "no checks"]);
    fixture.refused(&["start", "../epic.md"], "no_trusted_checks");
}

#[test]
fn an_unusable_plan_is_refused_and_nothing_is_stored() {
    let fixture = Fixture::new("plan");
    fixture.ok(&["start", "../epic.md"]);
    fixture.ok(&["claim", ME]);
    let first = "/stories/0/tasks/0/subtasks/0";
    let cases: Vec<(&str, Value)> = vec![
        ("/stories", json!([])),
        ("/stories/0/tasks", json!([])),
        ("/stories/0/tasks/0/subtasks", json!([])),
        ("/stories/1/id", json!("S1")),
        ("/stories/1/depends_on", json!(["missing"])),
        // A cycle: S2 waits for itself.
        ("/stories/1/depends_on", json!(["S2-T1-a"])),
        ("/stories/0/tasks/0/subtasks/0/covers", json!(["A2"])), // A1 is uncovered.
        ("/stories/0/tasks/0/subtasks/0/covers", json!(["A1", "A9"])),
        ("/stories/0/tasks/0/subtasks/0/acceptance", json!(" ")),
        ("/stories/0/tasks/0/subtasks/0/tests", json!([])),
        (
            "/stories/0/tasks/0/subtasks/0/tests",
            json!(["--nocapture"]),
        ),
        (
            "/stories/0/tasks/0/subtasks/0/test_file",
            json!("src/lib.rs"),
        ),
        (
            "/stories/0/tasks/0/subtasks/0/test_file",
            json!("tests/parts.rs"),
        ),
        ("/stories/0/tasks/0/subtasks/0/paths", json!([])),
        ("/stories/0/tasks/0/subtasks/0/paths", json!(["../x"])),
        ("/stories/0/tasks/0/subtasks/0/paths", json!(["/etc/"])),
        ("/stories/0/tasks/0/subtasks/0/paths", json!(["docs/a.md"])),
        (
            "/stories/0/tasks/0/subtasks/0/paths",
            json!(["scripts/ci.sh"]),
        ),
        ("/stories/0/tasks/0/subtasks/0/paths", json!(["tests/"])),
    ];
    let mut plans: Vec<Value> = cases
        .into_iter()
        .map(|(pointer, value)| {
            let mut plan = plan();
            if let Some(slot) = plan.pointer_mut(pointer) {
                *slot = value;
            } else {
                panic!("no {pointer}");
            }
            plan
        })
        .collect();
    let mut unknown_field = plan();
    unknown_field.pointer_mut(first).unwrap()["command"] = json!("rm");
    plans.push(unknown_field);
    let mut unknown_risk = plan();
    unknown_risk["stories"][0]["risks"] = json!(["hard"]);
    plans.push(unknown_risk);
    for plan in plans {
        fs::write(fixture.root.join("plan.json"), plan.to_string()).unwrap();
        fixture.refused(&["plan", ME, "../plan.json"], "invalid_plan");
    }
    assert_eq!(
        fixture.ok(&["status"])["next"]["action"],
        "write_plan",
        "a refused plan left state behind"
    );
}

#[test]
fn duplicate_starts_claims_and_plans_do_not_create_second_work() {
    let fixture = Fixture::planned("duplicate");
    let status = fixture.ok(&["status"]);
    assert_eq!(fixture.ok(&["start", "../epic.md"])["next"], status["next"]);
    assert_eq!(fixture.submit(&plan())["next"], status["next"]);
    fs::write(
        fixture.root.join("other.md"),
        EPIC.replace("Greeting", "Other"),
    )
    .unwrap();
    fixture.refused(&["start", "../other.md"], "epic_active");

    let other = "codex:session-2";
    fixture.refused(&["claim", other], "claimed_by_another");
    fixture.refused(&["check", other], "claimed_by_another");
    fixture.refused(&["claim", "no identity"], "invalid_identity");
    fixture.refused(
        &["claim", other, "--take-over", "wrong:one"],
        "claimed_by_another",
    );

    // A new session continues at the same step when it names the owner that it replaces.
    fixture.red("greets");
    let resumed = fixture.ok(&["claim", other, "--take-over", ME]);
    assert_eq!(resumed["next"]["step"], "S1-T1-a:green");
    fixture.refused(&["check", ME], "claimed_by_another");
    let allocations = &fixture.ok(&["status"])["allocations"];
    assert_eq!(allocations["implementers"], json!([ME, other]));

    // Work with evidence keeps its plan.
    let mut changed = plan();
    changed["stories"][0]["title"] = json!("New");
    fs::write(fixture.root.join("plan.json"), changed.to_string()).unwrap();
    fixture.refused(&["plan", other, "../plan.json"], "plan_active");
}

#[test]
fn a_second_process_cannot_change_the_state_at_the_same_time() {
    let fixture = Fixture::planned("lock");
    let lock = fs::File::options()
        .write(true)
        .open(fixture.repo.join(".git/agentctl/lock"))
        .unwrap();
    lock.lock().unwrap();
    fixture.refused(&["check", ME], "busy");
    fixture.ok(&["status"]);
    lock.unlock().unwrap();
    fixture.ok(&["claim", ME]);
}

#[test]
fn old_or_missing_evidence_never_reaches_approval() {
    let fixture = Fixture::finished("stale");
    let approved = fixture.head();
    fixture.refused(&["approve", &approved[..12]], "wrong_revision");

    // Another toolchain.
    let output = fixture
        .dev(&["approve", &approved])
        .env("STUB_VERSION", "2")
        .output()
        .unwrap();
    refusal(&output, "stale_evidence");

    // Uncommitted work.
    fixture.write("src/lib.rs", "// edited\n");
    fixture.refused(&["approve", &approved], "stale_evidence");
    fixture.git(&["checkout", "-q", "--", "src/lib.rs"]);

    // A new revision needs the complete integration check again.
    fixture.append("// more");
    assert_eq!(fixture.step(), "epic:integrate");
    fixture.refused(&["approve", &approved], "stale_evidence");
    fixture.refused(&["approve", &fixture.head()], "stale_evidence");
    let again = fixture.ok(&["check", ME]);
    assert_eq!(again["next"]["revision"], fixture.head());

    // A changed log no longer supports its result.
    let log = fixture.ok(&["status"])["runs"][0]["checks"][0]["log"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(&log, "edited\n").unwrap();
    fixture.refused(&["approve", &fixture.head()], "stale_evidence");
    let held = fixture.ok(&["status"]);
    assert_eq!(held["next"]["action"], "owner_decision");
    assert_eq!(held["next"]["reason"], "missing_evidence");
    fs::remove_file(&log).unwrap();
    assert_eq!(
        fixture.ok(&["status"])["next"]["reason"],
        "missing_evidence"
    );
}

#[test]
fn rewritten_history_another_branch_and_damaged_state_are_refused() {
    let fixture = Fixture::planned("history");
    fixture.red("greets");
    fixture.write("src/lib.rs", "// pass greets\n");
    fixture.refused(&["check", ME], "dirty_worktree");
    fixture.git(&["commit", "-q", "-a", "--amend", "-m", "rewritten"]);
    fixture.refused(&["check", ME], "stale_evidence");
    fixture.git(&["reset", "-q", "--hard", "HEAD@{1}"]);
    fixture.git(&["switch", "-q", "-c", "elsewhere"]);
    fixture.refused(&["check", ME], "wrong_branch");
    fixture.git(&["switch", "-q", "work"]);
    fs::write(fixture.repo.join(".git/agentctl/state.json"), "{").unwrap();
    fixture.refused(&["status"], "invalid_state");
    fixture.refused(&["start", "../epic.md"], "invalid_state");
}

#[test]
fn a_check_without_a_trustworthy_result_is_inconclusive_and_can_run_again() {
    let fixture = Fixture::planned("inconclusive");
    fixture.commit("tests/greets.rs", "fn greets() {}\n");
    let killed = fixture
        .dev(&["check", ME])
        .env("STUB_KILL", "1")
        .output()
        .unwrap();
    let result = not_passed(&killed);
    assert_eq!(result["outcome"], "inconclusive");
    assert_eq!(result["next"]["step"], "S1-T1-a:red");
    assert_eq!(result["next"]["failure"]["attempts_left"], 3);

    // The revision changed while its checks ran.
    let moved = fixture
        .dev(&["check", ME])
        .env("STUB_MOVE", "1")
        .output()
        .unwrap();
    assert_eq!(not_passed(&moved)["outcome"], "inconclusive");
    assert_eq!(fixture.ok(&["check", ME])["outcome"], "passed");
}

#[test]
fn a_check_that_was_killed_leaves_no_result_and_no_lock() {
    let fixture = Fixture::planned("killed");
    fixture.commit("tests/greets.rs", "fn greets() {}\n");
    let mut child = fixture
        .dev(&["check", ME])
        .env("STUB_SLEEP", "1")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    while fixture.cargo_log().is_empty() {
        assert!(Instant::now() < deadline, "the check never started");
        std::thread::sleep(Duration::from_millis(20));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let status = fixture.ok(&["status"]);
    assert_eq!(status["runs"], json!([]));
    assert_eq!(status["next"]["step"], "S1-T1-a:red");
    assert_eq!(fixture.ok(&["check", ME])["outcome"], "passed");
}

#[test]
fn three_failures_stop_for_the_owner() {
    let fixture = Fixture::planned("attempts");
    fixture.red("greets");
    for attempt in 0..3 {
        fixture.append(&format!("// BADFMT {attempt}"));
        fixture.fails();
    }
    let held = fixture.ok(&["status"]);
    assert_eq!(held["next"]["action"], "owner_decision");
    assert_eq!(held["next"]["reason"], "attempts_exhausted");
    fixture.append("// pass greets");
    fixture.refused(&["check", ME], "owner_decision_needed");
    fixture.refused(&["retry"], "owner_terminal_needed");
}

#[test]
fn a_test_file_that_fails_fmt_or_clippy_fails_red() {
    let fixture = Fixture::planned("red-lint");
    for (mark, check) in [("BADFMT", "fmt"), ("BADLINT", "clippy")] {
        fixture.commit("tests/greets.rs", &format!("fn greets() {{}} // {mark}\n"));
        let brief = fixture.fails()["next"].clone();
        assert_eq!(brief["step"], "S1-T1-a:red");
        assert_eq!(brief["failure"]["check"], check);
        assert_eq!(brief["allowed_paths"], json!(["tests/greets.rs", "src/"]));
    }
    fixture.commit("tests/greets.rs", "fn greets() {}\n");
    assert_eq!(fixture.ok(&["check", ME])["next"]["step"], "S1-T1-a:green");
}

#[test]
fn a_retry_needs_a_failed_run_of_the_current_step_and_a_terminal() {
    let fixture = Fixture::planned("retry-gate");
    fixture.refused(&["retry"], "retry_not_needed");
    fixture.commit("tests/greets.rs", "fn greets() {} // BADFMT\n");
    fixture.fails();
    fixture.commit("tests/greets.rs", "fn greets() {}\n");
    fixture.ok(&["check", ME]);
    // RED failed once, but the current step is GREEN and it has no failed run.
    fixture.refused(&["retry"], "retry_not_needed");
    fixture.append("// BADFMT");
    fixture.fails();
    let before = fs::read(fixture.repo.join(".git/agentctl/state.json")).unwrap();
    fixture.refused(&["retry"], "owner_terminal_needed");
    let after = fs::read(fixture.repo.join(".git/agentctl/state.json")).unwrap();
    assert_eq!(before, after, "nothing changed without a terminal");
    assert_eq!(fixture.step(), "S1-T1-a:green");

    // A failed integration also takes a retry.
    fixture.commit("src/lib.rs", "// pass greets\n");
    fixture.ok(&["check", ME]);
    fixture.red("parts");
    fixture.append("// pass parts\n// BADCI");
    assert_eq!(fixture.fails()["next"]["step"], "epic:integrate");
    fixture.refused(&["retry"], "owner_terminal_needed");
}

#[test]
fn integration_failure_is_repaired_inside_the_plan() {
    let fixture = Fixture::planned("integration");
    fixture.red("greets");
    fixture.green("greets");
    fixture.red("parts");
    fixture.append("// pass parts\n// BADCI");
    let brief = fixture.fails()["next"].clone();
    assert_eq!(brief["step"], "epic:integrate");
    assert_eq!(brief["failure"]["check"], "ci");
    assert_eq!(brief["allowed_paths"], json!(["src/"]));
    fixture.commit("src/lib.rs", "// pass greets\n// pass parts\n");
    assert_eq!(fixture.ok(&["check", ME])["next"]["action"], "await_owner");
}

#[test]
fn a_regression_is_found_when_the_task_closes() {
    let fixture = Fixture::planned("regression");
    fixture.red("greets");
    fixture.append("// pass greets\n// BADALL");
    assert_eq!(fixture.fails()["next"]["failure"]["check"], "all_tests");
}

#[test]
fn only_a_named_risk_asks_for_one_test_designer_before_the_code() {
    let mut risky = plan();
    risky["stories"][0]["risks"] = json!(["authority_bypass"]);
    let fixture = Fixture::with_plan("designer", &risky);
    let held = fixture.ok(&["status"]);
    assert_eq!(held["next"]["reason"], "test_design_needed");
    assert_eq!(held["next"]["target"], "S1");
    fixture.refused(&["check", ME], "owner_decision_needed");
    fs::write(fixture.root.join("design.md"), "Try a forged approval.\n").unwrap();
    fixture.refused(&["advice", "S1", ME, "../design.md"], "not_independent");
    fixture.refused(
        &["advice", "S2", "codex:d", "../design.md"],
        "advice_not_needed",
    );
    let brief = fixture.ok(&["advice", "S1", "codex:d", "../design.md"])["next"].clone();
    assert_eq!(brief["step"], "S1-T1-a:red");
    assert_eq!(brief["test_design"], "Try a forged approval.\n");
    fixture.refused(
        &["advice", "S1", "codex:e", "../design.md"],
        "advice_not_needed",
    );
    assert_eq!(
        fixture.ok(&["status"])["allocations"]["test_designers"],
        json!(1)
    );
}

#[test]
fn an_open_question_asks_for_one_assessment_after_integration() {
    let mut open = plan();
    open["open_questions"] = json!(["Does the greeting belong to another service?"]);
    let fixture = Fixture::with_plan("assessment", &open);
    fs::write(fixture.root.join("answer.md"), "No.\n").unwrap();
    let assess = ["advice", "epic", "codex:a", "../answer.md"];
    fixture.refused(&assess, "advice_not_needed");
    fixture.red("greets");
    fixture.green("greets");
    fixture.red("parts");
    let held = fixture.green("parts");
    assert_eq!(held["next"]["reason"], "assessment_needed");
    fixture.refused(&["approve", &fixture.head()], "owner_decision_needed");
    assert_eq!(fixture.ok(&assess)["next"]["action"], "await_owner");
    // A later repair does not ask again.
    fixture.append("// more");
    assert_eq!(fixture.ok(&["check", ME])["next"]["action"], "await_owner");
    fixture.refused(&assess, "advice_not_needed");
    assert_eq!(
        fixture.ok(&["status"])["allocations"]["architecture_assessors"],
        json!(1)
    );
}

#[test]
fn approval_needs_a_terminal() {
    let fixture = Fixture::finished("no-terminal");
    fixture.refused(&["approve", &fixture.head()], "owner_terminal_needed");
    assert_eq!(
        fixture.ok(&["status"])["next"]["action"],
        "await_owner",
        "nothing was approved"
    );
}

/// Runs an owner command in a pseudo-terminal and types `answer`.
#[cfg(target_os = "macos")]
fn in_terminal(fixture: &Fixture, args: &[&str], answer: &str) {
    use std::io::Write;
    let mut child = fixture
        .command("script")
        .args(["-q", "/dev/null", env!("CARGO_BIN_EXE_agentctl"), "dev"])
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{answer}").unwrap();
    child.wait().unwrap();
}

#[cfg(target_os = "macos")]
#[test]
fn the_owner_decides_for_one_exact_revision() {
    let fixture = Fixture::finished("owner");
    let head = fixture.head();
    in_terminal(&fixture, &["approve", &head], "yes");
    assert_eq!(fixture.ok(&["status"])["next"]["action"], "await_owner");
    in_terminal(&fixture, &["approve", &head], &head[..12]);
    let approved = fixture.ok(&["status"]);
    assert_eq!(approved["next"]["action"], "owner_merge");
    assert_eq!(approved["next"]["revision"], head);
    fixture.append("// more");
    assert_eq!(fixture.step(), "epic:integrate");
}

#[cfg(target_os = "macos")]
#[test]
fn an_owner_retry_starts_the_subtask_again_at_red() {
    let fixture = Fixture::planned("retry");
    fixture.red("greets");
    for attempt in 0..3 {
        fixture.append(&format!("// BADFMT {attempt}"));
        fixture.fails();
    }
    in_terminal(&fixture, &["retry"], "S1-T1-a");
    let status = fixture.ok(&["status"]);
    assert_eq!(status["next"]["step"], "S1-T1-a:red");
    assert_eq!(status["runs"].as_array().unwrap().len(), 4, "history stays");
    // The owner can accept a corrected test now.
    fixture.write("src/lib.rs", "// base\n");
    fixture.commit("tests/greets.rs", "// corrected\nfn greets() {}\n");
    fixture.ok(&["check", ME]);
    assert_eq!(fixture.green("greets")["next"]["step"], "S2-T1-a:red");
}

#[cfg(target_os = "macos")]
#[test]
fn an_owner_retry_after_one_failed_green_starts_again_at_red() {
    let fixture = Fixture::planned("retry-early");
    fixture.red("greets");
    fixture.append("// BADFMT");
    assert_eq!(fixture.fails()["next"]["failure"]["attempts_left"], 2);
    in_terminal(&fixture, &["retry"], "S1-T1-a");
    assert_eq!(fixture.step(), "S1-T1-a:red");
    fixture.write("src/lib.rs", "// base\n");
    fixture.commit("tests/greets.rs", "// corrected\nfn greets() {}\n");
    fixture.ok(&["check", ME]);
    fixture.green("greets");
    fixture.red("parts");
    assert_eq!(fixture.green("parts")["next"]["action"], "await_owner");
}

#[test]
fn reopening_a_subtask_needs_a_passed_subtask_of_the_plan_and_a_terminal() {
    let fixture = Fixture::planned("reopen-gate");
    let state_file = fixture.repo.join(".git/agentctl/state.json");
    fixture.refused(&["retry", "S9"], "not_in_plan");
    let output = fixture.dev(&["retry", "S1-T1-a"]).output().unwrap();
    refusal(&output, "not_passed");
    assert!(String::from_utf8_lossy(&output.stderr).contains("agentctl dev retry"));
    fixture.red("greets");
    fixture.green("greets");
    fixture.refused(&["retry", "S2-T1-a"], "not_passed");
    fixture.refused(&["retry"], "retry_not_needed");
    let before = fs::read(&state_file).unwrap();
    fixture.refused(&["retry", "S1-T1-a"], "owner_terminal_needed");
    assert_eq!(before, fs::read(&state_file).unwrap(), "nothing changed");

    // The rules of an automatic plan do not say what a reopened step may change.
    let mut state: Value = serde_json::from_slice(&before).unwrap();
    for (field, value) in [
        ("autonomy", json!({"guard_candidates": []})),
        ("token_limit", json!(1000)),
    ] {
        let mut changed = state.clone();
        changed["plan"][field] = value;
        fs::write(&state_file, changed.to_string()).unwrap();
        fixture.refused(&["retry", "S1-T1-a"], "reopen_unsupported");
    }

    // `finish` keeps a record only after it saw the PR merged.
    state["approval"] = json!({"revision": fixture.head(), "at": 1});
    fs::write(&state_file, state.to_string()).unwrap();
    let history = fixture.repo.join(".git/agentctl/history");
    fs::create_dir_all(&history).unwrap();
    fs::write(
        history.join(format!("finish-{}.json", fixture.head())),
        "{}",
    )
    .unwrap();
    fixture.refused(&["retry", "S1-T1-a"], "already_merged");
}

#[cfg(target_os = "macos")]
#[test]
fn an_owner_reopen_voids_the_subtask_the_green_that_relies_on_it_and_the_approval() {
    let mut plan = plan();
    plan["stories"][0]["tasks"][0]["subtasks"][0]["paths"] = json!(["src/lib.rs"]);
    let fixture = Fixture::with_plan("reopen", &plan);
    fixture.red("greets");
    fixture.green("greets");
    fixture.red("parts");
    fixture.write("src/parts.rs", "// parts\n");
    assert_eq!(fixture.green("parts")["next"]["action"], "await_owner");
    let head = fixture.head();
    in_terminal(&fixture, &["approve", &head], &head[..12]);
    assert_eq!(fixture.ok(&["status"])["next"]["action"], "owner_merge");

    in_terminal(&fixture, &["retry", "S1-T1-a"], "S1-T1-a");
    let status = fixture.ok(&["status"]);
    assert_eq!(status["next"]["step"], "S1-T1-a:red", "{status}");
    assert_eq!(status["approval"], Value::Null);
    let void: Vec<(Value, Value, Value)> = status["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|run| {
            (
                run["target"].clone(),
                run["stage"].clone(),
                run["void"].clone(),
            )
        })
        .collect();
    let row = |target: &str, stage: &str, void: bool| (json!(target), json!(stage), json!(void));
    assert_eq!(
        void,
        vec![
            row("S1-T1-a", "red", true),
            row("S1-T1-a", "green", true),
            row("S2-T1-a", "red", false),
            row("S2-T1-a", "green", true),
            row("epic", "integrate", true),
        ],
        "history stays"
    );

    // RED again: the corrected test fails without its code. src/parts.rs was checked before.
    fixture.write("src/lib.rs", "// base\n// pass parts\n");
    fixture.commit("tests/greets.rs", "// corrected\nfn greets() {}\n");
    assert_eq!(fixture.ok(&["check", ME])["next"]["step"], "S1-T1-a:green");
    assert_eq!(fixture.green("greets")["next"]["step"], "S2-T1-a:green");
    fixture.refused(&["check", ME], "no_new_revision");
    fixture.git(&["commit", "-q", "--allow-empty", "-m", "check parts again"]);
    let done = fixture.ok(&["check", ME]);
    assert_eq!(done["next"]["action"], "await_owner", "{done}");
    assert_ne!(done["next"]["revision"], head.as_str());
}

#[test]
fn watch_checks_every_new_revision_until_the_owner_is_needed() {
    let fixture = Fixture::planned("watch");
    let out = fixture.root.join("watch.out");
    let mut child = fixture
        .dev(&["watch", ME])
        .stdout(fs::File::create(&out).unwrap())
        .spawn()
        .unwrap();
    let wait_for = |text: &str| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !fs::read_to_string(&out).unwrap().contains(text) {
            assert!(Instant::now() < deadline, "no {text}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    wait_for("S1-T1-a:red");
    fixture.commit("tests/greets.rs", "fn greets() {}\n");
    wait_for("S1-T1-a:green");
    fixture.append("// BADFMT");
    wait_for("\"check\": \"green_test\"");
    fixture.commit("src/lib.rs", "// pass greets\n");
    wait_for("S2-T1-a:red");
    fixture.commit("tests/parts.rs", "fn parts() {}\n");
    wait_for("S2-T1-a:green");
    fixture.append("// pass parts");
    wait_for("await_owner");
    assert!(child.wait().unwrap().success());
}

#[test]
fn a_real_crate_goes_from_epic_to_owner_decision() {
    let fixture = Fixture::new("real");
    fs::remove_file(fixture.root.join("bin/cargo")).unwrap();
    fixture.git(&["switch", "-q", "main"]);
    fixture.write(".gitignore", "/target/\n");
    write_executable(
        &fixture.repo.join("scripts/ci.sh"),
        "#!/bin/sh\nset -eu\ncargo fmt --all -- --check\ncargo test --locked\n",
    );
    let status = fixture
        .command("cargo")
        .args(["generate-lockfile", "--offline"])
        .status()
        .unwrap();
    assert!(status.success());
    fixture.commit("src/lib.rs", "");
    fixture.git(&["branch", "-q", "-f", "work"]);
    fixture.git(&["switch", "-q", "work"]);
    fs::write(
        fixture.root.join("epic.md"),
        "# Greeting\n\n## Acceptance\n- A1: greet returns hello\n\n## Out of scope\n- none\n",
    )
    .unwrap();
    fixture.ok(&["start", "../epic.md"]);
    fixture.ok(&["claim", ME]);
    fixture.submit(
        &json!({"stories": [{"id": "S1", "title": "Greet", "tasks": [
        {"id": "S1-T1", "title": "greet", "subtasks": [subtask("S1-T1-a", "A1", "greets")]}]}]}),
    );

    let test =
        "#[test]\nfn greets() {\n    assert_eq!(sample::greet(), \"hello\");\n}\n".to_owned();
    fixture.commit("tests/greets.rs", &test);
    let failure = fixture.fails()["next"]["failure"].clone();
    assert_eq!(failure["check"], "red_test", "a compile error is not RED");
    assert!(failure["excerpt"].to_string().contains("greet"));
    fixture.commit(
        "src/lib.rs",
        "pub fn greet() -> &'static str {\n    \"\"\n}\n",
    );
    assert_eq!(fixture.ok(&["check", ME])["next"]["step"], "S1-T1-a:green");
    fixture.commit(
        "src/lib.rs",
        "pub fn greet() -> &'static str {\n    return \"hello\";\n}\n",
    );
    assert_eq!(fixture.fails()["next"]["failure"]["check"], "clippy");
    fixture.commit(
        "src/lib.rs",
        "pub fn greet() -> &'static str { \"hello\" }\n",
    );
    let output = fixture
        .dev(&["check", ME])
        .env("TERM", "xterm-256color")
        .output()
        .unwrap();
    let failure = not_passed(&output)["next"]["failure"].clone();
    assert_eq!(failure["check"], "fmt");
    assert!(!failure["excerpt"].to_string().contains("\\u001b"));
    fixture.commit(
        "src/lib.rs",
        "pub fn greet() -> &'static str {\n    \"hello\"\n}\n",
    );
    assert_eq!(fixture.ok(&["check", ME])["next"]["action"], "await_owner");
}

fn strs(args: &[String]) -> Vec<&str> {
    args.iter().map(String::as_str).collect()
}

fn success(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Derives the plan of an Epic and returns it.
fn derive(name: &str, epic: &str) -> Value {
    let (fixture, _) = Fixture::derived(name, epic);
    fixture.ok(&["derive"])["plan"].clone()
}

/// Subtask ID, Story ID, Task ID and dependencies, in plan order.
fn outline(plan: &Value) -> Vec<(String, String, String, Vec<String>)> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let mut rows = Vec::new();
    for story in plan["stories"].as_array().unwrap() {
        for task in story["tasks"].as_array().unwrap() {
            for subtask in task["subtasks"].as_array().unwrap() {
                let after = subtask["depends_on"].as_array().unwrap();
                rows.push((
                    text(&subtask["id"]),
                    text(&story["id"]),
                    text(&task["id"]),
                    after.iter().map(text).collect(),
                ));
            }
        }
    }
    rows
}

const SLUG_EPIC: &str = "# Make slugs

Writers need stable links.

## Acceptance

### Plain titles
- A1: `slugify(\"Hello World\")` returns `hello-world`
- A2: `slugify(\"\")` returns an empty text
- A3 (keep): `greet` still returns `hello`

### Unique titles
- B1: `unique_slug(\"a\", taken)` adds `-2` to the result of `slugify` when it is taken
- B2: The limit is 64 characters (after B1)

## Scope
- src/slug.rs
- src/lib.rs

## Out of scope
- docs/
";

#[test]
fn an_epic_becomes_stories_tasks_and_subtasks_without_a_model() {
    let plan = derive("derive", SLUG_EPIC);
    let row = |id: &str, story: &str, task: &str, after: &[&str]| {
        let after = after.iter().map(|id| id.to_string()).collect();
        (id.to_owned(), story.to_owned(), task.to_owned(), after)
    };
    assert_eq!(
        outline(&plan),
        [
            row("ST.A1", "S.plain-titles", "T.plain-titles.slugify", &[]),
            row(
                "ST.A2",
                "S.plain-titles",
                "T.plain-titles.slugify",
                &["ST.A1"]
            ),
            row("ST.A3", "S.plain-titles", "T.plain-titles.greet", &[]),
            row(
                "ST.B1",
                "S.unique-titles",
                "T.unique-titles.unique-slug",
                &["ST.A1"]
            ),
            row("ST.B2", "S.unique-titles", "T.B2", &["ST.B1"]),
        ]
    );
    let first = &plan["stories"][0]["tasks"][0]["subtasks"][0];
    assert_eq!(first["covers"], json!(["A1"]));
    assert_eq!(first["test_file"], "tests/make_slugs_a1.rs");
    assert_eq!(first["tests"], json!(["make_slugs_a1"]));
    assert_eq!(first["paths"], json!(["src/slug.rs", "src/lib.rs"]));
    assert_eq!(first["keeps"], false);
    let kept = &plan["stories"][0]["tasks"][1]["subtasks"][0];
    assert_eq!(kept["keeps"], true);
    assert_eq!(kept["paths"], json!([]));
}

#[test]
fn derived_ids_do_not_depend_on_the_order_or_on_other_entries() {
    let before = outline(&derive("stable-1", SLUG_EPIC));
    let moved = SLUG_EPIC
        .replace(
            "- A2: `slugify(\"\")` returns an empty text\n",
            "- A9: `trim` removes spaces\n- A2: `slugify(\"\")` returns an empty text\n",
        )
        .replace("Writers need", "Readers need");
    let after = outline(&derive("stable-2", &moved));
    assert_eq!(after.len(), before.len() + 1);
    for row in &before {
        assert!(after.contains(row), "{row:?} changed: {after:?}");
    }
}

#[test]
fn varied_epics_give_usable_plans() {
    // No outcome headings, no code names and no Scope: one Story, one Task for each entry.
    let flat = derive("flat", EPIC);
    assert_eq!(outline(&flat)[0].1, "S.greeting");
    assert_eq!(outline(&flat)[1].2, "T.A2");
    assert_eq!(
        flat["stories"][0]["tasks"][0]["subtasks"][0]["paths"],
        json!(["src/"])
    );

    // Korean text has no ASCII name, so the IDs come from the acceptance IDs.
    let korean = "# \u{c778}\u{c0ac}\u{b9d0}\n\n## Acceptance\n### \u{ae30}\u{bcf8}\n- A1: `greet` \u{ac12}\n\n## Out of scope\n- none\n";
    let korean = derive("korean", korean);
    assert_eq!(outline(&korean)[0].1, "S.A1");
    assert_eq!(outline(&korean)[0].2, "T.A1.greet");
    let file = &korean["stories"][0]["tasks"][0]["subtasks"][0]["test_file"];
    assert!(file.as_str().unwrap().starts_with("tests/epic_"), "{file}");

    // Commands group by their leading words. A stated order wins over an inferred one.
    let commands = "# CLI\n\n## Acceptance\n- A1: `tool list` prints rows (after A2)\n- A2: `tool list --json` prints JSON\n- A3: `tool add` adds a row to `tool list`\n\n## Out of scope\n- none\n";
    let rows = outline(&derive("commands", commands));
    assert_eq!(rows[0].2, rows[1].2);
    assert_eq!(rows[0].3, ["ST.A2"]);
    assert!(rows[1].3.is_empty(), "no cycle: {rows:?}");
    assert_eq!(rows[2].3, ["ST.A1"]);

    // Stated risks and questions reach the plan.
    let risky = "# T\n\n## Acceptance\n### One\n- A1: x\n### Two\n- A2: y\n\n## Risks\n- A2: authority_bypass\n\n## Open questions\n- Who owns y?\n\n## Out of scope\n- none\n";
    let risky = derive("risky", risky);
    assert_eq!(risky["stories"][0]["risks"], json!([]));
    assert_eq!(risky["stories"][1]["risks"], json!(["authority_bypass"]));
    assert_eq!(risky["open_questions"], json!(["Who owns y?"]));
}

#[test]
fn an_epic_that_cannot_be_derived_is_refused() {
    let fixture = Fixture::new("underivable");
    let epic = |acceptance: &str, rest: &str| {
        format!("# T\n\n## Acceptance\n{acceptance}\n\n{rest}## Out of scope\n- docs/\n")
    };
    for text in [
        epic("### Empty\n### Full\n- A1: x", ""),
        epic("- A1: x", "## Risks\n- A1: hard\n\n"),
        epic("- A1: x", "## Risks\n- A7: authority_bypass\n\n"),
        epic("- A1: x", "## Scope\n- ../x\n\n"),
    ] {
        fs::write(fixture.root.join("bad.md"), text).unwrap();
        fixture.refused(&["start", "../bad.md"], "invalid_epic");
    }
    for (name, text) in [
        ("unknown", epic("- A1: x (after A9)", "")),
        ("cycle", epic("- A1: x (after A2)\n- A2: y (after A1)", "")),
        ("excluded", epic("- A1: x", "## Scope\n- docs/a.md\n\n")),
    ] {
        let fixture = Fixture::new(&format!("underivable-{name}"));
        fs::write(fixture.root.join("epic.md"), text).unwrap();
        fixture.ok(&["start", "../epic.md"]);
        fixture.refused(&["derive"], "invalid_plan");
        fixture.refused(&["dispatch", "x", "claude", "m", "high"], "no_plan");
    }
}

#[test]
fn a_kept_result_needs_a_passing_guard_test_and_no_code() {
    let epic = "# Keep\n\n## Acceptance\n- A1 (keep): old text\n- A2: new text\n\n## Out of scope\n- none\n";
    let (fixture, _) = Fixture::derived("keep", epic);
    let brief = fixture.ok(&["claim", ME])["next"].clone();
    assert_eq!(brief["action"], "write_guard_test");
    assert_eq!(brief["allowed_paths"], json!(["tests/keep_a1.rs"]));
    fixture.commit("tests/keep_a1.rs", "fn keep_a1() {}\n");
    assert_eq!(fixture.fails()["next"]["failure"]["check"], "green_test");
    fixture.append("// pass keep_a1");
    assert_eq!(fixture.fails()["next"]["failure"]["check"], "scope");

    // A plan cannot skip RED for a result that the Epic does not mark.
    let mut skip = plan();
    skip["stories"][0]["tasks"][0]["subtasks"][0]["keeps"] = json!(true);
    skip["stories"][0]["tasks"][0]["subtasks"][0]["paths"] = json!([]);
    let fixture = Fixture::new("keep-manual");
    fixture.ok(&["start", "../epic.md"]);
    fixture.ok(&["claim", ME]);
    fs::write(fixture.root.join("plan.json"), skip.to_string()).unwrap();
    fixture.refused(&["plan", ME, "../plan.json"], "invalid_plan");
}

#[test]
fn a_dispatched_worker_goes_from_start_to_await_owner_in_its_own_worktree() {
    let (fixture, args) = Fixture::derived("dispatch", SLUG_EPIC);
    let result = success(&fixture.as_terminal("term_me", &strs(&args), ""));
    assert_eq!(result["dispatch"]["dispatch_id"], "ctx_1");
    assert_eq!(result["dispatch"]["observed_model"], "model-x");
    assert_eq!(result["dispatch"]["state"], "verified");
    assert_eq!(result["next"]["implementer"], "orca:ctx_1");

    let log = fs::read_to_string(fixture.root.join("orca.log")).unwrap();
    let start = log.lines().find(|l| l.contains("worker-start")).unwrap();
    for part in [
        "--environment local",
        "--from term_me",
        "--worktree new-child",
        "--base-branch work",
        "--agent claude --model model-x --effort high",
        "--retry-request ",
        "--spec-file ",
    ] {
        assert!(start.contains(part), "no {part}: {start}");
    }
    let spec = fs::read_to_string(fixture.repo.join(".git/agentctl/spec.md")).unwrap();
    assert!(spec.contains("orca:<Dispatch ID>") && spec.contains("Writers need stable links."));
    assert!(!spec.contains("term_me"), "the spec forwards an identity");

    // Only the worker's own terminal acts for the worker.
    let worker = "orca:ctx_1";
    refusal(
        &fixture.as_terminal("term_me", &["check", worker], ""),
        "wrong_terminal",
    );
    fixture.refused(&["claim", worker], "wrong_terminal");
    fixture.refused(&["claim", ME], "claimed_by_another");

    // The worker calls the home state from its own worktree.
    let child = fixture.root.join("child");
    let commit = |path: &str, text: &str| {
        fs::create_dir_all(child.join(path).parent().unwrap()).unwrap();
        fs::write(child.join(path), text).unwrap();
        for args in [vec!["add", "-A"], vec!["commit", "-q", "-m", path]] {
            let status = fixture
                .command("git")
                .args(args)
                .current_dir(&child)
                .status();
            assert!(status.unwrap().success());
        }
    };
    let check = || {
        fixture
            .command(env!("CARGO_BIN_EXE_agentctl"))
            .current_dir(&child)
            .args(["dev", "-C", fixture.repo.to_str().unwrap(), "check", worker])
            .env("ORCA_TERMINAL_HANDLE", "term_child")
            .output()
            .unwrap()
    };
    let mut code = "// base\n// pass make_slugs_a3\n".to_owned();
    commit("tests/make_slugs_a1.rs", "fn make_slugs_a1() {}\n");
    success(&check());
    commit("src/lib.rs", "// BADLINT\n// pass make_slugs_a1\n");
    assert_eq!(not_passed(&check())["next"]["failure"]["check"], "clippy");
    for id in ["a1", "a2", "a3", "b1", "b2"] {
        let name = format!("make_slugs_{id}");
        if id != "a1" {
            commit(&format!("tests/{name}.rs"), &format!("fn {name}() {{}}\n"));
            success(&check());
        }
        if id != "a3" {
            code.push_str(&format!("// pass {name}\n"));
            commit("src/lib.rs", &code);
            success(&check());
        }
    }
    let status = fixture.ok(&["status"]);
    assert_eq!(status["next"]["action"], "await_owner", "{status}");
    assert_ne!(status["revision"], json!(fixture.head()));
    assert_eq!(status["branch"], "child");
    assert_eq!(status["allocations"]["agents_started_by_agentctl"], 1);
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
}

#[test]
fn a_repeated_dispatch_never_starts_a_second_worker() {
    let (fixture, args) = Fixture::derived("dispatch-twice", SLUG_EPIC);
    let first = success(&fixture.as_terminal("term_me", &strs(&args), ""));
    let again = success(&fixture.as_terminal("term_me", &strs(&args), ""));
    assert_eq!(first["dispatch"], again["dispatch"]);
    let mut other = strs(&args);
    other[3] = "model-z";
    refusal(
        &fixture.as_terminal("term_me", &other, ""),
        "dispatch_active",
    );
    assert_eq!(fixture.workers(), 1);
    let log = fs::read_to_string(fixture.root.join("orca.log")).unwrap();
    assert_eq!(
        log.lines().filter(|l| l.contains("worker-start")).count(),
        1
    );
}

#[test]
fn an_unknown_dispatch_is_looked_up_and_not_repeated() {
    // The worker started, but its receipt was lost. The same request ID finds it.
    let (fixture, args) = Fixture::derived("dispatch-lost", SLUG_EPIC);
    let args = strs(&args);
    refusal(
        &fixture.as_terminal("term_me", &args, "lost_after"),
        "dispatch_unknown",
    );
    let held = fixture.ok(&["status"]);
    assert_eq!(held["next"]["reason"], "dispatch_unverified");
    fixture.refused(&["claim", ME], "owner_decision_needed");
    let found = success(&fixture.as_terminal("term_me", &args, ""));
    assert_eq!(found["dispatch"]["state"], "verified");
    assert_eq!(fixture.workers(), 1);
    let log = fs::read_to_string(fixture.root.join("orca.log")).unwrap();
    let ids: Vec<&str> = log
        .lines()
        .filter_map(|line| line.split("--retry-request ").nth(1)?.split(' ').next())
        .collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(ids[0], ids[1], "a replay must keep its request ID");

    // Nothing is known. Absence is not proof, so no command repeats the start.
    let (fixture, args) = Fixture::derived("dispatch-absent", SLUG_EPIC);
    let args = strs(&args);
    for _ in 0..2 {
        refusal(
            &fixture.as_terminal("term_me", &args, "lost"),
            "dispatch_unknown",
        );
    }
    let log = fs::read_to_string(fixture.root.join("orca.log")).unwrap();
    assert_eq!(
        log.lines().filter(|l| l.contains("worker-start")).count(),
        1
    );
    fixture.refused(&["retry"], "owner_terminal_needed");
}

#[test]
fn a_worker_with_another_model_effort_or_worktree_gets_no_authority() {
    for mode in ["other_model", "other_effort", "same_worktree", "failed"] {
        let (fixture, args) = Fixture::derived(&format!("dispatch-{mode}"), SLUG_EPIC);
        refusal(
            &fixture.as_terminal("term_me", &strs(&args), mode),
            "dispatch_unverified",
        );
        let status = fixture.ok(&["status"]);
        assert_eq!(status["next"]["reason"], "dispatch_unverified", "{mode}");
        assert_eq!(status["allocations"]["implementers"], json!([]));
        assert_eq!(status["allocations"]["agents_started_by_agentctl"], 1);
        refusal(
            &fixture.as_terminal("term_child", &["check", "orca:ctx_1"], ""),
            "not_claimed",
        );
    }
}

#[test]
fn dispatch_needs_the_exact_plan_a_clean_base_and_the_own_terminal() {
    let (fixture, args) = Fixture::derived("dispatch-guards", SLUG_EPIC);
    let args = strs(&args);
    let with = |index: usize, value: &'static str| {
        let mut args = args.clone();
        args[index] = value;
        args
    };
    let run = |args: &[&str]| fixture.as_terminal("term_me", args, "");
    refusal(&run(&with(1, "0000")), "wrong_plan");
    refusal(&run(&with(3, "--on")), "invalid_input");
    refusal(&run(&with(2, "a b")), "invalid_input");
    fixture.refused(&args, "no_orca_terminal");
    let other_pane = fixture
        .dev(&args)
        .env("ORCA_TERMINAL_HANDLE", "term_me")
        .env("ORCA_PANE_KEY", "tab:other")
        .output()
        .unwrap();
    refusal(&other_pane, "no_orca_terminal");
    fixture.write("src/new.rs", "");
    refusal(&run(&args), "dirty_worktree");
    fs::remove_file(fixture.repo.join("src/new.rs")).unwrap();
    assert_eq!(fixture.workers(), 0);

    // A refusal without any effect leaves nothing to look up.
    refusal(
        &fixture.as_terminal("term_me", &args, "refused"),
        "dispatch_refused",
    );
    success(&run(&args));
    assert_eq!(fixture.workers(), 1);

    // Manual work keeps its owner.
    let (fixture, args) = Fixture::derived("dispatch-claimed", SLUG_EPIC);
    fixture.ok(&["claim", ME]);
    refusal(
        &fixture.as_terminal("term_me", &strs(&args), ""),
        "claimed_by_another",
    );
    fixture.refused(
        &["claim", "orca:ctx_9", "--take-over", ME],
        "invalid_identity",
    );
}

#[test]
fn cargo_diagnostics_preserve_passed_evidence() {
    let f = Fixture::finished("diagnostics");
    let before = f.ok(&["status"]);
    for command in ["status", "proposals"] {
        for (key, value, action, reason) in [
            (
                "STUB_NO_VERSION",
                "1",
                "restore_toolchain",
                "cargo_unavailable",
            ),
            (
                "STUB_VERSION",
                "2",
                "check_integration",
                "cargo_version_changed",
            ),
        ] {
            let output = success(&f.dev(&[command]).env(key, value).output().unwrap());
            let next = if command == "status" {
                &output["next"]
            } else {
                &output["workflow"]["next"]
            };
            assert_eq!(next["action"], action);
            assert_eq!(next["reason"], reason);
        }
    }
    assert_eq!(f.ok(&["status"]), before);
}

#[cfg(target_os = "macos")]
#[test]
fn close_keeps_history_without_approving_and_allows_reuse() {
    let f = Fixture::finished("archive");
    let head = f.head();
    f.refused(&["close", "bad"], "wrong_revision");
    f.refused(&["close", &head], "owner_terminal_needed");
    in_terminal(&f, &["close", &head], "wrong");
    let before = f.ok(&["status"]);
    let log = PathBuf::from(before["runs"][0]["checks"][0]["log"].as_str().unwrap());
    let bytes = fs::read(&log).unwrap();
    in_terminal(&f, &["close", &head], &head[..12]);
    f.refused(&["status"], "no_epic");
    let path = fs::read_dir(f.repo.join(".git/agentctl/history"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let old: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert!(old["approval"].is_null());
    assert_eq!(old["runs"], before["runs"]);
    fs::write(f.repo.join("../next.md"), EPIC.replace("Greeting", "Next")).unwrap();
    f.ok(&["start", "../next.md"]);
    f.refused(&["close", &head], "epic_not_ready");
    assert!(f.ok(&["status"])["runs"].as_array().unwrap().is_empty());
    assert_eq!(fs::read(log).unwrap(), bytes);
}

#[cfg(target_os = "macos")]
#[test]
fn a_closed_proposal_stays_closed_and_its_logs_survive_the_next_check() {
    let f = Fixture::new("proposal_archive");
    let doc = json!({"format":"agentctl.plan/v1","epic":{"id":"example","title":"Example","summary":"Example flow",
        "acceptance":[{"id":"A1","result":"hello"},{"id":"A2","result":"bye"}],
        "scope":["src/","tests/"],"out_of_scope":["docs/"]},"plan":plan()});
    fs::write(f.root.join("proposal.json"), doc.to_string()).unwrap();
    let imported = f.ok(&["import", "../proposal.json"]);
    let id = imported["id"].as_str().unwrap();
    in_terminal(
        &f,
        &["confirm", id, "--delegate", "bot:local", "decision-2"],
        &id[..12],
    );
    f.ok(&["claim", ME]);
    for name in ["greets", "parts"] {
        f.red(name);
        f.green(name);
    }
    let first = f.ok(&["status"]);
    let head = f.head();
    in_terminal(&f, &["approve", &head], &head[..12]);
    in_terminal(&f, &["close", &head], &head[..12]);
    assert_eq!(f.ok(&["proposal", id])["status"], "closed");
    f.refused(&["confirm", id], "already_closed");
    let old = fs::read_dir(f.repo.join(".git/agentctl/history"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let saved: Value = serde_json::from_slice(&fs::read(old).unwrap()).unwrap();
    assert_eq!(saved["approval"]["revision"], head);
    assert_eq!(saved["confirmation"]["authority"], "decision-2");
    f.ok(&["start", "../epic.md"]);
    f.ok(&["claim", ME]);
    let mut next = plan();
    next["stories"][0]["tasks"][0]["subtasks"][0] = subtask("S1-T1-a", "A1", "another");
    f.submit(&next);
    f.red("another");
    let log = &first["runs"][0]["checks"][0]["log"];
    assert_ne!(*log, f.ok(&["status"])["runs"][0]["checks"][0]["log"]);
    assert!(Path::new(log.as_str().unwrap()).is_file());
}

#[test]
fn a_tauri_app_uses_the_nested_app_and_its_real_check_contract() {
    let f = Fixture::new("tauri");
    f.git(&["rm", "-q", "Cargo.toml", "scripts/ci.sh"]);
    fs::create_dir_all(f.repo.join("scripts")).unwrap();
    f.write("src-tauri/Cargo.toml", "[package]\nname = \"demo-app\"\n");
    write_executable(
        &f.repo.join("scripts/check.sh"),
        "#!/bin/sh\n[ \"$1\" = app ] && ! grep -q BADCI src/lib.rs\n",
    );
    f.commit("src-tauri/src/lib.rs", "// start\n");
    fs::write(f.root.join("epic.md"),"# APP-7\n\n## Acceptance\n\n- A1: app opens\n\n## Scope\n\n- src-tauri/src/\n\n## Out of scope\n\n- web/\n").unwrap();
    f.ok(&["start", "../epic.md"]);
    let brief = f.ok(&["claim", ME]);
    assert_eq!(
        brief["next"]["template"]["stories"][0]["tasks"][0]["subtasks"][0]["test_file"],
        "src-tauri/tests/name.rs"
    );
    let mut p = plan();
    p["stories"].as_array_mut().unwrap().truncate(1);
    let sub = &mut p["stories"][0]["tasks"][0]["subtasks"][0];
    sub["paths"] = json!(["src-tauri/src/"]);
    fs::write(f.root.join("plan.json"), p.to_string()).unwrap();
    f.refused(&["plan", ME, "../plan.json"], "invalid_plan");
    p["stories"][0]["tasks"][0]["subtasks"][0]["test_file"] = json!("src-tauri/tests/greets.rs");
    f.submit(&p);
    let stub = CARGO
        .replace("file=tests/", "file=src-tauri/tests/")
        .replace("src/lib.rs", "src-tauri/src/lib.rs");
    write_executable(&f.root.join("bin/cargo"), &stub);
    f.commit("src-tauri/tests/greets.rs", "fn greets() {}\n");
    f.ok(&["check", ME]);
    f.commit("src-tauri/src/lib.rs", "// pass greets\n");
    assert_eq!(f.ok(&["check", ME])["next"]["action"], "await_owner");
    let status = f.ok(&["status"]);
    assert_eq!(status["profile"], "tauri-app");
    assert!(status["runs"][0]["finished_at"].is_number());
    assert_eq!(
        status["runs"][2]["checks"][0]["command"],
        "scripts/check.sh app"
    );
    for r in status["runs"].as_array().unwrap() {
        for c in r["checks"].as_array().unwrap() {
            let cmd = c["command"].as_str().unwrap();
            if cmd.starts_with("cargo ") {
                assert!(
                    cmd.contains("--manifest-path src-tauri/Cargo.toml"),
                    "{cmd}"
                );
                assert!(!cmd.contains("--all-features"));
            }
        }
    }
}

#[test]
fn the_tauri_profile_needs_both_tracked_files_and_no_root_crate() {
    // Without a tracked scripts/check.sh, the nested manifest selects nothing.
    let f = Fixture::new("not_tauri");
    f.git(&["rm", "-q", "Cargo.toml"]);
    f.commit("src-tauri/Cargo.toml", "[package]\nname = \"any\"\n");
    f.refused(&["start", "../epic.md"], "no_trusted_checks");
    // Any package name: only the tracked files select the profile.
    f.commit_script("scripts/check.sh", "#!/bin/sh\nexit 0\n");
    f.ok(&["start", "../epic.md"]);
    assert_eq!(f.ok(&["status"])["profile"], "tauri-app");

    // A Cargo package at the root keeps the Rust profile.
    let f = Fixture::new("root_crate_and_tauri");
    f.write("src-tauri/Cargo.toml", "[package]\nname = \"any\"\n");
    f.commit_script("scripts/check.sh", "#!/bin/sh\nexit 0\n");
    f.ok(&["start", "../epic.md"]);
    assert_eq!(f.ok(&["status"])["profile"], "rust");
}

/// A state from another build stops. It is not read as a Rust Epic.
#[test]
fn an_unknown_epic_field_stops_with_invalid_state() {
    let f = Fixture::new("unknown_epic_field");
    f.ok(&["start", "../epic.md"]);
    let file = f.repo.join(".git/agentctl/state.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    state["epic"]["retired_profile"] = json!(true);
    fs::write(&file, state.to_string()).unwrap();
    let out = f.dev(&["status"]).output().unwrap();
    refusal(&out, "invalid_state");
    let message = String::from_utf8_lossy(&out.stderr);
    assert!(message.contains("build that started it"), "{message}");
}

/// Without a current permit, a supervised step stops. The test shortens the wait.
#[test]
fn a_supervised_step_without_a_permit_stops_with_supervisor_required() {
    let f = Fixture::planned("no_permit");
    let file = f.repo.join(".git/agentctl/state.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    state["plan"]["token_limit"] = json!(1000);
    state["confirmation"] = json!({"proposal":"fixture","at":1});
    state["dispatches"] = json!([{"dispatch_id":"ctx_1","request":"r","plan_digest":"fixture","agent":"claude","model":"x","effort":"high","requested_by":"term_me","requested_at":1,"state":"verified","void":false}]);
    fs::write(&file, state.to_string()).unwrap();
    f.commit("tests/greets.rs", "fn greets() {}\n");
    let start = Instant::now();
    let out = f
        .dev(&["check", ME])
        .env("AGENTCTL_PERMIT_WAIT", "1")
        .output()
        .unwrap();
    refusal(&out, "supervisor_required");
    assert!(start.elapsed() < Duration::from_secs(20));
    assert!(f.cargo_log().is_empty());
}

/// A check runs from the base. A link can lead into code that a step changes, so only the
/// Git mode counts: a regular manifest and a `100755` script.
#[test]
fn checks_run_only_from_tracked_regular_files_and_executable_scripts() {
    let f = Fixture::new("check_modes");
    f.git(&["rm", "-q", "Cargo.toml"]);
    f.write("src-tauri/Cargo.toml", "[package]\nname = \"any\"\n");
    f.write("src-tauri/src/app-ci.sh", "");
    write_executable(
        &f.repo.join("src-tauri/src/app-ci.sh"),
        "#!/bin/sh\nexit 0\n",
    );
    std::os::unix::fs::symlink(
        "../src-tauri/src/app-ci.sh",
        f.repo.join("scripts/check.sh"),
    )
    .unwrap();
    f.commit("src-tauri/src/lib.rs", "// app\n");
    assert!(
        f.git(&["ls-files", "-s", "scripts/check.sh"])
            .starts_with("120000")
    );
    f.refused(&["start", "../epic.md"], "no_trusted_checks");
    fs::remove_file(f.repo.join("scripts/check.sh")).unwrap();
    f.commit("scripts/check.sh", "#!/bin/sh\nexit 0\n");
    f.refused(&["start", "../epic.md"], "no_trusted_checks");
    fs::remove_file(f.repo.join("scripts/check.sh")).unwrap();
    f.commit("scripts/check.sh/readme", "a directory\n");
    f.refused(&["start", "../epic.md"], "no_trusted_checks");
    fs::remove_dir_all(f.repo.join("scripts/check.sh")).unwrap();
    f.commit_script("scripts/check.sh", "#!/bin/sh\nexit 0\n");
    fs::remove_file(f.repo.join("src-tauri/Cargo.toml")).unwrap();
    std::os::unix::fs::symlink("src/Cargo.toml", f.repo.join("src-tauri/Cargo.toml")).unwrap();
    f.commit("src-tauri/src/Cargo.toml", "[package]\nname = \"any\"\n");
    f.refused(&["start", "../epic.md"], "no_trusted_checks");
    fs::remove_file(f.repo.join("src-tauri/Cargo.toml")).unwrap();
    f.commit("src-tauri/Cargo.toml", "[package]\nname = \"any\"\n");
    f.ok(&["start", "../epic.md"]);
    assert_eq!(f.ok(&["status"])["profile"], "tauri-app");

    // The Rust profile runs scripts/ci.sh directly: the same rule holds.
    let f = Fixture::new("ci_link");
    fs::remove_file(f.repo.join("scripts/ci.sh")).unwrap();
    write_executable(&f.repo.join("src/ci.sh"), "#!/bin/sh\nexit 0\n");
    std::os::unix::fs::symlink("../src/ci.sh", f.repo.join("scripts/ci.sh")).unwrap();
    f.commit("src/lib.rs", "// linked\n");
    f.refused(&["start", "../epic.md"], "no_trusted_checks");
    fs::remove_file(f.repo.join("scripts/ci.sh")).unwrap();
    f.commit("scripts/ci.sh", "#!/bin/sh\nexit 0\n");
    f.refused(&["start", "../epic.md"], "no_trusted_checks");
    f.commit_script("scripts/ci.sh", "#!/bin/sh\nexit 0\n");
    f.ok(&["start", "../epic.md"]);
    assert_eq!(f.ok(&["status"])["profile"], "rust");
}

#[test]
fn the_node_profile_needs_its_engine_and_check_scripts_and_yields_to_tauri() {
    let package = |scripts: Value| {
        json!({"name": "any-package", "engines": {"node": ">=22"}, "scripts": scripts}).to_string()
    };
    let f = Fixture::new("node_select");
    f.git(&["rm", "-q", "Cargo.toml"]);
    f.write("tsconfig.json", "{}\n");
    // `npm run check` and `npm test` are the checks, so both scripts must exist.
    f.commit("package.json", &package(json!({"test": "node --test"})));
    f.refused(&["start", "../epic.md"], "no_trusted_checks");
    f.commit("package.json", &package(json!({"check": "node -e 0"})));
    f.refused(&["start", "../epic.md"], "no_trusted_checks");
    // npm runs an empty script and exits 0, so it checks nothing.
    for (check, test) in [(" ", "node --test"), ("node -e 0", ""), ("", " \t")] {
        f.commit(
            "package.json",
            &package(json!({"check": check, "test": test})),
        );
        f.refused(&["start", "../epic.md"], "no_trusted_checks");
    }
    // A nested manifest without an executable scripts/check.sh is a Node package. Its Rust
    // code then has no check of its own.
    f.write("src-tauri/Cargo.toml", "[package]\nname = \"any\"\n");
    f.commit(
        "package.json",
        &package(json!({"check": "node -e 0", "test": "node --test"})),
    );
    f.commit("scripts/check.sh/readme", "a directory\n");
    f.ok(&["start", "../epic.md"]);
    assert_eq!(f.ok(&["status"])["profile"], "node");
    let f = Fixture::new("node_and_tauri");
    f.git(&["rm", "-q", "Cargo.toml"]);
    f.write("tsconfig.json", "{}\n");
    f.write("src-tauri/Cargo.toml", "[package]\nname = \"any\"\n");
    f.write(
        "package.json",
        &package(json!({"check": "node -e 0", "test": "node --test"})),
    );
    f.commit("src-tauri/src/lib.rs", "// no scripts/check.sh\n");
    f.ok(&["start", "../epic.md"]);
    assert_eq!(f.ok(&["status"])["profile"], "node");
    // A Tauri app with a root package.json is a Tauri app.
    let f = Fixture::new("tauri_and_node");
    f.git(&["rm", "-q", "Cargo.toml"]);
    f.write("tsconfig.json", "{}\n");
    f.write("src-tauri/Cargo.toml", "[package]\nname = \"any\"\n");
    f.write(
        "package.json",
        &package(json!({"check": "node -e 0", "test": "node --test"})),
    );
    f.commit_script("scripts/check.sh", "#!/bin/sh\nexit 0\n");
    f.ok(&["start", "../epic.md"]);
    assert_eq!(f.ok(&["status"])["profile"], "tauri-app");

    let f = Fixture::new("node_select_any_name");
    f.git(&["rm", "-q", "Cargo.toml"]);
    f.write("tsconfig.json", "{}\n");
    f.commit(
        "package.json",
        &package(json!({"check": "node -e 0", "test": "node --test"})),
    );
    f.ok(&["start", "../epic.md"]);
    assert_eq!(f.ok(&["status"])["profile"], "node");
}

#[test]
fn replacing_a_worker_needs_a_stopped_supervised_epic() {
    let f = Fixture::new("not-supervised");
    f.ok(&["start", "../epic.md"]);
    f.refused(
        &[
            "replace-stopped",
            "ctx_1",
            &"a".repeat(40),
            "bot:test",
            "decision",
        ],
        "replacement_refused",
    );
}

#[test]
fn guard_amendment_requires_a_supervised_dispatch() {
    let f = Fixture::new("guard-amendment");
    f.ok(&["start", "../epic.md"]);
    f.refused(
        &[
            "amend-guard",
            &"b".repeat(40),
            "ctx_1",
            "A1",
            &"a".repeat(40),
            "bot:test",
            "decision",
        ],
        "guard_refused",
    );
    assert_eq!(f.ok(&["status"])["next"]["action"], "claim");
}

#[test]
fn unapproved_work_cannot_be_deferred() {
    let f = Fixture::planned("no-autonomy");
    f.refused(&["defer", ME, "S1-T1-a", "device"], "defer_refused");
    assert_eq!(f.ok(&["status"])["next"]["step"], "S1-T1-a:red");
}

// Exercise the worker commands against a saved supervised checkpoint without
// starting an agent. The mock supervisor renews grants from committed state.
#[test]
fn an_independent_guard_can_run_during_a_device_outage() {
    let f = Fixture::new("device-defer");
    f.append("// pass parts");
    f.ok(&["start", "../epic.md"]);
    f.ok(&["claim", ME]);
    let mut p = plan();
    p["stories"][1]["depends_on"] = json!([]);
    f.submit(&p);
    let folder = f.repo.join(".git/agentctl");
    let file = folder.join("state.json");
    let mut state: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    state["plan"]["token_limit"] = json!(1000);
    state["plan"]["autonomy"] = json!({"guard_candidates":["S2-T1-a"]});
    state["confirmation"] = json!({"proposal":"fixture","at":1});
    state["dispatches"] = json!([{"dispatch_id":"ctx_1","request":"r","plan_digest":"fixture","agent":"claude","model":"x","effort":"high","requested_by":"term_me","requested_at":1,"state":"verified","void":false}]);
    fs::write(&file, state.to_string()).unwrap();
    let grant = |step: &str, runs: usize, epoch: usize| {
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        fs::write(folder.join("epic-permit.json"),json!({"plan":"fixture","dispatch":"ctx_1","tokens":1,"step":step,"runs":runs,"deferral_epoch":epoch,"at":at}).to_string()).unwrap();
    };
    let wait = |field: &str, value: Value| {
        let start = Instant::now();
        loop {
            let s: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            if s[field] == value || (field == "runs" && s[field].as_array().unwrap().len() == 1) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    grant("S1-T1-a:red", 0, 0);
    let mut child = f
        .dev(&["defer", ME, "S1-T1-a", "device"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    wait("deferral_epoch", json!(1));
    grant("S2-T1-a:red", 0, 0);
    std::thread::sleep(Duration::from_millis(350));
    assert!(child.try_wait().unwrap().is_none());
    grant("S2-T1-a:red", 0, 1);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let brief: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(brief["next"]["allowed_paths"], json!(["tests/parts.rs"]));
    assert_eq!(brief["next"]["guard_candidate"], true);
    f.commit("tests/parts.rs", "fn parts() {}\n");
    let check = f
        .dev(&["check", ME])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    wait("runs", Value::Null);
    grant("S1-T1-a:red", 1, 1);
    assert!(check.wait_with_output().unwrap().status.success());
    let status = f.ok(&["status"]);
    assert_eq!(status["runs"][0]["stage"], "green");
    assert_eq!(status["progress"]["done"], 1);
    assert_eq!(status["next"]["step"], "S1-T1-a:red");
    grant("S1-T1-a:red", 1, 1);
    assert_eq!(
        f.ok(&["defer", ME, "S1-T1-a", "device"])["next"]["reason"],
        "environment_blocked"
    );
    assert_eq!(f.ok(&["status"])["progress"]["done"], 1);
}

/// A Node package: package.json, Node 22 or later and no Cargo project.
/// Real `node` and `npm` run every check here.
#[test]
fn a_node_package_runs_exact_node_tests_and_its_own_checks() {
    const DIR: &str = "examples/echo";
    let f = Fixture::new("node");
    f.git(&["rm", "-q", "Cargo.toml", "scripts/ci.sh"]);
    let package = |engine: &str| {
        json!({"name": "demo-sdk", "type": "module", "engines": {"node": engine},
               "scripts": {"check": "node -e 0", "test": "node --test test/old.test.mjs"}})
        .to_string()
    };
    f.write("tsconfig.json", "{}\n");
    f.write(
        "test/old.test.mjs",
        "import test from 'node:test';\ntest('old', () => {});\n",
    );
    f.commit("package.json", &package(">=20"));
    fs::write(
        f.root.join("epic.md"),
        format!("# Echo\n\n## Acceptance\n\n- A1: reply\n\n## Scope\n\n- {DIR}/\n\n## Out of scope\n\n- none\n"),
    )
    .unwrap();
    f.refused(&["start", "../epic.md"], "no_trusted_checks");
    f.commit("package.json", &package(">=22"));
    f.ok(&["start", "../epic.md"]);
    let brief = f.ok(&["claim", ME]);
    let template = &brief["next"]["template"]["stories"][0]["tasks"][0]["subtasks"][0];
    assert!(
        template["test_file"]
            .as_str()
            .unwrap()
            .ends_with(".test.mjs")
    );

    let mut p = json!({"stories": [{"id": "S1", "title": "connect", "tasks": [
        {"id": "T1", "title": "connect", "subtasks": [subtask("U1", "A1", "echo_reply")]}]}]});
    let sub = &mut p["stories"][0]["tasks"][0]["subtasks"][0];
    sub["paths"] = json!(["package.json"]);
    sub["test_file"] = json!(format!("{DIR}/reply.test.mjs"));
    fs::write(f.root.join("plan.json"), p.to_string()).unwrap();
    f.refused(&["plan", ME, "../plan.json"], "invalid_plan");
    // Naming a test file in `paths` would let GREEN change it. A directory does not.
    p["stories"][0]["tasks"][0]["subtasks"][0]["paths"] =
        json!([format!("{DIR}/"), format!("{DIR}/reply.test.mjs")]);
    fs::write(f.root.join("plan.json"), p.to_string()).unwrap();
    f.refused(&["plan", ME, "../plan.json"], "invalid_plan");
    p["stories"][0]["tasks"][0]["subtasks"][0]["paths"] = json!([format!("{DIR}/")]);
    f.submit(&p);

    let test = format!("{DIR}/reply.test.mjs");
    let body = |source: &str| {
        format!(
            "import test from 'node:test';\nimport assert from 'node:assert/strict';\n\
             {source}\ntest('echo_reply', async () => {{\n\
             const {{ reply }} = await import('./echo.mjs');\n\
             assert.equal(reply(), 'approved');\n}});\n"
        )
    };
    // A missing module is not an assertion: RED needs a failing assertion.
    f.commit(&test, &body(""));
    let failure = f.fails()["next"]["failure"].clone();
    assert_eq!(failure["check"], "red_test", "{failure}");
    f.commit(
        &format!("{DIR}/echo.mjs"),
        "export const reply = () => 'pending';\n",
    );
    assert_eq!(f.ok(&["check", ME])["next"]["action"], "implement");

    // GREEN may not touch the test, even inside its own paths.
    f.commit(&test, &body("// changed"));
    assert_eq!(f.fails()["next"]["failure"]["check"], "scope");
    f.commit(&test, &body(""));
    f.commit(
        &format!("{DIR}/echo.mjs"),
        "export const reply = () => 'approved';\n",
    );
    assert_eq!(f.ok(&["check", ME])["next"]["action"], "await_owner");

    let status = f.ok(&["status"]);
    assert_eq!(status["profile"], "node");
    let commands: Vec<&str> = status["runs"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|r| r["checks"].as_array().unwrap())
        .map(|c| c["command"].as_str().unwrap())
        .collect();
    for expected in [
        format!("node --test --test-reporter=tap --test-name-pattern=^echo_reply$ {test}"),
        "npm run check".into(),
        "npm test".into(),
        format!("node --test --test-reporter=tap {test}"),
    ] {
        assert!(
            commands.contains(&expected.as_str()),
            "{expected}: {commands:?}"
        );
    }
    assert!(
        !commands.iter().any(|c| c.starts_with("cargo")),
        "{commands:?}"
    );
    assert!(f.cargo_log().is_empty());

    // Recovery names the tool of this profile.
    let node = f.root.join("bin/node");
    write_executable(&node, "#!/bin/sh\nexit 1\n");
    let then = f.ok(&["status"])["next"]["then"].to_string();
    assert!(then.contains("node --version"), "{then}");
    let refused = f.dev(&["check", ME]).output().unwrap();
    assert!(String::from_utf8_lossy(&refused.stderr).contains("node --version"));
    write_executable(&node, "#!/bin/sh\necho v0.0.1\n");
    let then = f.ok(&["status"])["next"]["then"].to_string();
    assert!(then.contains("Node version"), "{then}");
    fs::remove_file(node).unwrap();
}

// A ticket of the configured folder becomes the Epic of a start: its ID and title, and one
// acceptance item for each item of its acceptance list.
#[test]
fn a_ticket_becomes_the_epic_of_a_start() {
    let fixture = Fixture::new("ticket");
    let tickets = fixture.root.join("tickets");
    fs::create_dir_all(tickets.join("demo")).unwrap();
    let config = fixture.root.join("config.json");
    fs::write(&config, json!({"tickets": {"root": tickets}}).to_string()).unwrap();
    let file = |id: &str| tickets.join("demo").join(format!("{id}.md"));
    let ticket = |id: &str, body: &str| {
        let head = format!(
            "---\nid: \"{id}\"\ntitle: \"Greeting of a user\"\nstate: \"backlog\"\n\
             created_at: \"2026-01-01T00:00:00Z\"\n---\n"
        );
        fs::write(file(id), head + body).unwrap();
    };
    ticket(
        "DEMO-1",
        "## 🎯 배경 · 목표\n\nUsers want a greeting.\n\n## ✅ 인수 조건\n\n\
         - [ ] `greet` returns hello\n  with a second line of detail\n- [x] `part` returns bye\n\
         * [ ] the text has no space at its end\n\n```\n## ✅ 인수 조건\n- [ ] a line inside fenced code\n```\n\n\
         ## 🚫 범위 밖\n\n- [ ] the web page\n\n## Comments\n\n\
         ### 2026-01-02T00:00:00Z · agent\n\n## ✅ 인수 조건\n\n- [ ] a line of a comment\n",
    );
    ticket("DEMO-2", "## ✅ 인수 조건\n\nText without a list.\n");
    let before = fs::read(file("DEMO-1")).unwrap();
    let dev = |args: &[&str]| {
        let mut command = fixture.dev(args);
        command.env("AGENTCTL_CONFIG", &config);
        command.output().unwrap()
    };

    // A refused start stores nothing.
    for (args, code) in [
        (vec!["start", "--ticket", "DEMO-2"], "invalid_ticket"),
        (vec!["start", "--ticket", "DEMO-9"], "not_found"),
        (vec!["start", "--ticket", "demo-1"], "invalid_usage"),
        (
            vec!["start", "--ticket", "DEMO-1", "--scope"],
            "invalid_usage",
        ),
        (
            vec!["start", "--ticket", "DEMO-1", "--scope", "src/\n## Risks"],
            "invalid_usage",
        ),
        (
            vec!["start", "--ticket", "DEMO-1", "--limit", "1"],
            "invalid_usage",
        ),
        // The Epic keeps the path rule of a written Epic.
        (
            vec!["start", "--ticket", "DEMO-1", "--scope", "../other"],
            "invalid_epic",
        ),
    ] {
        refusal(&dev(&args), code);
    }
    let missing = fixture.root.join("none.json");
    let output = fixture
        .dev(&["start", "--ticket", "DEMO-1"])
        .env("AGENTCTL_CONFIG", &missing)
        .output()
        .unwrap();
    refusal(&output, "not_configured");
    fixture.refused(&["status"], "no_epic");

    let started = dev(&["start", "--ticket", "DEMO-1", "--scope", "src/lib.rs"]);
    assert_eq!(started.status.code(), Some(0), "{started:?}");
    assert_eq!(fixture.ok(&["status"])["epic"], "DEMO-1 Greeting of a user");
    assert_eq!(
        fixture.ok(&["claim", ME])["next"]["epic"],
        "# DEMO-1 Greeting of a user\n\n## Acceptance\n\n- A1: `greet` returns hello\n\
         - A2 (keep): `part` returns bye\n- A3: the text has no space at its end\n\n\
         ## Scope\n\n- src/lib.rs\n\n## Out of scope\n\n- none\n"
    );
    // The same start again is the same Epic, and the rules of the plan take it.
    assert_eq!(
        dev(&["start", "--ticket", "DEMO-1", "--scope", "src/lib.rs"])
            .status
            .code(),
        Some(0)
    );
    fixture.ok(&["derive"]);
    let work = fixture.ok(&["status"])["work"].clone();
    let covers: Vec<&Value> = work
        .as_array()
        .unwrap()
        .iter()
        .map(|unit| &unit["covers"])
        .collect();
    assert_eq!(covers, [&json!(["A1"]), &json!(["A2"]), &json!(["A3"])]);
    // The start reads the ticket and writes nothing to the folder.
    assert_eq!(fs::read(file("DEMO-1")).unwrap(), before);
}
