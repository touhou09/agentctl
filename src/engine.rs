//! `agentctl run` and `agentctl status`: one ticket from start to the merge, then close. See
//! docs/engine.md. The engine merges only with `auto_merge`; it never approves or enables
//! auto-merge.

use crate::ai::{self, Agent};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MAX_FIXES: u32 = 3;
const FIX_LIMIT: &str = "fix limit reached";
const CHANGED: &str = "the acceptance items changed since start";
const ACCEPTANCE: [&str; 4] = ["Acceptance", "인수 조건", "완료 조건", "확인 방법"];
const IMPLEMENT: &str = include_str!("../prompts/implement.md");
const REVIEW: &str = include_str!("../prompts/review.md");
/// Runs gh; on failure its stderr goes to stdout, so the error reaches the person.
const GH: &str =
    r#"exec 3>&1; e=$("$@" 2>&1 >&3 3>&-); s=$?; [ $s = 0 ] || printf '%s\n' "$e"; exit $s"#;
const BASH: [&str; 22] = [
    "git add",
    "git commit",
    "git status",
    "git diff",
    "git log",
    "git show",
    "git rm",
    "git mv",
    "git rev-parse",
    "ls",
    "cat",
    "head",
    "tail",
    "wc",
    "grep",
    "rg",
    "find",
    "diff",
    "sed",
    "sort",
    "echo",
    "printf",
];

#[derive(Serialize, Deserialize)]
struct Record {
    ticket: String,
    ticket_path: PathBuf,
    repo: PathBuf,
    worktree: PathBuf,
    branch: String,
    base: String,
    criteria: Vec<String>,
    phase: String,
    blocked: Option<String>,
    fixes: u32,
    feedback: Option<String>,
    head: Option<String>,
    evidence: Value,
    check: Value,
    review: Value,
    ai_runs: Vec<Value>,
    /// The upstream of the base branch at start; empty without one.
    #[serde(default)]
    remote: String,
    #[serde(default)]
    base_branch: String,
    #[serde(default)]
    pr: Value,
    #[serde(default)]
    ci: Value,
}

#[derive(Deserialize)]
struct Config {
    tickets: String,
    gh: String,
    ci_seconds: u64,
    poll_seconds: u64,
    max_ticket_tokens: u64,
    implementer: Agent,
    reviewer: Agent,
}

struct Ticket {
    state: String,
    title: String,
    criteria: Vec<String>,
}

pub fn run(arg: &str) -> i32 {
    finish(drive(arg, false).map(|record| view(&record)))
}

/// `run` after the fix limit or changed acceptance items: fixes 0, items read again, implement.
pub fn retry(arg: &str) -> i32 {
    finish(drive(arg, true).map(|record| view(&record)))
}

/// Prints the record; in phase merge it also reads the PR. It changes nothing.
pub fn status(arg: &str) -> i32 {
    let record = record_file(arg).and_then(|file| {
        let text = fs::read_to_string(&file).map_err(|_| format!("no run for {arg}"))?;
        serde_json::from_str::<Record>(&text).map_err(|e| e.to_string())
    });
    let config = config();
    finish(record.map(|record| {
        let mut view = view(&record);
        if view["state"] == "waiting for merge" {
            let pr = config.and_then(|config| pr_state(&record, &config));
            let (state, note) = pr.unwrap_or_else(|e| ("unknown", Some(e)));
            let state = match state {
                "mergeable" | "computing" => "waiting for merge",
                state => state,
            };
            (view["state"], view["note"]) = (json!(state), json!(note));
        }
        view
    }))
}

fn finish(view: Result<Value, String>) -> i32 {
    match view {
        Ok(view) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&view).unwrap_or_default()
            );
            let done = ["ready", "waiting for merge", "merged", "done"];
            i32::from(!done.contains(&view["state"].as_str().unwrap_or_default()))
        }
        Err(error) => {
            eprintln!("agentctl: {error}");
            1
        }
    }
}

/// The record with `state`: the phase, `blocked`, `waiting for merge` in phase merge, or
/// `stale` for a ready record that is not [`live`].
fn view(record: &Record) -> Value {
    let mut view = serde_json::to_value(record).unwrap_or_default();
    view["state"] = json!(match (&record.blocked, record.phase.as_str()) {
        (Some(_), _) => "blocked",
        (None, "ready") if live(record) => "ready",
        (None, "ready") => "stale",
        (None, "merge") => "waiting for merge",
        (None, phase) => phase,
    });
    view
}

/// The worktree is usable and its `HEAD` is the commit that check and review passed.
fn live(record: &Record) -> bool {
    let now = git(&record.worktree, &["rev-parse", "HEAD"]).ok();
    matches!(unusable(record), Ok(None)) && now.is_some() && now == record.head
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output();
    let output = output.map_err(|e| format!("git: {e}"))?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git {}: {}", args.join(" "), error.trim()));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned())
}

/// The ID of the ticket, from an ID or from the path of its file.
fn ticket_id(arg: &str) -> Result<String, String> {
    let id = arg.strip_suffix(".md").map_or(arg, |path| {
        Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
    });
    let valid = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if id.is_empty() || !id.chars().all(valid) {
        return Err(format!("not a ticket ID or .md path: {arg}"));
    }
    Ok(id.to_owned())
}

fn record_file(arg: &str) -> Result<PathBuf, String> {
    let common = git(
        Path::new("."),
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let dir = Path::new(&common).join("agentctl");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join(format!("{}.json", ticket_id(arg)?)))
}

/// Writes a new temporary file next to `path`, never an existing one, and renames it.
fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let unique = format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        nanos.subsec_nanos()
    );
    let temporary = path.with_file_name(unique);
    File::create_new(&temporary)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .and_then(|()| match fs::metadata(path) {
            Ok(old) => fs::set_permissions(&temporary, old.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| fs::rename(&temporary, path))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn config() -> Result<Config, String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let path = std::env::var("AGENTCTL_ENGINE_CONFIG")
        .unwrap_or_else(|_| format!("{home}/.config/agentctl/engine.json"));
    let mut config = json!({"tickets": "~/tickets", "max_ticket_tokens": 6_000_000,
        "gh": "gh", "ci_seconds": 3600, "poll_seconds": 15,
        "implementer": {"command": "claude", "model": "claude-opus-5-5",
                        "max_tokens": 3_000_000, "max_seconds": 1800},
        "reviewer": {"command": "codex", "model": "gpt-6.3-astra",
                     "max_tokens": 1_000_000, "max_seconds": 900}});
    if let Ok(text) = fs::read_to_string(&path) {
        let user: Map<String, Value> =
            serde_json::from_str(&text).map_err(|e| format!("{path}: {e}"))?;
        for (key, value) in user {
            match (config.get_mut(&key), value) {
                (Some(Value::Object(old)), Value::Object(new)) => old.extend(new),
                (_, value) => config[key] = value,
            }
        }
    }
    let mut config: Config = serde_json::from_value(config).map_err(|e| format!("{path}: {e}"))?;
    if let Some(rest) = config.tickets.strip_prefix("~/") {
        config.tickets = format!("{home}/{rest}");
    }
    Ok(config)
}

fn read_ticket(path: &Path) -> Result<(String, Ticket), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let text = text.replace("\r\n", "\n");
    let (front, body) = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .ok_or_else(|| format!("{} has no frontmatter", path.display()))?;
    let field = |key: &str| {
        let line = front
            .lines()
            .rev()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'));
        let value = line.unwrap_or_default().trim();
        let single = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\''));
        serde_json::from_str::<String>(value)
            .ok()
            .or_else(|| single.map(|v| v.replace("''", "'")))
            .unwrap_or_else(|| value.to_owned())
    };
    // ponytail: an indented line, a nested item too, joins the item above with one space; no
    // fenced-code rules inside items; the old adapter in git history has them.
    let (mut inside, mut fenced, mut open, mut criteria) = (false, false, false, Vec::new());
    for line in body.lines() {
        if line.starts_with("```") || line.starts_with("~~~") {
            (fenced, open) = (!fenced, false);
        } else if fenced {
        } else if let Some(heading) = line.strip_prefix("## ") {
            (inside, open) = (ACCEPTANCE.iter().any(|name| heading.contains(name)), false);
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            let item = ["[ ] ", "[x] ", "[X] "]
                .iter()
                .fold(item, |i, b| i.strip_prefix(b).unwrap_or(i));
            open = inside && !item.trim().is_empty();
            if open {
                criteria.push(item.trim().to_owned());
            }
        } else if line.starts_with([' ', '\t']) && !line.trim().is_empty() {
            if let Some(last) = criteria.last_mut().filter(|_| open) {
                *last = format!("{last} {}", line.trim());
            }
        } else if !line.trim().is_empty() {
            open = false;
        }
    }
    let ticket = Ticket {
        state: field("state"),
        title: field("title"),
        criteria,
    };
    Ok((text, ticket))
}

/// Sets the `state` line of the frontmatter, and keeps every other byte of an LF file.
fn set_state(path: &Path, state: &str) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let end = text
        .get(4..)
        .and_then(|rest| rest.find("\n---"))
        .map_or(0, |at| at + 4);
    let (front, rest) = text.split_at(end);
    let mut lines: Vec<&str> = front
        .lines()
        .filter(|line| !line.starts_with("state:"))
        .collect();
    let line = format!("state: \"{state}\"");
    lines.push(&line);
    write_atomic(path, &(lines.join("\n") + rest))
}

fn locate(config: &Config, arg: &str, id: &str) -> Result<PathBuf, String> {
    if arg.ends_with(".md") {
        return Ok(PathBuf::from(arg));
    }
    let folders = fs::read_dir(&config.tickets).map_err(|e| format!("{}: {e}", config.tickets))?;
    folders
        .flatten()
        .map(|folder| folder.path().join(format!("{id}.md")))
        .find(|path| path.is_file())
        .ok_or_else(|| format!("no {id}.md under {}", config.tickets))
}

fn new_record(config: &Config, arg: &str, id: &str) -> Result<Record, String> {
    let path = fs::canonicalize(locate(config, arg, id)?).map_err(|e| e.to_string())?;
    let (_, ticket) = read_ticket(&path)?;
    let repo = PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?);
    let base = git(&repo, &["rev-parse", "HEAD"])?;
    let current = git(&repo, &["symbolic-ref", "-q", "--short", "HEAD"]).unwrap_or_default();
    let upstream = |key: &str| git(&repo, &["config", &format!("branch.{current}.{key}")]);
    let remote = upstream("remote").unwrap_or_default();
    let merge = upstream("merge").unwrap_or_default();
    if remote.is_empty() || merge.is_empty() {
        return Err(format!("{current:?} has no upstream; set one first"));
    }
    git(&repo, &["fetch", "--quiet", &remote])?;
    let behind = git(&repo, &["rev-list", "--count", "HEAD..@{upstream}"])
        .map_err(|e| format!("cannot compare HEAD with its upstream (was it deleted?): {e}"))?;
    if behind != "0" {
        return Err(format!(
            "HEAD is {behind} commits behind its upstream; update it first"
        ));
    }
    push_url(&repo, &remote)?;
    let branch = format!("agentctl/{}", id.to_lowercase());
    if git(
        &repo,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
    {
        return Err(format!(
            "branch {branch} exists without a record; remove it first"
        ));
    }
    let name = repo.file_name().and_then(|n| n.to_str()).unwrap_or("repo");
    let worktree = repo.with_file_name(format!("{name}-worktrees")).join(id);
    if worktree.exists() {
        let shown = worktree.display();
        return Err(format!(
            "{shown} already exists without a record; remove it first"
        ));
    }
    Ok(Record {
        ticket: id.to_owned(),
        ticket_path: path,
        repo,
        worktree,
        branch,
        base,
        criteria: ticket.criteria,
        phase: "start".into(),
        blocked: None,
        fixes: 0,
        feedback: None,
        head: None,
        evidence: Value::Null,
        check: Value::Null,
        review: Value::Null,
        ai_runs: Vec::new(),
        remote,
        base_branch: merge.trim_start_matches("refs/heads/").to_owned(),
        pr: Value::Null,
        ci: Value::Null,
    })
}

fn drive(arg: &str, retry: bool) -> Result<Record, String> {
    let file = record_file(arg)?;
    let lock = File::create(file.with_extension("lock")).map_err(|e| e.to_string())?;
    lock.try_lock()
        .map_err(|_| format!("{arg} is already running"))?;
    let _ = ai::LOCK.set(lock);
    let config = config()?;
    let mut record: Record = match fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?,
        Err(_) if retry => return Err(format!("no run for {arg}")),
        Err(_) => new_record(&config, arg, &ticket_id(arg)?)?,
    };
    if arg.ends_with(".md") && fs::canonicalize(arg).ok().as_ref() != Some(&record.ticket_path) {
        let path = record.ticket_path.display();
        return Err(format!("{arg} is not the ticket of this run ({path})"));
    }
    // Without `.agentctl.json` the check step blocks later.
    let way = settings(&record).map_or(Ok(None), |s| auto_merge(&s))?;
    let mut computing: Option<Instant> = None;
    // A person updated the PR branch or resolved a conflict: `retry` checks the new HEAD again.
    let updated = retry && record.phase == "merge" && {
        let now = git(&record.worktree, &["rev-parse", "HEAD"]).ok();
        let url = push_url(&record.repo, &record.remote)?;
        now.is_some() && now != record.head && read_ci(&record, &config, &url)?.0["state"] == "OPEN"
    };
    if updated {
        record.phase = "check".into();
    }
    // After the PR is green, only the merge and the close are left; close sets `completed`.
    if ["merge", "done"].contains(&record.phase.as_str()) {
        record.blocked = None;
    } else {
        let (_, ticket) = read_ticket(&record.ticket_path)?;
        if ["completed", "canceled"].contains(&ticket.state.as_str()) {
            return Err(format!("{} is {}", record.ticket, ticket.state));
        }
        if ticket.criteria.is_empty() {
            let id = &record.ticket;
            return Err(format!("{id} has no list under an acceptance heading"));
        }
        if retry {
            (record.criteria, record.fixes) = (ticket.criteria.clone(), 0);
            if record.phase != "start" && !updated {
                record.phase = "implement".into();
            }
        }
        match &record.blocked {
            _ if ticket.criteria != record.criteria => {
                record.blocked = Some(format!("{CHANGED}; {}", way_on(&record)));
            }
            Some(reason) if reason.starts_with(FIX_LIMIT) && !retry => return Ok(record),
            _ => record.blocked = None,
        }
    }
    let log = file.with_extension("log");
    loop {
        let text = serde_json::to_string_pretty(&record).map_err(|e| e.to_string())?;
        write_atomic(&file, &text)?;
        if record.blocked.is_some() {
            return Ok(record);
        }
        eprintln!(
            "agentctl: {}: {} (fixes {})",
            record.ticket, record.phase, record.fixes
        );
        match record.phase.as_str() {
            "start" => start(&mut record)?,
            "implement" => implement(&mut record, &config, &log)?,
            "check" => check(&mut record, &log)?,
            "review" => review(&mut record, &config, &file, &log)?,
            "ready" => record.phase = "pr".into(),
            "pr" => pr(&mut record, &config, &file, &log)?,
            "ci" => ci(&mut record, &config)?,
            "merge" => match (pr_state(&record, &config)?, way.as_deref()) {
                (("merged", _), _) => close(&mut record)?,
                (("blocked", reason), _) => record.blocked = reason,
                (("ci", note), _) => {
                    eprintln!("agentctl: {}: {}", record.ticket, note.unwrap_or_default());
                    sleep(Duration::from_secs(config.poll_seconds));
                    record.phase = "ci".into();
                }
                (("mergeable", _), Some(way)) => merge(&mut record, &config, way)?,
                (("computing", note), Some(_)) => {
                    let note = note.unwrap_or_default();
                    let since = computing.get_or_insert_with(Instant::now);
                    if since.elapsed().as_secs() >= config.ci_seconds {
                        record.blocked = Some(format!("{note} in {} s", config.ci_seconds));
                    } else {
                        eprintln!("agentctl: {}: {note}", record.ticket);
                        sleep(Duration::from_secs(config.poll_seconds));
                    }
                }
                ((_, note), _) => {
                    let (id, url) = (
                        &record.ticket,
                        record.pr["url"].as_str().unwrap_or_default(),
                    );
                    let note = note.map_or(String::new(), |note| format!("; {note}"));
                    eprintln!("agentctl: {id}: waiting for merge: {url}{note}");
                    return Ok(record);
                }
            },
            _ => return Ok(record),
        }
    }
}

fn way_on(record: &Record) -> String {
    format!("the way on is `agentctl retry {}`", record.ticket)
}

fn start(record: &mut Record) -> Result<(), String> {
    let (id, base, branch) = (&record.ticket, &record.base, &record.branch);
    eprintln!("agentctl: {id}: base {base}, branch {branch}");
    if !record.worktree.exists() {
        let path = record.worktree.to_string_lossy().into_owned();
        let branch = format!("refs/heads/{}", record.branch);
        if git(&record.repo, &["rev-parse", "--verify", "-q", &branch]).is_ok() {
            git(&record.repo, &["worktree", "add", &path, &record.branch])?;
        } else {
            git(
                &record.repo,
                &["worktree", "add", "-b", &record.branch, &path, &record.base],
            )?;
        }
    }
    set_state(&record.ticket_path, "started")?;
    record.phase = "implement".into();
    Ok(())
}

fn block(record: &mut Record, reason: String) -> Result<(), String> {
    record.blocked = Some(reason);
    Ok(())
}

/// Sends `reason` to the implementer, or blocks after the last fix.
fn fail(record: &mut Record, reason: String) {
    eprintln!("agentctl: {}: {reason}", record.ticket);
    if record.fixes >= MAX_FIXES {
        let way = way_on(record);
        record.blocked = Some(format!("{FIX_LIMIT} ({MAX_FIXES}); {way}: {reason}"));
    } else {
        record.fixes += 1;
        record.phase = "implement".into();
        record.feedback = Some(reason);
    }
}

/// The `gh pr merge` way of `"auto_merge"`, or none: a person merges. It needs CI.
fn auto_merge(settings: &Value) -> Result<Option<String>, String> {
    match &settings["auto_merge"] {
        Value::Null => Ok(None),
        _ if settings["ci"] == false => {
            Err(".agentctl.json: \"auto_merge\" needs CI; remove it or \"ci\": false".into())
        }
        Value::String(way) if ["squash", "merge", "rebase"].contains(&way.as_str()) => {
            Ok(Some(way.clone()))
        }
        other => Err(format!(
            ".agentctl.json: \"auto_merge\" is {other}, not \"squash\", \"merge\" or \"rebase\""
        )),
    }
}

/// `.agentctl.json` at the base commit.
fn settings(record: &Record) -> Result<Value, String> {
    let text = git(
        &record.repo,
        &["show", &format!("{}:.agentctl.json", record.base)],
    )
    .map_err(|_| format!("no .agentctl.json at the base commit {}", record.base))?;
    serde_json::from_str(&text).map_err(|e| format!(".agentctl.json: {e}"))
}

fn checks(record: &Record) -> Result<(Vec<String>, u64), String> {
    let config = settings(record)?;
    let commands = config["checks"].as_array().into_iter().flatten();
    let commands: Vec<String> = commands
        .filter_map(|c| c.as_str().map(String::from))
        .collect();
    if commands.is_empty() {
        return Err(".agentctl.json at the base commit has no checks".into());
    }
    Ok((commands, config["check_seconds"].as_u64().unwrap_or(600)))
}

fn criteria(record: &Record, evidence: bool) -> String {
    let lines = record.criteria.iter().enumerate().map(|(n, text)| {
        let id = format!("A{}", n + 1);
        let proof = record.evidence[&id].as_str().filter(|_| evidence);
        proof.map_or(format!("- {id}: {text}"), |p| {
            format!("- {id}: {text}\n  evidence: {p}")
        })
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The token limit of the next AI run: its own, or what is left of the ticket's budget. Unknown
/// counts are not in the sum.
fn token_limit(record: &Record, config: &Config, agent: &Agent) -> Result<u64, String> {
    let used: u64 = record
        .ai_runs
        .iter()
        .filter_map(|r| r["tokens"]["total"].as_u64())
        .sum();
    let max = config.max_ticket_tokens;
    match agent.max_tokens.min(max.saturating_sub(used)) {
        0 => Err(format!(
            "the ticket's token budget is used up ({used} of {max})"
        )),
        limit => Ok(limit),
    }
}

/// Why the worktree is not this ticket's: another repository, or another branch.
fn foreign(record: &Record) -> Option<String> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let common = |dir: &Path| fs::canonicalize(git(dir, &args).ok()?).ok();
    let (wt, repo) = (record.worktree.display(), record.repo.display());
    if common(&record.worktree).is_none() || common(&record.worktree) != common(&record.repo) {
        return Some(format!("{wt} is not a worktree of {repo}"));
    }
    let head = git(&record.worktree, &["symbolic-ref", "-q", "HEAD"]).unwrap_or_default();
    (head != format!("refs/heads/{}", record.branch))
        .then(|| format!("{wt} is on {head:?}, not on {}", record.branch))
}

/// What keeps the worktree from being clean, with a new commit on top of base.
fn changes(record: &Record) -> Result<Vec<String>, String> {
    let (wt, mut faults) = (&record.worktree, Vec::new());
    let dirty = git(wt, &["status", "--porcelain", "--untracked-files=all"])?;
    if !dirty.is_empty() {
        faults.push(format!(
            "uncommitted changes (commit them, or ignore build output in .gitignore):\n{dirty}"
        ));
    }
    let head = git(wt, &["rev-parse", "HEAD"])?;
    if head == record.base
        || git(wt, &["merge-base", "--is-ancestor", &record.base, &head]).is_err()
    {
        faults.push(format!(
            "HEAD {head} is not a new commit on top of {}",
            record.base
        ));
    }
    Ok(faults)
}

/// Why the engine must not go on in this worktree. It never cleans or resets anything.
fn unusable(record: &Record) -> Result<Option<String>, String> {
    if let Some(reason) = foreign(record) {
        return Ok(Some(reason));
    }
    let faults = changes(record)?;
    Ok((!faults.is_empty()).then(|| faults.join("\n")))
}

fn implement(record: &mut Record, config: &Config, log: &Path) -> Result<(), String> {
    if let Some(reason) = foreign(record) {
        return block(record, reason);
    }
    let limit = match token_limit(record, config, &config.implementer) {
        Ok(limit) => limit,
        Err(error) => return block(record, error),
    };
    let commands = match checks(record) {
        Ok((commands, _)) => commands,
        Err(error) => return block(record, error),
    };
    let feedback = record.feedback.as_ref().map_or(String::new(), |reason| {
        format!("\nThe last attempt was refused. Fix this first:\n{reason}\n")
    });
    let prompt = IMPLEMENT
        .replace("{id}", &record.ticket)
        .replace("{base}", &record.base)
        .replace("{branch}", &record.branch)
        .replace("{checks}", &commands.join("; "))
        .replace("{criteria}", &criteria(record, false))
        .replace("{feedback}", &feedback)
        .replace("{ticket}", &read_ticket(&record.ticket_path)?.0);
    let mut tools: Vec<String> = BASH
        .into_iter()
        .chain(commands.iter().map(String::as_str))
        .map(|c| format!("Bash({c}:*)"))
        .collect();
    tools.extend(["Read", "Edit", "Write", "Grep", "Glob"].map(String::from));
    let run = ai::implement(
        &config.implementer,
        &record.worktree,
        &prompt,
        limit,
        &tools,
        log,
    )?;
    record.ai_runs.push(run.record(&config.implementer));
    if let Some(reason) = run.failure() {
        return block(record, reason);
    }
    let head = git(&record.worktree, &["rev-parse", "HEAD"])?;
    if record.feedback.is_some() && record.head.as_deref() == Some(head.as_str()) {
        record.phase = "check".into();
        let end = tail(&run.text, 300);
        return block(record, format!("the fix made no commit: {end}"));
    }
    // The first `{` where an object with `A1` starts; text after it does not matter.
    let evidence = run.text.match_indices('{').find_map(|(at, _)| {
        let mut values = serde_json::Deserializer::from_str(&run.text[at..]).into_iter::<Value>();
        values
            .next()?
            .ok()
            .filter(|value| value.get("A1").is_some())
    });
    let evidence = evidence.unwrap_or(Value::Null);
    let mut faults = Vec::new();
    let missing: Vec<String> = (1..=record.criteria.len())
        .map(|n| format!("A{n}"))
        .filter(|id| {
            evidence[id]
                .as_str()
                .is_none_or(|text| text.trim().is_empty())
        })
        .collect();
    if !missing.is_empty() {
        faults.push(format!(
            "no evidence for {} in the final JSON object",
            missing.join(", ")
        ));
    }
    faults.extend(changes(record)?);
    if faults.is_empty() {
        (record.head, record.evidence, record.feedback) = (Some(head), evidence, None);
        record.phase = "check".into();
    } else {
        fail(record, faults.join("\n"));
    }
    Ok(())
}

fn check(record: &mut Record, log: &Path) -> Result<(), String> {
    let (commands, seconds) = match checks(record) {
        Ok(found) => found,
        Err(error) => return block(record, error),
    };
    if let Some(reason) = unusable(record)? {
        return block(record, format!("before the checks: {reason}"));
    }
    let head = git(&record.worktree, &["rev-parse", "HEAD"])?;
    let (mut results, mut failure) = (Vec::new(), None);
    for command in &commands {
        let argv = ["sh", "-c", &format!("exec 2>&1\n{command}")];
        let (output, why, outcome) = supervised(&argv, &record.worktree, seconds, log)?;
        results.push(json!({"command": command, "exit": outcome.exit, "seconds": outcome.seconds}));
        if let Some(why) = why {
            let tail = tail(&output, 3000);
            failure = Some(format!(
                "check `{command}` failed ({why}). Output tail:\n{tail}"
            ));
            break;
        }
    }
    record.check = json!({"head": head, "passed": failure.is_none(), "commands": results});
    let moved = git(&record.worktree, &["rev-parse", "HEAD"])? != head;
    let changed = unusable(record)?.or_else(|| moved.then(|| "HEAD moved".into()));
    record.head = Some(head);
    if let Some(reason) = changed {
        return block(record, format!("the checks changed the worktree: {reason}"));
    }
    match failure {
        Some(reason) => fail(record, reason),
        None => record.phase = "review".into(),
    }
    Ok(())
}

fn snapshot(dir: &Path) -> Result<String, String> {
    let head = git(dir, &["rev-parse", "HEAD"])?;
    Ok(head + "\n" + &git(dir, &["status", "--porcelain", "--untracked-files=all"])?)
}

fn review(record: &mut Record, config: &Config, file: &Path, log: &Path) -> Result<(), String> {
    if let Some(reason) = unusable(record)? {
        return block(record, format!("before the review: {reason}"));
    }
    let before = snapshot(&record.worktree)?;
    let head = record.head.clone().unwrap_or_default();
    if !before.starts_with(&format!("{head}\n")) || record.check["head"] != head.as_str() {
        record.phase = "check".into();
        return Ok(());
    }
    let prompt = REVIEW
        .replace("{id}", &record.ticket)
        .replace("{base}", &record.base)
        .replace("{head}", &head)
        .replace("{checks}", &checks(record)?.0.join("; "))
        .replace("{criteria}", &criteria(record, true))
        .replace("{ticket}", &read_ticket(&record.ticket_path)?.0);
    let limit = match token_limit(record, config, &config.reviewer) {
        Ok(limit) => limit,
        Err(error) => return block(record, error),
    };
    let run = ai::review(&config.reviewer, &record.worktree, &prompt, limit, log)?;
    record.ai_runs.push(run.record(&config.reviewer));
    if let Some(reason) = run.failure() {
        return block(record, reason);
    }
    let mut lines = run
        .text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let verdict = lines
        .next()
        .unwrap_or_default()
        .trim_matches(['*', '`'])
        .to_owned();
    let findings: Vec<&str> = lines.filter(|line| item(line)).collect();
    let models: Vec<&String> = run.models.iter().collect();
    record.review =
        json!({"head": head, "verdict": verdict, "findings": findings, "models": models});
    if snapshot(&record.worktree)? != before {
        record.review["verdict"] = json!("void");
        record.blocked =
            Some("review void: HEAD or the working tree changed during the review".into());
    } else if verdict == "PASS" && findings.is_empty() {
        record.phase = "ready".into();
        write_pr(record, file)?;
    } else if verdict == "CHANGES" && !findings.is_empty() {
        fail(record, format!("review findings:\n{}", findings.join("\n")));
    } else {
        record.review["verdict"] = json!("invalid");
        let start: String = run.text.chars().take(300).collect();
        record.blocked = Some(format!(
            "review answer is not PASS alone or CHANGES with findings: {start}"
        ));
    }
    Ok(())
}

fn write_pr(record: &Record, file: &Path) -> Result<(), String> {
    let (_, ticket) = read_ticket(&record.ticket_path)?;
    let title = format!("{}: {}\n", record.ticket, ticket.title);
    let commands = record.check["commands"].as_array().into_iter().flatten();
    let commands = commands.map(|c| {
        format!(
            "- `{}`: exit {}",
            c["command"].as_str().unwrap_or(""),
            c["exit"]
        )
    });
    let findings = record.review["findings"].as_array().into_iter().flatten();
    let findings = findings.filter_map(Value::as_str).map(String::from);
    let body = format!(
        "Ticket: {} {}\n\n## Acceptance\n\n{}\n\n## Checks at {}\n\n{}\n\n## Review\n\nPASS by {} at the same commit.\n{}\n",
        record.ticket,
        ticket.title,
        criteria(record, true),
        record.check["head"].as_str().unwrap_or(""),
        commands.collect::<Vec<_>>().join("\n"),
        record.review["models"],
        findings.collect::<Vec<_>>().join("\n"),
    );
    write_atomic(&file.with_extension("pr-title.txt"), &title)?;
    write_atomic(&file.with_extension("pr-body.md"), &body)
}

/// A list item: `-`, `*`, or a number with `.` or `)`, then a space or the end of the line.
fn item(line: &str) -> bool {
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    let rest = if rest.len() < line.len() {
        rest.strip_prefix(['.', ')'])
    } else {
        rest.strip_prefix(['-', '*'])
    };
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
}

fn tail(text: &str, chars: usize) -> &str {
    &text[text.floor_char_boundary(text.len().saturating_sub(chars))..]
}

/// Runs `argv` under [`ai::supervise`]: its output, and why it failed if it did.
fn supervised(
    argv: &[&str],
    dir: &Path,
    seconds: u64,
    log: &Path,
) -> Result<(String, Option<String>, ai::Outcome), String> {
    let mut output = String::new();
    let argv: Vec<String> = argv.iter().map(|arg| (*arg).to_owned()).collect();
    let outcome = ai::supervise(&argv, dir, &[], seconds, log, |line| {
        output.extend(line.map(|line| format!("{line}\n")));
        None
    })?;
    let failed = outcome.exit != Some(0) || outcome.stopped.is_some();
    let why = failed.then(|| {
        outcome
            .stopped
            .clone()
            .unwrap_or(format!("exit {:?}", outcome.exit))
    });
    Ok((output, why, outcome))
}

/// The one push URL of `remote`: the repository of the push and of every `gh` call.
fn push_url(repo: &Path, remote: &str) -> Result<String, String> {
    let urls = git(repo, &["remote", "get-url", "--push", "--all", remote])?;
    match urls.lines().collect::<Vec<_>>()[..] {
        [url] => Ok(url.to_owned()),
        _ => Err(format!("{remote:?} has no single push URL: {urls:?}")),
    }
}

/// Runs `gh` for the repository at `url`, under the supervisor with a time limit of 120 s.
fn gh(record: &Record, config: &Config, url: &str, args: &[&str]) -> Result<String, String> {
    let repo = if args[0] == "repo" {
        vec![url]
    } else {
        vec!["-R", url]
    };
    let program = ["sh", "-c", GH, "sh", &config.gh];
    let argv = [&program[..], &args[..2], &repo, &args[2..]].concat();
    let (output, why, _) = supervised(&argv, &record.repo, 120, Path::new("/dev/null"))?;
    match why {
        None => Ok(output),
        Some(why) => Err(format!(
            "gh {} {} ({why}): {}",
            args[0],
            args[1],
            tail(output.trim(), 3000)
        )),
    }
}

fn gh_json(record: &Record, config: &Config, url: &str, args: &[&str]) -> Result<Value, String> {
    let output = gh(record, config, url, args)?;
    serde_json::from_str(&output).map_err(|e| format!("gh {}: {e}", args[1]))
}

/// Pushes the reviewed commit and opens the PR, or takes the open PR of the branch.
fn pr(record: &mut Record, config: &Config, file: &Path, log: &Path) -> Result<(), String> {
    if !live(record) {
        record.phase = "check".into();
        return Ok(());
    }
    let found = settings(record).and_then(|s| Ok((s, push_url(&record.repo, &record.remote)?)));
    let (settings, url) = match found {
        Ok(found) => found,
        Err(error) => return block(record, error),
    };
    let visibility = gh_json(
        record,
        config,
        &url,
        &["repo", "view", "--json", "visibility"],
    )?;
    let visibility = &visibility["visibility"];
    if visibility != "PRIVATE" && settings["public"] != true {
        return block(
            record,
            format!(
                "the repository is {visibility}; the PR would publish the ticket and the evidence. \
             Allow it with \"public\": true in .agentctl.json"
            ),
        );
    }
    let head = record.head.clone().unwrap_or_default();
    let refspec = format!("{head}:refs/heads/{}", record.branch);
    let push = [
        "sh",
        "-c",
        "exec 2>&1; exec git push \"$@\"",
        "sh",
        &url,
        &refspec,
    ];
    let seconds = settings["check_seconds"].as_u64().unwrap_or(600);
    let (output, why, _) = supervised(&push, &record.worktree, seconds, log)?;
    if let Some(why) = why {
        let output = tail(&output, 3000);
        return block(record, format!("push refused ({why}):\n{output}"));
    }
    let (branch, base) = (record.branch.clone(), record.base_branch.clone());
    let list = [
        "pr",
        "list",
        "--head",
        &branch,
        "--base",
        &base,
        "--state",
        "open",
        "--json",
        "number,url,headRefOid,isCrossRepository",
    ];
    let ours = |list: Value| {
        let mut prs = list.as_array().cloned().unwrap_or_default().into_iter();
        prs.find(|pr| pr["isCrossRepository"] == false)
            .unwrap_or_default()
    };
    let body = file.with_extension("pr-body.md");
    let body = body.to_string_lossy();
    let mut found = ours(gh_json(record, config, &url, &list)?);
    let open = !found.is_null();
    if !open {
        let title = fs::read_to_string(file.with_extension("pr-title.txt"));
        let title = title.map_err(|e| e.to_string())?;
        let create = [
            "pr",
            "create",
            "--head",
            &branch,
            "--base",
            &base,
            "--title",
            title.trim(),
            "--body-file",
            &body,
        ];
        gh(record, config, &url, &create)?;
        found = ours(gh_json(record, config, &url, &list)?);
    }
    record.pr = json!({"number": found["number"], "url": found["url"]});
    if found["number"].is_null() || found["headRefOid"] != head.as_str() {
        let shown = &found["headRefOid"];
        return block(
            record,
            format!("the PR head is {shown}, not the reviewed commit {head}"),
        );
    }
    if open {
        let number = found["number"].to_string();
        gh(
            record,
            config,
            &url,
            &["pr", "edit", &number, "--body-file", &body],
        )?;
    }
    eprintln!(
        "agentctl: {}: PR {}",
        record.ticket,
        found["url"].as_str().unwrap_or_default()
    );
    record.phase = "ci".into();
    Ok(())
}

/// The PR and its checks in one read, and the workflow runs of its head: a run that has not
/// completed is a pending check, and one that ended without success a failed one. Each check
/// gets a verdict: pass, pending or fail.
fn read_ci(record: &Record, config: &Config, url: &str) -> Result<(Value, Vec<Value>), String> {
    let number = record.pr["number"].to_string();
    let fields = "state,headRefOid,mergeable,baseRefName,statusCheckRollup";
    let pr = gh_json(
        record,
        config,
        url,
        &["pr", "view", &number, "--json", fields],
    )?;
    let head = pr["headRefOid"].as_str().unwrap_or_default();
    let fields = "databaseId,status,conclusion,url";
    let runs = gh_json(
        record,
        config,
        url,
        &[
            "run", "list", "--commit", head, "--limit", "100", "--json", fields,
        ],
    )?;
    if runs.as_array().is_some_and(|runs| runs.len() >= 100) {
        return Err(format!("too many runs to judge at {head}: 100 or more"));
    }
    let rollup = pr["statusCheckRollup"].as_array().into_iter().flatten();
    let mut checks: Vec<Value> = rollup
        .map(|c| {
            let done = c["status"].as_str().is_none_or(|s| s == "COMPLETED");
            let result = c["conclusion"].as_str().filter(|s| !s.is_empty());
            let verdict = match result.or(c["state"].as_str()) {
                _ if !done => "pending",
                Some("SUCCESS" | "NEUTRAL" | "SKIPPED") => "pass",
                Some("PENDING" | "EXPECTED") => "pending",
                _ => "fail",
            };
            let (name, link) = (c.get("name"), c.get("detailsUrl"));
            json!({"name": name.unwrap_or(&c["context"]), "verdict": verdict,
                   "link": link.unwrap_or(&c["targetUrl"])})
        })
        .collect();
    // A run that ended without success may have no check, as on `startup_failure`.
    let runs = runs.as_array().into_iter().flatten();
    checks.extend(runs.filter_map(|r| {
        let verdict = match (r["status"].as_str(), r["conclusion"].as_str()) {
            (Some("completed"), Some("success" | "neutral" | "skipped")) => return None,
            (Some("completed"), _) => "fail",
            _ => "pending",
        };
        let name = format!("run {}", r["databaseId"]);
        Some(json!({"name": name, "verdict": verdict, "link": r["url"]}))
    }));
    Ok((pr, checks))
}

fn named<'a>(checks: &'a [Value], verdict: &str) -> Vec<&'a str> {
    let picked = checks.iter().filter(|c| c["verdict"] == verdict);
    picked.filter_map(|c| c["name"].as_str()).collect()
}

/// Every check passed, and there is one unless CI is off.
fn green(checks: &[Value], off: bool) -> bool {
    checks.iter().all(|c| c["verdict"] == "pass") && (off || !checks.is_empty())
}

/// Waits for the checks of the PR head; no AI runs while it waits. A failure with a log goes to
/// the implementer as a fix. A `gh` error is tried again until the time limit.
fn ci(record: &mut Record, config: &Config) -> Result<(), String> {
    let found = settings(record).and_then(|s| Ok((s, push_url(&record.repo, &record.remote)?)));
    let (off, url) = match found {
        Ok((settings, url)) => (settings["ci"] == false, url),
        Err(error) => return block(record, error),
    };
    let head = record.head.clone().unwrap_or_default();
    let (start, appear) = (Instant::now(), config.ci_seconds.min(120));
    let mut log_errors = (String::new(), 0);
    loop {
        let read = read_ci(record, config, &url);
        let waited = start.elapsed().as_secs();
        match read {
            Err(error) if waited >= config.ci_seconds => return block(record, error),
            Err(error) => eprintln!("agentctl: {}: {error}; trying again", record.ticket),
            Ok((pr, _))
                if pr["state"] != "OPEN"
                    || pr["baseRefName"] != record.base_branch.as_str()
                    || pr["headRefOid"] != head.as_str() =>
            {
                record.phase = "merge".into();
                return Ok(());
            }
            Ok((_, checks)) => {
                record.ci = json!({"head": head, "passed": false, "checks": checks});
                let (pending, failed) = (named(&checks, "pending"), named(&checks, "fail"));
                if green(&checks, off) {
                    record.ci["passed"] = json!(true);
                    record.phase = "merge".into();
                    return Ok(());
                } else if checks.is_empty() && waited >= appear {
                    return block(record, format!("no checks appeared within {appear} s"));
                } else if !checks.is_empty() && pending.is_empty() {
                    let links = checks.iter().filter(|c| c["verdict"] == "fail");
                    let runs: std::collections::BTreeSet<&str> = links
                        .filter_map(|c| {
                            let link = c["link"].as_str()?;
                            link.split("/actions/runs/").nth(1)?.split('/').next()
                        })
                        .collect();
                    let log: Result<String, String> = runs
                        .iter()
                        .map(|id| gh(record, config, &url, &["run", "view", id, "--log-failed"]))
                        .collect();
                    let names = failed.join(", ");
                    // Tried again in this loop, 3 times for the same failure.
                    let tries = log_errors.1 * u32::from(log_errors.0 == names) + 1;
                    match log {
                        Err(error) if tries >= 3 => return block(record, error),
                        Err(error) => {
                            eprintln!("agentctl: {}: {error}; trying again", record.ticket);
                            log_errors = (names, tries);
                        }
                        Ok(log) if log.trim().is_empty() => {
                            return block(
                                record,
                                format!("CI failed without a log (did the job start?): {names}"),
                            );
                        }
                        Ok(log) => {
                            let log = tail(&log, 3000);
                            fail(
                                record,
                                format!("CI failed at {head}: {names}. Log tail:\n{log}"),
                            );
                            return Ok(());
                        }
                    }
                } else if waited >= config.ci_seconds {
                    let limit = config.ci_seconds;
                    let names = pending.join(", ");
                    return block(record, format!("CI did not finish in {limit} s: {names}"));
                }
            }
        }
        sleep(Duration::from_secs(config.poll_seconds));
    }
}

/// The PR in phase merge, read as in phase ci: `mergeable`, `computing` while GitHub has not
/// computed that, `waiting for merge` with a note when it conflicts, `ci` when its checks are no
/// longer green, `merged` at the reviewed commit into the recorded base, or `blocked` with the
/// reason.
fn pr_state(record: &Record, config: &Config) -> Result<(&'static str, Option<String>), String> {
    let off = settings(record)?["ci"] == false;
    let url = push_url(&record.repo, &record.remote)?;
    let (pr, checks) = read_ci(record, config, &url)?;
    let head = record.head.as_deref().unwrap_or_default();
    let (at, base) = (&pr["headRefOid"], &pr["baseRefName"]);
    let blocked = |reason: String| ("blocked", Some(reason));
    Ok(match (pr["state"].as_str(), at == head) {
        (Some("OPEN"), false) => blocked(format!(
            "the PR head moved to {at}; reviewed: {head}; bring that commit into the worktree, \
             then run `agentctl retry {}`",
            record.ticket
        )),
        (Some("OPEN"), _) if base != record.base_branch.as_str() => blocked(format!(
            "the PR base is {base}, not the recorded base {}",
            record.base_branch
        )),
        (Some("OPEN"), _) if !green(&checks, off) => {
            let names = [named(&checks, "pending"), named(&checks, "fail")].concat();
            let note = format!("the checks are no longer green: {}", names.join(", "));
            ("ci", Some(note))
        }
        (Some("OPEN"), _) => match pr["mergeable"].as_str() {
            Some("MERGEABLE") => ("mergeable", None),
            Some("CONFLICTING") => (
                "waiting for merge",
                Some("the PR conflicts with its base".into()),
            ),
            _ => (
                "computing",
                Some("GitHub has not computed whether the PR can merge".into()),
            ),
        },
        (Some("MERGED"), false) => blocked(format!(
            "the PR was merged at {at}, not at the reviewed commit {head}; nothing closed"
        )),
        (Some("MERGED"), _) if base != record.base_branch.as_str() => blocked(format!(
            "the PR was merged into {base}, not into {}; nothing closed",
            record.base_branch
        )),
        (Some("MERGED"), _) => ("merged", None),
        _ => blocked(format!("the PR is {}, not merged", pr["state"])),
    })
}

/// `gh pr merge` at the reviewed head, then the PR read again: its state decides, not the exit
/// code. Merged: close. Still open: `blocked` with the answer of `gh`. No merge, `blocked`, when
/// the ticket cannot be read, is `completed` or `canceled`, or its items changed since start.
fn merge(record: &mut Record, config: &Config, way: &str) -> Result<(), String> {
    let stop = match read_ticket(&record.ticket_path) {
        Err(error) => Some(error),
        Ok((_, t)) if ["completed", "canceled"].contains(&t.state.as_str()) => {
            Some(format!("the ticket is {}", t.state))
        }
        Ok((_, t)) if t.criteria != record.criteria => Some(CHANGED.to_owned()),
        Ok(_) => None,
    };
    if let Some(reason) = stop {
        let id = &record.ticket;
        let way = format!("set the ticket back, then `agentctl run {id}`");
        return block(record, format!("{reason}; the PR is not merged; {way}"));
    }
    let url = push_url(&record.repo, &record.remote)?;
    let (number, head) = (record.pr["number"].to_string(), record.head.clone());
    let (flag, head) = (format!("--{way}"), head.unwrap_or_default());
    eprintln!("agentctl: {}: gh pr merge {number} {flag}", record.ticket);
    let args = ["pr", "merge", &number, &flag, "--match-head-commit", &head];
    let answer = gh(record, config, &url, &args).unwrap_or_else(|error| error);
    match pr_state(record, config)? {
        ("merged", _) => close(record),
        ("blocked", reason) => {
            record.blocked = reason;
            Ok(())
        }
        _ => block(
            record,
            format!("the PR is still open after `gh pr merge`: {answer}"),
        ),
    }
}

/// After the merge: ticket `completed` unless a person canceled it or changed its items, the
/// worktree removed when it is ours, at the merged head and clean (ignored files go with it), the
/// local branch deleted when its tip is the merged head. Each step is safe to repeat; the remote
/// branch stays.
fn close(record: &mut Record) -> Result<(), String> {
    let (_, ticket) = read_ticket(&record.ticket_path)?;
    let id = &record.ticket;
    if ticket.state == "canceled" {
        eprintln!("agentctl: {id}: the ticket is canceled; its file is left as it is");
    } else if ticket.criteria != record.criteria {
        eprintln!(
            "agentctl: {id}: {CHANGED}; the ticket file is left as it is; put the new items in a new ticket"
        );
    } else if ticket.state != "completed" {
        set_state(&record.ticket_path, "completed")?;
    }
    if record.worktree.exists() {
        let now = git(&record.worktree, &["rev-parse", "HEAD"]).ok();
        let status = ["status", "--porcelain", "--untracked-files=all"];
        let kept = foreign(record)
            .or_else(|| {
                (now != record.head).then(|| format!("its HEAD {now:?} is not the merged commit"))
            })
            .or_else(|| match git(&record.worktree, &status) {
                Ok(dirty) if dirty.is_empty() => None,
                Ok(dirty) => Some(format!("uncommitted changes:\n{dirty}")),
                Err(error) => Some(error),
            });
        if let Some(reason) = kept {
            return block(record, format!("the worktree is kept: {reason}"));
        }
        let worktree = record.worktree.to_string_lossy();
        git(&record.repo, &["worktree", "remove", &worktree])?;
    }
    let (branch, head) = (
        format!("refs/heads/{}", record.branch),
        record.head.clone().unwrap_or_default(),
    );
    if let Ok(tip) = git(&record.repo, &["rev-parse", "--verify", "-q", &branch]) {
        if tip != head {
            return block(
                record,
                format!("{branch} is kept: its tip {tip} is not the merged {head}"),
            );
        }
        // Git refuses while a worktree uses the branch; a squash merge refuses `branch -d`.
        if let Err(error) = git(&record.repo, &["branch", "-D", &record.branch]) {
            return block(record, error);
        }
    }
    record.phase = "done".into();
    Ok(())
}
