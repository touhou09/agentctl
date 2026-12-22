//! Runs `agentctl dev finish` after a merge. A stub `orca` starts one worker in its own
//! worktree, a stub `gh` reports the PR, `origin` is a bare repository and a `git` wrapper logs
//! every Git command. Nothing real is released or deleted. The approval needs a
//! pseudo-terminal, so these cases run on macOS only.
#![cfg(target_os = "macos")]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const TICKET: &str = "---\nid: \"DEMO-1\"\ntitle: \"Greeting\"\nstate: \"started\"\n\
created_at: \"2026-01-01T00:00:00Z\"\n---\n## ✅ 인수 조건\n\n- [ ] greet returns hello\n";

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

// Prints the PRs of `--head` that $GH_STUB/gh/<repo>/<head>/<number>.json holds. GH_MODE=down
// fails every call.
const GH: &str = r#"#!/bin/sh
echo "$*" >> "$GH_STUB/gh.log"
[ "$GH_MODE" = down ] && exit 1
cmd="$1 $2"
shift 2
repo= head=
while [ $# -gt 0 ]; do
  case $1 in
    -R|--repo) repo=$2; shift ;;
    --head) head=$2; shift ;;
  esac
  shift
done
case $cmd in
  "pr list")
    printf '['
    for f in "$GH_STUB/gh/$repo/$head"/*.json; do [ -e "$f" ] && printf '%s%s' "${sep-}" "$(cat "$f")" && sep=,; done
    echo ']' ;;
  *) exit 8 ;;
esac
"#;

// Runs the Git command (the last argument) in $GH_STUB/hosts/<host>.
const SSH: &str = r#"#!/bin/sh
for arg; do host=$cmd; cmd=$arg; done
cd "$GH_STUB/hosts/${host#*@}" || exit 128
eval "$(printf '%s' "$cmd" | sed "s/^git-/git /; s|'/|'|")"
"#;

// Starts the worker `ctx_1` in the worktree $GH_STUB/child. With ORCA_MODE=linked, Orca
// reports the worktree through the link $GH_STUB/link. The concise `worker-show` of a Dispatch
// reports the state, stage, optional activity (`-` for none) and optional liveness (default
// `live`) that $GH_STUB/worker-<id> (or else $GH_STUB/worker) holds. The release runs
// $GH_STUB/on-release if it exists, then reports the state, exit code and optional reason in
// $GH_STUB/release-<id> (or else $GH_STUB/release), as Orca 1.4.271 does. A Dispatch <id> with
// $GH_STUB/follow-<id> is a follow-up of the Dispatch that file names, in the worktree that
// $GH_STUB/space-<id> names (or else child); `worker-list --run run_1` shows them on its second
// page. A Dispatch <id> with $GH_STUB/listed-<id> works in child without `followUpOf`, in the Run
// that file names (run_1 or run_2). $GH_STUB/list-fail fails `worker-list`: with no content it
// exits 1, with `exit` it answers and exits 1, with `ok` it answers ok false. $GH_STUB/loop makes
// every later page name the same cursor. `worker-show` exits 1 for the Dispatch in
// $GH_STUB/show-fail.
// ORCA_MODE=release_fail fails the release.
const ORCA: &str = r#"#!/bin/sh
echo "$*" >> "$GH_STUB/orca.log"
child="$GH_STUB/child"
home=$(git rev-parse --show-toplevel)
id=$(printf '%s\n' "$*" | sed -n 's/.*--dispatch \([^ ]*\).*/\1/p')
case "$1 $2" in
  "terminal show")
    echo "{\"ok\":true,\"result\":{\"terminal\":{\"handle\":\"$4\",\"connected\":true,\"worktreePath\":\"$home\",\"executionHostId\":\"local\",\"tabId\":\"tab\",\"leafId\":\"leaf\"}}}" ;;
  "orchestration request-show")
    if [ -e "$child" ]; then echo '{"ok":true,"result":{"state":"completed"}}'
    else echo '{"ok":true,"result":{"state":"absent"}}'; fi ;;
  "orchestration worker-start")
    [ -e "$child" ] || git worktree add -q -b child "$child" HEAD
    [ "$ORCA_MODE" != linked ] || ln -s child "$GH_STUB/link"
    echo '{"ok":true,"result":{"state":"ready","dispatchId":"ctx_1","taskId":"task_1","runId":"run_1"}}' ;;
  "orchestration worker-show")
    path=$child
    [ ! -L "$GH_STUB/link" ] || path=$GH_STUB/link
    case "$*" in
      *--full*)
        echo "{\"ok\":true,\"result\":{\"dispatch\":{\"id\":\"ctx_1\",\"taskId\":\"task_1\",\"status\":\"dispatched\",\"hostScope\":{\"kind\":\"local\"}},\"worker\":{\"state\":\"ready\",\"stage\":\"input_accepted\",\"startOptions\":{\"launch\":{\"effective\":{\"agent\":\"claude\",\"model\":\"model-x\",\"effort\":\"high\"}}}},\"projection\":{\"provider\":{\"id\":\"claude\",\"model\":\"model-x\"},\"stage\":{\"activity\":\"working\"}},\"terminal\":{\"handle\":\"term_child\",\"worktreePath\":\"$path\"}}}" ;;
      *)
        set -- $(cat "$GH_STUB/worker-$id" 2> /dev/null || cat "$GH_STUB/worker" 2> /dev/null || echo succeeded settled)
        activity=
        [ -z "${3-}" ] || [ "$3" = - ] || activity=",\"activity\":\"$3\""
        [ -z "${3-}" ] || activity=",\"liveness\":\"${4-live}\"$activity"
        follow=
        [ ! -e "$GH_STUB/follow-$id" ] || follow=",\"followUpOf\":\"$(cat "$GH_STUB/follow-$id")\""
        space=$(cat "$GH_STUB/space-$id" 2> /dev/null || echo "$child")
        echo "{\"ok\":true,\"result\":{\"dispatchId\":\"$id\",\"taskId\":\"task_1\",\"runId\":\"run_1\"$follow,\"state\":\"$1\",\"stage\":\"$2\"$activity,\"terminal\":\"term_child\",\"workspace\":\"repo::$space\"}}"
        [ "$(cat "$GH_STUB/show-fail" 2> /dev/null)" != "$id" ] || exit 1 ;;
    esac ;;
  "orchestration run-list")
    echo '{"ok":true,"result":{"runs":[{"id":"run_2"},{"id":"run_1"}]}}' ;;
  "orchestration worker-list")
    [ ! -e "$GH_STUB/list-fail" ] || [ -s "$GH_STUB/list-fail" ] || exit 1
    run=$(printf '%s\n' "$*" | sed -n 's/.*--run \([^ ]*\).*/\1/p')
    rows= sep= more=
    case "$run $*" in
      "run_1 "*--cursor*|run_[!1]*)
        if [ "$run" = run_1 ]; then
          for f in "$GH_STUB"/follow-*; do
            [ -e "$f" ] || continue
            id=${f##*/follow-}
            space=$(cat "$GH_STUB/space-$id" 2> /dev/null || echo "$child")
            rows="$rows$sep{\"dispatchId\":\"$id\",\"state\":\"succeeded\",\"workspace\":\"repo::$space\"}" sep=,
          done
        fi
        for f in "$GH_STUB"/listed-*; do
          [ -e "$f" ] && [ "$(cat "$f")" = "$run" ] || continue
          rows="$rows$sep{\"dispatchId\":\"${f##*/listed-}\",\"state\":\"ready\",\"workspace\":\"repo::$child\"}" sep=,
        done
        [ ! -e "$GH_STUB/loop" ] || more=',"nextCursor":"page2"' ;;
      *) rows="{\"dispatchId\":\"ctx_1\",\"workspace\":\"repo::$child\"}" more=',"nextCursor":"page2"' ;;
    esac
    out="{\"ok\":true,\"result\":{\"workers\":[$rows]$more}}"
    case $(cat "$GH_STUB/list-fail" 2> /dev/null) in
      exit) echo "$out"; exit 1 ;;
      ok) echo "$out" | sed 's/"ok":true/"ok":false/' ;;
      *) echo "$out" ;;
    esac ;;
  "orchestration worker-release")
    [ ! -e "$GH_STUB/on-release" ] || sh "$GH_STUB/on-release" "$id"
    if [ "$ORCA_MODE" = release_fail ]; then
      echo '{"ok":false,"error":{"code":"release_unknown","message":"no"}}'; exit 1
    fi
    set -- $(cat "$GH_STUB/release-$id" 2> /dev/null || cat "$GH_STUB/release" 2> /dev/null || echo released 0)
    ok=true reason=
    [ "$1" != release_unknown ] || ok=false
    [ -z "${3-}" ] || reason=",\"reason\":\"$3\""
    echo "{\"ok\":$ok,\"result\":{\"dispatchId\":\"$id\",\"state\":\"$1\"$reason,\"processAction\":\"none\"}}"
    exit "$2" ;;
  *) exit 8 ;;
esac
"#;

const REPO: &str = "github.invalid/o/r";

struct Fixture {
    root: PathBuf,
    repo: PathBuf,
    child: PathBuf,
    path: String,
    revision: String,
}

impl Fixture {
    /// A ticket Epic that one dispatched worker finished in `child`, approved, with PR 7 of
    /// `child` merged at the approved revision. `mode` is the ORCA_MODE of the dispatch.
    fn merged(name: &str, mode: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("finish-{name}"));
        let _ = fs::remove_dir_all(&root);
        let repo = root.join("repo");
        for dir in ["bin", "tickets/demo", "outside"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::create_dir_all(repo.join("scripts")).unwrap();
        let git = Command::new("sh")
            .args(["-c", "command -v git"])
            .output()
            .unwrap();
        let git = String::from_utf8(git.stdout).unwrap();
        let wrapper = format!(
            "#!/bin/sh\necho \"$*\" >> \"$GH_STUB/git.log\"\nexec {} \"$@\"\n",
            git.trim()
        );
        for (name, text) in [
            ("cargo", CARGO),
            ("gh", GH),
            ("ssh", SSH),
            ("orca", ORCA),
            ("git", wrapper.as_str()),
        ] {
            write_executable(&root.join("bin").join(name), text);
        }
        fs::write(root.join("tickets/demo/DEMO-1.md"), TICKET).unwrap();
        let config = json!({"tickets": {"root": root.join("tickets")}});
        fs::write(root.join("config.json"), config.to_string()).unwrap();
        fs::write(root.join("outside/keep.txt"), "kept\n").unwrap();
        let path = format!(
            "{}:{}",
            root.join("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let mut fixture = Self {
            child: root.join("child"),
            root,
            repo,
            path,
            revision: String::new(),
        };
        fixture.remote(&["init", "-q", "--bare", "-b", "main", "."]);
        fixture.git(&["init", "-q", "-b", "main"]);
        write_executable(&fixture.repo.join("scripts/ci.sh"), "#!/bin/sh\n");
        fs::create_dir_all(fixture.repo.join("src")).unwrap();
        fs::write(
            fixture.repo.join("Cargo.toml"),
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        fs::write(fixture.repo.join("src/lib.rs"), "// base\n").unwrap();
        // An app folder with a tracked file, as in a Tauri app.
        fs::create_dir_all(fixture.repo.join("src-tauri")).unwrap();
        fs::write(fixture.repo.join("src-tauri/README.md"), "app\n").unwrap();
        fixture.git(&["add", "-A"]);
        fixture.git(&["commit", "-q", "-m", "base"]);
        fixture.git(&["remote", "add", "origin", "git@github.invalid:o/r.git"]);
        fixture.git(&["push", "-q", "origin", "main"]);
        fixture.git(&["switch", "-q", "-c", "work"]);

        fixture.ok(&["start", "--ticket", "DEMO-1", "--scope", "src/"]);
        let derived = fixture.ok(&["derive"]);
        let digest = derived["next"]["plan_digest"].as_str().unwrap().to_owned();
        let subtasks = &derived["plan"]["stories"][0]["tasks"][0]["subtasks"];
        assert_eq!(subtasks.as_array().map(Vec::len), Some(1), "{derived}");
        let test = subtasks[0]["tests"][0].as_str().unwrap().to_owned();
        let test_file = subtasks[0]["test_file"].as_str().unwrap().to_owned();
        let started = fixture
            .dev(&["dispatch", &digest, "claude", "model-x", "high"])
            .env("ORCA_TERMINAL_HANDLE", "term_me")
            .env("ORCA_PANE_KEY", "tab:leaf")
            .env("ORCA_MODE", mode)
            .output()
            .unwrap();
        assert_eq!(started.status.code(), Some(0), "{started:?}");

        // The worker writes RED, then GREEN with a tracked link to a folder outside.
        fixture.in_child(&test_file, &format!("fn {test}() {{}}\n"));
        fixture.worker_check();
        std::os::unix::fs::symlink(fixture.root.join("outside"), fixture.child.join("src/out"))
            .unwrap();
        fixture.in_child("src/lib.rs", &format!("// base\n// pass {test}\n"));
        let result = fixture.worker_check();
        assert_eq!(result["next"]["action"], "await_owner", "{result}");
        fixture.revision = fixture.child_git(&["rev-parse", "HEAD"]);
        fixture.approve();
        fixture.child_git(&["push", "-q", "origin", "child"]);
        fixture.set_pr(json!({"state": "MERGED"}));
        fixture
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(&self.repo)
            .stdin(Stdio::null())
            .env("PATH", &self.path)
            .env("GH_STUB", &self.root)
            .env("AGENTCTL_CONFIG", self.root.join("config.json"))
            .env_remove("GH_MODE")
            .env_remove("GH_REPO")
            .env_remove("ORCA_MODE")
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

    fn child_git(&self, args: &[&str]) -> String {
        let output = self
            .command("git")
            .current_dir(&self.child)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "git {args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn remote(&self, args: &[&str]) -> Output {
        let dir = self.root.join("hosts/github.invalid/o/r.git");
        fs::create_dir_all(&dir).unwrap();
        self.command("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
    }

    /// Writes and commits a file in the worktree of the worker.
    fn in_child(&self, path: &str, text: &str) {
        let file = self.child.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
        self.child_git(&["add", "-A"]);
        self.child_git(&["commit", "-q", "-m", path]);
    }

    /// The worker checks its commit against the home state from its own worktree.
    fn worker_check(&self) -> Value {
        let output = self
            .command(env!("CARGO_BIN_EXE_agentctl"))
            .current_dir(&self.child)
            .args([
                "dev",
                "-C",
                self.repo.to_str().unwrap(),
                "check",
                "orca:ctx_1",
            ])
            .env("ORCA_TERMINAL_HANDLE", "term_child")
            .output()
            .unwrap();
        success(&output)
    }

    /// Runs `approve` in a pseudo-terminal and types the confirmation.
    fn approve(&self) {
        let mut child = self
            .command("script")
            .args(["-q", "/dev/null", env!("CARGO_BIN_EXE_agentctl"), "dev"])
            .args(["approve", &self.revision])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{}", &self.revision[..12]).unwrap();
        child.wait().unwrap();
        drop(stdin);
        let status = self.ok(&["status"]);
        assert_eq!(status["next"]["action"], "owner_merge", "{status}");
    }

    /// PR 7 of `child`, at the approved revision unless `fields` say otherwise.
    fn set_pr(&self, fields: Value) {
        let dir = self.root.join("gh").join(REPO).join("child");
        fs::create_dir_all(&dir).unwrap();
        let mut pr = json!({"number": 7, "url": format!("https://{REPO}/pull/7"),
            "state": "OPEN", "isCrossRepository": false, "headRefOid": self.revision,
            "statusCheckRollup": [], "reviewDecision": "", "mergeable": "MERGEABLE",
            "mergeCommit": {"oid": "f".repeat(40)}});
        for (key, value) in fields.as_object().unwrap() {
            pr[key] = value.clone();
        }
        fs::write(dir.join("7.json"), pr.to_string()).unwrap();
    }

    fn dev(&self, args: &[&str]) -> Command {
        let mut command = self.command(env!("CARGO_BIN_EXE_agentctl"));
        command.arg("dev").args(args);
        command
    }

    fn ok(&self, args: &[&str]) -> Value {
        success(&self.dev(args).output().unwrap())
    }

    fn finish(&self, extra: &[&str]) -> Command {
        let mut command = self.dev(&["finish", &self.revision]);
        command.args(extra);
        command
    }

    fn finished(&self) -> Value {
        let result = success(&self.finish(&[]).output().unwrap());
        assert_eq!(result["action"], "finished", "{result}");
        result
    }

    fn preview(&self) -> Value {
        let result = success(&self.finish(&["--dry-run"]).output().unwrap());
        assert_eq!(result["action"], "preview", "{result}");
        result
    }

    /// The refusal of `finish`, with its message.
    fn blocked(&self) -> String {
        let error = refusal(&self.finish(&[]).output().unwrap(), "finish_blocked");
        error["message"].as_str().unwrap().to_owned()
    }

    fn log(&self, name: &str) -> Vec<String> {
        fs::read_to_string(self.root.join(name))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn releases(&self) -> usize {
        let log = self.log("orca.log");
        log.iter().filter(|l| l.contains("worker-release")).count()
    }

    fn state_file(&self) -> PathBuf {
        self.repo.join(".git/agentctl/state.json")
    }

    /// The worker, its worktree and the state are all still there.
    fn untouched(&self) {
        assert!(self.child.join("src/lib.rs").exists());
        assert!(self.state_file().exists());
        assert!(self.git(&["worktree", "list"]).contains("child"));
        assert_eq!(self.releases(), 0);
        assert!(
            !self
                .log("git.log")
                .iter()
                .any(|l| l.contains("worktree remove"))
        );
    }

    /// Makes every logged Git command whose arguments contain `words` fail.
    fn fail_git(&self, words: &str) {
        let wrapper = fs::read_to_string(self.root.join("bin/git")).unwrap();
        let wrapper = wrapper.replacen(
            "exec ",
            &format!("case \"$*\" in *'{words}'*) exit 1 ;; esac\nexec "),
            1,
        );
        write_executable(&self.root.join("bin/git"), &wrapper);
    }

    /// Adds a recorded Dispatch `id` in `worktree` to the state of the Epic.
    fn add_dispatch(&self, id: &str, worktree: Option<&Path>) {
        let mut state: Value =
            serde_json::from_slice(&fs::read(self.state_file()).unwrap()).unwrap();
        let mut dispatch = state["dispatches"][0].clone();
        dispatch["dispatch_id"] = json!(id);
        dispatch["worktree"] = json!(worktree);
        state["dispatches"].as_array_mut().unwrap().push(dispatch);
        fs::write(self.state_file(), state.to_string()).unwrap();
    }

    /// A second worktree `child2` at the approved revision, used by the Dispatch `ctx_2`.
    fn second_worktree(&self) -> PathBuf {
        let other = self.root.join("child2");
        let path = other.to_str().unwrap();
        self.git(&[
            "worktree",
            "add",
            "-q",
            "-b",
            "child2",
            path,
            &self.revision,
        ]);
        self.add_dispatch("ctx_2", Some(&other));
        other
    }

    fn record(&self) -> PathBuf {
        self.repo
            .join(".git/agentctl/history")
            .join(format!("finish-{}.json", self.revision))
    }

    fn removals(&self) -> usize {
        let log = self.log("git.log");
        log.iter().filter(|l| l.contains("worktree remove")).count()
    }

    fn kinds(result: &Value) -> Vec<String> {
        let blocked = result["blocked"].as_array().unwrap();
        let mut kinds: Vec<String> = blocked
            .iter()
            .map(|b| b["kind"].as_str().unwrap().to_owned())
            .collect();
        kinds.sort();
        kinds.dedup();
        kinds
    }
}

fn write_executable(path: &Path, content: &str) {
    fs::write(path, content).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn success(output: &Output) -> Value {
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// Exit 2, nothing on stdout, a typed error on stderr.
fn refusal(output: &Output, code: &str) -> Value {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let error: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert_eq!(error["code"], code, "{error}");
    assert!(error["message"].is_string());
    error
}

/// The words of a logged Git command from its subcommand on, without global options.
fn subcommand(line: &str) -> Vec<&str> {
    let mut words: Vec<&str> = line.split(' ').collect();
    loop {
        match words.as_slice() {
            ["--no-optional-locks", ..] => words.remove(0),
            ["-C", _, ..] => words.drain(..2).next().unwrap_or_default(),
            _ => return words,
        };
    }
}

/// Every file under `dir` with its content.
fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.insert(path.clone(), fs::read(path).unwrap());
            }
        }
    }
    files
}

// A1: only a merged PR whose head is the approved revision, read from origin.
#[test]
fn a1_finish_needs_a_merged_pr_at_the_approved_revision() {
    let fixture = Fixture::merged("a1", "");
    let base = fixture.git(&["rev-parse", "HEAD"]);
    for args in [vec!["finish"], vec!["finish", base.as_str(), "--force"]] {
        refusal(&fixture.dev(&args).output().unwrap(), "invalid_usage");
    }
    for revision in [base.as_str(), &fixture.revision[..12]] {
        refusal(
            &fixture.dev(&["finish", revision]).output().unwrap(),
            "not_approved",
        );
    }
    for (fields, gh) in [
        (json!({"state": "OPEN"}), ""),
        (json!({"state": "CLOSED"}), ""),
        (json!({"state": "SOMETHING"}), ""),
        (json!({"state": "MERGED", "headRefOid": base}), ""),
        (json!({"state": "MERGED"}), "down"),
    ] {
        fixture.set_pr(fields.clone());
        for extra in [&[][..], &["--dry-run"]] {
            let output = fixture.finish(extra).env("GH_MODE", gh).output().unwrap();
            refusal(&output, "not_merged");
        }
        fixture.untouched();
    }
    fixture.set_pr(json!({"state": "MERGED"}));
    let result = fixture.finished();
    assert_eq!(result["pr"]["state"], "MERGED");
    assert_eq!(result["revision"], json!(fixture.revision));
    assert!(!fixture.child.exists());
    let gh = fixture.log("gh.log");
    assert!(
        gh.iter()
            .all(|l| l.starts_with("pr list ") && l.contains(" -R github.invalid/o/r")),
        "{gh:?}"
    );
}

// A2: a change, an unknown file, a local commit or a running worker stops everything.
#[test]
fn a2_finish_names_what_is_left_and_deletes_nothing() {
    let fixture = Fixture::merged("a2", "");
    fs::write(fixture.repo.join(".git/info/exclude"), "target/\n.env\n").unwrap();
    fixture.in_child("src/extra.rs", "// not approved\n");
    fs::write(fixture.child.join("src/lib.rs"), "// changed\n").unwrap();
    fs::write(fixture.child.join("notes.txt"), "draft\n").unwrap();
    fs::create_dir_all(fixture.child.join("target/debug")).unwrap();
    fs::write(fixture.child.join("target/debug/out"), "build\n").unwrap();
    fs::write(fixture.child.join(".env"), "TOKEN=x\n").unwrap();
    fs::write(fixture.root.join("worker"), "ready input_accepted\n").unwrap();

    let preview = fixture.preview();
    assert_eq!(
        Fixture::kinds(&preview),
        [
            "ignored",
            "local_commits",
            "uncommitted",
            "untracked",
            "worker"
        ]
    );
    let ignored = preview["ignored"].as_array().unwrap();
    assert!(
        ignored.contains(&json!({"path": "target/", "kind": "build"})),
        "{preview}"
    );
    assert!(
        ignored.contains(&json!({"path": ".env", "kind": "other"})),
        "{preview}"
    );
    let message = fixture.blocked();
    for word in [
        "uncommitted",
        "untracked",
        ".env",
        "local_commits",
        "worker",
    ] {
        assert!(message.contains(word), "{word}: {message}");
    }
    fixture.untouched();
    assert!(fixture.child.join(".env").exists() && fixture.child.join("notes.txt").exists());

    // Each one alone still stops the cleanup.
    fixture.child_git(&["reset", "-q", "--hard", &fixture.revision]);
    for path in ["notes.txt", ".env"] {
        fs::remove_file(fixture.child.join(path)).unwrap();
    }
    for (kind, make, undo) in [
        ("worker", None, None),
        ("untracked", Some("notes.txt"), Some("notes.txt")),
        ("ignored", Some(".env"), Some(".env")),
    ] {
        if let Some(path) = make {
            fs::write(fixture.child.join(path), "x\n").unwrap();
        }
        assert_eq!(Fixture::kinds(&fixture.preview()), [kind]);
        fixture.blocked();
        fixture.untouched();
        if let Some(path) = undo {
            fs::remove_file(fixture.child.join(path)).unwrap();
        } else {
            fs::write(fixture.root.join("worker"), "succeeded settled\n").unwrap();
        }
    }
    // A stopped or unknown worker is not settled.
    for worker in ["stopped process_stopped", "unknown unknown"] {
        fs::write(fixture.root.join("worker"), worker).unwrap();
        assert_eq!(Fixture::kinds(&fixture.preview()), ["worker"]);
    }
    fs::write(fixture.root.join("worker"), "failed settled").unwrap();

    // Build output goes with the worktree.
    let result = fixture.finished();
    assert_eq!(
        result["ignored"],
        json!([{"path": "target/", "kind": "build"}])
    );
    assert_eq!(result["blocked"], json!([]));
    assert!(!fixture.child.exists());
}

// A3: only the recorded worktree goes, without force and without following a link.
#[test]
fn a3_finish_deletes_only_the_recorded_worktree() {
    let fixture = Fixture::merged("a3", "");
    let other = fixture.root.join("other");
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "other",
        other.to_str().unwrap(),
    ]);
    fs::write(fixture.root.join("git.log"), "").unwrap();

    let result = fixture.finished();
    let child = fs::canonicalize(fixture.root.join("outside")).unwrap();
    let child = child.parent().unwrap().join("child");
    assert_eq!(result["delete"]["worktrees"], json!([child]));
    assert_eq!(result["delete"]["workers"], json!(["ctx_1"]));
    assert!(!fixture.child.exists());
    let listed = fixture.git(&["worktree", "list", "--porcelain"]);
    assert!(!listed.contains("/child\n"), "{listed}");
    assert!(listed.contains("/other\n") && other.join("src/lib.rs").exists());
    assert!(fixture.repo.join("src/lib.rs").exists());
    assert_eq!(
        fs::read_to_string(fixture.root.join("outside/keep.txt")).unwrap(),
        "kept\n"
    );
    // Branches stay.
    assert_eq!(fixture.git(&["rev-parse", "child"]), fixture.revision);
    fixture.git(&["rev-parse", "--verify", "main"]);
    let removals: Vec<String> = fixture
        .log("git.log")
        .into_iter()
        .filter(|l| l.contains("worktree remove"))
        .collect();
    let removals: Vec<Vec<&str>> = removals.iter().map(|l| subcommand(l)).collect();
    let child = child.to_str().unwrap();
    assert_eq!(removals, [["worktree", "remove", child]]);
}

// A3: a linked path, the default branch and the worktree of another Epic are never deleted.
#[test]
fn a3_finish_refuses_a_link_the_default_branch_and_another_epic() {
    let linked = Fixture::merged("a3-link", "linked");
    assert_eq!(Fixture::kinds(&linked.preview()), ["symlink"]);
    assert!(linked.blocked().contains("symlink"));
    linked.untouched();
    assert!(linked.root.join("link").is_symlink());

    let fixture = Fixture::merged("a3-guards", "");
    fixture.child_git(&["switch", "-q", "main"]);
    assert_eq!(Fixture::kinds(&fixture.preview()), ["default_branch"]);
    fixture.blocked();
    fixture.child_git(&["switch", "-q", "child"]);
    let foreign = fixture.repo.join(".git/worktrees/child/agentctl");
    fs::create_dir_all(&foreign).unwrap();
    assert_eq!(Fixture::kinds(&fixture.preview()), ["other_epic"]);
    fixture.blocked();
    fixture.untouched();
    fs::remove_dir(&foreign).unwrap();
    fixture.finished();
}

// A4: check logs, the approval and the closed state stay after the worktree is gone.
#[test]
fn a4_logs_approval_and_state_stay_after_the_cleanup() {
    let fixture = Fixture::merged("a4", "");
    let state: Value = serde_json::from_slice(&fs::read(fixture.state_file()).unwrap()).unwrap();
    let logs: Vec<PathBuf> = state["runs"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|run| run["checks"].as_array().unwrap())
        .map(|check| PathBuf::from(check["log"].as_str().unwrap()))
        .collect();
    assert!(!logs.is_empty());

    // A missing log stops the cleanup before anything changes.
    let aside = fixture.root.join("aside.log");
    fs::rename(&logs[0], &aside).unwrap();
    refusal(&fixture.finish(&[]).output().unwrap(), "logs_missing");
    fixture.untouched();
    fs::rename(&aside, &logs[0]).unwrap();

    let result = fixture.finished();
    assert!(!fixture.child.exists());
    assert!(!fixture.state_file().exists());
    assert_eq!(result["keep"]["logs"], json!(logs.len()));
    assert_eq!(result["keep"]["branch"], "child");
    for log in &logs {
        assert!(log.exists(), "{}", log.display());
    }
    let history = PathBuf::from(result["keep"]["history"].as_str().unwrap());
    let archive = PathBuf::from(result["archive"].as_str().unwrap());
    assert_eq!(archive.parent(), Some(history.as_path()));
    let archived: Value = serde_json::from_slice(&fs::read(&archive).unwrap()).unwrap();
    assert_eq!(archived["approval"]["revision"], json!(fixture.revision));
    assert_eq!(archived["runs"], state["runs"]);
    // The next Epic can start in the home worktree.
    fixture.ok(&["start", "--ticket", "DEMO-1", "--scope", "src/"]);
}

// A5: a second run finishes an interrupted cleanup; after the end it gives the same result.
#[test]
fn a5_finish_again_completes_and_then_repeats_its_result() {
    let fixture = Fixture::merged("a5", "");
    let output = fixture
        .finish(&[])
        .env("ORCA_MODE", "release_fail")
        .output()
        .unwrap();
    refusal(&output, "release_failed");
    assert!(!fixture.state_file().exists());
    assert!(fixture.child.exists());
    let lookups = fixture.log("gh.log").len();

    let first = fixture.finished();
    assert!(!fixture.child.exists());
    assert_eq!(fixture.log("gh.log").len(), lookups, "the PR is read once");
    let again = fixture.finished();
    assert_eq!(first, again);
    assert_eq!(fixture.preview()["delete"], first["delete"]);
    // An interruption after the removal also completes.
    let record = fixture
        .repo
        .join(".git/agentctl/history")
        .join(format!("finish-{}.json", fixture.revision));
    let mut stored: Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    stored["done"] = json!(false);
    fs::write(&record, stored.to_string()).unwrap();
    assert_eq!(fixture.finished(), first);
}

// A6: the preview is read-only and short.
#[test]
fn a6_preview_lists_what_goes_and_what_stays_and_changes_nothing() {
    let fixture = Fixture::merged("a6", "");
    let before = snapshot(&fixture.repo.join(".git"));
    let output = fixture.finish(&["--dry-run"]).output().unwrap();
    assert!(output.stdout.len() < 1024, "{output:?}");
    let preview = success(&output);
    assert_eq!(snapshot(&fixture.repo.join(".git")), before);
    fixture.untouched();

    assert_eq!(preview["action"], "preview");
    assert_eq!(preview["revision"], json!(fixture.revision));
    assert_eq!(
        preview["pr"],
        json!({"number": 7, "url": format!("https://{REPO}/pull/7"), "state": "MERGED"})
    );
    assert_eq!(
        preview["ticket"],
        json!({"id": "DEMO-1", "state": "started"})
    );
    assert_eq!(preview["delete"]["workers"], json!(["ctx_1"]));
    assert_eq!(preview["delete"]["worktrees"].as_array().unwrap().len(), 1);
    assert_eq!(preview["keep"]["branch"], "child");
    let home = fs::canonicalize(&fixture.repo).unwrap();
    assert_eq!(preview["keep"]["home"], json!(home));
    assert_eq!(preview["ignored"], json!([]));
    assert_eq!(preview["blocked"], json!([]));
}

// A7: no push, merge or branch deletion.
#[test]
fn a7_finish_never_pushes_merges_or_deletes_a_branch() {
    let fixture = Fixture::merged("a7", "");
    for log in ["git.log", "gh.log"] {
        fs::write(fixture.root.join(log), "").unwrap();
    }
    fixture.finished();
    let gh = fixture.log("gh.log");
    assert!(gh.iter().all(|l| l.starts_with("pr list ")), "{gh:?}");
    for line in fixture.log("git.log") {
        let words = subcommand(&line);
        let pushes = ["push", "merge", "update-ref", "reset", "clean"].contains(&words[0]);
        let deletes = words[0] == "branch"
            && words
                .iter()
                .any(|w| w.starts_with("-d") || w.starts_with("-D"));
        let forced = words.iter().any(|w| ["--force", "-f", "-ff"].contains(w));
        assert!(!pushes && !deletes && !forced, "{line}");
    }
    let remote = fixture.remote(&["rev-parse", "refs/heads/child"]);
    assert_eq!(
        String::from_utf8(remote.stdout).unwrap().trim(),
        fixture.revision
    );
}

// A8: `pr status` names the cleanup once the PR is merged.
#[test]
fn a8_pr_status_names_finish_after_the_merge() {
    let fixture = Fixture::merged("a8", "");
    let status = fixture.ok(&["pr", "status"]);
    assert_eq!(
        status["next"],
        json!({"action": "merged", "reason": "approved_head",
            "then": format!("agentctl dev finish {}", fixture.revision)})
    );
}

// Review 1: a failed list of ignored files stops the cleanup like every other failed lookup.
#[test]
fn r1_an_unreadable_ignored_list_stops_the_cleanup() {
    let fixture = Fixture::merged("r1", "");
    fs::write(fixture.repo.join(".git/info/exclude"), ".env\n").unwrap();
    fs::write(fixture.child.join(".env"), "TOKEN=x\n").unwrap();
    fixture.fail_git("ls-files --others --ignored");
    assert_eq!(Fixture::kinds(&fixture.preview()), ["unreadable"]);
    assert!(fixture.blocked().contains("unreadable"));
    fixture.untouched();
    assert!(fixture.child.join(".env").exists());
}

// Review 6: an unknown default branch stops the cleanup, and it is read once per run.
#[test]
fn r6_an_unknown_default_branch_stops_the_cleanup() {
    let fixture = Fixture::merged("r6", "");
    let other = fixture.root.join("child2");
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "child2",
        other.to_str().unwrap(),
        &fixture.revision,
    ]);
    fixture.add_dispatch("ctx_2", Some(&other));
    fs::write(fixture.root.join("git.log"), "").unwrap();
    fixture.preview();
    let lookups = fixture.log("git.log");
    let lookups = lookups.iter().filter(|l| l.contains("ls-remote"));
    assert_eq!(lookups.count(), 1);

    fixture.fail_git("ls-remote");
    assert_eq!(Fixture::kinds(&fixture.preview()), ["unreadable"]);
    assert!(fixture.blocked().contains("unreadable"));
    fixture.untouched();
}

// Review 2: the last check comes after the release, right before the removal.
#[test]
fn r2_a_file_made_during_the_release_stops_the_removal() {
    let fixture = Fixture::merged("r2", "");
    fs::write(fixture.repo.join(".git/info/exclude"), ".env\n").unwrap();
    let env = fixture.child.join(".env");
    fs::write(
        fixture.root.join("on-release"),
        format!("printf 'TOKEN=x\\n' > '{}'\n", env.display()),
    )
    .unwrap();
    let message = fixture.blocked();
    assert!(message.contains(".env"), "{message}");
    assert!(message.contains("ctx_1"), "{message}");
    assert!(!message.contains("Nothing was deleted"), "{message}");
    assert!(env.exists() && fixture.child.join("src/lib.rs").exists());
    assert_eq!(fixture.removals(), 0);
}

// Review 3: only a confirmed release lets the worktree go; a working agent stops it.
#[test]
fn r3_finish_removes_only_after_a_confirmed_release() {
    let fixture = Fixture::merged("r3", "");
    for release in [
        "retained 0",
        "release_pending 0",
        "release_unknown 1",
        "something_new 0",
        "released 1",
    ] {
        fs::write(fixture.root.join("release"), release).unwrap();
        let output = fixture.finish(&[]).output().unwrap();
        let error = refusal(&output, "release_failed");
        assert!(
            error["message"].as_str().unwrap().contains("ctx_1"),
            "{error}"
        );
        assert!(fixture.child.join("src/lib.rs").exists(), "{release}");
        assert_eq!(fixture.removals(), 0, "{release}");
    }
    fs::write(fixture.root.join("release"), "already_released 0").unwrap();
    fixture.finished();
    assert!(!fixture.child.exists());

    let fixture = Fixture::merged("r3-working", "");
    for activity in ["working", "waiting", "blocked"] {
        fs::write(
            fixture.root.join("worker"),
            format!("succeeded settled {activity}"),
        )
        .unwrap();
        assert_eq!(Fixture::kinds(&fixture.preview()), ["worker"], "{activity}");
        fixture.blocked();
        fixture.untouched();
    }
    fs::write(fixture.root.join("worker"), "succeeded settled idle").unwrap();
    fixture.finished();
}

// Review 3 and 9: every Dispatch of a worktree is checked before the removal.
#[test]
fn r3_every_dispatch_of_a_shared_worktree_is_checked() {
    let fixture = Fixture::merged("r3-shared", "");
    let child = fixture.child.clone();
    fixture.add_dispatch("ctx_2", Some(&child));
    let preview = fixture.preview();
    assert_eq!(preview["delete"]["workers"], json!(["ctx_1", "ctx_2"]));
    assert_eq!(preview["delete"]["worktrees"].as_array().unwrap().len(), 1);

    // ctx_2 works again while ctx_1 is released.
    fs::write(
        fixture.root.join("on-release"),
        format!(
            "[ \"$1\" = ctx_1 ] && echo 'succeeded settled working' > '{}'\n",
            fixture.root.join("worker-ctx_2").display()
        ),
    )
    .unwrap();
    let message = fixture.blocked();
    assert!(message.contains("ctx_2"), "{message}");
    assert!(fixture.child.join("src/lib.rs").exists());
    assert_eq!(fixture.removals(), 0);
}

// Review 4: a resumed run does not remove another worktree made later at the same path.
#[test]
fn r4_a_resumed_run_refuses_a_new_worktree_at_the_same_path() {
    let fixture = Fixture::merged("r4", "");
    fixture.finished();
    let mut stored: Value = serde_json::from_slice(&fs::read(fixture.record()).unwrap()).unwrap();
    stored["done"] = json!(false);
    // Interrupted after the removal and before the record says so.
    for target in stored["targets"].as_array_mut().unwrap() {
        target["removed"] = json!(false);
    }
    fs::write(fixture.record(), stored.to_string()).unwrap();
    let child = fixture.child.to_str().unwrap();
    fixture.git(&["worktree", "add", "-q", "-b", "other-epic", child, "main"]);

    assert_eq!(Fixture::kinds(&fixture.preview()), ["replaced"]);
    assert!(fixture.blocked().contains("replaced"));
    assert!(fixture.child.join("src/lib.rs").exists());
    assert!(fixture.git(&["worktree", "list"]).contains("other-epic"));
}

// Review 5: after a partial run, the refusal and the preview tell what is done and what is left.
#[test]
fn r5_a_partial_run_reports_what_is_done_and_what_is_left() {
    let fixture = Fixture::merged("r5", "");
    let other = fixture.root.join("child2");
    fixture.git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "child2",
        other.to_str().unwrap(),
        &fixture.revision,
    ]);
    fixture.add_dispatch("ctx_2", Some(&other));
    fs::write(fixture.root.join("release-ctx_2"), "release_unknown 1").unwrap();
    let error = refusal(&fixture.finish(&[]).output().unwrap(), "release_failed");
    let message = error["message"].as_str().unwrap();
    assert!(!fixture.child.exists() && other.exists());
    assert!(
        message.contains("Archived") && message.contains("child2"),
        "{message}"
    );
    assert!(!message.contains("Nothing was deleted"), "{message}");

    fs::remove_file(fixture.root.join("release-ctx_2")).unwrap();
    fs::write(other.join("notes.txt"), "draft\n").unwrap();
    let preview = fixture.preview();
    assert_eq!(Fixture::kinds(&preview), ["untracked"]);
    assert_eq!(preview["delete"]["workers"], json!(["ctx_2"]));
    let worktrees = preview["delete"]["worktrees"].as_array().unwrap();
    assert_eq!(worktrees.len(), 1);
    assert!(
        worktrees[0].as_str().unwrap().ends_with("/child2"),
        "{preview}"
    );
    let message = fixture.blocked();
    assert!(
        message.contains("Archived") && message.contains("notes.txt"),
        "{message}"
    );
    assert!(!message.contains("Nothing was deleted"), "{message}");

    fs::remove_file(other.join("notes.txt")).unwrap();
    fixture.finished();
    assert!(!other.exists());
}

// Review 7: only the build folders at known places go, and only with what Cargo makes in them.
#[test]
fn r7_only_known_build_folders_go_with_the_worktree() {
    let fixture = Fixture::merged("r7", "");
    fs::write(
        fixture.repo.join(".git/info/exclude"),
        "target/\nnode_modules/\n",
    )
    .unwrap();
    // rust-analyzer makes target/flycheck<N>/ with its stdout and stderr.
    for dir in [
        "target/debug",
        "target/flycheck0",
        "src-tauri/target/release",
        "node_modules/x",
    ] {
        fs::create_dir_all(fixture.child.join(dir)).unwrap();
        fs::write(fixture.child.join(dir).join("out"), "build\n").unwrap();
    }
    fs::write(fixture.child.join("target/CACHEDIR.TAG"), "tag\n").unwrap();
    assert_eq!(Fixture::kinds(&fixture.preview()), Vec::<String>::new());

    for (make, path) in [
        ("target/report.md", "target/report.md"),
        ("target/flycheck-notes/kept.md", "target/flycheck-notes"),
        ("src-tauri/target/notes.md", "src-tauri/target/notes.md"),
        ("docs/target/kept.md", "docs/target/"),
    ] {
        let file = fixture.child.join(make);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "kept\n").unwrap();
        let preview = fixture.preview();
        assert_eq!(Fixture::kinds(&preview), ["ignored"], "{make}");
        let ignored = preview["ignored"].as_array().unwrap();
        assert!(
            ignored.contains(&json!({"path": path, "kind": "other"})),
            "{preview}"
        );
        assert!(fixture.blocked().contains(path));
        fixture.untouched();
        fs::remove_file(&file).unwrap();
    }
    fs::remove_dir(fixture.child.join("docs/target")).unwrap();
    fs::remove_dir(fixture.child.join("target/flycheck-notes")).unwrap();
    let result = fixture.finished();
    let ignored = result["ignored"].as_array().unwrap();
    for path in ["target/", "src-tauri/target/", "node_modules/"] {
        assert!(
            ignored.contains(&json!({"path": path, "kind": "build"})),
            "{result}"
        );
    }
}

// Review 8: a Dispatch without a worktree is kept and shown.
#[test]
fn r8_a_dispatch_without_a_worktree_is_kept_and_shown() {
    let fixture = Fixture::merged("r8", "");
    fixture.add_dispatch("ctx_3", None);
    assert_eq!(fixture.preview()["keep"]["workers"], json!(["ctx_3"]));
    let result = fixture.finished();
    assert_eq!(result["keep"]["workers"], json!(["ctx_3"]));
    assert_eq!(result["delete"]["workers"], json!(["ctx_1"]));
    assert!(!fixture.log("orca.log").iter().any(|l| l.contains("ctx_3")));
}

// Review 2, N1: a resumed run never looks again at a removed target. A new worktree at its
// path belongs to someone else and stays.
#[test]
fn n1_a_resumed_run_leaves_a_new_worktree_at_a_removed_path() {
    let fixture = Fixture::merged("n1", "");
    let first = fixture.finished();
    let mut stored: Value = serde_json::from_slice(&fs::read(fixture.record()).unwrap()).unwrap();
    // Interrupted after the record says the target is removed.
    stored["done"] = json!(false);
    fs::write(fixture.record(), stored.to_string()).unwrap();
    let child = fixture.child.to_str().unwrap();
    fixture.git(&["worktree", "add", "-q", "-b", "other-epic", child, "main"]);

    assert_eq!(Fixture::kinds(&fixture.preview()), Vec::<String>::new());
    assert_eq!(fixture.finished(), first);
    assert!(fixture.child.join("src/lib.rs").exists());
    assert!(fixture.git(&["worktree", "list"]).contains("other-epic"));
}

// Review 2, N1: with two targets, a folder at the removed path does not stop the rest.
#[test]
fn n1_a_resumed_run_finishes_the_rest_when_a_removed_path_is_back() {
    let fixture = Fixture::merged("n1-two", "");
    let other = fixture.second_worktree();
    fs::write(fixture.root.join("release-ctx_2"), "release_unknown 1").unwrap();
    refusal(&fixture.finish(&[]).output().unwrap(), "release_failed");
    assert!(!fixture.child.exists() && other.exists());

    fs::remove_file(fixture.root.join("release-ctx_2")).unwrap();
    fs::create_dir_all(&fixture.child).unwrap();
    assert_eq!(Fixture::kinds(&fixture.preview()), Vec::<String>::new());
    fixture.finished();
    assert!(!other.exists());
    assert!(fixture.child.is_dir());
}

// Review 2, N2: right before its release, each worker is checked again.
#[test]
fn n2_a_worker_that_works_again_is_not_released() {
    let fixture = Fixture::merged("n2", "");
    let other = fixture.second_worktree();
    fs::write(
        fixture.root.join("on-release"),
        format!(
            "[ \"$1\" = ctx_1 ] && echo 'succeeded settled working' > '{}'\n",
            fixture.root.join("worker-ctx_2").display()
        ),
    )
    .unwrap();
    let message = fixture.blocked();
    assert!(
        message.contains("ctx_2") && message.contains("working"),
        "{message}"
    );
    assert!(message.contains("Released: ctx_1."), "{message}");
    assert_eq!(fixture.releases(), 1);
    assert!(other.join("src/lib.rs").exists());
}

// Review 2, N3: a log inside a worktree stops the first run before the archive, and a later
// refusal tells what is already done.
#[test]
fn n3_logs_are_checked_before_the_archive() {
    let fixture = Fixture::merged("n3", "");
    let saved = fs::read(fixture.state_file()).unwrap();
    let mut state: Value = serde_json::from_slice(&saved).unwrap();
    state["runs"][0]["checks"][0]["log"] = json!(fixture.child.join("src/lib.rs"));
    fs::write(fixture.state_file(), state.to_string()).unwrap();
    for extra in [&["--dry-run"][..], &[]] {
        let error = refusal(&fixture.finish(extra).output().unwrap(), "logs_missing");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("Nothing changed"), "{message}");
    }
    fixture.untouched();

    fs::write(fixture.state_file(), &saved).unwrap();
    let output = fixture
        .finish(&[])
        .env("ORCA_MODE", "release_fail")
        .output()
        .unwrap();
    refusal(&output, "release_failed");
    let original: Value = serde_json::from_slice(&saved).unwrap();
    let log = original["runs"][0]["checks"][0]["log"].as_str().unwrap();
    fs::rename(log, fixture.root.join("aside.log")).unwrap();
    let error = refusal(&fixture.finish(&[]).output().unwrap(), "logs_missing");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("Archived the state at"), "{message}");
    assert!(fixture.child.join("src/lib.rs").exists());
}

// Review 2, N4: the result names the build output that went with the worktree.
#[test]
fn n4_the_result_names_the_build_output_that_was_removed() {
    let fixture = Fixture::merged("n4", "");
    fs::write(fixture.repo.join(".git/info/exclude"), "target/\n").unwrap();
    let output = fixture
        .finish(&[])
        .env("ORCA_MODE", "release_fail")
        .output()
        .unwrap();
    refusal(&output, "release_failed");
    fs::create_dir_all(fixture.child.join("target/debug")).unwrap();
    fs::write(fixture.child.join("target/debug/out"), "build\n").unwrap();
    let result = fixture.finished();
    assert_eq!(
        result["ignored"],
        json!([{"path": "target/", "kind": "build"}])
    );
    assert_eq!(fixture.finished(), result);
}

// A stopped worker whose process Orca saw end is not working. Only it may stay retained
// without a proven identity.
#[test]
fn s6_a_stopped_worker_whose_process_ended_does_not_stop_the_cleanup() {
    let fixture = Fixture::merged("s6", "");
    for worker in [
        "stopped process_stopped",
        "stopped process_stopped - unverifiable",
        "stopped process_stopped working exited",
    ] {
        fs::write(fixture.root.join("worker"), worker).unwrap();
        assert_eq!(Fixture::kinds(&fixture.preview()), ["worker"], "{worker}");
    }
    fs::write(
        fixture.root.join("worker"),
        "stopped process_stopped - exited",
    )
    .unwrap();
    assert_eq!(Fixture::kinds(&fixture.preview()), Vec::<String>::new());
    fs::write(fixture.root.join("release"), "retained 0 user_takeover").unwrap();
    refusal(&fixture.finish(&[]).output().unwrap(), "release_failed");
    assert_eq!(fixture.removals(), 0);
    fs::write(fixture.root.join("release"), "retained 0 identity_unproven").unwrap();
    fixture.finished();
    assert!(!fixture.child.exists());

    let settled = Fixture::merged("s6-settled", "");
    fs::write(settled.root.join("release"), "retained 0 identity_unproven").unwrap();
    refusal(&settled.finish(&[]).output().unwrap(), "release_failed");
    assert_eq!(settled.removals(), 0);
}

// src-tauri/gen/ goes only with the regular files that the Tauri build writes in schemas/.
#[test]
fn s7_only_what_the_tauri_build_makes_goes_from_src_tauri_gen() {
    let fixture = Fixture::merged("s7", "");
    let schemas = fixture.child.join("src-tauri/gen/schemas");
    fs::create_dir_all(&schemas).unwrap();
    for name in [
        "acl-manifests.json",
        "capabilities.json",
        "desktop-schema.json",
        "macOS-schema.json",
    ] {
        fs::write(schemas.join(name), "{}\n").unwrap();
    }
    // Git lists src-tauri/gen/ too when everything in it is ignored.
    for (pattern, listed) in [
        (
            "src-tauri/gen/schemas/\n",
            &["src-tauri/gen/", "src-tauri/gen/schemas/"][..],
        ),
        ("src-tauri/gen/\n", &["src-tauri/gen/"]),
    ] {
        fs::write(fixture.repo.join(".git/info/exclude"), pattern).unwrap();
        let preview = fixture.preview();
        assert_eq!(Fixture::kinds(&preview), Vec::<String>::new(), "{pattern}");
        let build: Vec<Value> = listed
            .iter()
            .map(|path| json!({"path": path, "kind": "build"}))
            .collect();
        assert_eq!(preview["ignored"], json!(build));
    }
    std::os::unix::fs::symlink(
        fixture.root.join("outside/keep.txt"),
        schemas.join("linux-schema.json"),
    )
    .unwrap();
    for (make, path) in [
        (
            "src-tauri/gen/schemas/notes.md",
            "src-tauri/gen/schemas/notes.md",
        ),
        (
            "src-tauri/gen/schemas/extra/a.json",
            "src-tauri/gen/schemas/extra",
        ),
        ("src-tauri/gen/android/a.kt", "src-tauri/gen/android"),
        ("src-tauri/gen/notes.md", "src-tauri/gen/notes.md"),
        ("", "src-tauri/gen/schemas/linux-schema.json"),
    ] {
        if !make.is_empty() {
            let file = fixture.child.join(make);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, "kept\n").unwrap();
        }
        let preview = fixture.preview();
        assert_eq!(Fixture::kinds(&preview), ["ignored"], "{path}");
        let ignored = preview["ignored"].as_array().unwrap();
        assert!(
            ignored.contains(&json!({"path": path, "kind": "other"})),
            "{preview}"
        );
        assert!(fixture.blocked().contains(path));
        fixture.untouched();
        let made = fixture.child.join(path);
        match made.is_dir() && !made.is_symlink() {
            true => fs::remove_dir_all(made).unwrap(),
            false => fs::remove_file(made).unwrap(),
        }
    }
    let result = fixture.finished();
    assert_eq!(
        result["ignored"],
        json!([{"path": "src-tauri/gen/", "kind": "build"}])
    );
    assert!(fixture.root.join("outside/keep.txt").exists());
}

// A file or a link right in target/tmp/ is not build output; a folder there is.
#[test]
fn s8_a_file_right_in_target_tmp_stops_the_cleanup() {
    let fixture = Fixture::merged("s8", "");
    fs::write(fixture.repo.join(".git/info/exclude"), "target/\n").unwrap();
    for dir in ["target/tmp/dev-1", "src-tauri/target/tmp/dev-2"] {
        fs::create_dir_all(fixture.child.join(dir)).unwrap();
        fs::write(fixture.child.join(dir).join("out"), "build\n").unwrap();
    }
    assert_eq!(Fixture::kinds(&fixture.preview()), Vec::<String>::new());
    for (path, link) in [
        ("target/tmp/failed-seeds.txt", false),
        ("src-tauri/target/tmp/report.md", false),
        ("target/tmp/outside", true),
    ] {
        let made = fixture.child.join(path);
        match link {
            true => std::os::unix::fs::symlink(fixture.root.join("outside"), &made).unwrap(),
            false => fs::write(&made, "kept\n").unwrap(),
        }
        let preview = fixture.preview();
        assert_eq!(Fixture::kinds(&preview), ["ignored"], "{path}");
        let ignored = preview["ignored"].as_array().unwrap();
        assert!(
            ignored.contains(&json!({"path": path, "kind": "other"})),
            "{preview}"
        );
        assert!(fixture.blocked().contains(path));
        fixture.untouched();
        fs::remove_file(&made).unwrap();
    }
    fixture.finished();
    assert!(fixture.root.join("outside/keep.txt").exists());
}

// A ticket that `agentctl ticket move` made completed reads as completed in the cleanup.
#[test]
fn a_ticket_moved_to_completed_reads_completed_in_finish() {
    let fixture = Fixture::merged("moved", "");
    let config = json!({"tickets": {"root": fixture.root.join("tickets"), "write": true}});
    fs::write(fixture.root.join("config.json"), config.to_string()).unwrap();
    let moved = fixture
        .command(env!("CARGO_BIN_EXE_agentctl"))
        .args(["ticket", "move", "DEMO-1", "--to", "completed"])
        .output()
        .unwrap();
    assert_eq!(success(&moved)["to"], "completed");
    let expected = json!({"id": "DEMO-1", "state": "completed"});
    assert_eq!(fixture.preview()["ticket"], expected);
    assert_eq!(fixture.finished()["ticket"], expected);
}

// Review 3, M1: Orca keeps the terminal of a stopped worker, so the result and the message do
// not call that worker released.
#[test]
fn m1_the_kept_terminal_of_a_stopped_worker_is_not_called_released() {
    let fixture = Fixture::merged("m1", "");
    fixture.second_worktree();
    fs::write(
        fixture.root.join("worker-ctx_1"),
        "stopped process_stopped - exited",
    )
    .unwrap();
    fs::write(
        fixture.root.join("release-ctx_1"),
        "retained 0 identity_unproven",
    )
    .unwrap();
    let busy = fixture.root.join("worker-ctx_2");
    fs::write(
        fixture.root.join("on-release"),
        format!(
            "[ \"$1\" = ctx_1 ] && echo 'succeeded settled working' > '{}'\n",
            busy.display()
        ),
    )
    .unwrap();
    let message = fixture.blocked();
    assert!(
        message.contains("Released: none.") && message.contains("Kept terminal: ctx_1."),
        "{message}"
    );
    fs::remove_file(&busy).unwrap();
    let result = fixture.finished();
    assert_eq!(result["delete"]["workers"], json!(["ctx_2"]));
    assert_eq!(result["keep"]["terminals"], json!(["ctx_1"]));
}

// Review 3, M2: a Cargo name right in a target folder that is a symbolic link is not build
// output.
#[test]
fn m2_a_cargo_name_in_target_that_is_a_link_stops_the_cleanup() {
    let fixture = Fixture::merged("m2", "");
    fs::write(fixture.repo.join(".git/info/exclude"), "target/\n").unwrap();
    for path in ["target/tmp", "target/debug", "src-tauri/target/release"] {
        let made = fixture.child.join(path);
        fs::create_dir_all(made.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(fixture.root.join("outside"), &made).unwrap();
        let preview = fixture.preview();
        assert_eq!(Fixture::kinds(&preview), ["ignored"], "{path}");
        let ignored = preview["ignored"].as_array().unwrap();
        assert!(
            ignored.contains(&json!({"path": path, "kind": "other"})),
            "{preview}"
        );
        assert!(fixture.blocked().contains(path));
        fixture.untouched();
        fs::remove_file(&made).unwrap();
    }
    fixture.finished();
    assert!(fixture.root.join("outside/keep.txt").exists());
}

// The coordinator can give a finished worker more work. Orca then moves its terminal to the
// follow-up Dispatch and answers `ownership_transferred` for the recorded one. Finish releases the last settled follow-up of the chain and then goes on.
#[test]
fn f1_a_settled_follow_up_chain_is_released_before_the_worker() {
    let fixture = Fixture::merged("f1", "");
    fs::write(fixture.root.join("follow-ctx_b"), "ctx_1").unwrap();
    fs::write(fixture.root.join("follow-ctx_c"), "ctx_b").unwrap();
    fs::write(
        fixture.root.join("release-ctx_1"),
        "retained 0 ownership_transferred",
    )
    .unwrap();
    let busy = fixture.root.join("worker-ctx_c");
    fs::write(&busy, "succeeded settled working").unwrap();
    let preview = fixture.preview();
    assert_eq!(Fixture::kinds(&preview), ["worker"], "{preview}");
    assert!(
        preview["blocked"].to_string().contains("ctx_c"),
        "{preview}"
    );
    assert!(fixture.blocked().contains("ctx_c"));
    fixture.untouched();

    // The follow-up starts to work again between the check and the release.
    fs::remove_file(&busy).unwrap();
    fs::write(
        fixture.root.join("on-release"),
        format!(
            "[ \"$1\" = ctx_1 ] && echo 'succeeded settled working' > '{}'\n",
            busy.display()
        ),
    )
    .unwrap();
    assert!(fixture.blocked().contains("ctx_c"));
    assert_eq!(fixture.removals(), 0);
    assert!(
        !fixture
            .log("orca.log")
            .iter()
            .any(|l| l.contains("worker-release --dispatch ctx_c"))
    );

    fs::remove_file(&busy).unwrap();
    fs::write(
        fixture.root.join("on-release"),
        format!(
            "[ \"$1\" = ctx_c ] && echo 'released 0' > '{}'\n",
            fixture.root.join("release-ctx_1").display()
        ),
    )
    .unwrap();
    let result = fixture.finished();
    assert_eq!(result["delete"]["workers"], json!(["ctx_1", "ctx_c"]));
    assert!(!fixture.child.exists());
    let released: Vec<String> = fixture
        .log("orca.log")
        .iter()
        .filter_map(|l| l.strip_prefix("orchestration worker-release --dispatch "))
        .map(|l| l.split(' ').next().unwrap().to_owned())
        .collect();
    assert_eq!(released[released.len() - 3..], ["ctx_1", "ctx_c", "ctx_1"]);
    assert!(!released.contains(&"ctx_b".to_owned()));
}

// A follow-up that finish cannot prove is in the same worktree, or a list it cannot read,
// stops the cleanup.
#[test]
fn f2_an_unproven_follow_up_stops_the_cleanup() {
    let fixture = Fixture::merged("f2", "");
    fs::write(fixture.root.join("list-fail"), "").unwrap();
    assert_eq!(Fixture::kinds(&fixture.preview()), ["worker"]);
    fixture.blocked();
    fixture.untouched();
    fs::remove_file(fixture.root.join("list-fail")).unwrap();

    fs::write(fixture.root.join("follow-ctx_b"), "ctx_1").unwrap();
    fs::write(
        fixture.root.join("space-ctx_b"),
        fixture.root.join("outside").to_str().unwrap(),
    )
    .unwrap();
    fs::write(
        fixture.root.join("release-ctx_1"),
        "retained 0 ownership_transferred",
    )
    .unwrap();
    refusal(&fixture.finish(&[]).output().unwrap(), "release_failed");
    assert_eq!(fixture.removals(), 0);
    assert!(fixture.child.exists());
    assert!(
        !fixture
            .log("orca.log")
            .iter()
            .any(|l| l.contains("worker-release --dispatch ctx_b"))
    );
}

// The Serena MCP of a reviewer can make .serena/ in the worktree. What
// it makes there goes with the worktree; anything else in it stops the cleanup.
#[test]
fn f3_only_what_serena_makes_goes_from_serena() {
    let fixture = Fixture::merged("f3", "");
    fs::write(fixture.repo.join(".git/info/exclude"), ".serena/\n").unwrap();
    let serena = fixture.child.join(".serena");
    fs::create_dir_all(serena.join("memories")).unwrap();
    fs::create_dir_all(serena.join("cache/typescript")).unwrap();
    for name in [
        "project.yml",
        "project.local.yml",
        ".gitignore",
        "cache/typescript/a.pkl",
    ] {
        fs::write(serena.join(name), "made\n").unwrap();
    }
    let preview = fixture.preview();
    assert_eq!(Fixture::kinds(&preview), Vec::<String>::new(), "{preview}");
    assert_eq!(
        preview["ignored"],
        json!([{"path": ".serena/", "kind": "tool"}])
    );
    for (make, path) in [
        (".serena/memories/notes.md", ".serena/memories/notes.md"),
        (".serena/notes.md", ".serena/notes.md"),
        ("src/.serena/project.yml", "src/.serena/"),
        ("", ".serena/cache"),
    ] {
        let made = fixture.child.join(path);
        match make.is_empty() {
            true => {
                fs::rename(&made, fixture.root.join("cache")).unwrap();
                std::os::unix::fs::symlink(fixture.root.join("outside"), &made).unwrap();
            }
            false => {
                let file = fixture.child.join(make);
                fs::create_dir_all(file.parent().unwrap()).unwrap();
                fs::write(&file, "kept\n").unwrap();
            }
        }
        let preview = fixture.preview();
        assert_eq!(Fixture::kinds(&preview), ["ignored"], "{path}");
        let ignored = preview["ignored"].as_array().unwrap();
        assert!(
            ignored.contains(&json!({"path": path, "kind": "other"})),
            "{preview}"
        );
        assert!(fixture.blocked().contains(path));
        fixture.untouched();
        match made.is_dir() && !made.is_symlink() {
            true => fs::remove_dir_all(made).unwrap(),
            false => fs::remove_file(made).unwrap(),
        }
        if make.is_empty() {
            fs::rename(fixture.root.join("cache"), serena.join("cache")).unwrap();
        }
    }
    let result = fixture.finished();
    assert_eq!(
        result["ignored"],
        json!([{"path": ".serena/", "kind": "tool"}])
    );
    assert!(fixture.root.join("outside/keep.txt").exists());
}

// Later review, D1: a Dispatch that agentctl did not record, such as a reviewer, can work
// in the worktree, in the Run of the worker or in another Run. Finish checks every Dispatch of
// the worktree and never releases one it did not record.
#[test]
fn g1_a_working_dispatch_of_any_run_in_the_worktree_stops_the_cleanup() {
    let fixture = Fixture::merged("g1", "");
    let listed = fixture.root.join("listed-ctx_rev");
    let busy = fixture.root.join("worker-ctx_rev");
    fs::write(&busy, "ready input_accepted working live").unwrap();
    for run in ["run_1", "run_2"] {
        fs::write(&listed, run).unwrap();
        let preview = fixture.preview();
        assert_eq!(Fixture::kinds(&preview), ["worker"], "{run} {preview}");
        assert!(
            preview["blocked"].to_string().contains("ctx_rev"),
            "{preview}"
        );
        assert!(fixture.blocked().contains("ctx_rev"), "{run}");
        fixture.untouched();
    }

    // A finished reviewer does not stop the cleanup.
    fs::write(&busy, "stopped process_stopped - exited").unwrap();
    assert_eq!(Fixture::kinds(&fixture.preview()), Vec::<String>::new());
    fs::write(&busy, "succeeded settled idle live").unwrap();
    assert_eq!(Fixture::kinds(&fixture.preview()), Vec::<String>::new());

    // After the release, the reviewer starts to work again while Git reads the worktree: the
    // check of the Dispatches comes after the Git reads, right before the removal.
    let armed = fixture.root.join("armed");
    fs::write(
        fixture.root.join("on-release"),
        format!("touch '{}'\n", armed.display()),
    )
    .unwrap();
    let wrapper = fs::read_to_string(fixture.root.join("bin/git")).unwrap();
    let hook = format!(
        "case \"$*\" in *ls-files*) [ ! -e '{}' ] || echo 'ready input_accepted working live' > '{}' ;; esac\nexec ",
        armed.display(),
        busy.display()
    );
    write_executable(
        &fixture.root.join("bin/git"),
        &wrapper.replacen("exec ", &hook, 1),
    );
    assert!(fixture.blocked().contains("ctx_rev"));
    assert_eq!(fixture.removals(), 0);
    assert!(fixture.child.exists());

    fs::remove_file(fixture.root.join("on-release")).unwrap();
    fs::remove_file(&armed).unwrap();
    fs::write(&busy, "succeeded settled idle live").unwrap();
    let result = fixture.finished();
    assert_eq!(result["delete"]["workers"], json!(["ctx_1"]));
    assert!(!fixture.child.exists());
    assert!(
        !fixture
            .log("orca.log")
            .iter()
            .any(|l| l.contains("worker-release --dispatch ctx_rev"))
    );
}

// Later review, D2: the follow-up went, then the release of the worker failed. The message,
// the record and the result of the next run name the follow-up once.
#[test]
fn g2_a_released_follow_up_is_named_after_an_interrupted_release() {
    let fixture = Fixture::merged("g2", "");
    fs::write(fixture.root.join("follow-ctx_b"), "ctx_1").unwrap();
    let release = fixture.root.join("release-ctx_1");
    fs::write(&release, "retained 0 ownership_transferred").unwrap();
    fs::write(
        fixture.root.join("on-release"),
        format!(
            "[ \"$1\" = ctx_b ] && echo 'release_unknown 1' > '{}'\n",
            release.display()
        ),
    )
    .unwrap();
    let error = refusal(&fixture.finish(&[]).output().unwrap(), "release_failed");
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("Released: ctx_b."), "{message}");
    let record: Value = serde_json::from_slice(&fs::read(fixture.record()).unwrap()).unwrap();
    assert_eq!(
        record["answer"]["delete"]["workers"],
        json!(["ctx_1", "ctx_b"])
    );

    // Orca still names the follow-up, which it released before.
    fs::write(
        fixture.root.join("on-release"),
        format!(
            "[ \"$1\" = ctx_b ] && echo 'released 0' > '{}'\n",
            release.display()
        ),
    )
    .unwrap();
    fs::write(&release, "retained 0 ownership_transferred").unwrap();
    fs::write(fixture.root.join("release-ctx_b"), "already_released 0").unwrap();
    let result = fixture.finished();
    assert_eq!(result["delete"]["workers"], json!(["ctx_1", "ctx_b"]));
    assert!(!fixture.child.exists());
}

/// Runs `finish` and gives its output, or `None` if it still runs after 20 seconds.
fn within_time(mut command: Command) -> Option<Output> {
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if child.try_wait().unwrap().is_some() {
            return Some(child.wait_with_output().unwrap());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    None
}

// Later review, D3 and D4: a cursor that comes again, a list that exits with an error or
// answers ok false, and a failed show of a follow-up are not proof: they stop the cleanup.
#[test]
fn g3_a_repeated_cursor_or_a_failed_answer_stops_the_cleanup() {
    let fixture = Fixture::merged("g3", "");
    fs::write(fixture.root.join("follow-ctx_b"), "ctx_1").unwrap();
    for (file, content) in [
        ("loop", ""),
        ("list-fail", "exit"),
        ("list-fail", "ok"),
        ("show-fail", "ctx_b"),
    ] {
        fs::write(fixture.root.join(file), content).unwrap();
        let output = within_time(fixture.finish(&["--dry-run"]));
        let output = output.unwrap_or_else(|| panic!("{file} {content}: still runs"));
        let preview = success(&output);
        assert_eq!(Fixture::kinds(&preview), ["worker"], "{file} {preview}");
        let output = within_time(fixture.finish(&[])).unwrap();
        refusal(&output, "finish_blocked");
        fixture.untouched();
        fs::remove_file(fixture.root.join(file)).unwrap();
    }
    fixture.finished();
}
