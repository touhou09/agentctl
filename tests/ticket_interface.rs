//! Runs `agentctl ticket` against throwaway ticket folders. All data is synthetic.
#![cfg(unix)]

use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime};

struct Store {
    root: PathBuf,
    config: PathBuf,
}

impl Store {
    fn new(name: &str) -> Self {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("tickets-{name}"));
        let _ = fs::remove_dir_all(&dir);
        let root = dir.join("tickets");
        fs::create_dir_all(&root).unwrap();
        let config = dir.join("config.json");
        fs::write(&config, json!({"tickets": {"root": root}}).to_string()).unwrap();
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

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).stdin(Stdio::null()).output().unwrap()
    }

    fn lines(&self, args: &[&str]) -> Vec<Value> {
        let output = self.run(args);
        assert!(output.status.success(), "{args:?} failed: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).expect("one JSON value per line"))
            .collect()
    }

    fn ok(&self, args: &[&str]) -> Value {
        let mut lines = self.lines(args);
        assert_eq!(lines.len(), 1, "{args:?} printed {lines:?}");
        lines.remove(0)
    }

    fn refused(&self, args: &[&str], code: &str) -> String {
        let output = self.run(args);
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

    /// The folder above the root and every file and folder under it, each with its kind and its
    /// time of change, and each file with its content, so a test can show that the state after a
    /// command is the state before it. A file that is made and removed again changes the time of
    /// its folder.
    fn snapshot(&self) -> Vec<(PathBuf, String, SystemTime, Vec<u8>)> {
        let entry = |path: PathBuf| {
            let kind = format!("{:?}", fs::symlink_metadata(&path).unwrap().file_type());
            let changed = fs::metadata(&path).unwrap().modified().unwrap();
            let content = if path.is_dir() {
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            (path, kind, changed, content)
        };
        let top = self.root.parent().unwrap().to_path_buf();
        let mut files = vec![entry(top.clone())];
        let mut folders = vec![top];
        while let Some(folder) = folders.pop() {
            for path in fs::read_dir(folder).unwrap() {
                let path = path.unwrap().path();
                if path.is_dir() {
                    folders.push(path.clone());
                }
                files.push(entry(path));
            }
        }
        files.sort();
        files
    }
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

// T1, happy: with seeded files, each of the four commands gives the documented JSON.
#[test]
fn seeded_tickets_are_read_in_the_documented_json() {
    let store = Store::new("read");
    store.seed(
        "demo",
        "DEMO-1",
        "---\nid: \"DEMO-1\"\ntitle: \"Expire the session\"\nstate: \"backlog\"\nlabels: [\"auth\"]\n\
         created_at: \"2026-01-01T00:00:00Z\"\nupdated_at: \"2026-01-01T00:00:00Z\"\n---\n\
         ## Done when\n- [ ] an expired token gets 401\n",
    );
    store.seed(
        "demo",
        "DEMO-2",
        "---\nid: \"DEMO-2\"\ntitle: \"Reject an expired token\"\nstate: \"completed\"\nlabels: [\"api\", \"auth\"]\n\
         parent: \"[[DEMO-1]]\"\nrelated: [\"[[DEMO-1]]\"]\ncreated_at: \"2026-01-02T00:00:00Z\"\n\
         updated_at: \"2026-01-04T00:00:00Z\"\ncompleted_at: \"2026-01-04T00:00:00Z\"\n---\n\
         Child body\n\n## Comments\n\n### 2026-01-03T00:00:00Z\n\nPR opened: example/app#12\n",
    );

    let meta = json!({
        "id": "DEMO-2",
        "title": "Reject an expired token",
        "state": "completed",
        "labels": ["api", "auth"],
        "parent": "[[DEMO-1]]",
        "related": ["[[DEMO-1]]"],
        "created_at": "2026-01-02T00:00:00Z",
        "updated_at": "2026-01-04T00:00:00Z",
        "completed_at": "2026-01-04T00:00:00Z"
    });
    assert_eq!(
        store.ok(&["get", "DEMO-2"]),
        json!({
            "type": "ticket",
            "id": "DEMO-2",
            "meta": meta,
            "comments": 1,
            "description": "Child body"
        })
    );
    // `--meta` omits the description, and `--comments` adds the thread.
    assert_eq!(
        store.ok(&["get", "DEMO-2", "--meta"]),
        json!({"type": "ticket", "id": "DEMO-2", "meta": meta, "comments": 1})
    );
    assert_eq!(
        store.ok(&["get", "DEMO-2", "--comments"]),
        json!({
            "type": "ticket",
            "id": "DEMO-2",
            "meta": meta,
            "comments": 1,
            "description": "Child body",
            "thread": "### 2026-01-03T00:00:00Z\n\nPR opened: example/app#12"
        })
    );
    // A ticket without comments has the thread `null`. A short text has no `cut` and no `file`.
    assert_eq!(
        store.ok(&["get", "DEMO-1", "--comments"]),
        json!({
            "type": "ticket",
            "id": "DEMO-1",
            "meta": {
                "id": "DEMO-1",
                "title": "Expire the session",
                "state": "backlog",
                "labels": ["auth"],
                "created_at": "2026-01-01T00:00:00Z",
                "updated_at": "2026-01-01T00:00:00Z"
            },
            "comments": 0,
            "description": "## Done when\n- [ ] an expired token gets 401",
            "thread": null
        })
    );

    // One line per ticket, in the order of the arguments.
    let both = store.lines(&["get", "DEMO-2", "DEMO-1", "--meta"]);
    assert_eq!(both.len(), 2);
    assert_eq!(both[0]["id"], "DEMO-2");
    assert_eq!(both[1]["id"], "DEMO-1");
    // `--meta` omits the description also with `--comments`.
    let both = store.lines(&["get", "DEMO-2", "DEMO-1", "--meta", "--comments"]);
    assert_eq!(
        both,
        [
            json!({
                "type": "ticket",
                "id": "DEMO-2",
                "meta": meta,
                "comments": 1,
                "thread": "### 2026-01-03T00:00:00Z\n\nPR opened: example/app#12"
            }),
            json!({
                "type": "ticket",
                "id": "DEMO-1",
                "meta": {
                    "id": "DEMO-1",
                    "title": "Expire the session",
                    "state": "backlog",
                    "labels": ["auth"],
                    "created_at": "2026-01-01T00:00:00Z",
                    "updated_at": "2026-01-01T00:00:00Z"
                },
                "comments": 0,
                "thread": null
            })
        ]
    );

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

// T2, negative: the build has no write command, and no command creates or changes a file.
#[test]
fn no_command_writes() {
    let store = Store::new("read-only");
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[\"api\"]"));
    let child = seeded(2, "started", "[]")
        .replace("created_at", "parent: \"[[DEMO-1]]\"\ncreated_at")
        .replace(
            "Body 2\n",
            "Body 2\n\n## Comments\n\n### 2026-01-02T00:00:00Z\n\nFirst\n",
        );
    store.seed("demo", "DEMO-2", &child);
    let body = store.root.parent().unwrap().join("body.md");
    fs::write(&body, "Body\n").unwrap();
    let body = body.to_str().unwrap();
    let before = store.snapshot();
    let unchanged = |args: &[&str]| {
        assert_eq!(store.snapshot(), before, "{args:?}");
        let lock = store.root.join(".tracker.lock");
        assert!(fs::symlink_metadata(lock).is_err(), "{args:?}");
    };

    for args in [
        vec!["create", "demo", "--title", "New", "--body-file", body],
        vec!["create", "other", "--title", "New", "--body-file", body],
        vec!["label", "DEMO-1", "--add", "auth"],
        vec!["comment", "DEMO-1", "--body-file", body],
        vec!["move", "DEMO-1", "started"],
    ] {
        let message = store.refused(&args, "invalid_usage");
        assert_eq!(message, "Use agentctl --help for ticket commands.");
        unchanged(&args);
    }
    assert!(!store.root.join("other").exists());

    for args in [
        vec!["projects"],
        vec!["list", "demo"],
        vec![
            "list",
            "demo",
            "--state",
            "backlog",
            "--label",
            "api",
            "--since",
            "2026-01-01",
            "--limit",
            "1",
        ],
        vec!["children", "DEMO-1"],
        vec!["get", "DEMO-1"],
        vec!["get", "DEMO-2", "--meta"],
        vec!["get", "DEMO-1", "DEMO-2", "--comments"],
    ] {
        assert!(!store.lines(&args).is_empty(), "{args:?}");
        unchanged(&args);
    }
    store.refused(&["get", "DEMO-9"], "not_found");
    unchanged(&["get", "DEMO-9"]);
}

// T3, negative: an argument outside the documented form, an unknown ID and an unknown project
// are refused, each with a fixed message.
#[test]
fn arguments_outside_the_documented_shape_are_refused() {
    let store = Store::new("arguments");
    store.seed("demo", "DEMO-1", &seeded(1, "backlog", "[]"));
    let before = store.snapshot();

    for args in [
        vec![],
        vec!["approve", "DEMO-1"],
        vec!["projects", "extra"],
        vec!["list"],
        vec!["list", "../example"],
        vec!["list", "demo", "--limit", "0"],
        vec!["list", "demo", "--limit", "501"],
        vec!["list", "demo", "--limit", "+2"],
        vec!["list", "demo", "--limit", "007"],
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
        // The key of an ID is the name of a folder in capitals, so it has no small letter.
        vec!["get", "demo-1"],
        vec!["get", "DEMO-1", "Demo-1"],
        vec!["children", "demo-1"],
        vec!["children"],
        vec!["children", "DEMO"],
        vec!["children", "DEMO-1", "--limit", "0"],
        // An argument outside its form is refused before the folder is read, so a project or
        // a ticket that does not exist does not change the answer.
        vec!["list", "other", "--limit", "0"],
        vec!["list", "other", "--state", "doing"],
        vec!["get", "DEMO-9", "DEMO"],
        vec!["children", "OTHER-1", "--limit", "501"],
        // The value of a flag does not start with `--`, so a flag is never the value of another.
        vec!["list", "demo", "--label", "--state"],
        vec!["list", "demo", "--label", "--state", "backlog"],
        vec!["list", "demo", "--since", "--limit"],
    ] {
        let message = store.refused(&args, "invalid_usage");
        assert_eq!(
            message, "Use agentctl --help for ticket commands.",
            "{args:?}"
        );
        // The answer does not need a configuration: it is the same answer, byte for byte.
        let output = store
            .command(&args)
            .env("AGENTCTL_CONFIG", store.root.join("missing.json"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let configured = store.run(&args);
        assert_eq!(
            (output.status.code(), &output.stdout, &output.stderr),
            (Some(2), &configured.stdout, &configured.stderr),
            "{args:?} without a configuration"
        );
    }
    // An argument that is not Unicode text is refused before a ticket command gets it.
    let output = store
        .command(&["get", "DEMO-1"])
        .arg(OsStr::from_bytes(&[0xff]))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let error: Value = serde_json::from_slice(&output.stderr).expect("one JSON error");
    assert_eq!(
        error,
        json!({"code": "invalid_usage", "message": "Use agentctl --help for ticket commands."})
    );
    assert!(output.stdout.is_empty());
    assert_eq!(output.status.code(), Some(2));

    for args in [vec!["get", "DEMO-2"], vec!["get", "OTHER-1"]] {
        assert_eq!(store.refused(&args, "not_found"), "No such ticket.");
    }
    assert_eq!(
        store.refused(&["list", "other"], "not_found"),
        "No such project folder."
    );
    assert_eq!(store.snapshot(), before);
}

// T4, negative: without a usable configuration file, a command gives `not_configured`.
#[test]
fn a_missing_or_incomplete_configuration_is_refused() {
    let store = Store::new("configuration");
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
    // `tickets` has no field for writes. With this field, only the unknown field is at fault.
    let with_write = json!({"tickets": {"root": store.root, "write": true}}).to_string();
    // A list in the place of an object names no field, and a field that is there twice names
    // two folders.
    let as_list = json!({"tickets": [store.root]}).to_string();
    let lists = json!([[store.root]]).to_string();
    let root = json!(store.root).to_string();
    let twice = format!(r#"{{"tickets": {{"root": {root}, "root": {root}}}}}"#);
    // The file has one field. Another field next to `tickets` is at fault too, once or twice.
    let other = json!({"tickets": {"root": store.root}, "other": true}).to_string();
    let other_twice =
        format!(r#"{{"tickets": {{"root": {root}}}, "root": "/first", "root": "/second"}}"#);
    let tickets_twice =
        format!(r#"{{"tickets": {{"root": {root}}}, "tickets": {{"root": {root}}}}}"#);
    for content in [
        "not json",
        "{}",
        r#"{"tickets": {}}"#,
        r#"{"tickets": {"root": "relative/path"}}"#,
        r#"{"tickets": {"root": "/nonexistent/agentctl-example"}}"#,
        r#"{"tickets": {"root": "/tmp", "writes": true}}"#,
        with_write.as_str(),
        as_list.as_str(),
        lists.as_str(),
        twice.as_str(),
        other.as_str(),
        other_twice.as_str(),
        tickets_twice.as_str(),
    ] {
        fs::write(&store.config, content).unwrap();
        list(&|_| {});
    }
    fs::write(&store.config, &with_write).unwrap();
    // The name of a command is checked first. A configuration that asks for writes makes no
    // write command.
    assert_eq!(
        store.refused(&["move", "DEMO-1", "started"], "invalid_usage"),
        "Use agentctl --help for ticket commands."
    );

    // A relative folder that exists from the working folder of the command is refused too.
    fs::write(&store.config, r#"{"tickets": {"root": "tickets"}}"#).unwrap();
    list(&|command| {
        command.current_dir(store.root.parent().unwrap());
    });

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
    // An empty or relative HOME names no folder: the file under the working folder is not read.
    for relative in ["", "."] {
        list(&|command| {
            command
                .env_remove("AGENTCTL_CONFIG")
                .env("HOME", relative)
                .current_dir(&home);
        });
    }
    // Only a regular file is read. A pipe without a writer would hold the command at its open,
    // a pipe with a writer could give it a configuration, and a device has no end.
    for (with_writer, device) in [(false, false), (true, false), (false, true)] {
        let pipe = match device {
            true => PathBuf::from("/dev/zero"),
            false => store
                .root
                .parent()
                .unwrap()
                .join(format!("pipe-{with_writer}.json")),
        };
        let made = device
            || Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success();
        assert!(made);
        // A handle for reads and writes opens a pipe without a wait, and the text stays in the pipe.
        let writer = with_writer.then(|| {
            let mut writer = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&pipe)
                .unwrap();
            let valid = json!({"tickets": {"root": store.root}}).to_string();
            writer.write_all(valid.as_bytes()).unwrap();
            writer
        });
        let mut waiting = store
            .command(&["projects"])
            .env("AGENTCTL_CONFIG", &pipe)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let started = Instant::now();
        while waiting.try_wait().unwrap().is_none() {
            if started.elapsed() > Duration::from_secs(5) {
                waiting.kill().unwrap();
                panic!("the command waits at a pipe");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = waiting.wait_with_output().unwrap();
        drop(writer);
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["code"], "not_configured", "{output:?}");
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
    }

    // With both, the file that AGENTCTL_CONFIG names counts: its folder has no project.
    let empty = store.root.parent().unwrap().join("empty");
    fs::create_dir_all(&empty).unwrap();
    fs::write(
        &store.config,
        json!({"tickets": {"root": empty}}).to_string(),
    )
    .unwrap();
    let folder = store.config.parent().unwrap();
    let cases: [&dyn Fn(&mut Command); 3] = [
        &|command| {
            command.env("HOME", &home);
        },
        // HOME names the other file only, so a relative HOME does not count here.
        &|command| {
            command.env("HOME", ".");
        },
        // A relative path in AGENTCTL_CONFIG starts at the working folder.
        &|command| {
            command
                .env("AGENTCTL_CONFIG", "config.json")
                .current_dir(folder);
        },
    ];
    for configure in cases {
        let mut command = store.command(&["list", "demo"]);
        configure(&mut command);
        let output = command.stdin(Stdio::null()).output().unwrap();
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["code"], "not_found", "{output:?}");
    }
}

// T5, boundary: a list shows the 50 most recently created matches, and each filter selects the
// documented rows.
#[test]
fn a_list_is_bounded_and_filtered() {
    let store = Store::new("list");
    for number in 1..=60 {
        let state = if number % 20 == 0 {
            "started"
        } else {
            "backlog"
        };
        let labels = match number {
            60 => "[\"api\", \"auth\"]",
            30 => "[\"api\"]",
            45 => "[\"auth\"]",
            _ => "[]",
        };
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
    assert_eq!(
        rows(&store.ok(&["list", "demo", "--label", "api"])),
        ["DEMO-30", "DEMO-60"]
    );
    assert_eq!(
        rows(&store.ok(&["list", "demo", "--label", "auth"])),
        ["DEMO-45", "DEMO-60"]
    );
    for labels in [["api", "auth"], ["auth", "api"]] {
        let list = store.ok(&["list", "demo", "--label", labels[0], "--label", labels[1]]);
        assert_eq!(rows(&list), ["DEMO-60"], "each label of the filter counts");
    }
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
    // A flag can come before the project.
    let orders = [
        ["list", "--limit", "2", "--state", "backlog", "demo"],
        ["list", "demo", "--state", "backlog", "--limit", "2"],
    ]
    .map(|args| store.ok(&args));
    assert_eq!(orders[0], orders[1], "the place of a flag changes nothing");
    assert_eq!(rows(&orders[0]), ["DEMO-58", "DEMO-59"]);
    assert_eq!(orders[0]["matched"], 57, "the matches before the limit");
    // `states` has a key for each state that a ticket of the project has, and no other key.
    assert_eq!(orders[0]["states"], json!({"backlog": 57, "started": 3}));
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

// T6, boundary: a file in the form that Obsidian writes is read.
#[test]
fn obsidian_style_frontmatter_is_read() {
    let store = Store::new("obsidian");
    let text = " --- \t\nid: DEMO-7\ntitle: 'It''s a plain title'\nstate: todo\nlabels:\n  - auth\n- api\n\
                priority: 2\nreviewed: true\ncustom-note: keep: this value\nempty_prop:\nnothing: null\ntilde: ~\ndraft: false\n\
                block: |\n  \t\n\
                mixed: [\"a\"]\n  - b\nparent: \"[[DEMO-1]]\"\n\
                created_at: 2026-11-03T10:00:00Z\nupdated_at: 2026-11-03T10:00:00Z\n---\n\n## Done when\n- [ ] x\n";
    store.seed("demo", "DEMO-7", text);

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
            "nothing": null,
            "tilde": null,
            "draft": false,
            "block": "|",
            "mixed": ["a", "b"],
            "parent": "[[DEMO-1]]",
            "created_at": "2026-11-03T10:00:00Z",
            "updated_at": "2026-11-03T10:00:00Z"
        })
    );
    assert_eq!(ticket["description"], "## Done when\n- [ ] x");
    assert_eq!(store.ok(&["children", "DEMO-1"])["rows"][0][0], "DEMO-7");

    // A plain parent in the form of an ID is that ID, alone and as an item, also when the ID
    // has the form of a number. Another field with that form is a number.
    let child = |parent: &str, minute: u8| {
        format!(
            "---\ntitle: T\nstate: todo\nparent:{parent}\nestimate: 1E-2\ncreated_at: 2026-01-01T00:0{minute}:00Z\n---\n"
        )
    };
    store.seed("1e", "1E-3", &child(" 1E-2", 1));
    store.seed("1e", "1E-4", &child("\n  - 1E-2", 2));
    // In a value in JSON form the same characters are a number, and a number is no parent.
    store.seed("1e", "1E-5", &child(" [1E-2]", 3));
    assert_eq!(rows(&store.ok(&["children", "1E-2"])), ["1E-3", "1E-4"]);
    let plain = store.ok(&["get", "1E-3", "--meta"])["meta"].clone();
    assert_eq!(
        (&plain["parent"], &plain["estimate"]),
        (&json!("1E-2"), &json!(0.01))
    );
    assert_eq!(
        store.ok(&["get", "1E-4", "--meta"])["meta"]["parent"],
        json!(["1E-2"])
    );
}

// T7, recovery: a file that is not a ticket, or that cannot be opened, stops a command that
// reads it. The message names the file and the fault, and another ticket stays readable.
#[test]
fn an_unreadable_ticket_stops_the_command_and_names_the_file() {
    let store = Store::new("unreadable");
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
        // A line that is no field and no item: a comment, and a field without a name.
        (
            seeded(2, "backlog", "[]").replace("title:", "# note\ntitle:"),
            "line 3",
        ),
        (
            seeded(2, "backlog", "[]").replace("title:", ":: x\ntitle:"),
            "line 3",
        ),
        (
            seeded(2, "backlog", "[]").replace("title:", ": x\ntitle:"),
            "line 3",
        ),
        // No white space after the colon, and a name that starts with `#` or with `-`.
        (
            seeded(2, "backlog", "[]").replace("title:", "key:value\ntitle:"),
            "line 3",
        ),
        (
            seeded(2, "backlog", "[]").replace("title:", "# note: x\ntitle:"),
            "line 3",
        ),
        (
            seeded(2, "backlog", "[]").replace("title:", "-k: v\ntitle:"),
            "line 3",
        ),
        // A number is not the name of a field of an object.
        (seeded(2, "backlog", "{1e400: 1}"), "line 5"),
        // An indented `---` line does not end the frontmatter, so no field after it is lost.
        (
            seeded(2, "backlog", "[]").replace("title: \"Ticket 2\"", "title: |\n  ---"),
            "line 4",
        ),
        (
            seeded(2, "backlog", "[]").replace("title:", "note: >\n  ---\ntitle:"),
            "line 4",
        ),
        // After the state too: an end at that line would leave a ticket that is whole.
        (
            seeded(2, "backlog", "[]").replace("labels: []", "labels: []\nnote: |\n  ---"),
            "line 7",
        ),
        // A byte order mark before the first line.
        (
            format!("\u{feff}{}", seeded(2, "backlog", "[]")),
            "frontmatter",
        ),
    ] {
        store.seed("demo", "DEMO-2", &bad);
        let before = store.snapshot();
        for args in [
            vec!["list", "demo"],
            vec!["get", "DEMO-2"],
            vec!["children", "DEMO-1"],
        ] {
            let message = store.refused(&args, "invalid_ticket");
            assert!(message.contains("DEMO-2.md"), "{message}");
            assert!(message.contains(reason), "{message} does not name {reason}");
        }
        assert_eq!(store.snapshot(), before);
        // A readable ticket is still available by its ID.
        assert_eq!(store.ok(&["get", "DEMO-1", "--meta"])["id"], "DEMO-1");
    }

    // A file that is not UTF-8 text is named in the same way.
    fs::write(store.path("demo", "DEMO-2"), b"---\ntitle: \xff\n---\n").unwrap();
    let readers = [
        vec!["list", "demo"],
        vec!["get", "DEMO-2"],
        vec!["children", "DEMO-1"],
    ];
    for args in &readers {
        let message = store.refused(args, "invalid_ticket");
        assert!(message.contains("DEMO-2.md"), "{message}");
        assert!(message.contains("not UTF-8"), "{message}");
    }

    // One word in the place of a list is one label, for `get` and for a filter.
    store.seed("demo", "DEMO-2", &seeded(2, "backlog", "auth"));
    assert_eq!(
        store.ok(&["get", "DEMO-2", "--meta"])["meta"]["labels"],
        "auth"
    );
    assert_eq!(
        rows(&store.ok(&["list", "demo", "--label", "auth"])),
        ["DEMO-2"]
    );
    assert_eq!(store.ok(&["list", "demo", "--label", "a"])["matched"], 0);

    // A label that is not text is readable.
    store.seed("demo", "DEMO-2", &seeded(2, "backlog", "[1.10, \"v2\"]"));
    assert_eq!(
        store.ok(&["get", "DEMO-2", "--meta"])["meta"]["labels"],
        json!([1.1, "v2"])
    );
    // A filter compares a label as text, so it does not select a label that is a number.
    assert_eq!(store.ok(&["list", "demo", "--label", "v2"])["matched"], 1);
    assert_eq!(store.ok(&["list", "demo", "--label", "1.1"])["matched"], 0);
    // So is a number alone in the place of the list.
    store.seed("demo", "DEMO-2", &seeded(2, "backlog", "2026"));
    assert_eq!(store.ok(&["list", "demo", "--label", "2026"])["matched"], 0);
    assert_eq!(
        store.ok(&["get", "DEMO-2", "--meta"])["meta"]["labels"],
        2026
    );
    // A number that the commands keep as text is text for a filter too.
    let large = seeded(2, "backlog", "[18446744073709551617, 7]");
    store.seed("demo", "DEMO-2", &large);
    for (label, matched) in [("18446744073709551617", 1), ("7", 0)] {
        let list = store.ok(&["list", "demo", "--label", label]);
        assert_eq!(list["matched"], matched, "{label}");
    }

    // A file that cannot be opened is named in the same way.
    store.seed("demo", "DEMO-2", &seeded(2, "backlog", "[]"));
    let closed = store.path("demo", "DEMO-2");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    // A user with every privilege opens each file, so this case needs an ordinary user.
    let ordinary_user = fs::read(&closed).is_err();
    for args in &readers {
        if ordinary_user {
            let message = store.refused(args, "invalid_ticket");
            assert!(message.contains("DEMO-2.md"), "{message}");
            assert!(message.contains("permission denied"), "{message}");
        }
    }
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o644)).unwrap();

    assert_eq!(store.ok(&["list", "demo"])["matched"], 2);
}

// T8, regression: the fixture commands and the MCP tool list do not gain ticket access.
#[test]
fn the_fixture_and_mcp_entry_points_stay_without_ticket_access() {
    let store = Store::new("separate");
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
        assert!(output.status.success(), "{args:?}: {output:?}");
        assert!(output.stderr.is_empty(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    for args in [
        ["fixture", "status", "demo-project", "demo-workflow"].as_slice(),
        [
            "fixture",
            "preview-request",
            "demo-project",
            "DEMO-1",
            "sample-request-1",
            "development",
        ]
        .as_slice(),
    ] {
        let printed = agentctl(args);
        // The configuration of a ticket folder changes no byte of a fixture result.
        let alone = Command::new(env!("CARGO_BIN_EXE_agentctl"))
            .env_clear()
            .args(args)
            .output()
            .unwrap();
        assert!(
            alone.status.success() && alone.stderr.is_empty(),
            "{alone:?}"
        );
        assert_eq!(printed.as_bytes(), alone.stdout);
        assert!(
            printed.contains("\"source\":\"fixture\"") && !printed.contains("Ticket 1"),
            "{printed}"
        );
    }
    // The help text names each ticket command, and no command that writes.
    let help = agentctl(&["--help"]);
    for verb in ["projects", "list", "get", "children", "ready", "tree"] {
        assert!(help.contains(&format!("agentctl ticket {verb}")), "{verb}");
    }
    for verb in ["create", "label", "comment", "move"] {
        assert!(!help.contains(&format!("agentctl ticket {verb}")), "{verb}");
    }
    assert!(
        help.contains("A flag of a ticket command can come before or after its other arguments.")
    );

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
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ticket_get","arguments":{"id":"DEMO-1"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"ticket_list","arguments":{"project":"demo"}}}"#,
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
    assert_eq!(replies.len(), 5);
    for (reply, id) in replies[2..].iter().zip(3..) {
        assert_eq!(reply["id"], id, "{reply}");
        assert!(reply.get("result").is_none(), "{reply}");
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        assert!(!reply.to_string().contains("Ticket 1"), "{reply}");
    }
    assert_eq!(store.snapshot(), before);
}

// T9, negative: a link is not followed, and a name in another case is another name.
#[test]
fn links_and_names_in_another_case_are_outside_the_store() {
    let store = Store::new("links");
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
    // The number of a ticket file has ASCII digits. A file with other digits is not a ticket.
    store.seed("demo", "DEMO-７", &child(7));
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
    ] {
        store.refused(&args, "not_found");
    }
    for args in [
        vec!["list", "_archive"],
        vec!["get", "_ARCHIVE-1"],
        vec!["get", "DEMO-７"],
    ] {
        store.refused(&args, "invalid_usage");
    }
    assert_eq!(store.snapshot(), before);

    // Only a volume that keeps case can hold two folders with one key. Each command for the key refuses them.
    if fs::create_dir(store.root.join("DEMO")).is_ok() {
        let before = store.snapshot();
        assert_eq!(store.ok(&["projects"])["projects"], json!(["DEMO", "demo"]));
        for args in [
            vec!["list", "demo"],
            vec!["list", "DEMO"],
            vec!["get", "DEMO-1"],
            // `children` reads every project, so it refuses them for each parent.
            vec!["children", "OTHER-1"],
        ] {
            let message = store.refused(&args, "conflict");
            assert_eq!(
                message,
                "Two project folders share one key. Rename one of them."
            );
        }
        assert_eq!(store.snapshot(), before);
        fs::remove_dir(store.root.join("DEMO")).unwrap();
    }
}

// T10, boundary: one result stays small when a ticket holds a long text.
#[test]
fn a_long_text_is_cut_and_marked() {
    const LIMIT: usize = 64 * 1024;
    let store = Store::new("long");
    // Three bytes for each character, so a cut inside a character would not be text.
    let long = "가".repeat(30_000);
    let body = format!(
        "Start {long}\n\n## Comments\n\n### 2026-01-02T00:00:00Z\n\nFirst {long}\n\n### 2026-01-03T00:00:00Z\n\nLast\n"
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
    // The start stays: 6 bytes and 21,843 characters of 3 bytes are the most that fit.
    assert_eq!(description.len(), LIMIT - 1);
    assert!(
        description == format!("Start {}", "가".repeat(21_843)),
        "the description is not the start of the text"
    );
    // The end stays, with the newest comment: 21,834 characters and the 32 bytes after them.
    assert_eq!(thread.len(), LIMIT - 2);
    assert!(
        thread
            == format!(
                "{}\n\n### 2026-01-03T00:00:00Z\n\nLast",
                "가".repeat(21_834)
            ),
        "the thread is not the end of the text"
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

    // A text of exactly the limit is whole, and one more byte is cut.
    for (number, more) in [(3, 0), (4, 1)] {
        let text = seeded(number, "backlog", "[]").replace(
            &format!("Body {number}\n"),
            &format!("{}\n", "x".repeat(LIMIT + more)),
        );
        store.seed("demo", &format!("DEMO-{number}"), &text);
        let ticket = store.ok(&["get", &format!("DEMO-{number}")]);
        assert!(
            ticket["description"] == "x".repeat(LIMIT),
            "the description is not the first 64 KiB"
        );
        let cut = (more == 1).then(|| json!(["description"]));
        assert_eq!(ticket.get("cut"), cut.as_ref());
        let file = (more == 1).then(|| json!(store.path("demo", &format!("DEMO-{number}"))));
        assert_eq!(ticket.get("file"), file.as_ref());
    }
}

// T11, boundary: other forms that the writers of a shared folder use.
#[test]
fn other_forms_of_a_shared_folder_are_read() {
    let store = Store::new("forms");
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
    // A list of two links is no parent.
    let two = seeded(6, "backlog", "[]").replace(
        "created_at",
        "parent: [\"[[DEMO-1]]\", \"[[DEMO-4]]\"]\ncreated_at",
    );
    store.seed("demo", "DEMO-6", &two);
    assert_eq!(store.ok(&["children", "DEMO-1"])["matched"], 2);
    assert_eq!(store.ok(&["children", "DEMO-4"])["matched"], 0);
    // The order is the order of the creation times, not of the project names.
    let newest = seeded(9, "backlog", "[]")
        .replace("DEMO-9", "ALPHA-1")
        .replace("created_at", "parent: \"[[DEMO-1]]\"\ncreated_at");
    store.seed("alpha", "ALPHA-1", &newest);
    assert_eq!(
        rows(&store.ok(&["children", "DEMO-1"])),
        ["DEMO-2", "OTHER-1", "ALPHA-1"]
    );
    // The projects are in the order of the bytes of their names.
    for name in ["2nd", "Zulu"] {
        fs::create_dir(store.root.join(name)).unwrap();
    }
    assert_eq!(
        store.ok(&["projects"])["projects"],
        json!(["2nd", "Zulu", "alpha", "demo", "other"])
    );
    let last = store.ok(&["children", "DEMO-1", "--limit", "1"]);
    assert_eq!(
        (rows(&last), &last["matched"]),
        (vec!["ALPHA-1".to_owned()], &json!(3))
    );
    // The command does not look for the parent: it lists a ticket whose parent has no file.
    let orphan =
        seeded(8, "backlog", "[]").replace("created_at", "parent: \"[[DEMO-99]]\"\ncreated_at");
    store.seed("demo", "DEMO-8", &orphan);
    assert_eq!(rows(&store.ok(&["children", "DEMO-99"])), ["DEMO-8"]);
    store.refused(&["get", "DEMO-99"], "not_found");

    // Each form of a line end is one line end, so a text of a result holds `\n` only.
    assert_eq!(
        read["thread"],
        "### 2026-01-02T00:00:00Z\n\nFirst\n\n### Note\n\nText"
    );
    let windows = seeded(4, "backlog", "[]")
        .replace("Body 4\n", "First line\nSecond line\n")
        .replace('\n', "\r\n");
    store.seed("demo", "DEMO-4", &windows);
    assert_eq!(
        store.ok(&["get", "DEMO-4"])["description"],
        "First line\nSecond line"
    );
    // A carriage return alone ends a line too, also between two items of a block list.
    let alone = seeded(5, "backlog", "[]").replace("labels: []\n", "labels:\n  - v1\r  - v2\n");
    store.seed("demo", "DEMO-5", &alone);
    assert_eq!(
        store.ok(&["get", "DEMO-5", "--meta"])["meta"]["labels"],
        json!(["v1", "v2"])
    );

    // In a value in JSON form, a number that a JSON number of 64 bits cannot hold is text with
    // each of its characters. The file stays readable for each command.
    // A number that a decimal number of 64 bits can hold stays a number, also near its limit.
    let large = seeded(7, "backlog", "[]").replace(
        "created_at",
        "parent: \"[[DEMO-1]]\"\nbig: [18446744073709551617, 7]\n\
         huge: {\"n\": -1e400, \"text\": \"1e400 \\\" 2e400\"}\n\
         edge: [1797693134862315708e290, -0, 0e5]\ncreated_at",
    );
    store.seed("demo", "DEMO-7", &large);
    let meta = store.ok(&["get", "DEMO-7", "--meta"])["meta"].clone();
    assert_eq!(meta["big"], json!(["18446744073709551617", 7]));
    assert_eq!(
        meta["huge"],
        json!({"n": "-1e400", "text": "1e400 \" 2e400"})
    );
    assert_eq!(meta["edge"], json!([1.797_693_134_862_315_7e308, 0, 0.0]));
    assert!(rows(&store.ok(&["list", "demo"])).contains(&"DEMO-7".to_owned()));
    // `children` reads the file too: the ticket is one of the children.
    let children = store.ok(&["children", "DEMO-1"]);
    assert_eq!(children["matched"], 4);
    assert!(rows(&children).contains(&"DEMO-7".to_owned()));

    // Lists inside one another to a depth of 125 are read, and this test reads the line of `get`
    // with a JSON reader whose limit is 128. One list more stops the command.
    let nested = |depth: usize| {
        let lists = format!(
            "deep: {}{}\ncreated_at",
            "[".repeat(depth),
            "]".repeat(depth)
        );
        seeded(8, "backlog", "[]").replace("created_at", &lists)
    };
    store.seed("demo", "DEMO-8", &nested(125));
    assert!(store.ok(&["get", "DEMO-8", "--meta"])["meta"]["deep"].is_array());
    store.seed("demo", "DEMO-8", &nested(126));
    let fault = store.refused(&["get", "DEMO-8", "--meta"], "invalid_ticket");
    assert!(fault.contains("line 6"), "{fault}");
}

// T12, boundary: the whole result of a read has a limit, not only each text in it.
#[test]
fn a_result_over_the_limit_is_refused() {
    let store = Store::new("result-size");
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
        store.run(&args)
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
        store.run(&["get", "DEMO-30", "--meta"])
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

// T13, boundary: a `## Comments` line inside fenced code is an example, not the heading.
#[test]
fn a_heading_inside_fenced_code_stays_in_the_description() {
    let store = Store::new("fenced");
    let example = "How a ticket looks:\n\n```markdown\n## Comments\n\n### 2026-01-01T00:00:00Z\n\nAn example\n```\n";
    let mut text = seeded(1, "backlog", "[]").replace("Body 1\n", example);
    store.seed("demo", "DEMO-1", &text);

    let read = store.ok(&["get", "DEMO-1", "--comments"]);
    assert_eq!(read["description"], example.trim());
    assert_eq!(read["thread"], Value::Null);
    assert_eq!(read["comments"], 0);

    // The text of a thread in the file: the heading of the section and a blank line, then for
    // each comment a heading with its time, a blank line and the body.
    text += "\n## Comments\n";
    let mut commented = |day: usize, body: &str| {
        text += &format!("\n### 2026-01-{day:02}T00:00:00Z\n\n{body}");
        store.seed("demo", "DEMO-1", &text);
        store.ok(&["get", "DEMO-1", "--comments"])
    };

    // The section starts at the heading after the example.
    let read = commented(2, "See:\n\n```\n### 2026-01-01T00:00:00Z\n```\n");
    assert_eq!(read["description"], example.trim());
    assert_eq!(
        read["comments"], 1,
        "a time inside fenced code is not a comment"
    );
    assert!(read["thread"].as_str().unwrap().ends_with("```"));

    let read = commented(3, "Second\n");
    assert_eq!(read["comments"], 2);
    assert!(read["thread"].as_str().unwrap().ends_with("Second"));
    assert_eq!(commented(4, "Third\n")["comments"], 3);

    // The first line of a comment keeps its indent. With four spaces a line of marks is code,
    // and it starts no fenced code, so the comment after it is counted.
    commented(5, "    ~~~\n    example\n");
    assert_eq!(commented(6, "Fifth\n")["comments"], 5);

    // A heading without a time ends no list item for `get`, so the last line of this thread
    // starts code without an end. A comment after it is not counted.
    let thread = "Body 2\n\n## Comments\n\n- ~~~\n### Note\n  ~~~\n~~~\n";
    let ticket = seeded(2, "backlog", "[]").replace("Body 2\n", thread);
    store.seed("demo", "DEMO-2", &ticket);
    assert_eq!(store.ok(&["get", "DEMO-2"])["comments"], 0);
    let later = format!("{ticket}\n### 2026-01-03T00:00:00Z\n\nApproved\n");
    store.seed("demo", "DEMO-2", &later);
    assert_eq!(store.ok(&["get", "DEMO-2"])["comments"], 0);

    // The first `## Comments` line outside fenced code starts the comments. A second one is text.
    let twice =
        "Body 4\n\n## Comments\n\n### 2026-01-03T00:00:00Z\n\nFirst\n\n## Comments\n\nMore\n";
    let ticket = seeded(4, "backlog", "[]").replace("Body 4\n", twice);
    store.seed("demo", "DEMO-4", &ticket);
    let read = store.ok(&["get", "DEMO-4", "--comments"]);
    assert_eq!(read["description"], "Body 4");
    assert_eq!(
        read["thread"],
        "### 2026-01-03T00:00:00Z\n\nFirst\n\n## Comments\n\nMore"
    );
    assert_eq!(read["comments"], 1);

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

// T14, happy and boundary: which ticket can start next.
#[test]
fn ready_lists_the_free_leaf_tickets_that_are_not_started() {
    let store = Store::new("ready");
    let put = |number: usize, state: &str, fields: &str| {
        let text =
            seeded(number, state, "[]").replace("created_at:", &format!("{fields}created_at:"));
        store.seed("demo", &format!("DEMO-{number}"), &text);
    };
    let under =
        |parent: usize, level: &str| format!("parent: \"[[DEMO-{parent}]]\"\nlevel: {level}\n");
    put(1, "started", "level: epic\n");
    put(2, "backlog", &under(1, "story"));
    put(3, "todo", &under(2, "task"));
    // A link of the ticket itself to an open ticket.
    put(
        4,
        "backlog",
        &(under(2, "task") + "depends_on: [\"[[DEMO-3]]\"]\n"),
    );
    // A link of an ancestor to a completed ticket of another project, as one link.
    put(
        5,
        "backlog",
        &(under(1, "story") + "blocked_by: \"[[OTHER-1]]\"\n"),
    );
    // A ticket with a child is no leaf.
    put(6, "backlog", &under(5, "task"));
    put(7, "backlog", &under(6, "subtask"));
    // A link of an ancestor to an open ticket.
    put(
        8,
        "backlog",
        &(under(1, "story") + "depends_on:\n  - \"[[DEMO-2]]\"\n"),
    );
    put(9, "backlog", &under(8, "task"));
    put(10, "completed", &under(1, "story"));
    put(11, "backlog", &under(10, "task"));
    put(12, "canceled", &under(1, "story"));
    put(13, "todo", &under(12, "task"));
    put(14, "backlog", "");
    // A parent without a file, and parents in a loop.
    put(15, "backlog", "parent: \"[[DEMO-99]]\"\n");
    put(16, "backlog", "parent: \"[[DEMO-17]]\"\n");
    put(17, "backlog", "parent: \"[[DEMO-16]]\"\n");
    put(18, "backlog", "parent: \"[[DEMO-16]]\"\n");
    // A leaf with the level of a story has no work of its own yet.
    put(19, "backlog", &under(1, "story"));
    put(20, "started", &under(2, "task"));
    put(21, "triage", "");
    put(22, "backlog", "blocked_by: [\"[[DEMO-12]]\"]\n");
    put(
        23,
        "backlog",
        &(under(2, "subtask") + "depends_on: [\"[[OTHER-1]]\", \"[[DEMO-10]]\"]\n"),
    );
    // Its child is in another project.
    put(24, "backlog", &under(2, "task"));
    store.seed(
        "other",
        "OTHER-1",
        &seeded(1, "completed", "[]").replace("DEMO", "OTHER"),
    );
    store.seed(
        "other",
        "OTHER-2",
        &seeded(2, "backlog", "[]").replace("DEMO", "OTHER").replace(
            "created_at:",
            "parent: \"[[DEMO-24]]\"\nlevel: subtask\ncreated_at:",
        ),
    );
    let before = store.snapshot();

    assert_eq!(
        store.ok(&["ready", "demo"]),
        json!({
            "type": "ticket_list",
            "project": "demo",
            "matched": 4,
            "blocked": 7,
            "columns": ["id", "state", "title"],
            "rows": [
                ["DEMO-3", "todo", "Ticket 3"],
                ["DEMO-7", "backlog", "Ticket 7"],
                ["DEMO-14", "backlog", "Ticket 14"],
                ["DEMO-23", "backlog", "Ticket 23"]
            ]
        })
    );
    // The oldest tickets come first, because they are next. The counts are for the whole answer.
    let first = store.ok(&["ready", "demo", "--limit", "2"]);
    assert_eq!(rows(&first), ["DEMO-3", "DEMO-7"]);
    assert_eq!(
        (&first["matched"], &first["blocked"]),
        (&json!(4), &json!(7))
    );

    // `--under` keeps the tickets below one ticket, at each depth.
    let epic = store.ok(&["ready", "demo", "--under", "DEMO-1"]);
    assert_eq!(rows(&epic), ["DEMO-3", "DEMO-7", "DEMO-23"]);
    assert_eq!(
        (&epic["under"], &epic["matched"], &epic["blocked"]),
        (&json!("DEMO-1"), &json!(3), &json!(4))
    );
    let story = store.ok(&["ready", "--under", "DEMO-5", "demo"]);
    assert_eq!(
        (rows(&story), &story["blocked"]),
        (vec!["DEMO-7".to_owned()], &json!(0))
    );
    for (parent, blocked) in [("DEMO-99", 1), ("DEMO-16", 1), ("DEMO-14", 0)] {
        let none = store.ok(&["ready", "demo", "--under", parent]);
        assert_eq!(
            (&none["matched"], &none["blocked"]),
            (&json!(0), &json!(blocked)),
            "{parent}"
        );
    }
    let other = store.ok(&["ready", "other", "--under", "DEMO-1"]);
    assert_eq!(rows(&other), ["OTHER-2"]);
    assert_eq!(rows(&store.ok(&["ready", "other"])), ["OTHER-2"]);
    assert_eq!(store.snapshot(), before);

    for args in [
        vec!["ready"],
        vec!["ready", "../example"],
        vec!["ready", "demo", "--limit", "0"],
        vec!["ready", "demo", "--state", "backlog"],
        vec!["ready", "demo", "--under"],
        vec!["ready", "demo", "--under", "demo-1"],
        vec!["ready", "demo", "--under", "DEMO-1", "--under", "DEMO-2"],
        // An argument outside its form is refused before the folder is read.
        vec!["ready", "missing", "--limit", "0"],
    ] {
        store.refused(&args, "invalid_usage");
    }
    store.refused(&["ready", "missing"], "not_found");
}

// T15, happy and boundary: one ticket with each ticket below it, as one whole answer.
#[test]
fn tree_gives_each_ticket_below_one_ticket_with_its_links() {
    let store = Store::new("tree");
    let put = |number: usize, state: &str, fields: &str| {
        let text =
            seeded(number, state, "[]").replace("created_at:", &format!("{fields}created_at:"));
        store.seed("demo", &format!("DEMO-{number}"), &text);
    };
    put(1, "started", "level: epic\n");
    put(2, "backlog", "parent: \"[[DEMO-1]]\"\nlevel: story\n");
    // A link to a ticket of another project, and one link to a ticket without a file.
    put(
        3,
        "todo",
        "parent: \"[[DEMO-2]]\"\nlevel: task\ndepends_on: [\"[[OTHER-1]]\"]\nblocked_by: \"[[DEMO-9]]\"\n",
    );
    // A link to a ticket inside the tree.
    put(
        4,
        "backlog",
        "parent: \"[[DEMO-3]]\"\nlevel: subtask\ndepends_on:\n  - \"[[DEMO-3]]\"\n",
    );
    put(5, "completed", "");
    put(6, "backlog", "parent: \"[[DEMO-5]]\"\n");
    // Parents in a loop.
    put(7, "backlog", "parent: \"[[DEMO-8]]\"\n");
    put(8, "backlog", "parent: \"[[DEMO-7]]\"\n");
    store.seed(
        "other",
        "OTHER-1",
        &seeded(1, "completed", "[]").replace("DEMO", "OTHER"),
    );
    // A child in another project.
    store.seed(
        "other",
        "OTHER-2",
        &seeded(2, "backlog", "[]").replace("DEMO", "OTHER").replace(
            "created_at:",
            "parent: \"[[DEMO-2]]\"\nlevel: subtask\ndepends_on: [\"[[DEMO-5]]\"]\ncreated_at:",
        ),
    );
    let before = store.snapshot();

    assert_eq!(
        store.ok(&["tree", "DEMO-1"]),
        json!({
            "type": "ticket_tree",
            "root": "DEMO-1",
            "columns": ["id", "state", "title", "level", "parent", "depends_on", "blocked_by"],
            "rows": [
                ["DEMO-1", "started", "Ticket 1", "epic", null, [], []],
                ["DEMO-2", "backlog", "Ticket 2", "story", "DEMO-1", [], []],
                ["OTHER-2", "backlog", "Ticket 2", "subtask", "DEMO-2", ["DEMO-5"], []],
                ["DEMO-3", "todo", "Ticket 3", "task", "DEMO-2", ["OTHER-1"], ["DEMO-9"]],
                ["DEMO-4", "backlog", "Ticket 4", "subtask", "DEMO-3", ["DEMO-3"], []]
            ],
            // The state of each linked ticket that is not in the tree. `null`: it has no file.
            "outside": {"DEMO-5": "completed", "DEMO-9": null, "OTHER-1": "completed"}
        })
    );
    // A leaf is a tree of one ticket, and its parent is outside.
    let leaf = store.ok(&["tree", "DEMO-4"]);
    assert_eq!(rows(&leaf), ["DEMO-4"]);
    assert_eq!(leaf["outside"], json!({"DEMO-3": "todo"}));
    // Each ticket of a loop is there once.
    assert_eq!(rows(&store.ok(&["tree", "DEMO-7"])), ["DEMO-7", "DEMO-8"]);
    assert_eq!(store.snapshot(), before);

    for args in [
        vec!["tree"],
        vec!["tree", "demo-1"],
        vec!["tree", "DEMO-1", "DEMO-2"],
        // A tree is whole, so it takes no limit.
        vec!["tree", "DEMO-1", "--limit", "5"],
    ] {
        store.refused(&args, "invalid_usage");
    }
    // The root must have a file: an answer without it would look like an empty tree.
    store.refused(&["tree", "DEMO-99"], "not_found");
    store.refused(&["tree", "NONE-1"], "not_found");
}

// T11 and T15: count the outer block list and the containers around each result.
fn depth_case(key: &str, block: bool, max: usize) {
    let store = Store::new(&format!("depth-{key}-{block}"));
    for depth in [max, max + 1] {
        let prefix = if block { "\n  - " } else { " " };
        let lists = format!(
            "{key}:{prefix}{}{}\ncreated_at",
            "[".repeat(depth),
            "]".repeat(depth)
        );
        store.seed(
            "demo",
            "DEMO-1",
            &seeded(1, "todo", "[]").replace("created_at", &lists),
        );
        for args in [&["get", "DEMO-1", "--meta"][..], &["tree", "DEMO-1"][..]] {
            if depth == max {
                let answer = store.ok(args);
                if args[0] == "get" {
                    assert!(answer["meta"][key].is_array());
                } else if key == "level" {
                    assert!(answer["rows"][0][3].is_array());
                }
            } else {
                store.refused(args, "invalid_ticket");
            }
        }
    }
}

#[test]
fn depth_of_block_lists_includes_the_list_itself() {
    depth_case("deep", true, 124);
}

#[test]
fn depth_of_tree_levels_includes_the_row() {
    depth_case("level", false, 124);
    depth_case("level", true, 123);
}

#[test]
fn ready_counts_a_missing_dependency_as_blocked() {
    let store = Store::new("missing-dependency");
    store.seed(
        "demo",
        "DEMO-1",
        &seeded(1, "todo", "[]").replace("created_at", "depends_on: \"[[DEMO-99]]\"\ncreated_at"),
    );
    let result = store.ok(&["ready", "demo"]);
    assert_eq!(result["blocked"], 1);
    assert_eq!(result["rows"], json!([]));
}

#[test]
fn ready_keeps_numeric_looking_ids_and_refuses_non_text_dependencies() {
    let store = Store::new("dependency-types");
    let set = |fields: &str| {
        store.seed(
            "demo",
            "DEMO-1",
            &seeded(1, "todo", "[]").replace("created_at", &format!("{fields}\ncreated_at")),
        )
    };
    for key in ["blocked_by", "depends_on"] {
        for syntax in [" 1E-2", "\n  - 1E-2"] {
            set(&format!("parent: \"\"\n{key}:{syntax}"));
            assert_eq!(store.ok(&["ready", "demo"])["blocked"], 1);
            let row = &store.ok(&["tree", "DEMO-1"])["rows"][0];
            assert_eq!(row[4], Value::Null);
            assert_eq!(
                row[if key == "blocked_by" { 6 } else { 5 }],
                json!(["1E-2"])
            );
        }
        for bad in ["[5]", "true", "[null]"] {
            set(&format!("{key}: {bad}"));
            store.refused(&["ready", "demo"], "invalid_ticket");
            store.refused(&["tree", "DEMO-1"], "invalid_ticket");
        }
    }
}
