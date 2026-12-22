//! Plans from another author: file import and the local MCP server share one validation and
//! one store. Every client is a separate process. The `orca` here is a stub, so no test
//! starts an agent.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const SAMPLE: &str = include_str!("../examples/plan-v1.ko.json");
const SCHEMA: &str = include_str!("../schemas/agentctl-plan-v1.schema.json");

// Answers like Orca 1.4.271 for one start and creates a real worktree for it.
const ORCA: &str = r#"#!/bin/sh
echo "$*" >> "$STUB/orca.log"
home=$(git rev-parse --show-toplevel)
case "$1 $2" in
  "terminal show")
    echo "{\"result\":{\"terminal\":{\"handle\":\"$4\",\"connected\":true,\"worktreePath\":\"$home\",\"executionHostId\":\"local\",\"tabId\":\"tab\",\"leafId\":\"leaf\"}}}" ;;
  "orchestration worker-start")
    git worktree add -q -b child "$STUB/child" HEAD
    echo '{"result":{"state":"ready","dispatchId":"ctx_1","taskId":"task_1","runId":"run_1"}}' ;;
  "orchestration worker-show")
    echo "{\"result\":{\"dispatch\":{\"id\":\"ctx_1\",\"taskId\":\"task_1\",\"hostScope\":{\"kind\":\"local\"}},\"worker\":{\"state\":\"ready\",\"startOptions\":{\"launch\":{\"effective\":{\"agent\":\"claude\",\"model\":\"model-x\",\"effort\":\"high\"}}}},\"projection\":{\"provider\":{\"model\":\"model-x\"},\"stage\":{\"activity\":\"working\"}},\"terminal\":{\"handle\":\"term_child\",\"worktreePath\":\"$STUB/child\"}}}" ;;
  *) exit 8 ;;
esac
"#;

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("plan-{name}"));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        fs::create_dir_all(repo.join("scripts")).unwrap();
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::write(root.join("bin/orca"), ORCA).unwrap();
        fs::set_permissions(root.join("bin/orca"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(repo.join("Cargo.toml"), "").unwrap();
        fs::write(repo.join("scripts/ci.sh"), "").unwrap();
        fs::set_permissions(
            repo.join("scripts/ci.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        fs::write(root.join("plan.json"), SAMPLE).unwrap();
        let fixture = Self { root, repo };
        fixture.git(&["init", "-q", "-b", "work"]);
        fixture.commit();
        fixture
    }

    /// A Tauri app: a nested manifest and an executable scripts/check.sh.
    fn app(name: &str) -> Self {
        let f = Self::new(name);
        f.git(&["rm", "-q", "Cargo.toml"]);
        fs::create_dir_all(f.repo.join("src-tauri")).unwrap();
        fs::write(
            f.repo.join("src-tauri/Cargo.toml"),
            "[package]\nname = \"demo-app\"\n",
        )
        .unwrap();
        let script = f.repo.join("scripts/check.sh");
        fs::write(&script, "").unwrap();
        fs::set_permissions(script, fs::Permissions::from_mode(0o755)).unwrap();
        f.commit();
        f
    }

    /// A Node package for Node 22 or later.
    fn node(name: &str) -> Self {
        let f = Self::new(name);
        f.git(&["rm", "-q", "Cargo.toml", "scripts/ci.sh"]);
        let package = r#"{"name": "demo-sdk", "engines": {"node": ">=22"},
            "scripts": {"check": "node -e 0", "test": "node --test"}}"#;
        fs::write(f.repo.join("package.json"), package).unwrap();
        fs::write(f.repo.join("tsconfig.json"), "{}").unwrap();
        f.commit();
        f
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        let path = std::env::var("PATH").unwrap();
        command
            .current_dir(&self.repo)
            .stdin(Stdio::null())
            .env("PATH", format!("{}/bin:{path}", self.root.display()))
            .env("STUB", &self.root)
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

    fn commit(&self) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", "change"]);
    }

    fn dev(&self, args: &[&str]) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_agentctl"));
        command.arg("dev").args(args);
        command
    }

    fn ok(&self, args: &[&str]) -> Value {
        success(&self.dev(args).output().unwrap())
    }

    fn refused(&self, args: &[&str], code: &str) -> String {
        refusal(&self.dev(args).output().unwrap(), code)
    }

    fn import(&self, plan: &Value) -> Output {
        fs::write(self.root.join("other.json"), plan.to_string()).unwrap();
        self.dev(&["import", "../other.json"]).output().unwrap()
    }

    /// Confirms a proposal in a pseudo-terminal, as the owner does. Returns what it showed.
    fn confirm(&self, id: &str) -> String {
        let mut child = self
            .command("script")
            .args([
                "-q",
                "/dev/null",
                env!("CARGO_BIN_EXE_agentctl"),
                "dev",
                "confirm",
                id,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (mut stdin, mut stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let (mut shown, mut byte) = (Vec::new(), [0]);
        while !shown.ends_with(b"to confirm: ") {
            stdout.read_exact(&mut byte).expect("a question");
            shown.push(byte[0]);
        }
        writeln!(stdin, "{}", &id[..12]).unwrap();
        stdout.read_to_end(&mut shown).unwrap();
        child.wait().unwrap();
        String::from_utf8_lossy(&shown).into_owned()
    }

    /// One complete MCP client session in its own server process.
    fn mcp(&self, method: &str, params: Value) -> Value {
        let mut child = self
            .command(env!("CARGO_BIN_EXE_agentctl"))
            .args(["mcp", "--stdio", "--worktree"])
            .arg(&self.repo)
            // The worktree comes from the local configuration, not from the caller's place.
            .current_dir("/")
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
            json!({"jsonrpc": "2.0", "id": 2, "method": method, "params": params}),
        ] {
            writeln!(stdin, "{message}").unwrap();
        }
        drop(stdin);
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let last = output
            .stdout
            .trim_ascii_end()
            .rsplit(|b| *b == b'\n')
            .next();
        serde_json::from_slice(last.unwrap()).unwrap()
    }

    /// The structured result of one tool call, and whether it is an error.
    fn tool(&self, name: &str, arguments: Value) -> (Value, bool) {
        let reply = self.mcp("tools/call", json!({"name": name, "arguments": arguments}));
        let result = &reply["result"];
        let text = result["content"][0]["text"]
            .as_str()
            .expect("a tool result");
        let text: Value = serde_json::from_str(text).unwrap();
        assert_eq!(text, result["structuredContent"]);
        (text, result["isError"].as_bool().unwrap())
    }

    fn stored(&self) -> usize {
        let status = self.ok(&["proposals"]);
        status["proposals"].as_array().unwrap().len()
    }
}

fn success(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refusal(output: &Output, code: &str) -> String {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], code, "{error}");
    error["message"].as_str().unwrap().to_owned()
}

fn sample() -> Value {
    serde_json::from_str(SAMPLE).unwrap()
}

#[test]
fn one_client_submits_a_korean_plan_and_another_reads_it_by_id() {
    let fixture = Fixture::new("shared");
    // A preview stores nothing.
    let preview = fixture.ok(&["preview", "../plan.json"]);
    assert_eq!(fixture.stored(), 0);

    let (submitted, error) = fixture.tool("submit_plan_proposal", sample());
    assert!(!error, "{submitted}");
    let id = submitted["id"].as_str().unwrap();
    assert_eq!(submitted["status"], "proposed");
    assert_eq!(submitted["submitted_via"], "local_mcp");
    assert_eq!(submitted["base"], fixture.git(&["rev-parse", "HEAD"]));
    assert_eq!(preview["id"], id);
    assert_eq!(preview["document"], submitted["document"]);
    assert_eq!(
        submitted["order"],
        json!(["S1-T1-a", "S1-T1-b", "S1-T1-c", "S2-T1-a", "S3-T1-a"])
    );

    // Another CLI process and another MCP process read the same record.
    let read = fixture.ok(&["proposal", id]);
    assert_eq!(read, submitted);
    assert_eq!(read["document"]["epic"], {
        let mut epic = sample()["epic"].clone();
        for entry in epic["acceptance"].as_array_mut().unwrap() {
            entry["keep"] = json!(entry["keep"] == true);
        }
        epic
    });
    let again = fixture.tool("get_plan_proposal", json!({"id": id}));
    assert_eq!(again, (read, false));
    let (status, _) = fixture.tool("get_development_status", json!({}));
    assert_eq!(status, fixture.ok(&["proposals"]));
    assert_eq!(status["proposals"][0]["id"], id);
    assert_eq!(status["workflow"], Value::Null, "a proposal starts no work");
    fixture.refused(&["status"], "no_epic");
    assert_eq!(fixture.git(&["status", "--porcelain"]), "");
    assert!(!fixture.root.join("orca.log").exists());

    let (unknown, error) = fixture.tool("get_plan_proposal", json!({"id": "0".repeat(40)}));
    assert!(error);
    assert_eq!(unknown["code"], "unknown_proposal");
    fixture.refused(&["proposal", &id[..12]], "unknown_proposal");
}

#[test]
fn the_same_plan_is_refused_until_the_revision_changes() {
    let fixture = Fixture::new("duplicate");
    let first = fixture.ok(&["import", "../plan.json"]);
    let id = first["id"].as_str().unwrap();
    assert_eq!(first["submitted_via"], "cli_file");
    let message = fixture.refused(&["import", "../plan.json"], "duplicate_proposal");
    assert!(message.contains(id), "{message}");
    let (error, _) = fixture.tool("submit_plan_proposal", sample());
    assert_eq!(error["code"], "duplicate_proposal");
    assert_eq!(fixture.stored(), 1);

    fixture.commit();
    assert_eq!(fixture.ok(&["proposal", id])["status"], "stale");
    fixture.refused(&["confirm", id], "stale_proposal");
    let renewed = fixture.ok(&["import", "../plan.json"]);
    assert_eq!(renewed["id"], id, "the ID depends only on the content");
    assert_eq!(renewed["status"], "proposed");
    assert_eq!(fixture.stored(), 1);

    // One client cannot fill the disk.
    for number in 1..32 {
        let mut plan = sample();
        plan["epic"]["title"] = json!(format!("제목 {number}"));
        success(&fixture.import(&plan));
    }
    let mut plan = sample();
    plan["epic"]["title"] = json!("하나 더");
    refusal(&fixture.import(&plan), "too_many_proposals");
}

#[test]
fn both_entry_points_refuse_the_same_invalid_plans() {
    let fixture = Fixture::new("invalid");
    let subtask = "/plan/stories/0/tasks/0/subtasks/0";
    let cases: [(&str, Value, &str, &str); 19] = [
        (
            "/format",
            json!("agentctl.plan/v2"),
            "unsupported_format",
            "agentctl.plan/v1",
        ),
        ("/epic/acceptance", json!([]), "invalid_plan", "acceptance"),
        ("/epic/scope", json!([]), "invalid_plan", "scope"),
        ("/epic/scope", json!(["/etc"]), "invalid_plan", "/etc"),
        ("/epic/acceptance/1/id", json!("A1"), "invalid_plan", "A1"),
        (
            "/epic/title",
            json!("x\n## Scope"),
            "invalid_plan",
            "/epic/title",
        ),
        (
            "/epic/summary",
            json!("a\u{e0041}b"),
            "invalid_plan",
            "/epic/summary",
        ),
        (
            "/epic/summary",
            json!("a \u{202e}b"),
            "invalid_plan",
            "/epic/summary",
        ),
        ("/epic/id", json!("S1"), "invalid_plan", "S1"),
        (
            "/plan/stories/0/title",
            json!(" "),
            "invalid_plan",
            "/plan/stories/0/title",
        ),
        (
            "/plan/stories/0/risks",
            json!(["none"]),
            "invalid_plan",
            "none",
        ),
        (
            "/plan/stories/0/depends_on",
            json!(["S2"]),
            "invalid_plan",
            "cycle",
        ),
        (
            "/plan/stories/1/depends_on",
            json!(["EPIC-GREETING"]),
            "invalid_plan",
            "EPIC-GREETING",
        ),
        ("/paths", json!(["../other"]), "invalid_plan", "../other"),
        (
            "/paths",
            json!(["scripts/ci.sh"]),
            "invalid_plan",
            "scripts/ci.sh",
        ),
        (
            "/paths",
            json!(["Cargo.toml"]),
            "invalid_plan",
            "Cargo.toml",
        ),
        ("/paths", json!(["build.rs"]), "invalid_plan", "scope"),
        ("/covers", json!(["A9"]), "invalid_plan", "A9"),
        ("/tests", json!(["a; rm -rf"]), "invalid_plan", "S1-T1-a"),
    ];
    for (pointer, value, code, names) in cases {
        let mut plan = sample();
        let place = match plan.pointer(pointer) {
            Some(_) => pointer.to_owned(),
            None => format!("{subtask}{pointer}"),
        };
        *plan.pointer_mut(&place).unwrap() = value;
        let message = refusal(&fixture.import(&plan), code);
        assert!(message.contains(names), "{place}: {message}");
        let (error, is_error) = fixture.tool("submit_plan_proposal", plan);
        assert!(is_error);
        assert_eq!(error["code"], code, "{place}");
        assert!(
            error["message"].as_str().unwrap().contains(names),
            "{error}"
        );
    }
    fs::write(fixture.root.join("plan.json"), "```json\n{}\n```").unwrap();
    fixture.refused(&["preview", "../plan.json"], "invalid_plan");
    assert_eq!(fixture.stored(), 0);
}

/// Walks the schema and the sample together. The schema and the validation must agree about
/// required and unknown fields.
fn objects(schema: &Value, sample: &Value, place: &str, found: &mut Vec<(String, Value)>) {
    if let Some(fields) = sample.as_object() {
        found.push((place.to_owned(), schema.clone()));
        for (name, value) in fields {
            let schema = &schema["properties"][name];
            assert!(schema.is_object(), "{place}/{name} is not in the schema");
            objects(schema, value, &format!("{place}/{name}"), found);
        }
    }
    for (index, value) in sample.as_array().into_iter().flatten().enumerate() {
        objects(&schema["items"], value, &format!("{place}/{index}"), found);
    }
}

#[test]
fn the_published_schema_agrees_with_the_validation() {
    let fixture = Fixture::new("schema");
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    let tools = fixture.mcp("tools/list", json!({}))["result"]["tools"].clone();
    let names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "submit_plan_proposal",
            "get_plan_proposal",
            "get_development_status"
        ],
        "no tool confirms, dispatches, approves or runs a command"
    );
    assert_eq!(tools[0]["inputSchema"], schema);
    assert_eq!(tools[0]["annotations"]["readOnlyHint"], false);

    let mut found = Vec::new();
    objects(&schema, &sample(), "", &mut found);
    let mut seen = std::collections::BTreeSet::new();
    for (place, schema) in found {
        // One object of each kind is enough.
        let kind: String = place.chars().filter(|c| !c.is_ascii_digit()).collect();
        if !seen.insert(kind) {
            continue;
        }
        assert_eq!(schema["additionalProperties"], false, "{place}");
        let mut plan = sample();
        plan.pointer_mut(&place).unwrap()["command"] = json!("rm -rf /");
        refusal(&fixture.import(&plan), "invalid_plan");
        for name in schema["required"].as_array().unwrap() {
            let mut plan = sample();
            let object = plan.pointer_mut(&place).unwrap().as_object_mut().unwrap();
            object.remove(name.as_str().unwrap()).unwrap();
            let code = if name == "format" {
                "unsupported_format"
            } else {
                "invalid_plan"
            };
            refusal(&fixture.import(&plan), code);
        }
    }
    assert_eq!(seen.len(), 7);
    assert_eq!(fixture.stored(), 0);
}

#[test]
fn no_client_without_a_terminal_confirms_or_dispatches() {
    let fixture = Fixture::new("authority");
    let id = fixture.ok(&["import", "../plan.json"])["id"].clone();
    let id = id.as_str().unwrap();
    fixture.refused(&["confirm", id], "owner_terminal_needed");
    fixture.refused(&["dispatch", id, "claude", "model-x", "high"], "no_epic");
    for name in ["confirm", "dispatch", "approve", "get_workflow_status"] {
        let reply = fixture.mcp("tools/call", json!({"name": name, "arguments": {"id": id}}));
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
    }
    let (error, _) = fixture.tool(
        "get_plan_proposal",
        json!({"id": id, "path": "/etc/passwd"}),
    );
    assert_eq!(error["code"], "invalid_arguments");
    let (error, _) = fixture.tool("get_development_status", json!({"worktree": "/"}));
    assert_eq!(error["code"], "invalid_arguments");
    assert_eq!(fixture.ok(&["proposals"])["workflow"], Value::Null);

    let outside = fixture
        .command(env!("CARGO_BIN_EXE_agentctl"))
        .args(["mcp", "--stdio", "--worktree", "/"])
        .output()
        .unwrap();
    refusal(&outside, "no_git_worktree");
}

#[cfg(target_os = "macos")]
#[test]
fn the_user_confirms_one_exact_plan_and_the_existing_dispatch_takes_it() {
    let confirm_as = |fixture: &Fixture, id: &str, answer: &str, extra: &[&str]| {
        let mut child = fixture
            .command("script")
            .args([
                "-q",
                "/dev/null",
                env!("CARGO_BIN_EXE_agentctl"),
                "dev",
                "confirm",
                id,
            ])
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // `script` drops an answer that comes before the question.
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let (mut shown, mut byte) = (Vec::new(), [0]);
        while !shown.ends_with(b"to confirm: ") {
            stdout.read_exact(&mut byte).expect("a question");
            shown.push(byte[0]);
        }
        writeln!(stdin, "{answer}").unwrap();
        stdout.read_to_end(&mut shown).unwrap();
        child.wait().unwrap();
        String::from_utf8(shown).unwrap()
    };
    let confirm = |f: &Fixture, id: &str, answer: &str| confirm_as(f, id, answer, &[]);
    let delegated = Fixture::new("delegate");
    let plan = success(&delegated.import(&sample()));
    let key = plan["id"].as_str().unwrap();
    delegated.refused(
        &["confirm", key, "--delegate", "bot:local", "bad ref"],
        "invalid_delegation",
    );
    let question = confirm_as(
        &delegated,
        key,
        &key[..12],
        &["--delegate", "bot:local", "decision-1"],
    );
    assert!(question.contains("bot:local") && question.contains("decision-1"));
    delegated.ok(&["confirm", key]);
    let recorded = delegated.ok(&["status"])["confirmation"].clone();
    assert_eq!(recorded["mode"], "delegated");
    assert_eq!(recorded["actor"], "bot:local");
    assert_eq!(recorded["authority"], "decision-1");
    assert_eq!(
        delegated.tool("get_development_status", json!({})).0["workflow"]["confirmation"],
        recorded
    );
    let fixture = Fixture::new("confirm");
    let (submitted, _) = fixture.tool("submit_plan_proposal", sample());
    let id = submitted["id"].as_str().unwrap();
    let mut other = sample();
    other["epic"]["title"] = json!("다른 제목");
    let other = success(&fixture.import(&other))["id"].clone();
    let other = other.as_str().unwrap();
    assert_ne!(id, other);

    confirm(&fixture, id, "yes");
    confirm(&fixture, id, &other[..12]);
    fixture.refused(&["status"], "no_epic");
    let shown = confirm(&fixture, id, &id[..12]);
    for part in [
        "이름을 넣은 인사말",
        "S1-T1-c",
        "src/greeting.rs",
        "greeting_blank",
        id,
    ] {
        assert!(shown.contains(part), "no {part}: {shown}");
    }

    let status = fixture.ok(&["status"]);
    assert_eq!(status["next"]["plan_digest"], id);
    assert_eq!(status["confirmation"]["proposal"], id);
    assert_eq!(status["confirmation"]["mode"], "direct");
    assert_eq!(fixture.ok(&["proposal", id])["status"], "confirmed");
    fixture.ok(&["confirm", id]);
    fixture.refused(&["confirm", other], "epic_active");
    fixture.refused(&["import", "../plan.json"], "duplicate_proposal");
    fixture.refused(&["derive"], "plan_active");

    // The existing dispatch takes only the confirmed plan.
    let dispatch = |digest: &str| {
        fixture
            .dev(&["dispatch", digest, "claude", "model-x", "high"])
            .env("ORCA_TERMINAL_HANDLE", "term_me")
            .env("ORCA_PANE_KEY", "tab:leaf")
            .output()
            .unwrap()
    };
    refusal(&dispatch(other), "wrong_plan");
    let started = success(&dispatch(id));
    assert_eq!(started["next"]["implementer"], "orca:ctx_1");
    assert_eq!(started["next"]["step"], "S1-T1-a:red");
    let spec = fs::read_to_string(fixture.repo.join(".git/agentctl/spec.md")).unwrap();
    assert!(spec.contains("방문자는 자기 이름이 들어간 인사말을 보고 싶어 한다."));
    assert!(spec.contains("restore_toolchain") && spec.contains("approve, close, confirm"));
    let (shared, _) = fixture.tool("get_development_status", json!({}));
    assert_eq!(shared["workflow"]["dispatch"]["dispatch_id"], "ctx_1");
    assert_eq!(shared["workflow"]["next"]["step"], "S1-T1-a:red");
    assert_eq!(
        shared["workflow"]["progress"],
        json!({"done": 0, "total": 5})
    );
    assert!(!shared.to_string().contains("term_me"), "{shared}");

    // A confirmed plan stays the plan, also for a manual implementer.
    let fixture = Fixture::new("confirm-manual");
    fixture.ok(&["import", "../plan.json"]);
    confirm(&fixture, id, &id[..12]);
    fixture.ok(&["claim", "any:session"]);
    let mut changed = sample()["plan"].clone();
    changed["stories"][0]["title"] = json!("바꾼 제목");
    fs::write(fixture.root.join("other.json"), changed.to_string()).unwrap();
    fixture.refused(&["plan", "any:session", "../other.json"], "plan_active");
}

#[test]
fn status_uses_one_snapshot_when_the_epic_is_archived_during_readback() {
    let fixture = Fixture::new("status_snapshot");
    fixture.ok(&["import", "../plan.json"]);
    fs::write(
        fixture.root.join("epic.md"),
        "# Earlier\n\n## Acceptance\n\n- A1: example\n\n## Out of scope\n\n- docs/\n",
    )
    .unwrap();
    fixture.ok(&["start", "../epic.md"]);
    // Simulate the archive rename while computing a proposal's history key.
    let git = fixture.root.join("bin/git");
    fs::write(
        &git,
        r#"#!/bin/sh
if [ "$1" = hash-object ] && [ -f "$STUB/repo/.git/agentctl/state.json" ]; then
    mv "$STUB/repo/.git/agentctl/state.json" "$STUB/archived.json" || exit 1
fi
exec /usr/bin/git "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(git, fs::Permissions::from_mode(0o755)).unwrap();
    let first = fixture.ok(&["proposals"]);
    assert!(fixture.root.join("archived.json").exists());
    assert_eq!(first["workflow"]["epic"], "Earlier");
    assert!(fixture.ok(&["proposals"])["workflow"].is_null());
}

#[test]
fn supervision_is_opt_in_and_restricted_to_app_proposals() {
    let f = Fixture::new("supervision");
    let mut p = sample();
    p["plan"]["token_limit"] = json!(1000);
    refusal(&f.import(&p), "invalid_plan");
    let schema: Value =
        serde_json::from_str(include_str!("../schemas/agentctl-plan-v1.schema.json")).unwrap();
    // A permit needs `0 < tokens < limit`, so a limit of 1 could never run.
    assert_eq!(
        schema["properties"]["plan"]["properties"]["token_limit"]["minimum"],
        2
    );
}

/// A supervised Epic starts its worker only when its supervisor says that it runs.
#[test]
fn a_supervised_dispatch_needs_its_supervisor() {
    let f = Fixture::app("supervised-dispatch");
    let id = success(&f.import(&app_plan()))["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let shown = f.confirm(&id);
    assert!(
        shown.contains("--supervised") && shown.contains("supervisor_required"),
        "{shown}"
    );
    let dispatch = |extra: &[&str]| {
        let args = [
            &["dispatch", &id, "claude", "claude-opus-5-5", "high"],
            extra,
        ]
        .concat();
        f.dev(&args)
            .env("ORCA_TERMINAL_HANDLE", "term_me")
            .env("ORCA_PANE_KEY", "tab:leaf")
            .output()
            .unwrap()
    };
    refusal(&dispatch(&[]), "supervisor_required");
    let log = || fs::read_to_string(f.root.join("orca.log")).unwrap_or_default();
    assert!(!log().contains("worker-start"), "{}", log());
    dispatch(&["--supervised"]);
    assert!(log().contains("worker-start"), "{}", log());
}

/// A JSON Schema check in Node: JSON Schema patterns are ECMA-262 regular expressions. It
/// knows only the keywords of this schema and stops at any other, so a new one fails here.
const VALIDATOR: &str = r#"
const [schema, docs] = JSON.parse(require('fs').readFileSync(0, 'utf8'));
const known = new Set(['$schema', '$id', 'title', 'description', 'default', 'type', 'enum',
  'properties', 'required', 'additionalProperties', 'items', 'minItems', 'uniqueItems',
  'minLength', 'maxLength', 'pattern', 'minimum', 'if', 'then']);
const walk = s => {
  for (const k of Object.keys(s)) if (!known.has(k)) throw new Error(`keyword ${k}`);
  Object.values(s.properties ?? {}).forEach(walk);
  [s.items, s.if, s.then].filter(Boolean).forEach(walk);
};
walk(schema);
const kind = v => v === null ? 'null' : Array.isArray(v) ? 'array'
  : Number.isInteger(v) ? 'integer' : typeof v;
const check = (s, v, at) => {
  const types = [].concat(s.type ?? []);
  if (types.length && !types.includes(kind(v))) return [`${at}: type`];
  const out = [];
  if (s.enum && !s.enum.some(e => JSON.stringify(e) === JSON.stringify(v))) out.push(`${at}: enum`);
  if (typeof v === 'string') {
    const n = [...v].length;
    if (n < (s.minLength ?? 0) || n > (s.maxLength ?? Infinity)) out.push(`${at}: length`);
    if (s.pattern && !new RegExp(s.pattern, 'u').test(v)) out.push(`${at}: pattern`);
  }
  if (typeof v === 'number' && v < (s.minimum ?? -Infinity)) out.push(`${at}: minimum`);
  if (Array.isArray(v)) {
    if (v.length < (s.minItems ?? 0)) out.push(`${at}: minItems`);
    if (s.uniqueItems && new Set(v.map(x => JSON.stringify(x))).size !== v.length) {
      out.push(`${at}: uniqueItems`);
    }
    v.forEach((x, i) => out.push(...check(s.items ?? {}, x, `${at}/${i}`)));
  }
  if (kind(v) === 'object') {
    for (const name of s.required ?? []) if (!(name in v)) out.push(`${at}: needs ${name}`);
    for (const [name, x] of Object.entries(v)) {
      if (s.properties?.[name]) out.push(...check(s.properties[name], x, `${at}/${name}`));
      else if (s.additionalProperties === false) out.push(`${at}: unknown ${name}`);
    }
  }
  if (s.if && check(s.if, v, at).length === 0) out.push(...check(s.then ?? {}, v, at));
  return out;
};
console.log(JSON.stringify(docs.map(d => check(schema, d, ''))));
"#;

/// The errors of each document against the published schema.
fn schema_errors(docs: &[Value]) -> Vec<Value> {
    let mut child = Command::new("node")
        .args(["-e", VALIDATOR])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    let input = json!([schema, docs]).to_string();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn app_plan() -> Value {
    json!({"format":"agentctl.plan/v1","epic":{"id":"APP-2","summary":"local","title":"app","acceptance":[{"id":"u","result":"app starts"}],"scope":["src-tauri/src/"],"out_of_scope":["web/"]},"plan":{"token_limit":100,"stories":[{"id":"s","title":"story","tasks":[{"id":"t","title":"task","subtasks":[{"id":"x","title":"test","acceptance":"app starts","covers":["u"],"test_file":"src-tauri/tests/launch.rs","tests":["starts"],"paths":["src-tauri/src/"]}]}]}]}})
}

fn node_plan() -> Value {
    json!({"format": "agentctl.plan/v1",
        "epic": {"id": "EPIC-ECHO", "title": "Echo reply", "summary": "local only",
            "acceptance": [{"id": "A1", "result": "the echo module replies"}],
            "scope": ["examples/echo/"], "out_of_scope": ["docs/"]},
        "plan": {"stories": [{"id": "S1", "title": "connect", "risks": [], "depends_on": [],
            "tasks": [{"id": "T1", "title": "reply", "depends_on": [], "subtasks": [
                {"id": "U1", "title": "reply test", "covers": ["A1"],
                 "acceptance": "the echo module replies",
                 "test_file": "examples/echo/reply.test.mjs",
                 "tests": ["echo_reply"], "paths": ["examples/echo/"],
                 "depends_on": []}]}]}]}})
}

/// The published schema and the CLI accept the same plans in each profile.
#[test]
fn the_schema_and_the_cli_accept_the_same_plans_in_each_profile() {
    let (rust, app, node) = (
        Fixture::new("schema-rust"),
        Fixture::app("schema-app"),
        Fixture::node("schema-node"),
    );
    let with = |mut doc: Value, pointer: &str, value: Value| {
        *doc.pointer_mut(pointer).unwrap() = value;
        doc
    };
    let plan = |doc: Value, field: &str, value: Value| {
        let mut doc = doc;
        doc["plan"][field] = value;
        doc
    };
    let test_file = "/plan/stories/0/tasks/0/subtasks/0/test_file";
    let unsupervised = {
        let mut doc = app_plan();
        doc["plan"].as_object_mut().unwrap().remove("token_limit");
        doc
    };
    let cases = [
        (&rust, sample(), true),
        (&app, app_plan(), true),
        (&app, unsupervised.clone(), true),
        (&app, plan(app_plan(), "token_limit", json!(2)), true),
        (&app, plan(app_plan(), "token_limit", json!(1)), false),
        (
            &app,
            plan(app_plan(), "autonomy", json!({"guard_candidates": ["x"]})),
            true,
        ),
        // Null is the same as no field.
        (
            &app,
            plan(
                plan(unsupervised.clone(), "token_limit", json!(null)),
                "autonomy",
                json!(null),
            ),
            true,
        ),
        (
            &app,
            plan(
                unsupervised.clone(),
                "autonomy",
                json!({"guard_candidates": []}),
            ),
            false,
        ),
        (
            &app,
            plan(
                plan(unsupervised, "token_limit", json!(null)),
                "autonomy",
                json!({"guard_candidates": []}),
            ),
            false,
        ),
        (&node, node_plan(), true),
        (
            &node,
            with(node_plan(), test_file, json!("reply.test.mjs")),
            true,
        ),
        (
            &node,
            with(node_plan(), test_file, json!("examples/echo/reply.mjs")),
            false,
        ),
    ];
    let errors = schema_errors(&cases.iter().map(|c| c.1.clone()).collect::<Vec<_>>());
    for ((f, doc, valid), errors) in cases.iter().zip(errors) {
        fs::write(f.root.join("case.json"), doc.to_string()).unwrap();
        let cli = f.dev(&["preview", "../case.json"]).output().unwrap();
        assert_eq!(errors == json!([]), *valid, "schema: {errors} {doc}");
        assert_eq!(cli.status.success(), *valid, "cli: {cli:?} {doc}");
    }
}

#[test]
fn automation_changes_the_confirmation_id_and_requires_known_candidates() {
    let f = Fixture::app("automation-id");
    let mut p = app_plan();
    let original = success(&f.import(&p))["id"].clone();
    assert!(original.is_string());
    p["plan"]["autonomy"] = json!({"guard_candidates":[]});
    let recovery = success(&f.import(&p))["id"].clone();
    assert_ne!(original, recovery);
    p["plan"]["autonomy"]["guard_candidates"] = json!(["x"]);
    assert_ne!(recovery, success(&f.import(&p))["id"]);
    p["plan"]["autonomy"]["guard_candidates"] = json!(["missing"]);
    refusal(&f.import(&p), "invalid_plan");
}

/// A small Node plan is confirmed and dispatched. Only stubs: no agent starts.
#[test]
fn a_node_plan_is_confirmed_and_dispatched_in_a_node_package() {
    let f = Fixture::node("node-plan");
    fs::write(f.root.join("echo.json"), node_plan().to_string()).unwrap();
    f.ok(&["preview", "../echo.json"]);
    let id = f.ok(&["import", "../echo.json"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    f.confirm(&id);
    let status = f.ok(&["status"]);
    assert_eq!(status["profile"], "node", "{status}");
    assert_eq!(status["confirmation"]["proposal"], id.as_str());

    let started = success(
        &f.dev(&["dispatch", &id, "claude", "model-x", "high"])
            .env("ORCA_TERMINAL_HANDLE", "term_me")
            .env("ORCA_PANE_KEY", "tab:leaf")
            .output()
            .unwrap(),
    );
    assert_eq!(started["next"]["implementer"], "orca:ctx_1");
    assert_eq!(started["next"]["step"], "U1:red");
    let spec = fs::read_to_string(f.repo.join(".git/agentctl/spec.md")).unwrap();
    assert!(
        spec.contains("restore_toolchain") && spec.contains("package.json"),
        "{spec}"
    );
}
