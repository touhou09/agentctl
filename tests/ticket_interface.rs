//! Runs `agentctl ticket` against throwaway ticket folders. All data is synthetic.
#![cfg(unix)]

use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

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

    /// Like `run`, for a command that an earlier version never ended. The output must be small.
    fn run_bounded(&self, args: &[&str], input: &str) -> Output {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        let end = Instant::now() + Duration::from_secs(20);
        while child.try_wait().unwrap().is_none() {
            if Instant::now() > end {
                child.kill().unwrap();
                panic!("{args:?} did not end");
            }
            thread::sleep(Duration::from_millis(20));
        }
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

    let body_file = store.root.parent().unwrap().join("body.md");
    fs::write(&body_file, "Child body\n").unwrap();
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
        body_file.to_str().unwrap(),
    ];
    assert_eq!(store.ok(&child)["id"], "DEMO-2");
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
    // A closed ticket stays closed, and the command does not write the file again.
    let file = || {
        let file = fs::metadata(store.path("demo", "DEMO-2")).unwrap();
        (file.ino(), file.modified().unwrap())
    };
    let before = file();
    assert_eq!(
        store.ok(&["move", "DEMO-2", "started"]),
        json!({"type": "ticket_moved", "id": "DEMO-2", "state": "completed", "unchanged": true})
    );
    assert_eq!(file(), before);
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
        // The grant is checked first, so arguments outside the documented form get the same answer.
        vec!["move"],
        vec!["move", "DEMO-1", "backlog"],
        vec!["create", "../example", "--title"],
        vec!["label", "DEMO-9", "--force", "yes"],
        vec!["comment", "OTHER", "--body-file", "/missing/example"],
    ] {
        let message = store.refused(&args, "not_permitted");
        assert_eq!(message, "The configuration does not allow ticket writes.");
    }
    // Only an argument that is not Unicode text is refused before the grant is checked.
    let output = store
        .command(&["move", "DEMO-1"])
        .arg(OsStr::from_bytes(&[0xff]))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
    assert_eq!(error["code"], "invalid_usage");
    assert!(output.stdout.is_empty());
    assert_eq!(output.status.code(), Some(2));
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
        vec!["list", "demo", "--since", "example"],
        vec!["list", "demo", "--since", ""],
        vec!["list", "demo", "--since", "2026-13-01"],
        vec!["list", "demo", "--since", "2026-02-30"],
        vec!["list", "demo", "--since", "2026-04-31T00:00:00Z"],
        vec!["list", "demo", "--since", "2026-01-01T24:00:00Z"],
        vec!["list", "demo", "--since", "2026-01-01T09:00:59+09:00"],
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
        assert_eq!(
            message, "Use agentctl --help for ticket commands.",
            "{args:?}"
        );
    }
    assert_eq!(store.snapshot(), before);

    // A body that is missing, a folder, too long or not text is refused.
    let folder = store.root.parent().unwrap();
    let (long, binary) = (folder.join("long.md"), folder.join("binary.md"));
    fs::write(&long, vec![b'a'; 1024 * 1024 + 1]).unwrap();
    fs::write(&binary, [0xff, 0xfe]).unwrap();
    for body in [&folder.join("missing.md"), folder, &long, &binary] {
        let comment = ["comment", "DEMO-1", "--body-file", body.to_str().unwrap()];
        let message = store.refused(&comment, "invalid_usage");
        assert_eq!(
            message,
            "The body must be readable UTF-8 text of at most 1 MiB."
        );
    }
    assert_eq!(store.snapshot(), before);

    for args in [
        vec!["get", "DEMO-2"],
        vec!["get", "OTHER-1"],
        vec!["move", "DEMO-2", "started"],
    ] {
        assert_eq!(store.refused(&args, "not_found"), "No such ticket.");
    }
    assert_eq!(
        store.refused(&["list", "other"], "not_found"),
        "No such project folder."
    );
    // An empty comment is not written.
    store.refused(&["comment", "DEMO-1", "--body-file", "-"], "invalid_usage");
    assert_eq!(store.snapshot(), before);

    // A body of 1 MiB is written.
    fs::write(&long, vec![b'a'; 1024 * 1024]).unwrap();
    store.ok(&["comment", "DEMO-1", "--body-file", long.to_str().unwrap()]);
    assert!(fs::metadata(store.path("demo", "DEMO-1")).unwrap().len() > 1024 * 1024);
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
        store.ok(&["list", "demo", "--since", "2026-01-01"])["matched"],
        60
    );
    assert_eq!(
        store.ok(&["list", "demo", "--since", "2026-01-02"])["matched"],
        0
    );
    assert_eq!(
        store.ok(&["list", "demo", "--state", "review"])["rows"],
        json!([])
    );

    // Tickets with one creation time are in the order of their numbers, not of their names.
    let same_time = seeded(9, "backlog", "[]").replace("DEMO-9", "DEMO-100");
    store.seed("demo", "DEMO-100", &same_time);
    let all = rows(&store.ok(&["list", "demo", "--limit", "500"]));
    assert_eq!(all[8..11], ["DEMO-9", "DEMO-100", "DEMO-10"]);

    // A row stays short when a title is long.
    let long = seeded(70, "review", "[]").replace("Ticket 70", &"가".repeat(500));
    store.seed("demo", "DEMO-70", &long);
    let row = store.ok(&["list", "demo", "--state", "review"])["rows"][0].clone();
    assert_eq!(row[2], json!(format!("{}…", "가".repeat(200))));

    // `children` has the same default number of rows.
    for number in 101..=151 {
        let child = seeded(number, "backlog", "[]")
            .replace("created_at", "parent: \"[[DEMO-1]]\"\ncreated_at");
        store.seed("demo", &format!("DEMO-{number}"), &child);
    }
    let children = store.ok(&["children", "DEMO-1"]);
    assert_eq!(children["matched"], 51);
    assert_eq!(rows(&children).len(), 50);
    assert_eq!(rows(&children)[0], "DEMO-102");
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

    // A label that is not text is readable. A write of the list would give it another text.
    store.seed("demo", "DEMO-2", &seeded(2, "backlog", "[1.10, \"v2\"]"));
    let before = store.snapshot();
    assert_eq!(
        store.ok(&["get", "DEMO-2", "--meta"])["meta"]["labels"],
        json!([1.1, "v2"])
    );
    let message = store.refused(&["label", "DEMO-2", "--add", "api"], "invalid_ticket");
    assert!(message.contains("not text"), "{message}");
    assert_eq!(store.snapshot(), before);

    // A label without quotes that the other writer of the folder reads as a number, or without
    // the separator characters at its ends, would get quotes, and that writer would then show
    // another label.
    for label in [
        "０１",
        "18446744073709551616",
        "\u{1c}０１\u{1f}",
        "\u{1c}v1\u{1f}",
    ] {
        let labels = format!("labels:\n  - {label}\n  - v2");
        let ticket = seeded(2, "backlog", "[]").replace("labels: []", &labels);
        store.seed("demo", "DEMO-2", &ticket);
        let before = store.snapshot();
        let message = store.refused(&["label", "DEMO-2", "--add", "api"], "invalid_ticket");
        assert!(message.contains("quotes"), "{message}");
        assert_eq!(store.snapshot(), before);
    }

    // A label in quotes is the same text for both writers, and the command writes such labels.
    let quoted = "[\"０１\", \"18446744073709551616\", \"①\"]";
    store.seed("demo", "DEMO-2", &seeded(2, "backlog", quoted));
    let labeled = store.ok(&["label", "DEMO-2", "--add", "２０２６"]);
    assert_eq!(
        labeled["labels"],
        json!(["０１", "18446744073709551616", "①", "２０２６"])
    );
    let labeled = store.ok(&["label", "DEMO-2", "--add", "api"]);
    assert_eq!(labeled["labels"].as_array().unwrap().len(), 5);

    // A file that cannot be opened is named in the same way.
    store.seed("demo", "DEMO-2", &seeded(2, "backlog", "[]"));
    let closed = store.path("demo", "DEMO-2");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    // A user with every privilege opens each file, so the next two cases need an ordinary user.
    let ordinary_user = fs::read(&closed).is_err();
    for args in [vec!["list", "demo"], vec!["get", "DEMO-2"]] {
        if ordinary_user {
            let message = store.refused(&args, "invalid_ticket");
            assert!(message.contains("DEMO-2.md"), "{message}");
            assert!(message.contains("permission denied"), "{message}");
        }
    }
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o644)).unwrap();

    // A folder that cannot be written gives `io_error`, and its tickets stay.
    let folder = store.root.join("demo");
    let before = store.snapshot();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o555)).unwrap();
    let create = ["create", "demo", "--title", "New", "--body-file", "-"];
    let outputs = [
        store.run(&["move", "DEMO-1", "started"], ""),
        store.run(&create, "Body\n"),
    ];
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    for output in outputs.iter().filter(|_| ordinary_user) {
        let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
        assert_eq!(error["code"], "io_error", "{error}");
        assert!(output.stdout.is_empty());
    }
    if ordinary_user {
        assert_eq!(store.snapshot(), before);
    } else {
        // The two commands worked. The checks below need the ticket in its first state.
        fs::remove_file(store.path("demo", "DEMO-3")).unwrap();
        store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    }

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

// T13, negative: a link is not followed, and a name in another case is another name.
#[test]
fn links_and_names_in_another_case_are_outside_the_store() {
    let store = Store::new("links", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let outside = store.root.parent().unwrap().join("outside");
    fs::create_dir_all(&outside).unwrap();
    let child = |number| {
        seeded(number, "backlog", "[]").replace("created_at", "parent: \"[[DEMO-1]]\"\ncreated_at")
    };
    fs::write(
        outside.join("OUT-1.md"),
        child(1).replace("id: \"DEMO", "id: \"OUT"),
    )
    .unwrap();
    fs::write(outside.join("DEMO-2.md"), child(2)).unwrap();
    symlink(&outside, store.root.join("out")).unwrap();
    symlink(outside.join("DEMO-2.md"), store.path("demo", "DEMO-2")).unwrap();
    // On a volume that ignores case, this file also answers to the name DEMO-3.md.
    store.seed("demo", "demo-3", &child(3));
    // A folder whose name does not start with a letter or a digit is not a project.
    store.seed("_archive", "_ARCHIVE-1", &child(4));
    // The snapshot follows the links, so it also holds the files outside the root.
    let before = store.snapshot();

    assert_eq!(store.ok(&["projects"])["projects"], json!(["demo"]));
    assert_eq!(rows(&store.ok(&["list", "demo"])), ["DEMO-1"]);
    assert_eq!(store.ok(&["children", "DEMO-1"])["matched"], 0);
    for args in [
        vec!["list", "out"],
        vec!["list", "DEMO"],
        vec!["get", "OUT-1"],
        vec!["get", "DEMO-2"],
        vec!["get", "DEMO-3"],
        vec!["move", "OUT-1", "started"],
        vec!["move", "DEMO-2", "started"],
        vec!["move", "DEMO-3", "started"],
        vec!["label", "DEMO-2", "--add", "api"],
        vec!["label", "OUT-1", "--add", "api"],
    ] {
        store.refused(&args, "not_found");
    }
    for project in ["out", "DEMO"] {
        let create = ["create", project, "--title", "New", "--body-file", "-"];
        store.refused(&create, "conflict");
    }
    for args in [
        vec!["list", "_archive"],
        vec!["get", "_ARCHIVE-1"],
        vec!["move", "_ARCHIVE-1", "started"],
    ] {
        store.refused(&args, "invalid_usage");
    }
    assert_eq!(store.snapshot(), before);

    // Only a volume that keeps case can hold two folders with one key. Each command for the key refuses them.
    if fs::create_dir(store.root.join("DEMO")).is_ok() {
        assert_eq!(store.ok(&["projects"])["projects"], json!(["DEMO", "demo"]));
        for args in [
            vec!["list", "demo"],
            vec!["list", "DEMO"],
            vec!["get", "DEMO-1"],
            vec!["move", "DEMO-1", "started"],
            vec!["create", "demo", "--title", "New", "--body-file", "-"],
            // `children` reads every project, so it refuses them for each parent.
            vec!["children", "OTHER-1"],
        ] {
            let message = store.refused(&args, "conflict");
            assert_eq!(
                message,
                "Two project folders share one key. Rename one of them."
            );
        }
        fs::remove_dir(store.root.join("DEMO")).unwrap();
        assert_eq!(store.snapshot(), before);
    }
}

// T14, recovery: a name that is in use is skipped, and the command ends when no name is free.
#[test]
fn create_skips_a_name_in_use_and_ends_when_none_is_free() {
    let store = Store::new("names", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    store.seed("demo", "demo-2", "not a ticket");
    // Only a volume that ignores case has a name in use that is not the name of a ticket.
    let ignores_case = store.path("demo", "DEMO-2").exists();
    let create = ["create", "demo", "--title", "New", "--body-file", "-"];

    let output = store.run_bounded(&create, "Body\n");
    let created: Value = serde_json::from_slice(&output.stdout).expect("one JSON line");
    let expected = if ignores_case { "DEMO-3" } else { "DEMO-2" };
    assert_eq!(created["id"], expected);
    assert_eq!(
        fs::read_to_string(store.path("demo", "demo-2")).unwrap(),
        "not a ticket"
    );

    // The highest number that a name can hold has no next number.
    store.seed("max", "MAX-18446744073709551615", "not read");
    let last = ["create", "max", "--title", "New", "--body-file", "-"];
    let output = store.run_bounded(&last, "Body\n");
    let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
    assert_eq!(error["code"], "conflict");
    assert_eq!(
        error["message"],
        "The highest ticket number of this project has no next number. Rename that file."
    );

    // A project name has at most 64 characters, so each file name of a write fits a file system.
    let long = "a".repeat(65);
    let too_long = [
        "create",
        long.as_str(),
        "--title",
        "New",
        "--body-file",
        "-",
    ];
    store.refused(&too_long, "invalid_usage");
    assert!(!store.root.join(&long).exists());
    let longest = ["create", &long[..64], "--title", "New", "--body-file", "-"];
    let id = format!("{}-1", "A".repeat(64));
    assert_eq!(store.ok_with(&longest, "Body\n")["id"], id.as_str());
    assert_eq!(store.ok(&["move", &id, "started"])["unchanged"], false);

    // The limit is for a new ticket. A longer project that exists is found, and its tickets are
    // read and changed.
    let key = "B".repeat(65);
    let project = key.to_lowercase();
    let id = format!("{key}-1");
    let ticket = seeded(1, "backlog", "[]").replace("DEMO-1", &id);
    store.seed(&project, &id, &ticket);
    let projects = store.ok(&["projects"])["projects"].clone();
    assert!(projects.as_array().unwrap().contains(&json!(project)));
    assert_eq!(store.ok(&["move", &id, "started"])["unchanged"], false);
    let in_long = [
        "create",
        project.as_str(),
        "--title",
        "New",
        "--body-file",
        "-",
    ];
    store.refused(&in_long, "invalid_usage");

    // An entry that is not a regular file has no number. Its name is skipped like each name in use.
    store.seed(
        "link",
        "LINK-1",
        &seeded(1, "backlog", "[]").replace("DEMO", "LINK"),
    );
    symlink("LINK-1.md", store.path("link", "LINK-18446744073709551615")).unwrap();
    fs::create_dir(store.path("link", "LINK-2")).unwrap();
    let linked = ["create", "link", "--title", "New", "--body-file", "-"];
    let output = store.run_bounded(&linked, "Body\n");
    let created: Value = serde_json::from_slice(&output.stdout).expect("one JSON line");
    assert_eq!(created["id"], "LINK-3");

    if ignores_case {
        for number in 4..104 {
            store.seed("demo", &format!("demo-{number}"), "not a ticket");
        }
        let before = store.snapshot();
        let output = store.run_bounded(&create, "Body\n");
        let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
        assert_eq!(error["code"], "conflict");
        assert_eq!(
            error["message"],
            "Other files use the next ticket names of this project. Rename or remove those files."
        );
        assert_eq!(output.status.code(), Some(2));
        assert_eq!(store.snapshot(), before);
    }
}

// T15, regression: a write does not open a ticket to more readers.
#[test]
fn a_write_keeps_the_access_mode_of_the_ticket() {
    let store = Store::new("mode", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let path = store.path("demo", "DEMO-1");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();

    store.ok_with(&["comment", "DEMO-1", "--body-file", "-"], "Kept\n");
    store.ok(&["move", "DEMO-1", "started"]);

    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o640);
    assert!(store.text("demo", "DEMO-1").contains("Kept"));

    // On macOS the owner can lock a file. A locked ticket gets no write, and the command leaves
    // no file of its own, which would be locked too.
    #[cfg(target_os = "macos")]
    {
        let flag = |flag: &str| {
            let done = Command::new("/usr/bin/chflags")
                .arg(flag)
                .arg(&path)
                .status()
                .unwrap();
            assert!(done.success(), "chflags {flag}");
        };
        flag("uchg");
        let before = store.snapshot();
        let output = store.run(&["move", "DEMO-1", "review"], "");
        let after = store.snapshot();
        // The flag goes before the assertions, so the folder of the test can be removed.
        flag("nouchg");
        let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
        assert_eq!(error["code"], "guard_unavailable", "{error}");
        assert_eq!(after, before);
    }
}

// T16, boundary: one result stays small when a ticket holds a long text.
#[test]
fn a_long_text_is_cut_and_marked() {
    const LIMIT: usize = 64 * 1024;
    let store = Store::new("long", false);
    // Three bytes for each character, so a cut inside a character would not be text.
    let long = "가".repeat(30_000);
    let body = format!(
        "{long}\n\n## Comments\n\n### 2026-01-02T00:00:00Z\n\nFirst {long}\n\n### 2026-01-03T00:00:00Z\n\nLast\n"
    );
    store.seed(
        "demo",
        "DEMO-1",
        &seeded(1, "backlog", "[]").replace("Body 1\n", &body),
    );
    store.seed("demo", "DEMO-2", &seeded(2, "backlog", "[]"));

    let ticket = store.ok(&["get", "DEMO-1", "--comments"]);
    let description = ticket["description"].as_str().unwrap();
    let thread = ticket["thread"].as_str().unwrap();
    assert!(description.len() <= LIMIT && description.len() > LIMIT - 4);
    assert!(description.starts_with("가가"));
    assert!(thread.len() <= LIMIT && thread.len() > LIMIT - 4);
    assert!(
        thread.ends_with("### 2026-01-03T00:00:00Z\n\nLast"),
        "the newest comment stays"
    );
    assert_eq!(ticket["cut"], json!(["description", "thread"]));
    assert_eq!(ticket["file"], json!(store.path("demo", "DEMO-1")));
    assert_eq!(ticket["comments"], 2, "the count covers the whole thread");

    let short = store.ok(&["get", "DEMO-2", "--comments"]);
    assert_eq!(
        short,
        json!({
            "type": "ticket",
            "id": "DEMO-2",
            "meta": {
                "id": "DEMO-2",
                "title": "Ticket 2",
                "state": "backlog",
                "labels": [],
                "created_at": "2026-01-01T00:00:02Z",
                "updated_at": "2026-01-01T00:00:00Z"
            },
            "comments": 0,
            "description": "Body 2",
            "thread": null
        })
    );
    assert_eq!(short.get("thread"), Some(&Value::Null));
    assert!(short.get("cut").is_none() && short.get("file").is_none());
    let meta = store.ok(&["get", "DEMO-1", "--meta"]);
    assert!(meta.get("cut").is_none(), "no text, so no cut");
}

// T17, boundary: other forms that the writers of a shared folder use.
#[test]
fn other_forms_of_a_shared_folder_are_read() {
    let store = Store::new("forms", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    // Windows line ends, a parent as a list of one link, decimal numbers, and a subheading in a comment.
    let ticket = "---\r\nid: DEMO-2\r\ntitle: Windows\r\nstate: todo\r\nparent:\r\n  - \"[[DEMO-1]]\"\r\n\
                  estimate: 1.5\r\ntiny: 1e-07\r\nversion: 1.2.3\r\ncreated_at: 2026-01-01T00:00:00Z\r\n---\r\n\
                  Body\r\n\r\n## Comments\r\n\r\n### 2026-01-02T00:00:00Z\r\n\r\nFirst\r\n\r\n### Note\r\n\r\nText\r\n";
    store.seed("demo", "DEMO-2", ticket);

    let read = store.ok(&["get", "DEMO-2", "--comments"]);
    assert_eq!(read["meta"]["estimate"], json!(1.5));
    assert_eq!(read["meta"]["tiny"], json!(1e-7));
    assert_eq!(read["meta"]["version"], "1.2.3");
    assert_eq!(read["description"], "Body");
    assert_eq!(read["comments"], 1, "a subheading is not a comment");
    assert_eq!(rows(&store.ok(&["children", "DEMO-1"])), ["DEMO-2"]);

    // The children come from every project, and a limit keeps the most recently created.
    let other = seeded(3, "backlog", "[]")
        .replace("DEMO-3", "OTHER-1")
        .replace("created_at", "parent: \"[[DEMO-1]]\"\ncreated_at");
    store.seed("other", "OTHER-1", &other);
    assert_eq!(
        rows(&store.ok(&["children", "DEMO-1"])),
        ["DEMO-2", "OTHER-1"]
    );
    let last = store.ok(&["children", "DEMO-1", "--limit", "1"]);
    assert_eq!(rows(&last), ["OTHER-1"]);
    assert_eq!(last["matched"], 2);

    store.ok_with(&["comment", "DEMO-2", "--body-file", "-"], "Second\n");
    let written = fs::read_to_string(store.path("demo", "DEMO-2")).unwrap();
    assert_eq!(written.matches("## Comments").count(), 1, "{written}");
    let read = store.ok(&["get", "DEMO-2", "--comments"]);
    assert_eq!(read["comments"], 2);
    assert!(read["thread"].as_str().unwrap().ends_with("Second"));
}

// T18, regression: the time of a write is the time of the write, not of the start of the command.
#[test]
fn a_writer_that_waits_for_its_input_does_not_set_an_earlier_time() {
    let store = Store::new("clock", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let updated = || store.ok(&["get", "DEMO-1", "--meta"])["meta"]["updated_at"].clone();

    let mut waiting = store
        .command(&["comment", "DEMO-1", "--body-file", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    thread::sleep(Duration::from_millis(1100));
    store.ok(&["move", "DEMO-1", "started"]);
    let moved = updated();
    waiting.stdin.take().unwrap().write_all(b"Late\n").unwrap();
    assert!(waiting.wait_with_output().unwrap().status.success());

    let commented = updated();
    assert!(
        commented.as_str() >= moved.as_str(),
        "{commented} is before {moved}"
    );
}

// T21, recovery: a writer that never frees the lock does not stop each later command for ever.
#[test]
fn a_held_lock_ends_a_write_with_busy() {
    let store = Store::new("busy", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let lock = fs::File::create(store.root.join(".tracker.lock")).unwrap();
    lock.lock().unwrap();
    let before = store.snapshot();

    let create = ["create", "demo", "--title", "New", "--body-file", "-"];
    let outputs = thread::scope(|scope| {
        let moved = scope.spawn(|| store.run_bounded(&["move", "DEMO-1", "started"], ""));
        let created = scope.spawn(|| store.run_bounded(&create, "Body\n"));
        [moved.join().unwrap(), created.join().unwrap()]
    });
    for output in outputs {
        let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
        assert_eq!(error["code"], "busy", "{error}");
        assert_eq!(
            error["message"],
            "Another writer holds the lock of the ticket folder. Nothing was written. Try again."
        );
        assert_eq!(output.status.code(), Some(2));
    }
    assert_eq!(store.snapshot(), before);
    // A read does not wait for the lock.
    assert_eq!(store.ok(&["get", "DEMO-1", "--meta"])["id"], "DEMO-1");

    lock.unlock().unwrap();
    assert_eq!(store.ok(&["move", "DEMO-1", "started"])["unchanged"], false);
}

// T23, negative: the lock is opened only as a regular file, so it leads to no other file and to no wait.
#[test]
fn a_lock_that_is_not_a_regular_file_is_refused() {
    let store = Store::new("lock-kind", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let lock = store.root.join(".tracker.lock");
    let outside = store.root.parent().unwrap().join("outside-lock");
    let before = store.snapshot();
    let refused = || {
        let create = ["create", "demo", "--title", "New", "--body-file", "-"];
        for output in [
            store.run_bounded(&["move", "DEMO-1", "started"], ""),
            store.run_bounded(&create, "Body\n"),
        ] {
            let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
            assert_eq!(error["code"], "guard_unavailable", "{error}");
            let message = error["message"].as_str().unwrap();
            assert!(message.contains(".tracker.lock"), "{message}");
            assert!(output.stdout.is_empty());
        }
        assert_eq!(store.snapshot(), before);
    };

    // A link to a file that does not exist: no file appears at the other end.
    symlink(&outside, &lock).unwrap();
    refused();
    assert!(fs::symlink_metadata(&outside).is_err());
    fs::remove_file(&lock).unwrap();

    // A pipe: the command does not wait for a reader.
    assert!(
        Command::new("mkfifo")
            .arg(&lock)
            .status()
            .unwrap()
            .success()
    );
    refused();
    fs::remove_file(&lock).unwrap();

    fs::create_dir(&lock).unwrap();
    refused();
    fs::remove_dir(&lock).unwrap();

    assert_eq!(store.ok(&["move", "DEMO-1", "started"])["unchanged"], false);
    assert!(fs::symlink_metadata(&lock).unwrap().is_file());
}

// T25, boundary: the whole result of a read has a limit, not only each text in it.
#[test]
fn a_result_over_the_limit_is_refused() {
    let store = Store::new("result-size", false);
    let long = "a".repeat(60_000);
    let ids: Vec<String> = (1..=20).map(|number| format!("DEMO-{number}")).collect();
    for (index, id) in ids.iter().enumerate() {
        let ticket = seeded(index + 1, "backlog", "[]").replace("Body", &long);
        store.seed("demo", id, &ticket);
    }
    let get = |count: usize, switch: Option<&'static str>| {
        let mut args = vec!["get"];
        args.extend(ids[..count].iter().map(String::as_str));
        args.extend(switch);
        store.run(&args, "")
    };

    let half = get(10, None);
    assert!(half.status.success());
    assert_eq!(String::from_utf8(half.stdout).unwrap().lines().count(), 10);
    let meta = get(20, Some("--meta"));
    assert_eq!(String::from_utf8(meta.stdout).unwrap().lines().count(), 20);

    let all = get(20, None);
    assert_eq!(all.status.code(), Some(2));
    assert!(all.stdout.is_empty());
    let error: Value = serde_json::from_slice(&all.stderr).expect("one JSON error");
    assert_eq!(
        error,
        json!({
            "code": "too_large",
            "message": "The result is larger than 1 MiB. Ask for fewer tickets, or for less of each ticket."
        })
    );

    // The limit counts each byte of the output, with the line end.
    let with_note = |length: usize| {
        let note = format!("labels: []\nnote: \"{}\"", "a".repeat(length));
        let ticket = seeded(30, "backlog", "[]").replace("labels: []", &note);
        store.seed("demo", "DEMO-30", &ticket);
        store.run(&["get", "DEMO-30", "--meta"], "")
    };
    let other_bytes = with_note(10).stdout.len() - 10;
    let fits = with_note(1024 * 1024 - other_bytes);
    assert!(fits.status.success());
    assert_eq!(fits.stdout.len(), 1024 * 1024);
    let over = with_note(1024 * 1024 - other_bytes + 1);
    assert_eq!(over.status.code(), Some(2));
    assert!(over.stdout.is_empty());
    let error: Value = serde_json::from_slice(&over.stderr).expect("one JSON error");
    assert_eq!(error["code"], "too_large");

    // `get` stops at the first ticket that does not fit. It does not look for the tickets after it.
    let mut args = vec!["get"];
    args.extend(ids.iter().map(String::as_str));
    args.push("DEMO-999");
    store.refused(&args, "too_large");
}

// T26, boundary: a `## Comments` line inside fenced code is an example, not the heading.
#[test]
fn a_heading_inside_fenced_code_stays_in_the_description() {
    let store = Store::new("fenced", true);
    let example = "How a ticket looks:\n\n```markdown\n## Comments\n\n### 2026-01-01T00:00:00Z\n\nAn example\n```\n";
    store.seed(
        "demo",
        "DEMO-1",
        &seeded(1, "backlog", "[]").replace("Body 1\n", example),
    );
    let comment = ["comment", "DEMO-1", "--body-file", "-"];
    let headings = || {
        let written = fs::read_to_string(store.path("demo", "DEMO-1")).unwrap();
        written.matches("## Comments").count()
    };

    let read = store.ok(&["get", "DEMO-1", "--comments"]);
    assert_eq!(read["description"], example.trim());
    assert_eq!(read["thread"], Value::Null);
    assert_eq!(read["comments"], 0);

    // The first comment gets a heading of its own, after the example.
    store.ok_with(&comment, "See:\n\n```\n### 2026-01-01T00:00:00Z\n```\n");
    assert_eq!(headings(), 2);
    let read = store.ok(&["get", "DEMO-1", "--comments"]);
    assert_eq!(read["description"], example.trim());
    assert_eq!(
        read["comments"], 1,
        "a time inside fenced code is not a comment"
    );
    assert!(read["thread"].as_str().unwrap().ends_with("```"));

    // The second comment goes into that section.
    store.ok_with(&comment, "Second\n");
    assert_eq!(headings(), 2);
    let read = store.ok(&["get", "DEMO-1", "--comments"]);
    assert_eq!(read["comments"], 2);
    assert!(read["thread"].as_str().unwrap().ends_with("Second"));

    // Fenced code without an end would hold a new comment, so the command does not write it.
    let open = seeded(2, "backlog", "[]").replace("Body 2\n", "Example:\n\n~~~\ncode\n");
    store.seed("demo", "DEMO-2", &open);
    let before = store.snapshot();
    let output = store.run(&["comment", "DEMO-2", "--body-file", "-"], "Approved\n");
    let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
    assert_eq!(error["code"], "invalid_ticket", "{error}");
    assert!(error["message"].as_str().unwrap().contains("fenced code"));
    assert!(output.stdout.is_empty());
    assert_eq!(store.snapshot(), before);

    // A comment that ends the code and brings a heading of its own does not make the ticket
    // right: the heading that the command writes would still be inside the code. The body
    // alone has no open code, so only the place of the written heading tells.
    let thread = "Body 2\n\n## Comments\n\n### 2026-01-01T00:00:00Z\n\n~~~\nexample\n";
    let ticket = seeded(2, "backlog", "[]").replace("Body 2\n", thread);
    store.seed("demo", "DEMO-2", &ticket);
    let before = store.snapshot();
    let pasted = "~~~\n### 2026-01-03T00:00:00Z\n~~~\nPasted note\n";
    let output = store.run(&["comment", "DEMO-2", "--body-file", "-"], pasted);
    let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
    assert_eq!(error["code"], "invalid_ticket", "{error}");
    assert_eq!(store.snapshot(), before);

    // A heading without a time ends no list item for `get`, so the last line of this thread
    // starts code without an end. The comment would not be counted, so it is not written.
    let thread = "Body 2\n\n## Comments\n\n- ~~~\n### Note\n  ~~~\n~~~\n";
    let ticket = seeded(2, "backlog", "[]").replace("Body 2\n", thread);
    store.seed("demo", "DEMO-2", &ticket);
    let before = store.snapshot();
    assert_eq!(store.ok(&["get", "DEMO-2"])["comments"], 0);
    let output = store.run(&["comment", "DEMO-2", "--body-file", "-"], "Approved\n");
    let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
    assert_eq!(error["code"], "invalid_ticket", "{error}");
    assert_eq!(store.snapshot(), before);

    // A body with fenced code without an end would stop each later comment, so it is refused,
    // also when a line before the code holds only `#`.
    for body in [
        "Log:\n\n```\npartial output\n",
        "#\n# usage\n#\n\n```\npartial output\n",
    ] {
        for args in [
            vec!["comment", "DEMO-1", "--body-file", "-"],
            vec!["create", "demo", "--title", "New", "--body-file", "-"],
        ] {
            let output = store.run(&args, body);
            let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
            assert_eq!(error["code"], "invalid_usage", "{error}");
            let message = error["message"].as_str().unwrap();
            assert!(message.contains("fenced code"), "{message}");
            assert!(output.stdout.is_empty());
            assert_eq!(store.snapshot(), before);
        }
    }
    store.ok_with(&comment, "Third\n");
    assert_eq!(store.ok(&["get", "DEMO-1", "--comments"])["comments"], 3);

    // The first line of a comment keeps its indent. With four spaces a line of marks is code,
    // and it starts no fenced code.
    store.ok_with(&comment, "\n    ~~~\n    example\n");
    let written = store.text("demo", "DEMO-1");
    assert!(
        written.ends_with(">\n\n    ~~~\n    example\n"),
        "{written}"
    );
    store.ok_with(&comment, "Fifth\n");
    assert_eq!(store.ok(&["get", "DEMO-1", "--comments"])["comments"], 5);

    // The first line of a text keeps its indent, so a reader of the result counts the comments
    // that the command counts.
    let indented = "    code\n\n## Comments\n\n    ~~~\n\n### 2026-01-03T00:00:00Z\n\nActual\n";
    let ticket = seeded(3, "backlog", "[]").replace("Body 3\n", indented);
    store.seed("demo", "DEMO-3", &ticket);
    let read = store.ok(&["get", "DEMO-3", "--comments"]);
    assert_eq!(read["comments"], 1);
    assert_eq!(read["description"], "    code");
    assert_eq!(
        read["thread"],
        "    ~~~\n\n### 2026-01-03T00:00:00Z\n\nActual"
    );
}

// T27, regression: a write looks for the ticket again after its wait for the lock.
#[test]
fn a_ticket_that_becomes_a_link_during_the_wait_for_the_lock_is_not_followed() {
    let store = Store::new("late-link", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let path = store.path("demo", "DEMO-1");
    let outside = store.root.parent().unwrap().join("outside.md");
    fs::write(&outside, seeded(1, "backlog", "[]")).unwrap();
    let lock = fs::File::create(store.root.join(".tracker.lock")).unwrap();
    lock.lock().unwrap();

    let output = thread::scope(|scope| {
        let moved = scope.spawn(|| store.run_bounded(&["move", "DEMO-1", "started"], ""));
        // The command has found the ticket, and it waits for the lock.
        thread::sleep(Duration::from_millis(500));
        fs::remove_file(&path).unwrap();
        symlink(&outside, &path).unwrap();
        lock.unlock().unwrap();
        moved.join().unwrap()
    });

    let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
    assert_eq!(error["code"], "not_found", "{error}");
    assert!(output.stdout.is_empty());
    assert_eq!(
        fs::read_to_string(&outside).unwrap(),
        seeded(1, "backlog", "[]")
    );
    assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
}

// T9, regression: the fixture commands and the MCP tool list do not gain ticket access.
#[test]
fn the_fixture_and_mcp_entry_points_stay_without_ticket_access() {
    let store = Store::new("separate", true);
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let before = store.snapshot();

    // A fixture command with the configuration of the folder gives nothing of a ticket.
    let agentctl = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_agentctl"))
            .env_clear()
            .env("AGENTCTL_CONFIG", &store.config)
            .args(args)
            .output()
            .unwrap();
        String::from_utf8([output.stdout, output.stderr].concat()).unwrap()
    };
    for args in [
        ["fixture", "status", "demo", "DEMO-1"].as_slice(),
        [
            "fixture",
            "preview-request",
            "demo",
            "DEMO-1",
            "request-1",
            "move",
        ]
        .as_slice(),
    ] {
        let printed = agentctl(args);
        assert!(
            !printed.is_empty() && !printed.contains("Ticket 1"),
            "{printed}"
        );
    }
    let help = agentctl(&["--help"]);
    for verb in [
        "projects", "list", "get", "children", "create", "label", "comment", "move",
    ] {
        assert!(help.contains(&format!("agentctl ticket {verb}")), "{verb}");
    }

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
