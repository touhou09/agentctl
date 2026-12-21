//! Runs `agentctl ticket` against throwaway ticket folders. All data is synthetic.
#![cfg(unix)]

use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;

struct Store {
    root: PathBuf,
    config: PathBuf,
}

impl Store {
    fn new(name: &str, write: bool) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tickets-{name}"));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("tickets");
        fs::create_dir_all(&root).unwrap();
        let config = dir.join("config.json");
        let tickets = if write {
            json!({"root": root, "write": true})
        } else {
            json!({"root": root})
        };
        fs::write(&config, json!({"tickets": tickets}).to_string()).unwrap();
        Self { root, config }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_agentctl"));
        command
            .env_clear()
            .env("AGENTCTL_CONFIG", &self.config)
            .arg("ticket")
            .args(args);
        command
    }

    fn run(&self, args: &[&str], input: &str) -> Output {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The process may exit before it reads its input, so a closed pipe is not a failure.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }

    fn lines(&self, args: &[&str], input: &str) -> Vec<Value> {
        let output = self.run(args, input);
        assert!(output.status.success(), "{args:?} failed: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).expect("one JSON value per line"))
            .collect()
    }

    fn ok(&self, args: &[&str]) -> Value {
        self.ok_with(args, "")
    }

    fn ok_with(&self, args: &[&str], input: &str) -> Value {
        let mut lines = self.lines(args, input);
        assert_eq!(lines.len(), 1, "{args:?} printed {lines:?}");
        lines.remove(0)
    }

    fn refused(&self, args: &[&str], code: &str) -> String {
        let output = self.run(args, "");
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty(), "{args:?}: {output:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        let error: Value = serde_json::from_str(&stderr).expect("one JSON error");
        assert_eq!(error["code"], code, "{args:?}: {error}");
        error["message"].as_str().expect("a message").to_owned()
    }

    fn path(&self, project: &str, id: &str) -> PathBuf {
        self.root.join(project).join(format!("{id}.md"))
    }

    fn seed(&self, project: &str, id: &str, text: &str) {
        fs::create_dir_all(self.root.join(project)).unwrap();
        fs::write(self.path(project, id), text).unwrap();
    }

    fn text(&self, project: &str, id: &str) -> String {
        normalize(&fs::read_to_string(self.path(project, id)).unwrap())
    }

    /// Every file under the root with its content, so a test can show that nothing changed.
    fn snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files = Vec::new();
        let mut folders = vec![self.root.clone()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.file_name().unwrap() != ".tracker.lock" {
                    let content = fs::read(&path).unwrap();
                    files.push((path, content));
                }
            }
        }
        files.sort();
        files
    }
}

/// Replaces each UTC time `YYYY-MM-DDTHH:MM:SSZ` with `<T>`. Any other time format stays and fails the comparison.
fn normalize(text: &str) -> String {
    const SHAPE: &[u8] = b"dddd-dd-ddTdd:dd:ddZ";
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let is_time = bytes.len() - at >= SHAPE.len()
            && SHAPE.iter().zip(&bytes[at..]).all(|(shape, byte)| {
                if *shape == b'd' {
                    byte.is_ascii_digit()
                } else {
                    shape == byte
                }
            });
        if is_time {
            out.extend_from_slice(b"<T>");
            at += SHAPE.len();
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn seeded(number: usize, state: &str, labels: &str) -> String {
    format!(
        "---\nid: \"DEMO-{number}\"\ntitle: \"Ticket {number}\"\nstate: \"{state}\"\nlabels: {labels}\n\
         created_at: \"2026-01-01T00:{:02}:{:02}Z\"\nupdated_at: \"2026-01-01T00:00:00Z\"\n---\nBody {number}\n",
        number / 60,
        number % 60
    )
}

fn rows(list: &Value) -> Vec<String> {
    list["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[0].as_str().unwrap().to_owned())
        .collect()
}

// T1, happy.
#[test]
fn a_ticket_goes_through_its_whole_life_in_the_documented_file_format() {
    let store = Store::new("life", true);
    let body = "## Done when\n- [ ] an expired token gets 401\n";

    let created = store.ok_with(
        &[
            "create",
            "demo",
            "--title",
            "Expire the session",
            "--label",
            "auth",
            "--body-file",
            "-",
        ],
        body,
    );
    assert_eq!(created, json!({"type": "ticket_created", "id": "DEMO-1"}));
    assert_eq!(
        store.text("demo", "DEMO-1"),
        "---\nid: \"DEMO-1\"\ntitle: \"Expire the session\"\nstate: \"backlog\"\nlabels: [\"auth\"]\n\
         created_at: \"<T>\"\nupdated_at: \"<T>\"\n---\n## Done when\n- [ ] an expired token gets 401\n"
    );

    let child = [
        "create",
        "demo",
        "--title",
        "Reject an expired token",
        "--parent",
        "DEMO-1",
        "--related",
        "DEMO-1",
        "--body-file",
        "-",
    ];
    assert_eq!(store.ok_with(&child, "Child body\n")["id"], "DEMO-2");
    assert_eq!(
        store.ok(&[
            "label", "DEMO-2", "--add", "api", "--add", "auth", "--add", "api"
        ]),
        json!({"type": "ticket_labeled", "id": "DEMO-2", "labels": ["api", "auth"]})
    );
    assert_eq!(
        store.ok_with(
            &["comment", "DEMO-2", "--body-file", "-"],
            "\nPR opened: example/app#12\n\n"
        ),
        json!({"type": "ticket_commented", "id": "DEMO-2"})
    );
    for state in ["started", "review", "completed"] {
        assert_eq!(
            store.ok(&["move", "DEMO-2", state]),
            json!({"type": "ticket_moved", "id": "DEMO-2", "state": state, "unchanged": false})
        );
    }
    // A closed ticket stays closed.
    assert_eq!(
        store.ok(&["move", "DEMO-2", "started"]),
        json!({"type": "ticket_moved", "id": "DEMO-2", "state": "completed", "unchanged": true})
    );
    assert_eq!(
        store.text("demo", "DEMO-2"),
        "---\nid: \"DEMO-2\"\ntitle: \"Reject an expired token\"\nstate: \"completed\"\nlabels: [\"api\", \"auth\"]\n\
         parent: \"[[DEMO-1]]\"\nrelated: [\"[[DEMO-1]]\"]\ncreated_at: \"<T>\"\nupdated_at: \"<T>\"\n\
         completed_at: \"<T>\"\n---\nChild body\n\n## Comments\n\n### <T>\n\nPR opened: example/app#12\n"
    );

    let ticket = store.ok(&["get", "DEMO-2"]);
    assert_eq!(ticket["type"], "ticket");
    assert_eq!(ticket["id"], "DEMO-2");
    assert_eq!(ticket["meta"]["state"], "completed");
    assert_eq!(ticket["meta"]["labels"], json!(["api", "auth"]));
    assert_eq!(ticket["meta"]["parent"], "[[DEMO-1]]");
    assert_eq!(ticket["description"], "Child body");
    assert_eq!(ticket["comments"], 1);
    assert!(ticket.get("thread").is_none());
    let meta_only = store.ok(&["get", "DEMO-2", "--meta"]);
    assert!(meta_only.get("description").is_none());
    assert_eq!(meta_only["meta"], ticket["meta"]);
    let thread = store.ok(&["get", "DEMO-2", "--comments"])["thread"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(normalize(&thread), "### <T>\n\nPR opened: example/app#12");

    // One line per ticket, in the order of the arguments.
    let both = store.lines(&["get", "DEMO-2", "DEMO-1", "--meta"], "");
    assert_eq!(both.len(), 2);
    assert_eq!(both[0]["id"], "DEMO-2");
    assert_eq!(both[1]["id"], "DEMO-1");

    assert_eq!(
        store.ok(&["list", "demo"]),
        json!({
            "type": "ticket_list",
            "project": "demo",
            "states": {"backlog": 1, "completed": 1},
            "matched": 2,
            "columns": ["id", "state", "title"],
            "rows": [
                ["DEMO-1", "backlog", "Expire the session"],
                ["DEMO-2", "completed", "Reject an expired token"]
            ]
        })
    );
    assert_eq!(
        store.ok(&["children", "DEMO-1"]),
        json!({
            "type": "ticket_list",
            "parent": "DEMO-1",
            "matched": 1,
            "columns": ["id", "state", "title"],
            "rows": [["DEMO-2", "completed", "Reject an expired token"]]
        })
    );
    assert_eq!(
        store.ok(&["projects"]),
        json!({"type": "ticket_projects", "projects": ["demo"]})
    );
}

// T2, negative.
#[test]
fn writes_need_the_owner_grant_and_leave_the_store_unchanged() {
    let store = Store::new("read-only", false);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let before = store.snapshot();

    for args in [
        vec!["create", "demo", "--title", "New", "--body-file", "-"],
        vec!["create", "other", "--title", "New", "--body-file", "-"],
        vec!["label", "DEMO-1", "--add", "api"],
        vec!["comment", "DEMO-1", "--body-file", "-"],
        vec!["move", "DEMO-1", "started"],
    ] {
        store.refused(&args, "not_permitted");
    }
    assert_eq!(store.snapshot(), before);
    assert!(!store.root.join("other").exists());

    assert_eq!(
        store.ok(&["get", "DEMO-1", "--meta"])["meta"]["state"],
        "backlog"
    );
    assert_eq!(store.ok(&["list", "demo"])["matched"], 1);
}

// T3, negative.
#[test]
fn arguments_outside_the_documented_shape_are_refused() {
    let store = Store::new("arguments", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let before = store.snapshot();

    for args in [
        vec![],
        vec!["approve", "DEMO-1"],
        vec!["list"],
        vec!["list", "../example"],
        vec!["list", "demo", "--limit", "0"],
        vec!["list", "demo", "--limit", "501"],
        vec!["list", "demo", "--state", "doing"],
        vec!["list", "demo", "--exec", "echo example"],
        vec!["list", "demo", "--limit"],
        vec!["list", "demo", "extra"],
        vec!["get"],
        vec!["get", "DEMO"],
        vec!["get", "../example/DEMO-1"],
        vec!["get", "DEMO-1", "--meta", "--meta"],
        vec!["create", "demo", "--body-file", "-"],
        vec!["create", "demo", "--title", "", "--body-file", "-"],
        vec!["create", "demo", "--title", "New"],
        vec!["create", "../example", "--title", "New", "--body-file", "-"],
        vec![
            "create",
            "demo",
            "--title",
            "New",
            "--parent",
            "../example",
            "--body-file",
            "-",
        ],
        vec!["label", "DEMO-1"],
        vec!["label", "DEMO-1", "--add", ""],
        vec!["comment", "DEMO-1"],
        vec!["move", "DEMO-1"],
        vec!["move", "DEMO-1", "backlog"],
        vec!["move", "DEMO-1", "started", "--force", "yes"],
    ] {
        let message = store.refused(&args, "invalid_usage");
        assert!(
            !message.contains("example"),
            "{args:?} leaked into {message}"
        );
    }
    assert_eq!(store.snapshot(), before);

    store.refused(&["get", "DEMO-2"], "not_found");
    store.refused(&["get", "OTHER-1"], "not_found");
    store.refused(&["list", "other"], "not_found");
    store.refused(&["move", "DEMO-2", "started"], "not_found");
    // An empty comment is not written.
    store.refused(&["comment", "DEMO-1", "--body-file", "-"], "invalid_usage");
    assert_eq!(store.snapshot(), before);
}

// T4, negative.
#[test]
fn a_missing_or_incomplete_configuration_is_refused() {
    let store = Store::new("configuration", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let list = |configure: &dyn Fn(&mut Command)| {
        let mut command = store.command(&["list", "demo"]);
        configure(&mut command);
        let output = command.stdin(Stdio::null()).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["code"], "not_configured", "{error}");
    };

    list(&|command| {
        command.env_remove("AGENTCTL_CONFIG");
    });
    list(&|command| {
        command.env("AGENTCTL_CONFIG", store.root.join("missing.json"));
    });
    for content in [
        "not json",
        "{}",
        r#"{"tickets": {}}"#,
        r#"{"tickets": {"root": "relative/path"}}"#,
        r#"{"tickets": {"root": "/nonexistent/agentctl-example"}}"#,
        r#"{"tickets": {"root": "/tmp", "writes": true}}"#,
    ] {
        fs::write(&store.config, content).unwrap();
        list(&|_| {});
    }

    // Without AGENTCTL_CONFIG, the file is $HOME/.config/agentctl/config.json.
    let home = store.root.parent().unwrap().join("home");
    fs::create_dir_all(home.join(".config/agentctl")).unwrap();
    fs::write(
        home.join(".config/agentctl/config.json"),
        json!({"tickets": {"root": store.root}}).to_string(),
    )
    .unwrap();
    let output = store
        .command(&["list", "demo"])
        .env_remove("AGENTCTL_CONFIG")
        .env("HOME", &home)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let listed: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(listed["matched"], 1);
}

// T5, boundary.
#[test]
fn a_list_is_bounded_and_filtered() {
    let store = Store::new("list", false);
    for number in 1..=60 {
        let state = if number % 20 == 0 {
            "started"
        } else {
            "backlog"
        };
        let labels = if number % 30 == 0 { "[\"api\"]" } else { "[]" };
        store.seed(
            "demo",
            &format!("DEMO-{number}"),
            &seeded(number, state, labels),
        );
    }
    // Other files in a project folder are not tickets.
    for name in ["index", "demo-61", "NOTES-1", "DEMO-x", ".DEMO-62.md.tmp"] {
        store.seed("demo", name, "not a ticket");
    }

    let all = store.ok(&["list", "demo"]);
    assert_eq!(all["states"], json!({"backlog": 57, "started": 3}));
    assert_eq!(all["matched"], 60);
    let expected: Vec<String> = (11..=60).map(|number| format!("DEMO-{number}")).collect();
    assert_eq!(
        rows(&all),
        expected,
        "the 50 most recently created, oldest first"
    );

    assert_eq!(
        rows(&store.ok(&["list", "demo", "--limit", "2"])),
        ["DEMO-59", "DEMO-60"]
    );
    assert_eq!(
        rows(&store.ok(&["list", "demo", "--limit", "500"])).len(),
        60
    );
    let started = store.ok(&["list", "demo", "--state", "started"]);
    assert_eq!(started["matched"], 3);
    assert_eq!(
        started["states"], all["states"],
        "the counts cover the whole project"
    );
    assert_eq!(rows(&started), ["DEMO-20", "DEMO-40", "DEMO-60"]);
    assert_eq!(
        rows(&store.ok(&["list", "demo", "--state", "started", "--label", "api"])),
        ["DEMO-60"]
    );
    assert_eq!(
        store.ok(&["list", "demo", "--state", "started", "--state", "backlog"])["matched"],
        60
    );
    assert_eq!(
        rows(&store.ok(&["list", "demo", "--since", "2026-01-01T00:00:59Z"])),
        ["DEMO-59", "DEMO-60"]
    );
    assert_eq!(
        store.ok(&["list", "demo", "--state", "review"])["rows"],
        json!([])
    );
}

// T6, boundary.
#[test]
fn obsidian_style_frontmatter_is_read_and_every_other_line_is_kept() {
    let store = Store::new("obsidian", true);
    let before = "---\nid: DEMO-7\ntitle: 'It''s a plain title'\nstate: todo\nlabels:\n  - auth\n  - api\n\
                  priority: 2\nreviewed: true\ncustom-note: keep: this value\nempty_prop:\nparent: \"[[DEMO-1]]\"\n\
                  created_at: 2026-11-03T10:00:00Z\nupdated_at: 2026-11-03T10:00:00Z\n---\n\n## Done when\n- [ ] x\n";
    store.seed("demo", "DEMO-7", before);

    let ticket = store.ok(&["get", "DEMO-7"]);
    assert_eq!(
        ticket["meta"],
        json!({
            "id": "DEMO-7",
            "title": "It's a plain title",
            "state": "todo",
            "labels": ["auth", "api"],
            "priority": 2,
            "reviewed": true,
            "custom-note": "keep: this value",
            "empty_prop": null,
            "parent": "[[DEMO-1]]",
            "created_at": "2026-11-03T10:00:00Z",
            "updated_at": "2026-11-03T10:00:00Z"
        })
    );
    assert_eq!(ticket["description"], "## Done when\n- [ ] x");
    assert_eq!(store.ok(&["children", "DEMO-1"])["rows"][0][0], "DEMO-7");

    store.ok(&["move", "DEMO-7", "started"]);
    let moved = before
        .replace("state: todo", "state: \"started\"")
        .replace("updated_at: 2026-11-03T10:00:00Z", "updated_at: \"<T>\"")
        .replace("created_at: 2026-11-03T10:00:00Z", "created_at: <T>");
    assert_eq!(store.text("demo", "DEMO-7"), moved);

    store.ok(&["label", "DEMO-7", "--add", "ui"]);
    let labeled = moved.replace(
        "labels:\n  - auth\n  - api\n",
        "labels: [\"auth\", \"api\", \"ui\"]\n",
    );
    assert_eq!(store.text("demo", "DEMO-7"), labeled);

    store.ok(&["move", "DEMO-7", "canceled"]);
    let canceled = labeled
        .replace("state: \"started\"", "state: \"canceled\"")
        .replace(
            "updated_at: \"<T>\"\n",
            "updated_at: \"<T>\"\ncanceled_at: \"<T>\"\n",
        );
    assert_eq!(store.text("demo", "DEMO-7"), canceled);
}

// T7, recovery.
#[test]
fn an_unreadable_ticket_stops_the_command_and_names_the_file() {
    let store = Store::new("unreadable", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    for (bad, reason) in [
        (seeded(2, "doing", "[]"), "state"),
        (
            seeded(2, "backlog", "[]").replace("---\nid", "id"),
            "frontmatter",
        ),
        (
            seeded(2, "backlog", "[]").replace("\n---\nBody", "\nBody"),
            "frontmatter",
        ),
        (
            seeded(2, "backlog", "[]").replace("title: \"Ticket 2\"", "title: |\n  two\n  lines"),
            "line 4",
        ),
        (seeded(2, "backlog", "[\"open"), "line 5"),
    ] {
        store.seed("demo", "DEMO-2", &bad);
        let before = store.snapshot();
        for args in [
            vec!["list", "demo"],
            vec!["get", "DEMO-2"],
            vec!["move", "DEMO-2", "started"],
        ] {
            let message = store.refused(&args, "invalid_ticket");
            assert!(message.contains("DEMO-2.md"), "{message}");
            assert!(message.contains(reason), "{message} does not name {reason}");
        }
        assert_eq!(store.snapshot(), before);
        // A readable ticket is still available by its ID.
        assert_eq!(store.ok(&["get", "DEMO-1", "--meta"])["id"], "DEMO-1");
    }

    // A single label is readable, and a write does not replace it with a list.
    store.seed("demo", "DEMO-2", &seeded(2, "backlog", "auth"));
    let before = store.snapshot();
    assert_eq!(
        store.ok(&["get", "DEMO-2", "--meta"])["meta"]["labels"],
        "auth"
    );
    store.refused(&["label", "DEMO-2", "--add", "api"], "invalid_ticket");
    assert_eq!(store.snapshot(), before);

    store.seed("demo", "DEMO-2", &seeded(2, "backlog", "[]"));
    assert_eq!(store.ok(&["list", "demo"])["matched"], 2);
    assert_eq!(store.ok(&["move", "DEMO-2", "started"])["unchanged"], false);
}

// T8, recovery.
#[test]
fn concurrent_writers_lose_nothing() {
    let store = Store::new("concurrent", true);
    const WRITERS: usize = 8;

    let created: Vec<String> = thread::scope(|scope| {
        let handles: Vec<_> = (0..WRITERS)
            .map(|writer| {
                let store = &store;
                scope.spawn(move || {
                    let title = format!("Writer {writer}");
                    let args = ["create", "demo", "--title", &title, "--body-file", "-"];
                    store.ok_with(&args, "Body\n")["id"]
                        .as_str()
                        .unwrap()
                        .to_owned()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    let mut ids = created.clone();
    ids.sort_by_key(|id| id["DEMO-".len()..].parse::<usize>().unwrap());
    let expected: Vec<String> = (1..=WRITERS)
        .map(|number| format!("DEMO-{number}"))
        .collect();
    assert_eq!(ids, expected, "each writer got its own number");
    let titles: Vec<Value> = store.ok(&["list", "demo"])["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row[2].clone())
        .collect();
    for writer in 0..WRITERS {
        assert!(titles.contains(&json!(format!("Writer {writer}"))));
    }

    thread::scope(|scope| {
        for writer in 0..WRITERS {
            let store = &store;
            scope.spawn(move || {
                let text = format!("Comment {writer}\n");
                store.ok_with(&["comment", "DEMO-1", "--body-file", "-"], &text);
                store.ok(&["label", "DEMO-1", "--add", &format!("label-{writer}")]);
            });
        }
    });
    let ticket = store.ok(&["get", "DEMO-1", "--comments"]);
    assert_eq!(ticket["comments"], WRITERS);
    assert_eq!(ticket["meta"]["labels"].as_array().unwrap().len(), WRITERS);
    for writer in 0..WRITERS {
        let thread = ticket["thread"].as_str().unwrap();
        assert!(thread.contains(&format!("Comment {writer}")), "{thread}");
    }
    let leftovers: Vec<_> = fs::read_dir(store.root.join("demo"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with("DEMO-") || !name.ends_with(".md"))
        .collect();
    assert_eq!(leftovers, Vec::<String>::new(), "no temporary file stays");
}

// T9, regression: the fixture commands and the MCP tool list do not gain ticket access.
#[test]
fn the_fixture_and_mcp_entry_points_stay_without_ticket_access() {
    let store = Store::new("separate", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let before = store.snapshot();

    let mut mcp = Command::new(env!("CARGO_BIN_EXE_agentctl"));
    let mut child = mcp
        .env_clear()
        .env("AGENTCTL_CONFIG", &store.config)
        .args(["mcp", "--stdio", "--fixture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let session = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"ticket_move","arguments":{"id":"DEMO-1","state":"started"}}}"#,
        "\n",
    );
    child
        .stdin
        .take()
        .unwrap()
        .write_all(session.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let tools: Vec<&str> = replies[1]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(tools, ["get_workflow_status", "preview_request"]);
    assert_eq!(replies[2]["error"]["code"], -32602);
    assert_eq!(store.snapshot(), before);
}
