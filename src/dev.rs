//! Local development workflow: one Epic, one implementer and one worktree.
//!
//! The next step is never stored. It is computed from the recorded check runs and the
//! current Git revision, so old evidence cannot keep a step open or closed.

mod derive;
mod finish;
mod orca;
mod pr;
mod proposal;

use crate::write_json_line;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, TryLockError};
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(crate) const USAGE: &str = "agentctl dev start <epic.md>\n\
agentctl dev start --ticket <id> [--scope <path>]...\n\
agentctl dev claim <identity> [--take-over <identity>]\n\
agentctl dev defer <identity> <subtask> <device|dependency|capacity>\n\
agentctl dev derive\n\
agentctl dev dispatch <plan_digest> <agent> <model> <effort> [--supervised]\n\
agentctl dev plan <identity> <plan.json>\n\
agentctl dev amend-guard <proposal> <dispatch> <target> <revision> <delegate> <decision>\n\
agentctl dev replace-stopped <dispatch> <revision> <delegate> <decision>\n\
agentctl dev preview <proposal.json>\n\
agentctl dev import <proposal.json>\n\
agentctl dev proposals\n\
agentctl dev proposal <id>\n\
agentctl dev confirm <id> [--delegate <agent:session> <decision_id>]\n\
agentctl dev check <identity>\n\
agentctl dev watch <identity>\n\
agentctl dev advice <story_id|epic> <identity> <file>\n\
agentctl dev status\n\
agentctl dev retry [<subtask>]\n\
agentctl dev close <full_revision>\n\
agentctl dev approve <full_revision>\n\
agentctl dev pr open <full_revision>\n\
agentctl dev pr status\n\
agentctl dev finish <full_revision> [--dry-run]\n\
agentctl dev -C <worktree> <command>...\n";

const MAX_ATTEMPTS: usize = 3;
const MAX_INPUT_BYTES: u64 = 256 * 1024;
const CHECK_SECONDS: &str = "900";
const TAURI_MANIFEST: &str = "src-tauri/Cargo.toml";
const TAURI_CI: &str = "scripts/check.sh";
/// The package and its checks in a Node project.
const NODE_PROTECTED: [&str; 5] = [
    "package.json",
    "package-lock.json",
    "tsconfig.json",
    "node_modules",
    ".npmrc",
];
const CI: &str = "scripts/ci.sh";
const EPIC: &str = "epic";
/// The checks and their configuration. No plan can change what judges it.
const PROTECTED: [&str; 9] = [
    "scripts",
    ".cargo",
    ".gitignore",
    "rust-toolchain",
    "rust-toolchain.toml",
    "clippy.toml",
    ".clippy.toml",
    "rustfmt.toml",
    ".rustfmt.toml",
];

#[derive(Serialize)]
struct Refusal {
    code: &'static str,
    message: String,
}

type Result<T> = std::result::Result<T, Refusal>;

fn refuse<T>(code: &'static str, message: impl Into<String>) -> Result<T> {
    Err(Refusal {
        code,
        message: message.into(),
    })
}

impl From<io::Error> for Refusal {
    fn from(error: io::Error) -> Self {
        Self {
            code: "io_error",
            message: error.to_string(),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct State {
    version: u32,
    epic: Epic,
    branch: String,
    base: String,
    /// Every implementer so far. The last one owns the work.
    implementers: Vec<String>,
    plan: Option<Plan>,
    runs: Vec<Run>,
    advice: Vec<Advice>,
    approval: Option<Approval>,
    #[serde(default)]
    dispatches: Vec<orca::Dispatch>,
    /// The worktree of a dispatched implementer. Without one, the work is done here.
    #[serde(default)]
    worktree: Option<String>,
    /// Set if the plan came from a proposal. Such a plan cannot be replaced.
    #[serde(default)]
    confirmation: Option<proposal::Confirmation>,
    #[serde(default)]
    deferred: BTreeMap<String, Deferral>,
    #[serde(default)]
    deferral_epoch: u64,
}

/// A field that this build does not know stops the Epic: no field is silently dropped.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Epic {
    #[serde(default)]
    tauri_app: bool,
    #[serde(default)]
    node: bool,
    /// Only a proposal names its Epic.
    #[serde(default)]
    id: String,
    digest: String,
    title: String,
    text: String,
    acceptance: Vec<(String, String)>,
    out_of_scope: Vec<String>,
    /// Outcome headings with their acceptance IDs. An empty heading stands for the title.
    #[serde(default)]
    outcomes: Vec<(String, Vec<String>)>,
    /// Acceptance that already holds and must stay true.
    #[serde(default)]
    keep: Vec<String>,
    #[serde(default)]
    scope: Vec<String>,
    #[serde(default)]
    risks: Vec<(String, Risk)>,
    #[serde(default)]
    open_questions: Vec<String>,
}

impl Epic {
    /// The toolchain that the checks of this Epic run.
    fn tool(&self) -> &'static str {
        if self.node { "node" } else { "cargo" }
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Autonomy {
    guard_candidates: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Deferral {
    reason: String,
    completed: usize,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Plan {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    autonomy: Option<Autonomy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    token_limit: Option<u64>,
    stories: Vec<Story>,
    /// Questions between systems that no check can answer.
    #[serde(default)]
    open_questions: Vec<String>,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Story {
    id: String,
    title: String,
    #[serde(default)]
    risks: Vec<Risk>,
    #[serde(default)]
    depends_on: Vec<String>,
    tasks: Vec<Task>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Risk {
    IrreversibleDataLoss,
    PersonalDataExposure,
    AuthorityBypass,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Task {
    id: String,
    title: String,
    #[serde(default)]
    depends_on: Vec<String>,
    subtasks: Vec<Subtask>,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Subtask {
    id: String,
    title: String,
    covers: Vec<String>,
    acceptance: String,
    test_file: String,
    tests: Vec<String>,
    paths: Vec<String>,
    #[serde(default)]
    depends_on: Vec<String>,
    /// The result already holds. Its test must pass without a code change, so it has no RED.
    #[serde(default)]
    keeps: bool,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Stage {
    Red,
    Green,
    Integrate,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Passed,
    Failed,
    Inconclusive,
}

#[derive(Serialize, Deserialize)]
struct Run {
    target: String,
    stage: Stage,
    revision: String,
    toolchain: String,
    implementer: String,
    started_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    finished_at: Option<u64>,
    outcome: Outcome,
    checks: Vec<Check>,
    failure: Option<Failure>,
    /// The owner started this target again. The run stays as history only.
    void: bool,
    /// Made void by `retry <subtask>`. Its revision was checked, so it still bounds the scope.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    reopened: bool,
}

#[derive(Serialize, Deserialize)]
struct Check {
    name: String,
    command: String,
    exit_code: Option<i32>,
    ms: u64,
    log: String,
    digest: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Failure {
    check: String,
    reason: String,
    command: Option<String>,
    excerpt: Vec<String>,
    log: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Advice {
    target: String,
    identity: String,
    text: String,
}

#[derive(Serialize, Deserialize)]
struct Approval {
    revision: String,
    at: u64,
}

struct Item<'a> {
    story: &'a Story,
    task: &'a Task,
    subtask: &'a Subtask,
}

impl Item<'_> {
    fn depends_on(&self) -> impl Iterator<Item = &String> {
        [
            &self.story.depends_on,
            &self.task.depends_on,
            &self.subtask.depends_on,
        ]
        .into_iter()
        .flatten()
    }
}

impl Plan {
    fn items(&self) -> impl Iterator<Item = Item<'_>> {
        self.stories.iter().flat_map(|story| {
            story.tasks.iter().flat_map(move |task| {
                task.subtasks.iter().map(move |subtask| Item {
                    story,
                    task,
                    subtask,
                })
            })
        })
    }

    /// A Story, Task or Subtask is done when all its Subtasks are done.
    fn is_done(&self, id: &str, done: &BTreeSet<&str>) -> bool {
        self.items()
            .filter(|item| [&item.story.id, &item.task.id, &item.subtask.id].contains(&&id.into()))
            .all(|item| done.contains(item.subtask.id.as_str()))
    }

    /// The first unfinished Subtask, in plan order, with all its dependencies done.
    fn next(&self, done: &BTreeSet<&str>) -> Option<Item<'_>> {
        self.ready(done).next()
    }

    fn ready<'a>(&'a self, done: &BTreeSet<&str>) -> impl Iterator<Item = Item<'a>> {
        self.items().filter(move |item| {
            !done.contains(item.subtask.id.as_str())
                && item.depends_on().all(|id| self.is_done(id, done))
        })
    }

    /// `target` and every Subtask that needs it, directly or through others.
    fn needing<'a>(&'a self, target: &'a str) -> BTreeSet<&'a str> {
        let all: BTreeSet<&str> = self.items().map(|i| i.subtask.id.as_str()).collect();
        let mut found = BTreeSet::from([target]);
        loop {
            let rest = &all - &found;
            let more: Vec<&str> = self
                .items()
                .filter(|i| i.depends_on().any(|id| !self.is_done(id, &rest)))
                .map(|i| i.subtask.id.as_str())
                .filter(|id| !found.contains(id))
                .collect();
            if more.is_empty() {
                return found;
            }
            found.extend(more);
        }
    }

    /// The Subtasks as they will run. It is shorter than the plan if a cycle blocks some.
    fn order(&self) -> Vec<&str> {
        let mut order = Vec::new();
        while let Some(item) = self.next(&order.iter().copied().collect()) {
            order.push(item.subtask.id.as_str());
        }
        order
    }

    fn validate(&self, epic: &Epic) -> std::result::Result<(), String> {
        if let Some(limit) = self.token_limit
            && (limit < 2 || !epic.tauri_app || epic.id.is_empty())
        {
            return Err(
                "A token budget needs an imported app Epic and a limit of 2 or more.".into(),
            );
        }
        if let Some(policy) = &self.autonomy {
            let ids = &policy.guard_candidates;
            if self.token_limit.is_none()
                || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
                || ids.iter().any(|id| {
                    !self
                        .items()
                        .any(|i| i.subtask.id == *id && !i.subtask.keeps)
                })
            {
                return Err(
                    "Autonomy requires a supervised plan and unique guard candidates.".into(),
                );
            }
        }
        let mut ids = BTreeSet::from([EPIC, &epic.id]);
        let mut add = |id| match valid_id(id) && ids.insert(id) {
            true => Ok(()),
            false => Err(format!("ID {id:?} is invalid or repeated.")),
        };
        for story in &self.stories {
            add(&story.id)?;
            if story.tasks.is_empty() {
                return Err(format!("{} has no Task.", story.id));
            }
            for task in &story.tasks {
                add(&task.id)?;
                if task.subtasks.is_empty() {
                    return Err(format!("{} has no Subtask.", task.id));
                }
                for subtask in &task.subtasks {
                    add(&subtask.id)?;
                }
            }
        }

        let known: BTreeSet<&str> = epic.acceptance.iter().map(|(id, _)| id.as_str()).collect();
        let mut covered = BTreeSet::new();
        let mut test_files = BTreeSet::new();
        for Item {
            story,
            task,
            subtask,
        } in self.items()
        {
            let id = &subtask.id;
            for dependency in [&story.depends_on, &task.depends_on, &subtask.depends_on]
                .into_iter()
                .flatten()
            {
                if [EPIC, &epic.id].contains(&dependency.as_str())
                    || !ids.contains(dependency.as_str())
                {
                    return Err(format!("{id} depends on unknown {dependency:?}."));
                }
            }
            if subtask.covers.is_empty() || subtask.acceptance.trim().is_empty() {
                return Err(format!(
                    "{id} needs `covers` and an observable `acceptance`."
                ));
            }
            for acceptance in &subtask.covers {
                if !known.contains(acceptance.as_str()) {
                    return Err(format!("{id} covers unknown {acceptance:?}."));
                }
                covered.insert(acceptance.as_str());
            }
            let own_file = match epic.node {
                true => subtask.test_file.ends_with(".test.mjs"),
                false => {
                    subtask.test_file.starts_with("src-tauri/") == epic.tauri_app
                        && test_target(&subtask.test_file).is_some()
                }
            };
            if !own_file || !test_files.insert(&subtask.test_file) {
                let file = match (epic.node, epic.tauri_app) {
                    (true, _) => "[<dir>/]<name>.test.mjs",
                    (_, true) => "src-tauri/tests/<name>.rs",
                    _ => "tests/<name>.rs",
                };
                return Err(format!("{id} needs its own test file {file}."));
            }
            if subtask.tests.is_empty() || !subtask.tests.iter().all(|name| valid_test(name)) {
                return Err(format!("{id} needs exact test names."));
            }
            if subtask.keeps && !subtask.covers.iter().all(|id| epic.keep.contains(id)) {
                return Err(format!("{id} covers acceptance without `(keep)`."));
            }
            if subtask.paths.is_empty() != subtask.keeps {
                return Err(format!(
                    "{id} needs paths, or none if it only keeps a result."
                ));
            }
            for path in subtask.paths.iter().chain([&subtask.test_file]) {
                if !valid_path(path)
                    || forbidden(epic, path)
                    || (epic.tauri_app && !path.starts_with("src-tauri/"))
                {
                    return Err(format!("{id} cannot use the path {path:?}."));
                }
            }
            if let Some(path) = subtask.paths.iter().find(|path| {
                !epic.scope.is_empty() && !epic.scope.iter().any(|entry| covers(entry, path))
            }) {
                return Err(format!("{id} uses {path:?} outside the scope of the Epic."));
            }
        }
        // A Node test sits beside its code, so a directory may hold it: the scope check of each
        // step keeps it unchanged. A path that names the test file would let a step change it.
        for path in self.items().flat_map(|item| &item.subtask.paths) {
            if test_files.iter().any(|file| match epic.node {
                true => path.trim_end_matches('/') == file.as_str(),
                false => covers(path, file),
            }) {
                return Err(format!("{path:?} would let code changes edit a test file."));
            }
        }
        if let Some(missing) = known.difference(&covered).next() {
            return Err(format!("No Subtask covers {missing}."));
        }

        match self.order().len() == self.items().count() {
            true => Ok(()),
            false => Err("The dependencies contain a cycle.".into()),
        }
    }
}

fn valid_id(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// `<agent>:<session>`, for example `claude:session-1`.
fn valid_identity(id: &str) -> bool {
    id.split_once(':')
        .is_some_and(|(agent, session)| valid_id(agent) && valid_id(session))
}

fn valid_test(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_:".contains(&b))
}

fn valid_path(path: &str) -> bool {
    !path.chars().any(|c| c.is_whitespace() || c == '\\')
        && path
            .strip_suffix('/')
            .unwrap_or(path)
            .split('/')
            .all(|part| !matches!(part, "" | "." | ".." | ".git"))
}

/// The cargo test target of `tests/<name>.rs`.
fn test_target(path: &str) -> Option<&str> {
    let name = path
        .strip_prefix("src-tauri/")
        .unwrap_or(path)
        .strip_prefix("tests/")?
        .strip_suffix(".rs")?;
    (valid_id(name) && !name.starts_with(['-', '.'])).then_some(name)
}

/// An entry covers itself and everything below it.
fn covers(entry: &str, path: &str) -> bool {
    let entry = entry.trim_end_matches('/');
    path.strip_prefix(entry)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn forbidden(epic: &Epic, path: &str) -> bool {
    out_of_scope(epic).any(|entry| covers(entry, path))
}

fn out_of_scope(epic: &Epic) -> impl Iterator<Item = &str> {
    epic.out_of_scope
        .iter()
        .map(String::as_str)
        .chain(PROTECTED)
        .chain(
            [
                "src-tauri/.cargo",
                "src-tauri/rustfmt.toml",
                "src-tauri/target",
                "src-tauri/gen",
            ]
            .into_iter()
            .filter(|_| epic.tauri_app),
        )
        .chain(NODE_PROTECTED.into_iter().filter(|_| epic.node))
}

fn parse_epic(text: String, digest: String) -> Result<Epic> {
    let invalid = |message: &str| refuse("invalid_epic", message);
    let mut title = None;
    let mut section = "";
    let mut acceptance: Vec<(String, String)> = Vec::new();
    let mut outcomes: Vec<(String, Vec<String>)> = Vec::new();
    let mut keep = Vec::new();
    let mut scope = Vec::new();
    let mut risks = Vec::new();
    let mut open_questions = Vec::new();
    let mut out_of_scope = Vec::new();
    let mut scope_stated = false;
    for line in text.lines().map(str::trim_end) {
        if let Some(heading) = line.strip_prefix("## ") {
            section = heading.trim();
        } else if let Some(heading) = line.strip_prefix("# ") {
            title.get_or_insert(heading.trim().to_owned());
        } else if line.is_empty() {
        } else if section == "Acceptance" && line.starts_with("### ") {
            outcomes.push((line[4..].trim().to_owned(), Vec::new()));
        } else if section == "Acceptance" {
            match (line.strip_prefix("- "), acceptance.last_mut()) {
                (Some(entry), _) => match entry.split_once(':') {
                    Some((name, then))
                        if valid_id(name.trim_end_matches(" (keep)"))
                            && !then.trim().is_empty()
                            && acceptance
                                .iter()
                                .all(|(known, _)| known != name.trim_end_matches(" (keep)")) =>
                    {
                        let id = name.trim_end_matches(" (keep)").to_owned();
                        if id != name {
                            keep.push(id.clone());
                        }
                        if outcomes.is_empty() {
                            outcomes.push((String::new(), Vec::new()));
                        }
                        if let Some((_, ids)) = outcomes.last_mut() {
                            ids.push(id.clone());
                        }
                        acceptance.push((id, then.trim().to_owned()));
                    }
                    _ => return invalid("Write each acceptance as `- <unique ID>: <result>`."),
                },
                (None, Some((_, then))) => {
                    then.push(' ');
                    then.push_str(line.trim());
                }
                (None, None) => return invalid("Acceptance must be a list."),
            }
        } else if section == "Scope" {
            match line.strip_prefix("- ").map(|entry| entry.trim_matches('`')) {
                Some(path) if valid_path(path) => scope.push(path.to_owned()),
                _ => return invalid("List the paths of the Scope as `- <relative path>`."),
            }
        } else if section == "Risks" {
            let entry = line
                .strip_prefix("- ")
                .and_then(|entry| entry.split_once(": "));
            let risk = entry.and_then(|(id, risk)| {
                let risk = serde_json::from_value(json!(risk.trim())).ok()?;
                Some((id.to_owned(), risk))
            });
            match risk {
                Some(risk) => risks.push(risk),
                None => {
                    return invalid(
                        "Write each risk as `- <acceptance ID>: irreversible_data_loss, personal_data_exposure or authority_bypass`.",
                    );
                }
            }
        } else if section == "Open questions" {
            match line.strip_prefix("- ") {
                Some(question) => open_questions.push(question.to_owned()),
                None => return invalid("Write each open question as one `- ` line."),
            }
        } else if section == "Out of scope" {
            match line
                .strip_prefix("- ")
                .map(|entry| entry.trim().trim_matches('`'))
            {
                Some("none") => scope_stated = true,
                Some(path) if valid_path(path) => {
                    scope_stated = true;
                    out_of_scope.push(path.to_owned());
                }
                _ => {
                    return invalid("List out-of-scope paths as `- <relative path>`, or `- none`.");
                }
            }
        }
    }
    let Some(title) = title.filter(|title| !title.is_empty()) else {
        return invalid("The Epic needs a `# Title`.");
    };
    if acceptance.is_empty() {
        return invalid("The Epic needs `## Acceptance` with at least one entry.");
    }
    if outcomes.iter().any(|(_, ids)| ids.is_empty()) {
        return invalid("Each `### Outcome` needs at least one acceptance entry.");
    }
    if risks
        .iter()
        .any(|(id, _)| acceptance.iter().all(|(known, _)| known != id))
    {
        return invalid("A risk names an unknown acceptance ID.");
    }
    if !scope_stated {
        return invalid("The Epic needs `## Out of scope`. Write `- none` if nothing is excluded.");
    }
    Ok(Epic {
        tauri_app: false,
        node: false,
        id: String::new(),
        digest,
        title,
        text,
        acceptance,
        out_of_scope,
        outcomes,
        keep,
        scope,
        risks,
        open_questions,
    })
}

/// The worktree and its private state directory inside the Git directory.
struct Workspace {
    /// Where the implementer works. A dispatched implementer has its own worktree.
    root: PathBuf,
    /// Where the owner started the Epic.
    home: PathBuf,
    dir: PathBuf,
}

/// What Git and the toolchain say now.
struct Facts {
    head: String,
    branch: String,
    clean: bool,
    toolchain: String,
}

impl Workspace {
    fn open() -> Result<Self> {
        let find = |flag| {
            let output = Command::new("git").args(["rev-parse", flag]).output()?;
            match output.status.success() {
                true => Ok(PathBuf::from(
                    String::from_utf8_lossy(&output.stdout).trim_end(),
                )),
                false => refuse("no_git_worktree", "Run this inside a Git worktree."),
            }
        };
        let home = find("--show-toplevel")?;
        Ok(Self {
            root: home.clone(),
            home,
            dir: find("--absolute-git-dir")?.join("agentctl"),
        })
    }

    /// Standard output of a Git command, or `None` if it failed.
    fn git(&self, args: &[&str]) -> Result<Option<String>> {
        let output = Command::new("git")
            // A status query must not take the index lock from a commit of the implementer.
            .arg("--no-optional-locks")
            .args(args)
            .current_dir(&self.root)
            .output()?;
        Ok(output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).into_owned()))
    }

    fn git_ok(&self, args: &[&str]) -> Result<String> {
        match self.git(args)? {
            Some(output) => Ok(output),
            None => refuse("git_failed", format!("git {} failed.", args[0])),
        }
    }

    /// True if `file` is a regular file in `revision`; with `executable`, only mode `100755`.
    /// The Git mode counts, not the file: a link can lead into code that a step may change.
    fn tracked(&self, revision: &str, file: &str, executable: bool) -> Result<bool> {
        let entry = self.git(&["ls-tree", revision, "--", file])?;
        Ok(match entry.as_deref().and_then(|e| e.split(' ').next()) {
            Some("100755") => true,
            Some("100644") => !executable,
            _ => false,
        })
    }

    /// Only Git-tracked project files select the app checks. Plans cannot supply commands.
    /// A Tauri app: no Cargo project at the root, a nested manifest and its check script.
    fn tauri_app(&self) -> Result<bool> {
        Ok(self.git(&["cat-file", "-e", "HEAD:Cargo.toml"])?.is_none()
            && self.tracked("HEAD", TAURI_MANIFEST, false)?
            && self.tracked("HEAD", TAURI_CI, true)?)
    }

    /// A Node project: a Git-tracked package.json for Node 22 or later with the `check` and
    /// `test` scripts, no Cargo project and no Tauri app.
    fn node(&self) -> Result<bool> {
        if self.git(&["cat-file", "-e", "HEAD:Cargo.toml"])?.is_some() || self.tauri_app()? {
            return Ok(false);
        }
        // npm runs an empty script and exits 0.
        let command = |v: &Value| v.as_str().is_some_and(|c| !c.trim().is_empty());
        Ok(self
            .git(&["show", "HEAD:package.json"])?
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .is_some_and(|p| {
                p["engines"]["node"] == ">=22"
                    && command(&p["scripts"]["check"])
                    && command(&p["scripts"]["test"])
            }))
    }

    fn facts(&self) -> Result<Facts> {
        let toolchain = Command::new(if self.node()? { "node" } else { "cargo" })
            .arg("--version")
            .current_dir(&self.root)
            .env("RUSTUP_AUTO_INSTALL", "0")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned());
        Ok(Facts {
            head: self
                .git_ok(&["rev-parse", "--verify", "HEAD"])?
                .trim()
                .to_owned(),
            branch: self
                .git(&["symbolic-ref", "--short", "-q", "HEAD"])?
                .unwrap_or_default()
                .trim()
                .to_owned(),
            clean: self
                .git_ok(&["status", "--porcelain", "--untracked-files=all"])?
                .is_empty(),
            toolchain: toolchain.unwrap_or_else(|| "unavailable".into()),
        })
    }

    fn digest(&self, path: &Path) -> Option<String> {
        self.git(&["hash-object", "--no-filters", "--", path.to_str()?])
            .ok()?
            .map(|digest| digest.trim().to_owned())
    }

    /// The caller holds the lock until it drops the file. A dead process releases it.
    fn lock(&self) -> Result<File> {
        fs::create_dir_all(self.dir.join("logs"))?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join("lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(TryLockError::WouldBlock) => {
                refuse("busy", "Another agentctl process is changing this Epic.")
            }
            Err(TryLockError::Error(error)) => Err(error.into()),
        }
    }

    fn find_state(&self) -> Result<Option<State>> {
        let bytes = match fs::read(self.dir.join("state.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        match serde_json::from_slice::<State>(&bytes) {
            Ok(state) if state.version == 1 => Ok(Some(state)),
            _ => refuse(
                "invalid_state",
                "The stored Epic state is not readable. Finish it with the build that started it.",
            ),
        }
    }

    /// Digest of exactly what a dispatch would assign: the Epic and its plan.
    fn plan_digest(&self, epic: &Epic, plan: Option<&Plan>) -> Result<String> {
        self.hash(&json!({"epic": epic.digest, "plan": plan}).to_string())
    }

    fn hash(&self, text: &str) -> Result<String> {
        let mut child = Command::new("git")
            .args(["hash-object", "--stdin"])
            .current_dir(&self.home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(text.as_bytes())?;
        }
        let output = child.wait_with_output()?;
        match output.status.success() {
            true => Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned()),
            false => refuse("git_failed", "git hash-object failed."),
        }
    }

    fn select_worktree(&mut self, state: &State) {
        self.root = state
            .worktree
            .as_ref()
            .map(PathBuf::from)
            .unwrap_or_else(|| self.home.clone());
    }

    fn state(&mut self) -> Result<State> {
        match self.find_state()? {
            Some(state) => {
                self.select_worktree(&state);
                Ok(state)
            }
            None => refuse("no_epic", "Start with: agentctl dev start <epic.md>"),
        }
    }

    fn save(&self, state: &State) -> Result<()> {
        self.write("state.json", state)
    }

    /// A crash leaves either the old or the new file, never a part of it.
    fn write(&self, name: &str, value: &impl Serialize) -> Result<()> {
        let temporary = self.dir.join(format!("{name}.tmp"));
        let mut file = File::create(&temporary)?;
        write_json_line(&mut file, value)?;
        file.sync_all()?;
        fs::rename(temporary, self.dir.join(name))?;
        Ok(())
    }
}

enum Position {
    Claim,
    WritePlan,
    Step {
        target: String,
        stage: Stage,
    },
    Hold {
        reason: &'static str,
        target: String,
    },
    RestoreToolchain,
    AwaitOwner,
    OwnerMerge,
}

impl State {
    fn runs<'a>(&'a self, target: &'a str, stage: Stage) -> impl Iterator<Item = &'a Run> {
        self.runs
            .iter()
            .rev()
            .filter(move |run| !run.void && run.target == target && run.stage == stage)
    }

    fn passed(&self, target: &str, stage: Stage) -> bool {
        self.runs(target, stage)
            .any(|run| run.outcome == Outcome::Passed)
    }

    fn done(&self) -> BTreeSet<&str> {
        self.runs
            .iter()
            .filter(|run| !run.void && run.stage == Stage::Green && run.outcome == Outcome::Passed)
            .map(|run| run.target.as_str())
            .collect()
    }

    fn failed_attempts(&self, target: &str, stage: Stage) -> usize {
        self.runs(target, stage)
            .take_while(|run| run.outcome != Outcome::Passed)
            .filter(|run| run.outcome == Outcome::Failed)
            .count()
    }

    /// The newest revision that passed a step. Later changes are compared with it.
    fn verified_revision(&self) -> &str {
        self.runs
            .iter()
            .rev()
            .find(|run| (!run.void || run.reopened) && run.outcome == Outcome::Passed)
            .map_or(&self.base, |run| &run.revision)
    }

    fn dispatch(&self) -> Option<&orca::Dispatch> {
        self.dispatches.last().filter(|dispatch| !dispatch.void)
    }

    fn advice(&self, target: &str) -> Option<&Advice> {
        self.advice.iter().find(|advice| advice.target == target)
    }

    fn position(&self, workspace: &Workspace, facts: &Facts) -> Position {
        if self.implementers.is_empty() {
            return match self.dispatch() {
                Some(_) => Position::Hold {
                    reason: "dispatch_unverified",
                    target: "dispatch".into(),
                },
                None => Position::Claim,
            };
        }
        let Some(plan) = &self.plan else {
            return Position::WritePlan;
        };
        let supported = |run: &Run| {
            run.checks.iter().all(|check| {
                workspace.digest(Path::new(&check.log)).as_ref() == Some(&check.digest)
            })
        };
        let hold = |reason, target: &str| Position::Hold {
            reason,
            target: target.to_owned(),
        };
        if let Some(run) = self.runs.iter().find(|run| {
            !run.void
                && run.outcome == Outcome::Passed
                && run.stage != Stage::Integrate
                && !supported(run)
        }) {
            return hold("missing_evidence", &run.target);
        }

        let done = self.done();
        let ready = plan
            .ready(&done)
            .find(|i| !self.deferred.contains_key(&i.subtask.id))
            .or_else(|| {
                plan.ready(&done)
                    .find(|i| self.deferred[&i.subtask.id].completed < done.len())
            });
        if ready.is_none()
            && let Some(i) = plan.next(&done)
        {
            return hold("environment_blocked", &i.subtask.id);
        }
        let (target, stage) = match ready {
            Some(Item { story, subtask, .. }) => {
                if !story.risks.is_empty() && self.advice(&story.id).is_none() {
                    return hold("test_design_needed", &story.id);
                }
                match subtask.keeps || self.passed(&subtask.id, Stage::Red) {
                    true => (subtask.id.as_str(), Stage::Green),
                    false => (subtask.id.as_str(), Stage::Red),
                }
            }
            None => {
                if facts.toolchain == "unavailable" {
                    return Position::RestoreToolchain;
                }
                let current = self.runs(EPIC, Stage::Integrate).next().is_some_and(|run| {
                    run.outcome == Outcome::Passed
                        && run.revision == facts.head
                        && run.toolchain == facts.toolchain
                        && facts.clean
                        && facts.branch == self.branch
                        && supported(run)
                });
                if current {
                    if !plan.open_questions.is_empty() && self.advice(EPIC).is_none() {
                        return hold("assessment_needed", EPIC);
                    }
                    return match &self.approval {
                        Some(approval) if approval.revision == facts.head => Position::OwnerMerge,
                        _ => Position::AwaitOwner,
                    };
                }
                (EPIC, Stage::Integrate)
            }
        };
        if self.supervised()
            && self
                .runs(target, stage)
                .next()
                .and_then(|run| run.failure.as_ref())
                .is_some_and(|failure| failure.check == "scope")
        {
            return hold("scope_changed", target);
        }
        if self.failed_attempts(target, stage) >= MAX_ATTEMPTS {
            return hold("attempts_exhausted", target);
        }
        Position::Step {
            target: target.to_owned(),
            stage,
        }
    }

    /// Paths that the step may change.
    fn allowed_paths(&self, target: &str, stage: Stage) -> Vec<&str> {
        let mut allowed: Vec<&str> = Vec::new();
        for Item { subtask, .. } in self.plan.iter().flat_map(Plan::items) {
            if stage != Stage::Integrate && subtask.id != target {
                continue;
            }
            if stage == Stage::Red || (subtask.keeps && stage == Stage::Green) {
                allowed.push(&subtask.test_file);
            }
            if stage != Stage::Red || !self.autonomous() {
                allowed.extend(subtask.paths.iter().map(String::as_str));
            }
        }
        let mut seen = BTreeSet::new();
        allowed.retain(|path| seen.insert(*path));
        allowed
    }

    /// The compact brief: only what the named actor needs for the next action.
    fn brief(&self, workspace: &Workspace, facts: &Facts) -> Value {
        let implementer = self.implementers.last();
        let (target, stage) = match self.position(workspace, facts) {
            Position::Claim => {
                let digest = self
                    .plan
                    .as_ref()
                    .map(|plan| workspace.plan_digest(&self.epic, Some(plan)).ok());
                return json!({
                    "action": "claim",
                    "plan_digest": digest,
                    "then": match digest {
                        Some(_) if self.supervised() => "Its supervisor runs: agentctl dev dispatch <plan_digest> claude claude-opus-5-5 high --supervised",
                        Some(_) => "agentctl dev dispatch <plan_digest> <agent> <model> <effort>, or agentctl dev claim <agent>:<session>",
                        None => "agentctl dev derive, or agentctl dev claim <agent>:<session>",
                    }
                });
            }
            Position::WritePlan => {
                let (test_file, code) = match (self.epic.node, self.epic.tauri_app) {
                    (true, _) => ("examples/name/name.test.mjs", "examples/name/"),
                    (_, true) => ("src-tauri/tests/name.rs", "src-tauri/src/lib.rs"),
                    _ => ("tests/name.rs", "src/lib.rs"),
                };
                return json!({
                    "action": "write_plan",
                    "implementer": implementer,
                    "epic": self.epic.text,
                    "out_of_scope": out_of_scope(&self.epic).collect::<Vec<_>>(),
                    "rules": [
                        "Cover every acceptance ID. Give each Subtask one observable result and its own test file.",
                        "`paths` lists the code that the Subtask changes. Do not list test files there.",
                        "`depends_on` takes Story, Task and Subtask IDs.",
                        "`risks` takes only irreversible_data_loss, personal_data_exposure or authority_bypass.",
                        "`open_questions` takes only questions between systems that no check can answer."
                    ],
                    "template": {"open_questions": [], "stories": [{
                        "id": "S1", "title": "", "risks": [], "depends_on": [], "tasks": [{
                            "id": "S1-T1", "title": "", "depends_on": [], "subtasks": [{
                                "id": "S1-T1-a", "title": "", "covers": ["A1"],
                                "acceptance": "Given, When, Then", "test_file": test_file,
                                "tests": ["exact_test_name"], "paths": [code],
                                "depends_on": []
                            }]
                        }]
                    }]},
                    "then": format!("agentctl dev plan {} <plan.json>", implementer.unwrap())
                });
            }
            Position::Hold { reason, target } => {
                let then = match reason {
                    "environment_blocked" => "Resolve the local resource requirement and run dev retry. No incomplete task counts as done.".into(),
                    "test_design_needed" | "assessment_needed" => format!(
                        "One person or agent other than the implementer writes the answer: agentctl dev advice {target} <identity> <file>"
                    ),
                    "dispatch_unverified" => "Run the same dispatch command to look again. To give this start up, the owner inspects Orca and runs, in a terminal: agentctl dev retry".into(),
                    _ => "The owner reads the failure and runs, in a terminal: agentctl dev retry"
                        .into(),
                };
                let questions = self.plan.as_ref().map(|plan| &plan.open_questions);
                return json!({
                    "action": "owner_decision",
                    "reason": reason,
                    "target": target,
                    "failure": self.runs.iter().rev().find(|run| run.target == target && !run.void)
                        .and_then(|run| run.failure.as_ref()),
                    "open_questions": questions.filter(|_| reason == "assessment_needed"),
                    "then": then
                });
            }
            Position::RestoreToolchain => {
                return json!({
                    "action": "restore_toolchain", "reason": "cargo_unavailable",
                    "then": format!("Check HOME and PATH for this client. Run {} --version, then read status again.", self.epic.tool())
                });
            }
            Position::AwaitOwner => {
                return json!({
                    "action": "await_owner",
                    "revision": facts.head,
                    "then": format!("The owner runs, in a terminal: agentctl dev approve {}", facts.head)
                });
            }
            Position::OwnerMerge => {
                return json!({
                    "action": "owner_merge",
                    "revision": facts.head,
                    "then": format!("Open the PR with: agentctl dev pr open {}. Only the owner merges.", facts.head)
                });
            }
            Position::Step { target, stage } => (target, stage),
        };

        let last = self.runs(&target, stage).next();
        let failure = last.and_then(|run| run.failure.as_ref()).map(|failure| {
            let mut value = json!(failure);
            value["attempts_left"] =
                json!(MAX_ATTEMPTS.saturating_sub(self.failed_attempts(&target, stage)));
            value["revision"] = json!(last.map(|run| &run.revision));
            value
        });
        let item = self
            .plan
            .iter()
            .flat_map(Plan::items)
            .find(|item| item.subtask.id == target);
        let keeps = item.as_ref().is_some_and(|item| item.subtask.keeps);
        let action = match (last.map(|run| run.outcome), stage) {
            (Some(Outcome::Failed), _) => "repair",
            (Some(Outcome::Inconclusive), _) => "check_again",
            (_, Stage::Red) => "write_failing_test",
            (_, Stage::Green) if keeps => "write_guard_test",
            (_, Stage::Green) => "implement",
            (_, Stage::Integrate) => "check_integration",
        };
        let mut brief = json!({
            "action": action,
            "implementer": implementer,
            "epic": self.epic.title,
            "step": step_name(&target, stage),
            "allowed_paths": self.allowed_paths(&target, stage),
            "out_of_scope": out_of_scope(&self.epic).collect::<Vec<_>>(),
            "failure": failure,
            "then": format!("Commit, then run: agentctl dev check {}", implementer.unwrap())
        });
        if stage == Stage::Integrate
            && last.is_some_and(|run| {
                run.outcome == Outcome::Passed && run.toolchain != facts.toolchain
            })
        {
            brief["reason"] = json!("cargo_version_changed");
            let tool = if self.epic.node { "Node" } else { "Cargo" };
            brief["then"] = json!(format!(
                "Restore the checked {tool} version or run: agentctl dev check {}",
                implementer.unwrap()
            ));
        }
        if stage == Stage::Red && self.autonomous() {
            brief["guard_candidate"] = json!(self.guard_candidate(&target));
            brief["deferred"] = json!(self.deferred);
        }
        if let Some(Item { story, subtask, .. }) = item {
            brief["title"] = json!(subtask.title);
            brief["scenario"] = json!(subtask.acceptance);
            brief["test_file"] = json!(subtask.test_file);
            brief["tests"] = json!(subtask.tests);
            brief["acceptance"] = self
                .epic
                .acceptance
                .iter()
                .filter(|(id, _)| subtask.covers.contains(id))
                .map(|(id, then)| format!("{id}: {then}"))
                .collect();
            if let Some(advice) = self.advice(&story.id) {
                brief["test_design"] = json!(advice.text);
            }
        }
        brief
    }

    /// Only the terminal that Orca gave to the worker acts for it.
    fn require_terminal(&self, identity: &str) -> Result<()> {
        let terminal = self
            .dispatch()
            .and_then(|dispatch| dispatch.terminal.as_ref());
        match is_dispatched(identity)
            && (terminal.is_none()
                || std::env::var("ORCA_TERMINAL_HANDLE").ok().as_ref() != terminal)
        {
            true => refuse("wrong_terminal", "This is not the terminal of that worker."),
            false => Ok(()),
        }
    }

    fn require_implementer(&self, identity: &str) -> Result<()> {
        match self.implementers.last() {
            Some(current) if current == identity => self.require_terminal(identity),
            Some(_) => refuse(
                "claimed_by_another",
                "Another identity owns this Epic. See: agentctl dev status",
            ),
            None => refuse(
                "not_claimed",
                "Claim first: agentctl dev claim <agent>:<session>",
            ),
        }
    }
}

/// The identity that a dispatch gives to its worker.
fn is_dispatched(identity: &str) -> bool {
    identity.starts_with("orca:")
}

fn step_name(target: &str, stage: Stage) -> String {
    let stage = match stage {
        Stage::Red => "red",
        Stage::Green => "green",
        Stage::Integrate => "integrate",
    };
    format!("{target}:{stage}")
}

/// Collects the checks of one step. The first failure ends the step.
struct Checker<'a> {
    guard_passed: bool,
    workspace: &'a Workspace,
    number: usize,
    tauri_app: bool,
    node: bool,
    checks: Vec<Check>,
}

/// `Err` holds the outcome and the reason of the check that ended the step.
type Verdict = std::result::Result<(), Box<(Outcome, Failure)>>;

fn failed(check: &str, reason: &str, excerpt: Vec<String>) -> Verdict {
    Err(Box::new((
        Outcome::Failed,
        Failure {
            check: check.into(),
            reason: reason.into(),
            command: None,
            excerpt,
            log: None,
        },
    )))
}

impl Checker<'_> {
    /// Runs one fixed command in the worktree and keeps its complete output in a log.
    /// `accept` gets the exit code and the output, and returns the reason of a failure.
    fn run(
        &mut self,
        name: &str,
        command: &[&str],
        accept: impl FnOnce(bool, &str) -> Option<String>,
    ) -> Result<Verdict> {
        let app_command;
        let command = if self.tauri_app && command.first() == Some(&"cargo") {
            // The app checks use the default features of the app only.
            app_command = command[..2]
                .iter()
                .copied()
                .chain(["--manifest-path", TAURI_MANIFEST])
                .chain(
                    command[2..]
                        .iter()
                        .copied()
                        .filter(|v| *v != "--all-features"),
                )
                .collect::<Vec<_>>();
            app_command.as_slice()
        } else {
            command
        };
        let log = self.workspace.dir.join(format!(
            "logs/{}-{:03}-{}-{name}.log",
            orca::request_id()?,
            self.number,
            self.checks.len()
        ));
        let output = File::create_new(&log)?;
        let started = Instant::now();
        let status = Command::new("perl")
            .args(["-e", supervisor(), CHECK_SECONDS])
            .args(command)
            .current_dir(&self.workspace.root)
            .env("RUSTUP_AUTO_INSTALL", "0")
            .env("CARGO_TERM_COLOR", "never")
            // rustfmt ignores the setting above and colors its diff for a capable terminal.
            .env("TERM", "dumb")
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .status()?;
        let text = String::from_utf8_lossy(&fs::read(&log)?).into_owned();
        let Some(digest) = self.workspace.digest(&log) else {
            return refuse("io_error", "The check log could not be recorded.");
        };
        self.checks.push(Check {
            name: name.into(),
            command: command.join(" "),
            exit_code: status.code(),
            ms: started.elapsed().as_millis() as u64,
            log: log.to_string_lossy().into_owned(),
            digest,
        });
        // 124 and above: time limit, missing program or a signal. That is not a test result.
        let (outcome, reason) = match status.code() {
            Some(code) if code < 124 => match accept(code == 0, &text) {
                None => return Ok(Ok(())),
                Some(reason) => (Outcome::Failed, reason),
            },
            _ => (
                Outcome::Inconclusive,
                "The check stopped without a result.".into(),
            ),
        };
        Ok(Err(Box::new((
            outcome,
            Failure {
                check: name.into(),
                reason,
                command: Some(command.join(" ")),
                excerpt: excerpt(&text),
                log: Some(log.to_string_lossy().into_owned()),
            },
        ))))
    }

    fn plain(&mut self, name: &str, command: &[&str]) -> Result<Verdict> {
        self.run(name, command, |success, _| {
            (!success).then(|| "The command failed.".into())
        })
    }

    /// The format and lint checks of a Cargo project. RED and GREEN run the same commands.
    fn lint(&mut self) -> Result<Verdict> {
        let fmt = self.plain("fmt", &["cargo", "fmt", "--all", "--", "--check"])?;
        if fmt.is_err() {
            return Ok(fmt);
        }
        self.plain(
            "clippy",
            &[
                "cargo",
                "clippy",
                "--all-targets",
                "--all-features",
                "--locked",
                "--",
                "-D",
                "warnings",
            ],
        )
    }

    /// Every named test must really run and have the expected result.
    fn named(&mut self, name: &str, subtask: &Subtask, expected: &str) -> Result<Verdict> {
        let node = self.node;
        let patterns: Vec<String> = subtask
            .tests
            .iter()
            .map(|t| format!("--test-name-pattern=^{t}$"))
            .collect();
        let command: Vec<&str> = if node {
            ["node", "--test", "--test-reporter=tap"]
                .into_iter()
                .chain(patterns.iter().map(String::as_str))
                .chain([subtask.test_file.as_str()])
                .collect()
        } else {
            let Some(target) = test_target(&subtask.test_file) else {
                return refuse("invalid_state", "The plan has an invalid test file.");
            };
            [
                "cargo",
                "test",
                "--all-features",
                "--locked",
                "--test",
                target,
                "--",
                "--exact",
            ]
            .into_iter()
            .chain(subtask.tests.iter().map(String::as_str))
            .collect()
        };
        let mut passed_guard = false;
        let result = self.run(name, &command, |success, output| {
            if name == "guard_probe"
                && success
                && subtask
                    .tests
                    .iter()
                    .all(|t| if node { tap_result(output, t) } else { result_of(output, t) } == Some("ok"))
            {
                passed_guard = true;
                return None;
            }
            if success != (expected == "ok") {
                return Some(match expected {
                    "ok" => "The tests do not pass.".into(),
                    _ => "The tests already pass, so they do not prove the change.".into(),
                });
            }
            subtask
                .tests
                .iter()
                .find(|test| (if node { tap_result(output, test) } else { result_of(output, test) }) != Some(expected))
                .map(|test| {
                    format!("Expected `{test} ... {expected}`, but the test did not report it.")
                })
        })?;
        self.guard_passed |= passed_guard;
        Ok(result)
    }
}

/// The time limit and process-group handling of the local CI, from its only source.
fn supervisor() -> &'static str {
    let (_, rest) = include_str!("../scripts/ci.sh")
        .split_once("perl -e '\n")
        .expect("scripts/ci.sh has the supervisor");
    rest.split_once("\n  '").expect("supervisor end").0
}

fn result_of<'a>(output: &'a str, test: &str) -> Option<&'a str> {
    output.lines().find_map(|line| {
        let rest = line.strip_prefix("test ")?.strip_prefix(test)?;
        let rest = rest.strip_prefix(" - should panic").unwrap_or(rest);
        rest.strip_prefix(" ... ")
    })
}

/// `ok`, or `FAILED` only for a failed assertion: a module that cannot load proves nothing.
fn tap_result(output: &str, test: &str) -> Option<&'static str> {
    let lines: Vec<&str> = output.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        let indent = line.len() - line.trim_start().len();
        let line = line.trim_start();
        let (ok, rest) = match line.strip_prefix("not ok ") {
            Some(rest) => (false, rest),
            None => match line.strip_prefix("ok ") {
                Some(rest) => (true, rest),
                None => continue,
            },
        };
        // A `# SKIP` or `# TODO` directive changes the name, so it never counts.
        if rest.split_once(" - ").map(|(_, name)| name) != Some(test) {
            continue;
        }
        if ok {
            return Some("ok");
        }
        let assertion = lines[i + 1..]
            .iter()
            .take_while(|l| l.trim().is_empty() || l.len() - l.trim_start().len() > indent)
            .any(|l| l.trim() == "code: 'ERR_ASSERTION'");
        return assertion.then_some("FAILED");
    }
    None
}

/// The first lines that explain a failure. The log has the rest.
fn excerpt(output: &str) -> Vec<String> {
    let lines: Vec<&str> = output.lines().collect();
    let first = lines.iter().position(|line| {
        !line.ends_with("... ok")
            && ["error", "FAILED", "panicked", "Diff in"]
                .iter()
                .any(|sign| line.contains(sign))
    });
    lines[first.unwrap_or(lines.len().saturating_sub(30))..]
        .iter()
        .filter(|line| !line.ends_with("... ok") && !line.is_empty())
        .take(30)
        .map(|line| line.chars().take(240).collect())
        .collect()
}

/// Checks one step on the current revision and records the run.
fn check(
    workspace: &Workspace,
    state: &mut State,
    facts: &Facts,
    target: &str,
    stage: Stage,
) -> Result<Outcome> {
    let started_at = now();
    let mut checker = Checker {
        guard_passed: false,
        workspace,
        number: state.runs.len(),
        tauri_app: state.epic.tauri_app,
        node: state.epic.node,
        checks: Vec::new(),
    };
    let mut verdict = verify(&mut checker, state, facts, target, stage)?;
    // The result counts only for the revision that was there the whole time.
    let after = workspace.facts()?;
    if after.head != facts.head || !after.clean || after.toolchain != facts.toolchain {
        verdict = failed(
            "revision",
            "The worktree changed while its checks ran.",
            vec![],
        )
        .map_err(|failed| Box::new((Outcome::Inconclusive, failed.1)));
    }
    let (outcome, failure) = match verdict {
        Ok(()) => (Outcome::Passed, None),
        Err(failed) => (failed.0, Some(failed.1)),
    };
    // An already passing test must also pass the normal GREEN and task checks.
    // A failed check keeps RED's test-only repair scope.
    let stage = if checker.guard_passed && outcome == Outcome::Passed {
        Stage::Green
    } else {
        stage
    };
    state.deferred.remove(target);
    state.runs.push(Run {
        target: target.into(),
        stage,
        revision: facts.head.clone(),
        toolchain: facts.toolchain.clone(),
        implementer: state.implementers.last().cloned().unwrap_or_default(),
        started_at,
        finished_at: Some(now()),
        outcome,
        checks: checker.checks,
        failure,
        void: false,
        reopened: false,
    });
    workspace.save(state)?;
    Ok(outcome)
}

fn verify(
    checker: &mut Checker,
    state: &State,
    facts: &Facts,
    target: &str,
    stage: Stage,
) -> Result<Verdict> {
    // `?` on a Result<Verdict> handles IO. This also returns on a failed check.
    macro_rules! pass {
        ($verdict:expr) => {
            if let Err(failure) = $verdict {
                return Ok(Err(failure));
            }
        };
    }
    let workspace = checker.workspace;
    let plan = state.plan.as_ref().expect("a step needs a plan");
    let verified = state.verified_revision();

    let allowed = state.allowed_paths(target, stage);
    let changed = workspace.git_ok(&[
        "diff",
        "--name-only",
        "--no-renames",
        "-z",
        verified,
        &facts.head,
    ])?;
    let outside: Vec<String> = changed
        .split_terminator('\0')
        .filter(|path| {
            forbidden(&state.epic, path)
                || !allowed.iter().any(|entry| covers(entry, path))
                || (plan.items().any(|i| i.subtask.test_file == **path) && !allowed.contains(path))
        })
        .map(str::to_owned)
        .collect();
    if !outside.is_empty() {
        let reason = "These files are outside the paths of this step. Restore them.";
        return Ok(failed("scope", reason, outside));
    }

    if stage == Stage::Integrate {
        if state.epic.node {
            pass!(checker.plain("check", &["npm", "run", "check"])?);
            pass!(checker.plain("ci", &["npm", "test"])?);
        } else {
            pass!(checker.plain(
                "ci",
                if state.epic.tauri_app {
                    &[TAURI_CI, "app"]
                } else {
                    &[CI]
                }
            )?);
        }
        for item in plan.items() {
            pass!(checker.named("acceptance", item.subtask, "ok")?);
        }
        return Ok(Ok(()));
    }

    let Some(Item {
        story,
        task,
        subtask,
    }) = plan.items().find(|item| item.subtask.id == target)
    else {
        return refuse("invalid_state", "The step is not in the plan.");
    };
    if stage == Stage::Red || subtask.keeps {
        let file = subtask.test_file.as_str();
        let counts =
            workspace.git_ok(&["diff", "--numstat", &state.base, &facts.head, "--", file])?;
        // Added, deleted and path. A new file has no deleted lines.
        if !matches!(counts.split('\t').nth(1), None | Some("0")) {
            let reason = "Add to the existing test file. Do not change or remove its lines.";
            return Ok(failed("existing_test", reason, vec![file.into()]));
        }
    }
    if stage == Stage::Red {
        if state.guard_candidate(target) {
            let diff = workspace.git_ok(&[
                "diff",
                "--name-only",
                "--no-renames",
                verified,
                &facts.head,
            ])?;
            if diff.trim() != subtask.test_file {
                return Ok(failed(
                    "scope",
                    "Expected exactly the named test file.",
                    vec![],
                ));
            }
            pass!(checker.named("guard_probe", subtask, "FAILED")?);
        } else {
            pass!(checker.named("red_test", subtask, "FAILED")?);
        }
        // GREEN cannot change the test file, so RED checks its format and lints.
        // Not `npm run check`: a package that runs its tests there could never pass RED.
        if !checker.guard_passed {
            return match state.epic.node {
                true => Ok(Ok(())),
                false => checker.lint(),
            };
        }
    }

    pass!(checker.named("green_test", subtask, "ok")?);
    if state.epic.node {
        pass!(checker.plain("check", &["npm", "run", "check"])?);
    } else {
        pass!(checker.lint()?);
    }
    let mut done = state.done();
    done.insert(target);
    if plan.is_done(&task.id, &done) && state.epic.node {
        pass!(checker.plain("all_tests", &["npm", "test"])?);
        // The new tests run even when package.json does not name them.
        let mut command = vec!["node", "--test", "--test-reporter=tap"];
        command.extend(
            plan.items()
                .filter(|i| done.contains(i.subtask.id.as_str()))
                .map(|i| i.subtask.test_file.as_str()),
        );
        pass!(checker.plain("plan_tests", &command)?);
    } else if plan.is_done(&task.id, &done) {
        pass!(checker.plain(
            "all_tests",
            &[
                "cargo",
                "test",
                "--all-targets",
                "--all-features",
                "--locked",
            ],
        )?);
    }
    if plan.is_done(&story.id, &done) {
        for item in plan.items().filter(|item| item.story.id == story.id) {
            // This Subtask's own tests just passed on the same revision.
            if item.subtask.id != target {
                pass!(checker.named("story_acceptance", item.subtask, "ok")?);
            }
        }
    }
    Ok(Ok(()))
}

fn current_permit(
    g: &Value,
    plan: &str,
    dispatch: &str,
    step: &str,
    runs: usize,
    limit: u64,
    time: u64,
) -> bool {
    g["plan"] == plan
        && g["dispatch"] == dispatch
        && g["step"] == step
        && g["runs"] == runs
        && g["tokens"].as_u64().is_some_and(|n| n > 0 && n < limit)
        && g["at"].as_u64().is_some_and(|t| t <= time && time - t < 20)
}

impl State {
    fn autonomous(&self) -> bool {
        self.plan.as_ref().is_some_and(|p| p.autonomy.is_some())
    }
    fn guard_candidate(&self, target: &str) -> bool {
        self.plan
            .as_ref()
            .and_then(|p| p.autonomy.as_ref())
            .is_some_and(|p| p.guard_candidates.iter().any(|id| id == target))
    }
    fn supervised(&self) -> bool {
        self.plan.as_ref().is_some_and(|p| p.token_limit.is_some())
    }

    // The local controller reads atomically saved status without the worker lock.
    // Every recorded check consumes its permit, even when the same step needs repair.
    fn await_permit(&self, workspace: &Workspace, facts: &Facts) -> Result<()> {
        let Some(limit) = self.plan.as_ref().and_then(|p| p.token_limit) else {
            return Ok(());
        };
        let Position::Step { target, stage } = self.position(workspace, facts) else {
            return Ok(());
        };
        let (Some(c), Some(id)) = (
            &self.confirmation,
            self.dispatch().and_then(|d| d.dispatch_id.as_deref()),
        ) else {
            return refuse("supervisor_required", "Use the confirmed Epic dispatch.");
        };
        let step = step_name(&target, stage);
        // Tests shorten the wait. Nothing can make it longer.
        let wait = std::env::var("AGENTCTL_PERMIT_WAIT")
            .ok()
            .and_then(|s| s.parse().ok())
            .map_or(45, |s: u64| s.min(45));
        let until = Instant::now() + Duration::from_secs(wait);
        while Instant::now() < until {
            if let Ok(data) = fs::read(workspace.dir.join("epic-permit.json"))
                && let Ok(g) = serde_json::from_slice::<Value>(&data)
                && (self.deferral_epoch == 0 || g["deferral_epoch"] == self.deferral_epoch)
                && current_permit(&g, &c.proposal, id, &step, self.runs.len(), limit, now())
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        refuse(
            "supervisor_required",
            "No current Epic permit. Stop and report to the owner.",
        )
    }
}

fn check_revision(workspace: &mut Workspace, identity: &str) -> Result<(Outcome, Value)> {
    let _lock = workspace.lock()?;
    let mut state = workspace.state()?;
    state.require_implementer(identity)?;
    let facts = workspace.facts()?;
    if facts.branch != state.branch {
        return refuse("wrong_branch", format!("Switch to {}.", state.branch));
    }
    state.await_permit(workspace, &facts)?;
    let mut result = None;
    loop {
        let (target, stage) = match state.position(workspace, &facts) {
            Position::Step { target, stage } => (target, stage),
            _ if result.is_some() => break,
            Position::RestoreToolchain => {
                return refuse(
                    "cargo_unavailable",
                    format!(
                        "Check HOME and PATH, then run {} --version.",
                        state.epic.tool()
                    ),
                );
            }
            Position::Hold { .. } => {
                return refuse("owner_decision_needed", "See: agentctl dev status");
            }
            Position::AwaitOwner | Position::OwnerMerge => {
                return refuse(
                    "awaiting_owner",
                    "All checks passed for this revision. The owner decides.",
                );
            }
            Position::Claim | Position::WritePlan => {
                return refuse("no_plan", "Submit a plan first.");
            }
        };
        if result.is_some() {
            state.await_permit(workspace, &facts)?;
        }
        if result.is_some() && stage != Stage::Integrate {
            break;
        }
        if !facts.clean {
            return refuse("dirty_worktree", "Commit or remove every change first.");
        }
        let verified = state.verified_revision();
        if workspace
            .git(&["merge-base", "--is-ancestor", verified, &facts.head])?
            .is_none()
        {
            return refuse(
                "stale_evidence",
                format!("HEAD no longer contains the checked revision {verified}."),
            );
        }
        let already_failed = state
            .runs(&target, stage)
            .next()
            .is_some_and(|run| run.outcome == Outcome::Failed && run.revision == facts.head);
        if already_failed || (stage != Stage::Integrate && verified == facts.head) {
            return refuse("no_new_revision", "Commit a change for this step first.");
        }
        let outcome = check(workspace, &mut state, &facts, &target, stage)?;
        let recorded = state.runs.last().expect("check recorded").stage;
        result = Some((outcome, step_name(&target, recorded)));
        if outcome != Outcome::Passed {
            state.await_permit(workspace, &facts)?;
            break;
        }
    }
    let (outcome, step) = result.expect("the loop ran a step or returned");
    let next = state.brief(workspace, &workspace.facts()?);
    let output = json!({"step": step, "outcome": outcome, "revision": facts.head, "next": next});
    Ok((outcome, output))
}

/// Checks each new commit until the owner is needed. The implementer only commits.
fn watch(workspace: &mut Workspace, identity: &str) -> Result<ExitCode> {
    let state = workspace.state()?;
    state.require_implementer(identity)?;
    print(&json!({"next": state.brief(workspace, &workspace.facts()?)}))?;
    loop {
        match check_revision(workspace, identity) {
            Ok((outcome, output)) => {
                print(&output)?;
                let action = &output["next"]["action"];
                if action == "await_owner" {
                    return Ok(ExitCode::SUCCESS);
                }
                // An inconclusive check would repeat forever on the same revision.
                if action == "owner_decision" || outcome == Outcome::Inconclusive {
                    return Ok(ExitCode::from(3));
                }
            }
            Err(Refusal {
                code: "no_new_revision" | "dirty_worktree" | "busy",
                ..
            }) => {}
            Err(refusal) => return Err(refusal),
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn status(workspace: &Workspace, state: &State) -> Result<Value> {
    let facts = workspace.facts()?;
    let done = state.done();
    let advisers = |epic: bool| {
        state
            .advice
            .iter()
            .filter(|advice| (advice.target == EPIC) == epic)
            .count()
    };
    let started = |known: bool| {
        let with_id = |dispatch: &&orca::Dispatch| dispatch.dispatch_id.is_some() == known;
        state.dispatches.iter().filter(with_id).count()
    };
    let work: Vec<Value> = state
        .plan
        .iter()
        .flat_map(Plan::items)
        .map(|item| {
            json!({
                "story": item.story.id, "task": item.task.id, "subtask": item.subtask.id,
                "title": item.subtask.title, "covers": item.subtask.covers,
                "done": done.contains(item.subtask.id.as_str())
            })
        })
        .collect();
    let check_ms: u64 = state
        .runs
        .iter()
        .flat_map(|run| &run.checks)
        .map(|check| check.ms)
        .sum();
    Ok(json!({
        "epic": state.epic.title,
        "profile": match (state.epic.node, state.epic.tauri_app) {
            (true, _) => "node",
            (_, true) => "tauri-app",
            _ => "rust",
        },
        "branch": state.branch,
        "base": state.base,
        "revision": facts.head,
        "clean": facts.clean,
        "deferred":state.deferred, "deferral_epoch":state.deferral_epoch,
        "progress": {"done": done.len(), "total": work.len()},
        "work": work,
        "next": state.brief(workspace, &facts),
        "confirmation": state.confirmation,
        "effective_plan": if state.supervised() { Some(workspace.plan_digest(&state.epic, state.plan.as_ref())?) } else { None },
        "approval": state.approval,
        "allocations": {
            "implementers": state.implementers,
            "test_designers": advisers(false),
            "architecture_assessors": advisers(true),
            // No command assigns a PR reviewer.
            "pr_reviewers": 0,
            "agents_started_by_agentctl": started(true),
            "starts_with_unknown_outcome": started(false)
        },
        "dispatch": state.dispatches.last(),
        "prior_dispatch": state.dispatches.iter().rev().nth(1),
        "worktree": workspace.root,
        "costs": {
            "check_ms": check_ms,
            "model_tokens": "not_measured",
            "model_price": "not_measured",
            "implementer_time": "not_measured"
        },
        "runs": state.runs
    }))
}

fn start(workspace: &Workspace, path: &str) -> Result<State> {
    let text = read_input(path)?;
    let digest = workspace.digest(&fs::canonicalize(path)?);
    let Some(digest) = digest else {
        return refuse("io_error", "The Epic could not be read.");
    };
    let mut epic = parse_epic(text, digest)?;
    epic.tauri_app = workspace.tauri_app()?;
    epic.node = workspace.node()?;
    let _lock = workspace.lock()?;
    if let Some(state) = workspace.find_state()? {
        return match state.epic.digest == epic.digest {
            true => Ok(state),
            false => refuse(
                "epic_active",
                "This worktree already has another Epic. Use a new worktree.",
            ),
        };
    }
    let state = begin(workspace, epic)?;
    workspace.save(&state)?;
    Ok(state)
}

/// Starts the Epic that a ticket of the configured folder gives. `rest` is `--scope <path>`, any
/// number of times. The Epic text stays in the Git directory, so its digest names what started.
fn start_from_ticket(workspace: &Workspace, id: &str, rest: &[&str]) -> Result<State> {
    let mut scopes = Vec::new();
    for pair in rest.chunks(2) {
        match pair {
            ["--scope", path] => scopes.push(*path),
            _ => return refuse("invalid_usage", "Use agentctl --help for dev commands."),
        }
    }
    let text =
        crate::ticket::epic(id, &scopes).or_else(|error| refuse(error.code, error.message))?;
    fs::create_dir_all(&workspace.dir)?;
    let path = workspace.dir.join("ticket-epic.md");
    fs::write(&path, text)?;
    start(workspace, &path.to_string_lossy())
}

/// The first state of an Epic, if this worktree is ready for it. The caller saves it.
fn begin(workspace: &Workspace, epic: Epic) -> Result<State> {
    let facts = workspace.facts()?;
    if matches!(facts.branch.as_str(), "" | "main" | "master") {
        return refuse("wrong_branch", "Create a work branch first.");
    }
    if !facts.clean {
        return refuse("dirty_worktree", "Commit or remove every change first.");
    }
    for (file, executable) in if epic.node {
        [("package.json", false), ("tsconfig.json", false)]
    } else if epic.tauri_app {
        [(TAURI_MANIFEST, false), (TAURI_CI, true)]
    } else {
        [("Cargo.toml", false), (CI, true)]
    } {
        if !workspace.tracked(&facts.head, file, executable)? {
            let kind = if executable {
                "an executable"
            } else {
                "a regular"
            };
            return refuse(
                "no_trusted_checks",
                format!("The base needs {file} as {kind} file in Git."),
            );
        }
    }
    Ok(State {
        version: 1,
        epic,
        branch: facts.branch,
        base: facts.head,
        implementers: Vec::new(),
        plan: None,
        runs: Vec::new(),
        advice: Vec::new(),
        approval: None,
        dispatches: Vec::new(),
        worktree: None,
        confirmation: None,
        deferred: BTreeMap::new(),
        deferral_epoch: 0,
    })
}

fn claim(workspace: &mut Workspace, identity: &str, replaces: Option<&str>) -> Result<State> {
    require_identity(identity)?;
    let _lock = workspace.lock()?;
    let mut state = workspace.state()?;
    let current = state.implementers.last().map(String::as_str);
    if state.supervised() && (current != Some(identity) || !is_dispatched(identity)) {
        return refuse("supervisor_required", "Use the confirmed Epic dispatch.");
    }
    if current == Some(identity) {
        state.require_terminal(identity)?;
    } else {
        if is_dispatched(identity) {
            return refuse(
                "invalid_identity",
                "Only a dispatch gives an orca: identity.",
            );
        }
        if current.is_none() && state.dispatch().is_some() {
            return refuse("owner_decision_needed", "A dispatch is not verified yet.");
        }
        if current != replaces {
            return refuse(
                "claimed_by_another",
                "Name the current implementer with --take-over.",
            );
        }
        state.implementers.push(identity.into());
        workspace.save(&state)?;
    }
    if state.supervised() {
        state.await_permit(workspace, &workspace.facts()?)?;
    }
    Ok(state)
}

fn submit_plan(workspace: &mut Workspace, identity: &str, path: &str) -> Result<State> {
    let text = read_input(path)?;
    let _lock = workspace.lock()?;
    let mut state = workspace.state()?;
    state.require_implementer(identity)?;
    let plan: Plan = match serde_json::from_str(&text) {
        Ok(plan) => plan,
        Err(error) => return refuse("invalid_plan", error.to_string()),
    };
    if state.plan.as_ref() == Some(&plan) {
        return Ok(state);
    }
    if !state.runs.is_empty() {
        return refuse("plan_active", "Checks already ran for the current plan.");
    }
    if state.confirmation.is_some() {
        return refuse("plan_active", "The user confirmed another plan.");
    }
    if let Err(message) = plan.validate(&state.epic) {
        return refuse("invalid_plan", message);
    }
    state.plan = Some(plan);
    workspace.save(&state)?;
    Ok(state)
}

fn derive_plan(workspace: &mut Workspace) -> Result<State> {
    let _lock = workspace.lock()?;
    let mut state = workspace.state()?;
    let plan = derive::derive(&state.epic);
    if state.plan.as_ref() == Some(&plan) {
        return Ok(state);
    }
    if state.plan.is_some() {
        return refuse("plan_active", "This Epic already has another plan.");
    }
    if let Err(message) = plan.validate(&state.epic) {
        return refuse("invalid_plan", message);
    }
    state.plan = Some(plan);
    workspace.save(&state)?;
    Ok(state)
}

/// Records the one answer of a test designer or an architecture assessor.
fn advise(workspace: &mut Workspace, target: &str, identity: &str, path: &str) -> Result<State> {
    require_identity(identity)?;
    let text = read_input(path)?;
    let _lock = workspace.lock()?;
    let mut state = workspace.state()?;
    match state.position(workspace, &workspace.facts()?) {
        Position::Hold {
            reason: "test_design_needed" | "assessment_needed",
            target: needed,
        } if needed == target => {}
        _ => return refuse("advice_not_needed", "No step waits for this answer."),
    }
    if state.implementers.iter().any(|known| known == identity) {
        return refuse("not_independent", "An implementer cannot give this answer.");
    }
    if text.trim().is_empty() {
        return refuse("invalid_input", "The answer is empty.");
    }
    state.advice.push(Advice {
        target: target.into(),
        identity: identity.into(),
        text,
    });
    workspace.save(&state)?;
    Ok(state)
}

fn defer(workspace: &mut Workspace, identity: &str, id: &str, reason: &str) -> Result<State> {
    let _lock = workspace.lock()?;
    let mut state = workspace.state()?;
    state.require_implementer(identity)?;
    let facts = workspace.facts()?;
    if !state.autonomous()
        || !matches!(reason, "device" | "dependency" | "capacity")
        || !matches!(state.position(workspace,&facts),Position::Step{target,stage:Stage::Red} if target==id)
        || state.runs.iter().any(|r| !r.void && r.target == id)
        || !facts.clean
        || facts.branch != state.branch
        || facts.head != state.verified_revision()
    {
        return refuse(
            "defer_refused",
            "Only an untouched step with a missing local prerequisite can be deferred.",
        );
    }
    state.await_permit(workspace, &facts)?;
    state.deferral_epoch += 1;
    state.deferred.insert(
        id.into(),
        Deferral {
            reason: reason.into(),
            completed: state.done().len(),
        },
    );
    workspace.save(&state)?;
    state.await_permit(workspace, &facts)?;
    Ok(state)
}

fn retry(workspace: &mut Workspace) -> Result<State> {
    let _lock = workspace.lock()?;
    let mut state = workspace.state()?;
    let target = match state.position(workspace, &workspace.facts()?) {
        Position::Hold {
            reason:
                "attempts_exhausted"
                | "missing_evidence"
                | "dispatch_unverified"
                | "environment_blocked",
            target,
        } => target,
        // The owner need not wait until a failed step spends its attempts.
        Position::Step { target, stage }
            if state
                .runs(&target, stage)
                .next()
                .is_some_and(|run| run.outcome == Outcome::Failed) =>
        {
            target
        }
        _ => return refuse("retry_not_needed", "No step waits for a retry."),
    };
    owner_confirms(
        &format!("Start {target} again without its results"),
        &target,
    )?;
    if let Some(dispatch) = state.dispatches.last_mut().filter(|_| target == "dispatch") {
        dispatch.void = true;
    }
    state.deferred.remove(&target);
    for run in state.runs.iter_mut().filter(|run| run.target == target) {
        run.void = true;
    }
    workspace.save(&state)?;
    Ok(state)
}

/// The owner opens a passed Subtask again: its runs, the GREEN runs that need it and the
/// integration become void, and the approval goes. Code and commits stay.
fn reopen(workspace: &mut Workspace, target: &str) -> Result<State> {
    let _lock = workspace.lock()?;
    let mut state = workspace.state()?;
    let Some(plan) = state
        .plan
        .as_ref()
        .filter(|plan| plan.items().any(|i| i.subtask.id == target))
    else {
        return refuse("not_in_plan", "The plan has no such Subtask.");
    };
    if state.autonomous() || state.supervised() {
        return refuse(
            "reopen_unsupported",
            "An automatic plan has no rule for a reopened step.",
        );
    }
    if let Some(approval) = &state.approval {
        let record = format!("history/finish-{}.json", approval.revision);
        if workspace.dir.join(record).try_exists()? {
            return refuse("already_merged", "The PR of this Epic was merged.");
        }
    }
    if !state.done().contains(target) {
        return refuse(
            "not_passed",
            "This Subtask has not passed. For a failed step, run: agentctl dev retry",
        );
    }
    let needing: BTreeSet<String> = plan.needing(target).into_iter().map(Into::into).collect();
    let later: Vec<&str> = needing
        .iter()
        .map(String::as_str)
        .filter(|id| *id != target)
        .collect();
    let mut void = String::from("its RED and GREEN runs, ");
    if !later.is_empty() {
        void += &format!("the GREEN runs of {}, ", later.join(", "));
    }
    void += "the integration";
    if let Some(approval) = &state.approval {
        void += &format!(" and the approval of {}", approval.revision);
    }
    owner_confirms(
        &format!("Start {target} again at RED. Void: {void}. Code and commits stay"),
        target,
    )?;
    for run in state.runs.iter_mut().filter(|run| {
        !run.void
            && (run.target == target
                || run.target == EPIC
                || (run.stage == Stage::Green && needing.contains(&run.target)))
    }) {
        run.void = true;
        run.reopened = true;
    }
    state.approval = None;
    workspace.save(&state)?;
    Ok(state)
}

/// Where `close` and `finish` keep the state of an Epic.
fn archive_path(workspace: &Workspace, state: &State) -> Result<PathBuf> {
    Ok(match &state.confirmation {
        Some(c) => proposal::archive_path(workspace, &c.proposal, &state.base)?,
        None => workspace
            .dir
            .join("history")
            .join(format!("manual-{}.json", orca::request_id()?)),
    })
}

/// Rename the state atomically. Check logs keep their unique paths.
fn close(workspace: &mut Workspace, revision: &str) -> Result<Value> {
    let _lock = workspace.lock()?;
    let state = workspace.state()?;
    let validate = || -> Result<()> {
        let facts = workspace.facts()?;
        if facts.head != revision {
            return refuse("wrong_revision", "Give the full checked revision.");
        }
        if !matches!(
            state.position(workspace, &facts),
            Position::AwaitOwner | Position::OwnerMerge
        ) {
            return refuse("epic_not_ready", "Only a checked Epic can be archived.");
        }
        Ok(())
    };
    validate()?;
    let history = workspace.dir.join("history");
    let archive = archive_path(workspace, &state)?;
    if archive.try_exists()? {
        return refuse("already_closed", "Archive exists. No state changed.");
    }
    owner_confirms(
        &format!(
            "Archive {} at {revision} without approving or merging",
            state.epic.title
        ),
        &revision[..12],
    )?;
    validate()?;
    fs::create_dir_all(history)?;
    fs::rename(workspace.dir.join("state.json"), archive)?;
    Ok(json!({"action":"closed","revision":revision,"approval":state.approval}))
}

fn approve(workspace: &mut Workspace, revision: &str) -> Result<State> {
    let _lock = workspace.lock()?;
    let mut state = workspace.state()?;
    if revision.len() < 40 || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return refuse("wrong_revision", "Give the full revision.");
    }
    let facts = workspace.facts()?;
    match state.position(workspace, &facts) {
        Position::AwaitOwner if revision == facts.head => {}
        Position::OwnerMerge if revision == facts.head => return Ok(state),
        Position::AwaitOwner | Position::OwnerMerge => {
            return refuse("wrong_revision", "This is not the checked revision.");
        }
        Position::Hold { reason, .. } if reason != "missing_evidence" => {
            return refuse("owner_decision_needed", "See: agentctl dev status");
        }
        _ => {
            return refuse(
                "stale_evidence",
                "The current worktree has no complete evidence. See: agentctl dev status",
            );
        }
    }
    owner_confirms(&format!("Approve {revision}"), &revision[..12])?;
    state.approval = Some(Approval {
        revision: revision.into(),
        at: now(),
    });
    workspace.save(&state)?;
    Ok(state)
}

/// Stops a script or an agent without a terminal. It does not prove who types: a process of
/// the same OS user can open a pseudo-terminal.
fn owner_confirms(question: &str, answer: &str) -> Result<()> {
    if !io::stdin().is_terminal() {
        return refuse(
            "owner_terminal_needed",
            "The owner must run this in a terminal.",
        );
    }
    eprint!("{question}? Type {answer} to confirm: ");
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    match line.trim() == answer {
        true => Ok(()),
        false => refuse("not_confirmed", "Nothing was changed."),
    }
}

fn require_identity(identity: &str) -> Result<()> {
    match valid_identity(identity) {
        true => Ok(()),
        false => refuse("invalid_identity", "Use <agent>:<session>."),
    }
}

fn read_input(path: &str) -> Result<String> {
    let mut text = String::new();
    File::open(path)?
        .take(MAX_INPUT_BYTES + 1)
        .read_to_string(&mut text)?;
    match text.len() as u64 > MAX_INPUT_BYTES {
        true => refuse("invalid_input", "The file is too large."),
        false => Ok(text),
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn print(value: &Value) -> Result<()> {
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{value:#}")?;
    stdout.flush()?;
    Ok(())
}

pub(crate) fn run(args: &[&str]) -> ExitCode {
    match dispatch(args) {
        Ok(code) => code,
        Err(refusal) => {
            let _ = write_json_line(io::stderr().lock(), &refusal);
            ExitCode::from(2)
        }
    }
}

/// Serves the plan tools for one worktree that the local user chose at the start.
pub(crate) fn serve_plans(worktree: &str) -> ExitCode {
    let served = std::env::set_current_dir(worktree)
        .map_err(Refusal::from)
        .and_then(|()| Workspace::open())
        .and_then(|_| {
            let (input, output) = (io::stdin().lock(), io::stdout().lock());
            Ok(crate::mcp::serve(input, output, &proposal::PlanTools)?)
        });
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(refusal) => {
            let _ = write_json_line(io::stderr().lock(), &refusal);
            ExitCode::from(2)
        }
    }
}

fn dispatch(args: &[&str]) -> Result<ExitCode> {
    if let ["-C", directory, rest @ ..] = args {
        std::env::set_current_dir(directory)?;
        return dispatch(rest);
    }
    let mut workspace = Workspace::open()?;
    let workspace = &mut workspace;
    let state = match args {
        ["amend-guard", id, worker, target, revision, actor, decision] => {
            proposal::amend_guard(workspace, [id, worker, target, revision, actor, decision])?
        }
        ["defer", identity, id, reason] => defer(workspace, identity, id, reason)?,
        ["derive"] => {
            let state = derive_plan(workspace)?;
            let next = state.brief(workspace, &workspace.facts()?);
            print(&json!({"plan": state.plan, "next": next}))?;
            return Ok(ExitCode::SUCCESS);
        }
        [
            cmd @ ("authorize-replacement" | "replace-stopped"),
            old,
            revision,
            actor,
            decision,
        ] => {
            let state = orca::replace(
                workspace,
                old,
                revision,
                actor,
                decision,
                if *cmd == "authorize-replacement" {
                    orca::Replacement::Authorize
                } else {
                    orca::Replacement::Manual
                },
            )?;
            print(&json!({"dispatch":state.dispatch()}))?;
            return Ok(ExitCode::SUCCESS);
        }
        ["recover-failed", old, revision, digest] => {
            let state = orca::replace(
                workspace,
                old,
                revision,
                "controller:recovery",
                digest,
                orca::Replacement::Automatic,
            )?;
            print(&json!({"dispatch":state.dispatch()}))?;
            return Ok(ExitCode::SUCCESS);
        }
        ["dispatch", digest, agent, model, effort, rest @ ..]
            if matches!(rest, [] | ["--supervised"]) =>
        {
            let supervised = !rest.is_empty();
            let state = orca::dispatch(workspace, [digest, agent, model, effort], supervised)?;
            let next = state.brief(workspace, &workspace.facts()?);
            print(&json!({"dispatch": state.dispatch(), "next": next}))?;
            return Ok(ExitCode::SUCCESS);
        }
        ["preview" | "import" | "proposal" | "proposals", rest @ ..] => {
            print(&match (args[0], rest) {
                ("preview", [path]) => proposal::preview(workspace, path)?,
                ("import", [path]) => proposal::import(workspace, path)?,
                ("proposal", [id]) => proposal::show(workspace, id)?,
                ("proposals", []) => proposal::overview(workspace)?,
                _ => return refuse("invalid_usage", "Use agentctl --help for dev commands."),
            })?;
            return Ok(ExitCode::SUCCESS);
        }
        ["confirm", id] => proposal::confirm(workspace, id, None)?,
        ["confirm", id, "--delegate", actor, decision] => {
            proposal::confirm(workspace, id, Some((actor, decision)))?
        }
        ["close", revision] => {
            print(&close(workspace, revision)?)?;
            return Ok(ExitCode::SUCCESS);
        }
        ["start", "--ticket", id, scopes @ ..] => start_from_ticket(workspace, id, scopes)?,
        ["start", epic] => start(workspace, epic)?,
        ["claim", identity] => claim(workspace, identity, None)?,
        ["claim", identity, "--take-over", current] => claim(workspace, identity, Some(current))?,
        ["plan", identity, plan] => submit_plan(workspace, identity, plan)?,
        ["advice", target, identity, file] => advise(workspace, target, identity, file)?,
        ["retry"] => retry(workspace)?,
        ["retry", subtask] => reopen(workspace, subtask)?,
        ["approve", revision] => approve(workspace, revision)?,
        ["finish", revision] | ["finish", revision, "--dry-run"] => {
            print(&finish::finish(workspace, revision, args.len() == 3)?)?;
            return Ok(ExitCode::SUCCESS);
        }
        ["pr", rest @ ..] => {
            print(&match rest {
                ["open", revision] => pr::open(workspace, revision)?,
                ["status"] => pr::status(workspace)?,
                _ => return refuse("invalid_usage", "Use agentctl --help for dev commands."),
            })?;
            return Ok(ExitCode::SUCCESS);
        }
        ["check", identity] => {
            let (outcome, output) = check_revision(workspace, identity)?;
            print(&output)?;
            return Ok(match outcome {
                Outcome::Passed => ExitCode::SUCCESS,
                _ => ExitCode::from(3),
            });
        }
        ["watch", identity] => return watch(workspace, identity),
        ["status"] => {
            let state = workspace.state()?;
            print(&status(workspace, &state)?)?;
            return Ok(ExitCode::SUCCESS);
        }
        _ => return refuse("invalid_usage", "Use agentctl --help for dev commands."),
    };
    print(&json!({"next": state.brief(workspace, &workspace.facts()?)}))?;
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod supervision_tests {
    use super::*;

    #[test]
    fn grant_binds_dispatch_step_run_and_budget() {
        let grant =
            json!({"plan":"abc","dispatch":"ctx_a","step":"S:red","runs":2,"at":100,"tokens":999});
        let accept = |g: &Value| current_permit(g, "abc", "ctx_a", "S:red", 2, 1000, 110);
        assert!(accept(&grant));
        for (key, value) in [
            ("at", json!(10)),
            ("at", json!(111)),
            ("runs", json!(1)),
            ("dispatch", json!("ctx_b")),
            ("step", json!("S:green")),
            ("tokens", json!(1000)),
            ("plan", json!("xyz")),
        ] {
            let mut other = grant.clone();
            other[key] = value;
            assert!(!accept(&other));
        }
    }
}
