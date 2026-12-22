//! `dev finish`: after the owner merged the PR, release the workers that agentctl recorded for
//! this Epic, remove their worktrees and keep the state in history. Anything left stops it.

use super::{Result, State, Workspace, archive_path, orca, pr, refuse};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// Written before the first change, so a second run completes the same cleanup.
#[derive(Serialize, Deserialize)]
struct Record {
    archive: PathBuf,
    targets: Vec<Target>,
    answer: Value,
    done: bool,
}

#[derive(Serialize, Deserialize, Clone)]
struct Target {
    dispatch: String,
    worktree: String,
    /// The Git worktree name and branch at the first run; `None` if it was already gone.
    #[serde(default)]
    listed_as: Option<String>,
    #[serde(default)]
    released: bool,
    /// Released while stopped: Orca keeps its terminal.
    #[serde(default)]
    kept: bool,
    #[serde(default)]
    removed: bool,
}

/// Everything Cargo makes at the top of a target folder. Anything else there stops the cleanup.
const CARGO_MADE: [&str; 8] = [
    "CACHEDIR.TAG",
    ".rustc_info.json",
    ".future-incompat-report.json",
    "debug",
    "release",
    "doc",
    "package",
    "tmp",
];

/// The ignored folders that hold build output.
const BUILD: [&str; 5] = [
    "target/",
    "src-tauri/target/",
    "node_modules/",
    "src-tauri/gen/",
    "src-tauri/gen/schemas/",
];

/// What the Tauri build writes in src-tauri/gen/schemas/ (tauri-build 2.6, tauri-utils 2.9).
const TAURI_MADE: [&str; 9] = [
    "acl-manifests.json",
    "capabilities.json",
    "desktop-schema.json",
    "mobile-schema.json",
    "macOS-schema.json",
    "windows-schema.json",
    "linux-schema.json",
    "android-schema.json",
    "iOS-schema.json",
];

pub(super) fn finish(workspace: &mut Workspace, revision: &str, dry_run: bool) -> Result<Value> {
    if revision.len() != 40 || !revision.bytes().all(|b| b.is_ascii_hexdigit()) {
        return refuse("not_approved", "Give the full approved revision.");
    }
    let _lock = if dry_run {
        None
    } else {
        Some(workspace.lock()?)
    };
    let history = workspace.dir.join("history");
    let record_path = history.join(format!("finish-{revision}.json"));
    if let Ok(bytes) = fs::read(&record_path) {
        let Ok(record) = serde_json::from_slice::<Record>(&bytes) else {
            return refuse("invalid_state", "The finish record is not readable.");
        };
        return resume(workspace, record, &record_path, dry_run);
    }

    let state = workspace.state()?;
    if state
        .approval
        .as_ref()
        .is_none_or(|a| a.revision != revision)
    {
        return refuse("not_approved", "Give the full approved revision.");
    }
    let status = pr::status(workspace)?;
    if status["pr"]["state"] != "MERGED" || status["head_approved"] != true {
        return refuse(
            "not_merged",
            format!(
                "The PR is not merged at the approved revision: {}. Nothing changed.",
                status["next"]
            ),
        );
    }
    workspace.root = workspace.home.clone();
    let (mut targets, mut kept) = (Vec::new(), Vec::new());
    for d in &state.dispatches {
        match (&d.dispatch_id, &d.worktree) {
            (Some(dispatch), Some(worktree)) => targets.push(Target {
                dispatch: dispatch.clone(),
                worktree: worktree.clone(),
                listed_as: None,
                released: false,
                kept: false,
                removed: false,
            }),
            (Some(dispatch), None) => kept.push(dispatch.clone()),
            (None, _) => {}
        }
    }
    let default = default_branch(workspace, &targets);
    let found = survey(workspace, &targets, revision, default.as_deref(), false)?;
    let logs = logs(&state);
    if let Some(log) = bad_log(&logs, &targets) {
        return refuse(
            "logs_missing",
            format!("{log} is missing or inside a worktree. Nothing changed."),
        );
    }
    let mut answer = json!({
        "action": "finished", "revision": revision, "pr": status["pr"],
        "ticket": ticket(workspace, &state),
        "delete": {"workers": targets.iter().map(|t| &t.dispatch).collect::<Vec<_>>(),
            "worktrees": found.listed},
        "keep": {"home": workspace.home, "branch": state.branch, "logs": logs.len(),
            "history": history, "workers": kept, "terminals": []},
        "ignored": found.ignored, "blocked": found.blocked,
    });
    if dry_run {
        return Ok(preview(answer));
    }
    if !found.blocked.is_empty() {
        return refuse(
            "finish_blocked",
            format!("Nothing was deleted. {}", left(&found.blocked)),
        );
    }
    let archive = archive_path(workspace, &state)?;
    if archive.try_exists()? {
        return refuse("already_closed", "Archive exists. No state changed.");
    }
    answer["archive"] = json!(archive);
    // From here on, the result names only the build and tool output that went.
    answer["ignored"] = json!([]);
    for target in &mut targets {
        target.listed_as = found.listed_as[&target.worktree].clone();
    }
    let record = Record {
        archive,
        targets,
        answer,
        done: false,
    };
    fs::create_dir_all(&history)?;
    save(workspace, &record, &record_path)?;
    complete(workspace, record, &record_path, default.as_deref())
}

/// A later run of a started cleanup: checks what is left again before it goes on.
fn resume(workspace: &mut Workspace, record: Record, path: &Path, dry_run: bool) -> Result<Value> {
    if record.done {
        return Ok(match dry_run {
            true => preview(record.answer),
            false => record.answer,
        });
    }
    workspace.root = workspace.home.clone();
    let revision = record.answer["revision"].as_str().unwrap_or_default();
    let left_over: Vec<Target> = record
        .targets
        .iter()
        .filter(|t| !t.removed)
        .cloned()
        .collect();
    let default = default_branch(workspace, &left_over);
    let found = survey(workspace, &left_over, revision, default.as_deref(), true)?;
    if dry_run {
        let mut answer = record.answer.clone();
        let workers: Vec<&String> = left_over.iter().map(|t| &t.dispatch).collect();
        answer["delete"] = json!({"workers": workers, "worktrees": found.listed});
        answer["ignored"] = json!(found.ignored);
        answer["blocked"] = json!(found.blocked);
        return Ok(preview(answer));
    }
    if !found.blocked.is_empty() {
        let message = format!("{} {}", progress(&record), left(&found.blocked));
        return refuse("finish_blocked", message);
    }
    complete(workspace, record, path, default.as_deref())
}

/// Archives the state and proves the archive and the logs. Then, for each worktree, releases
/// every worker in it, checks it again and removes it. Every step is skipped once it is done.
fn complete(
    workspace: &mut Workspace,
    mut record: Record,
    path: &Path,
    default: Option<&str>,
) -> Result<Value> {
    if !record.archive.try_exists()? {
        fs::rename(workspace.dir.join("state.json"), &record.archive)?;
    }
    let revision = record.answer["revision"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let archived = fs::read(&record.archive)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<State>(&bytes).ok())
        .filter(|state| {
            state
                .approval
                .as_ref()
                .is_some_and(|a| a.revision == revision)
        });
    let Some(archived) = archived else {
        return refuse("invalid_state", "The archived state is not readable.");
    };
    if let Some(log) = bad_log(&logs(&archived), &record.targets) {
        let message = format!(
            "{log} is missing or inside a worktree. {}",
            progress(&record)
        );
        return refuse("logs_missing", message);
    }
    // A removed path is never looked at again: what is there now is not of this Epic.
    let remaining: Vec<Target> = record
        .targets
        .iter()
        .filter(|t| !t.removed)
        .cloned()
        .collect();
    for worktree in worktrees(&remaining) {
        let group: Vec<usize> = (0..record.targets.len())
            .filter(|&i| record.targets[i].worktree == worktree && !record.targets[i].removed)
            .collect();
        for &i in &group {
            if record.targets[i].released {
                continue;
            }
            let dispatch = record.targets[i].dispatch.clone();
            // The worker can have started again since the last check.
            let (stopped, at) = worker(workspace, &dispatch)?;
            let Some(stopped) = stopped else {
                let blocked = [json!({"kind": "worker", "path": at})];
                let message = format!("{} {}", progress(&record), left(&blocked));
                return refuse("finish_blocked", message);
            };
            let release = |d: &str| {
                orca::orca_status(
                    workspace,
                    &["orchestration", "worker-release", "--dispatch", d],
                )
            };
            let (mut exited, mut answer) = release(&dispatch)?;
            // A follow-up of the worker holds its terminal: release the newest one first.
            if exited
                && answer["result"]["state"] == "retained"
                && answer["result"]["reason"] == "ownership_transferred"
                && let Some(Space { chain, .. }) = space_of(workspace, &dispatch)?
                && let Some(last) = chain.last()
            {
                for follow_up in &chain {
                    let (stopped, at) = worker(workspace, follow_up)?;
                    if stopped.is_none() {
                        let blocked = [json!({"kind": "worker", "path": at})];
                        let message = format!("{} {}", progress(&record), left(&blocked));
                        return refuse("finish_blocked", message);
                    }
                }
                let (done, freed) = release(last)?;
                let state = freed["result"]["state"].as_str().unwrap_or("unknown");
                if !done || !matches!(state, "released" | "already_released") {
                    let message = format!(
                        "Orca did not release {last} ({state}), the follow-up of {dispatch}. {} Run the same command again.",
                        progress(&record)
                    );
                    return refuse("release_failed", message);
                }
                if let Some(workers) = record.answer["delete"]["workers"].as_array_mut()
                    && !workers.contains(&json!(last))
                {
                    workers.push(json!(last));
                }
                save(workspace, &record, path)?;
                (exited, answer) = release(&dispatch)?;
            }
            let state = answer["result"]["state"].as_str().unwrap_or("unknown");
            // Orca never closes the terminal of a stopped worker: it always answers this.
            let ended =
                stopped && state == "retained" && answer["result"]["reason"] == "identity_unproven";
            if !exited || !(ended || matches!(state, "released" | "already_released")) {
                let message = format!(
                    "Orca did not release {dispatch} ({state}). {} Run the same command again.",
                    progress(&record)
                );
                return refuse("release_failed", message);
            }
            record.targets[i].released = true;
            if ended {
                record.targets[i].kept = true;
                if let Some(workers) = record.answer["delete"]["workers"].as_array_mut() {
                    workers.retain(|w| w != dispatch.as_str());
                }
                if let Some(terminals) = record.answer["keep"]["terminals"].as_array_mut() {
                    terminals.push(json!(dispatch));
                }
            }
            save(workspace, &record, path)?;
        }
        // The last check comes after the release, right before the removal.
        let tree = Path::new(&worktree);
        if tree.exists() || tree.is_symlink() {
            let members: Vec<&Target> = group.iter().map(|&i| &record.targets[i]).collect();
            let found = inspect(workspace, &members, &revision, default, true)?;
            if !found.blocked.is_empty() {
                let message = format!("{} {}", progress(&record), left(&found.blocked));
                return refuse("finish_blocked", message);
            }
            if let Some(listed) = found.listed
                && workspace.git(&["worktree", "remove", &listed])?.is_none()
            {
                let message = format!("Git did not remove {listed}. {}", progress(&record));
                return refuse("remove_failed", message);
            }
            if let Some(all) = record.answer["ignored"].as_array_mut() {
                all.extend(found.ignored);
            }
        }
        for &i in &group {
            record.targets[i].removed = true;
        }
        save(workspace, &record, path)?;
    }
    record.done = true;
    save(workspace, &record, path)?;
    Ok(record.answer)
}

fn save(workspace: &Workspace, record: &Record, path: &Path) -> Result<()> {
    let name = path.strip_prefix(&workspace.dir).unwrap_or(path);
    workspace.write(&name.to_string_lossy(), record)
}

/// The default branch of origin, read once per run. `None` if the lookup failed.
fn default_branch(workspace: &Workspace, targets: &[Target]) -> Option<String> {
    match targets.is_empty() {
        true => None,
        false => pr::default_branch(workspace).ok(),
    }
}

/// Each worktree path once, in the order of the targets.
fn worktrees(targets: &[Target]) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    for target in targets {
        if !paths.contains(&target.worktree) {
            paths.push(target.worktree.clone());
        }
    }
    paths
}

#[derive(Default)]
struct Survey {
    listed: Vec<String>,
    listed_as: std::collections::HashMap<String, Option<String>>,
    ignored: Vec<Value>,
    blocked: Vec<Value>,
}

/// Inspects each worktree once, with every worker that used it. Reads only.
fn survey(
    workspace: &Workspace,
    targets: &[Target],
    approved: &str,
    default: Option<&str>,
    recorded: bool,
) -> Result<Survey> {
    let mut survey = Survey::default();
    for worktree in worktrees(targets) {
        let members: Vec<&Target> = targets.iter().filter(|t| t.worktree == worktree).collect();
        let found = inspect(workspace, &members, approved, default, recorded)?;
        survey.listed.extend(found.listed);
        survey.listed_as.insert(worktree, found.listed_as);
        survey.ignored.extend(found.ignored);
        survey.blocked.extend(found.blocked);
    }
    Ok(survey)
}

struct Found {
    /// The path that Git lists, if the worktree is still there.
    listed: Option<String>,
    listed_as: Option<String>,
    ignored: Vec<Value>,
    blocked: Vec<Value>,
}

/// What stops the removal of one worktree that `members` used. Reads only; Git takes no
/// optional lock. With `recorded`, a worktree other than the one of the first run stops it.
fn inspect(
    workspace: &Workspace,
    members: &[&Target],
    approved: &str,
    default: Option<&str>,
    recorded: bool,
) -> Result<Found> {
    let (mut listed, mut listed_as) = (None, None);
    let (mut ignored, mut blocked) = (Vec::new(), Vec::new());
    let mut block = |kind: &str, at: &str| blocked.push(json!({"kind": kind, "path": at}));
    let worktree = &members[0].worktree;
    let path = Path::new(worktree);
    let list = workspace
        .git(&["worktree", "list", "--porcelain"])?
        .unwrap_or_default();
    let entries: Vec<(&str, Option<&str>)> = list
        .split("\n\n")
        .filter_map(|entry| {
            let tree = entry.lines().find_map(|l| l.strip_prefix("worktree "))?;
            let branch = entry
                .lines()
                .find_map(|l| l.strip_prefix("branch refs/heads/"));
            Some((tree, branch))
        })
        .collect();
    let same = |a: &Path, b: &Path| match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    let index = entries
        .iter()
        .position(|(tree, _)| same(Path::new(tree), path));
    match index {
        _ if path.is_symlink() => block("symlink", worktree),
        None if path.exists() => block("not_listed", worktree),
        None => {}
        Some(index) => {
            let (tree, branch) = entries[index];
            listed = Some(tree.to_owned());
            if index == 0 || same(Path::new(tree), &workspace.home) {
                block("main_checkout", tree);
            } else if Path::new(tree).exists() {
                match default {
                    None => block("unreadable", tree),
                    Some(default) if branch == Some(default) => block("default_branch", tree),
                    Some(_) => {}
                }
                let git = |args: &[&str]| workspace.git(&[&["-C", tree], args].concat());
                match git(&["rev-parse", "--absolute-git-dir"])? {
                    Some(dir) => {
                        let dir = Path::new(dir.trim());
                        if dir.join("agentctl").exists() {
                            block("other_epic", tree);
                        }
                        let name = dir.file_name().unwrap_or_default().to_string_lossy();
                        listed_as = Some(format!("{name} {}", branch.unwrap_or("HEAD")));
                    }
                    None => block("unreadable", tree),
                }
                if recorded && listed_as != members[0].listed_as {
                    block("replaced", tree);
                }
                match git(&["status", "--porcelain", "--untracked-files=normal"])? {
                    Some(status) => {
                        for line in status.lines() {
                            match line.strip_prefix("?? ") {
                                Some(file) => block("untracked", file),
                                None => block("uncommitted", line.get(3..).unwrap_or(line)),
                            }
                        }
                    }
                    None => block("unreadable", tree),
                }
                match git(&["rev-list", "HEAD", "--not", approved])? {
                    Some(commits) if commits.trim().is_empty() => {}
                    Some(commits) => {
                        let n = commits.lines().count();
                        block("local_commits", &format!("{tree} ({n})"));
                    }
                    None => block("unreadable", tree),
                }
                let others = [
                    "ls-files",
                    "--others",
                    "--ignored",
                    "--exclude-standard",
                    "--directory",
                ];
                let files = git(&others)?;
                if files.is_none() {
                    block("unreadable", tree);
                }
                for file in files.iter().flat_map(|files| files.lines()) {
                    let build = BUILD.contains(&file);
                    let tool = file == ".serena/";
                    let other = match (build, tool) {
                        (true, _) => not_build(Path::new(tree), file),
                        (_, true) => not_serena(Path::new(tree)),
                        _ => Ok(vec![file.to_owned()]),
                    };
                    if build || tool {
                        let kind = if build { "build" } else { "tool" };
                        ignored.push(json!({"path": file, "kind": kind}));
                    }
                    match other {
                        Ok(other) => {
                            for path in other {
                                block("ignored", &path);
                                ignored.push(json!({"path": path, "kind": "other"}));
                            }
                        }
                        Err(_) => block("unreadable", file),
                    }
                }
            }
        }
    }
    // Last, so that it comes right before the removal: every Dispatch in the worktree is stopped.
    for target in members {
        let (stopped, at) = worker(workspace, &target.dispatch)?;
        if stopped.is_none() {
            block("worker", &at);
        }
        match space_of(workspace, &target.dispatch)? {
            None => block("worker", &format!("{} follow-ups unknown", target.dispatch)),
            Some(Space { others, .. }) => {
                for other in others {
                    let (stopped, at) = worker(workspace, &other)?;
                    if stopped.is_none() {
                        block("worker", &at);
                    }
                }
            }
        }
    }
    Ok(Found {
        listed,
        listed_as,
        ignored,
        blocked,
    })
}

/// What Orca shows of a worker: `Some(stopped)` if its agent is not working, where `stopped`
/// says that Orca saw its process end; `None` if it can work or is unknown. Then the words name
/// what Orca showed.
fn worker(workspace: &Workspace, dispatch: &str) -> Result<(Option<bool>, String)> {
    let shown = orca::orca(
        workspace,
        &["orchestration", "worker-show", "--dispatch", dispatch],
    )?;
    let w = &shown["result"];
    // A settled worker can work again; `activity` is there only while its agent is live.
    let idle = shown["ok"] == true
        && w["dispatchId"] == dispatch
        && w["activity"].as_str().is_none_or(|a| a == "idle");
    let settled =
        matches!(w["state"].as_str(), Some("succeeded" | "failed")) && w["stage"] == "settled";
    let stopped =
        w["state"] == "stopped" && w["stage"] == "process_stopped" && w["liveness"] == "exited";
    let at = format!(
        "{dispatch} {}/{} {} {}",
        w["state"], w["stage"], w["activity"], w["liveness"]
    );
    Ok(((idle && (settled || stopped)).then_some(stopped), at))
}

/// The other Dispatches in the Orca workspace of a Dispatch, of every Run.
struct Space {
    /// The Dispatches that took over its terminal, oldest first: the `followUpOf` chain.
    chain: Vec<String>,
    /// All of them, the chain too.
    others: Vec<String>,
}

/// The Dispatches in the Orca workspace of `dispatch`. `None` if Orca's answers do not prove
/// them. Reads only.
fn space_of(workspace: &Workspace, dispatch: &str) -> Result<Option<Space>> {
    let show = |d: &str| {
        answer(
            workspace,
            &["orchestration", "worker-show", "--dispatch", d],
        )
    };
    let Some(shown) = show(dispatch)? else {
        return Ok(None);
    };
    let w = &shown["result"];
    let (Some(run), Some(space)) = (w["runId"].as_str(), w["workspace"].as_str()) else {
        return Ok(None);
    };
    let Some(runs) = pages(workspace, &["orchestration", "run-list"], "runs")? else {
        return Ok(None);
    };
    if w["dispatchId"] != dispatch || !runs.iter().any(|r| r["id"] == run) {
        return Ok(None);
    }
    let (mut others, mut links) = (Vec::new(), Vec::new());
    for run in &runs {
        let Some(run) = run["id"].as_str() else {
            return Ok(None);
        };
        let list = ["orchestration", "worker-list", "--run", run];
        let Some(rows) = pages(workspace, &list, "workers")? else {
            return Ok(None);
        };
        for row in rows {
            let Some(id) = row["dispatchId"].as_str() else {
                return Ok(None);
            };
            if row["workspace"] != space || id == dispatch || others.iter().any(|o| o == id) {
                continue;
            }
            let Some(shown) = show(id)? else {
                return Ok(None);
            };
            if shown["result"]["dispatchId"] != id || shown["result"]["workspace"] != space {
                return Ok(None);
            }
            others.push(id.to_owned());
            if let Some(of) = shown["result"]["followUpOf"].as_str() {
                links.push((id.to_owned(), of.to_owned()));
            }
        }
    }
    let mut chain: Vec<String> = Vec::new();
    loop {
        let last = chain.last().map_or(dispatch, String::as_str);
        let next: Vec<&String> = links
            .iter()
            .filter(|(_, of)| of == last)
            .map(|(id, _)| id)
            .collect();
        match next[..] {
            [] => return Ok(Some(Space { chain, others })),
            [id] if id != dispatch && !chain.contains(id) => chain.push(id.clone()),
            _ => return Ok(None),
        }
    }
}

/// The answer of Orca if it exited 0 and said ok.
fn answer(workspace: &Workspace, args: &[&str]) -> Result<Option<Value>> {
    let (exited, answer) = orca::orca_status(workspace, args)?;
    Ok((exited && answer["ok"] == true).then_some(answer))
}

/// The `key` items of every page of an Orca list. `None` if an answer failed or named a cursor
/// that came before.
fn pages(workspace: &Workspace, args: &[&str], key: &str) -> Result<Option<Vec<Value>>> {
    let (mut items, mut cursors) = (Vec::new(), Vec::<String>::new());
    loop {
        let mut call = args.to_vec();
        if let Some(cursor) = cursors.last() {
            call.extend(["--cursor", cursor]);
        }
        let Some(listed) = answer(workspace, &call)? else {
            return Ok(None);
        };
        let Some(rows) = listed["result"][key].as_array() else {
            return Ok(None);
        };
        items.extend(rows.iter().cloned());
        match listed["result"]["nextCursor"].as_str() {
            None => return Ok(Some(items)),
            Some(next) if cursors.iter().any(|c| c == next) => return Ok(None),
            Some(next) => cursors.push(next.to_owned()),
        }
    }
}

/// What is not build output in the build folder `file` of the worktree `tree`. Reads only.
fn not_build(tree: &Path, file: &str) -> std::io::Result<Vec<String>> {
    let entries = |dir: &str| -> std::io::Result<Vec<(String, fs::FileType)>> {
        fs::read_dir(tree.join(dir))?
            .map(|entry| {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                Ok((name, entry.file_type()?))
            })
            .collect()
    };
    let mut other = Vec::new();
    if file.ends_with("target/") {
        // A target folder holds only what Cargo makes.
        for (name, kind) in entries(file)? {
            // rust-analyzer keeps its stdout and stderr in flycheck<N>/.
            let flycheck = kind.is_dir()
                && name
                    .strip_prefix("flycheck")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
            if kind.is_symlink() || (!flycheck && !CARGO_MADE.contains(&name.as_str())) {
                other.push(format!("{file}{name}"));
            }
            // Tests keep folders in tmp/; a file or a link there can be a report.
            if name == "tmp" && kind.is_dir() {
                for (inner, kind) in entries(&format!("{file}tmp/"))? {
                    if !kind.is_dir() {
                        other.push(format!("{file}tmp/{inner}"));
                    }
                }
            }
        }
    } else if file.starts_with("src-tauri/gen/") {
        let mut schemas = file == "src-tauri/gen/schemas/";
        if !schemas {
            for (name, kind) in entries(file)? {
                match name == "schemas" && kind.is_dir() {
                    true => schemas = true,
                    false => other.push(format!("{file}{name}")),
                }
            }
        }
        if schemas {
            for (name, kind) in entries("src-tauri/gen/schemas/")? {
                if !kind.is_file() || !TAURI_MADE.contains(&name.as_str()) {
                    other.push(format!("src-tauri/gen/schemas/{name}"));
                }
            }
        }
    }
    Ok(other)
}

/// What the Serena MCP did not make in `.serena/` of the worktree `tree`: anything but its
/// settings, an empty `memories/` and the `cache/` it makes again. Reads only.
fn not_serena(tree: &Path) -> std::io::Result<Vec<String>> {
    let dir = tree.join(".serena");
    let mut other = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        // A link is neither a file nor a folder here.
        let kind = entry.file_type()?;
        let made = match name.as_str() {
            "project.yml" | "project.local.yml" | ".gitignore" => kind.is_file(),
            "cache" | "memories" => kind.is_dir(),
            _ => false,
        };
        if !made {
            other.push(format!(".serena/{name}"));
        } else if name == "memories" {
            for memory in fs::read_dir(dir.join("memories"))? {
                let memory = memory?.file_name();
                other.push(format!(".serena/memories/{}", memory.to_string_lossy()));
            }
        }
    }
    Ok(other)
}

/// The first check log that is missing or inside a worktree that is still to go.
fn bad_log(logs: &[String], targets: &[Target]) -> Option<String> {
    logs.iter()
        .find(|log| {
            let inside = targets.iter().filter(|t| !t.removed).any(|t| {
                matches!((fs::canonicalize(log), fs::canonicalize(&t.worktree)),
                    (Ok(log), Ok(tree)) if log.starts_with(&tree))
            });
            inside || !Path::new(log).is_file()
        })
        .cloned()
}

/// Every check log that the state names.
fn logs(state: &State) -> Vec<String> {
    let mut logs: Vec<String> = state
        .runs
        .iter()
        .flat_map(|run| {
            let checks = run.checks.iter().map(|c| c.log.clone());
            checks.chain(run.failure.as_ref().and_then(|f| f.log.clone()))
        })
        .collect();
    logs.sort();
    logs.dedup();
    logs
}

/// The ticket of an Epic that `start --ticket` began, with its state. Read only.
fn ticket(workspace: &Workspace, state: &State) -> Value {
    let file = workspace.dir.join("ticket-epic.md");
    if workspace.digest(&file).as_ref() != Some(&state.epic.digest) {
        return Value::Null;
    }
    let id = state.epic.title.split(' ').next().unwrap_or_default();
    let found = crate::ticket::run(&["get", id, "--meta"]).ok();
    let ticket_state = found
        .as_ref()
        .and_then(|tickets| tickets.first()?["meta"]["state"].as_str())
        .unwrap_or("unknown");
    json!({"id": id, "state": ticket_state})
}

fn preview(mut answer: Value) -> Value {
    answer["action"] = json!("preview");
    if let Some(answer) = answer.as_object_mut() {
        answer.remove("archive");
    }
    answer
}

fn left(blocked: &[Value]) -> String {
    let items: Vec<String> = blocked
        .iter()
        .map(|b| {
            format!(
                "{} {}",
                b["kind"].as_str().unwrap_or_default(),
                b["path"].as_str().unwrap_or_default()
            )
        })
        .collect();
    format!("Left: {}.", items.join("; "))
}

/// What a started cleanup already did, and which worktrees are still there.
fn progress(record: &Record) -> String {
    let list = |items: Vec<&str>| match items.is_empty() {
        true => "none".to_owned(),
        false => items.join(", "),
    };
    // The workers to delete: the targets until released, and the follow-ups once released.
    let released = record.answer["delete"]["workers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|w| {
            record
                .targets
                .iter()
                .all(|t| t.dispatch != *w || t.released)
        });
    let kept_terminals = record.targets.iter().filter(|t| t.kept);
    let mut removed: Vec<&str> = Vec::new();
    let mut kept: Vec<&str> = Vec::new();
    for target in &record.targets {
        let into = if target.removed {
            &mut removed
        } else {
            &mut kept
        };
        if !into.contains(&target.worktree.as_str()) {
            into.push(&target.worktree);
        }
    }
    format!(
        "Archived the state at {}. Released: {}. Kept terminal: {}. Removed: {}. Not removed: {}.",
        record.archive.display(),
        list(released.collect()),
        list(kept_terminals.map(|t| t.dispatch.as_str()).collect()),
        list(removed),
        list(kept)
    )
}
