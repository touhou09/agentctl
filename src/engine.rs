//! `agentctl run` and `agentctl status`: one ticket from start to ready. See docs/engine.md.

use crate::ai::{self, Agent};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

const MAX_FIXES: u32 = 3;
const FIX_LIMIT: &str = "fix limit reached";
const ACCEPTANCE: [&str; 4] = ["Acceptance", "인수 조건", "완료 조건", "확인 방법"];
const IMPLEMENT: &str = include_str!("../prompts/implement.md");
const REVIEW: &str = include_str!("../prompts/review.md");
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
}

#[derive(Deserialize)]
struct Config {
    tickets: String,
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
    finish(drive(arg))
}

pub fn status(arg: &str) -> i32 {
    finish(record_file(arg).and_then(|file| {
        let text = fs::read_to_string(&file).map_err(|_| format!("no run for {arg}"))?;
        serde_json::from_str(&text).map_err(|e| e.to_string())
    }))
}

fn finish(record: Result<Record, String>) -> i32 {
    match record {
        Ok(record) => {
            let view = view(&record);
            println!(
                "{}",
                serde_json::to_string_pretty(&view).unwrap_or_default()
            );
            i32::from(view["state"] != "ready")
        }
        Err(error) => {
            eprintln!("agentctl: {error}");
            1
        }
    }
}

/// The record with `state`: the phase, or `blocked`, or `stale` for a ready record whose
/// commit is no longer `HEAD`.
fn view(record: &Record) -> Value {
    let mut view = serde_json::to_value(record).unwrap_or_default();
    let now = git(&record.worktree, &["rev-parse", "HEAD"]).ok();
    view["state"] = json!(match (&record.blocked, record.phase.as_str()) {
        (Some(_), _) => "blocked",
        (None, "ready") if now.is_some() && now == record.head => "ready",
        (None, "ready") => "stale",
        (None, phase) => phase,
    });
    view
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

fn write_atomic(path: &Path, text: &str) -> Result<(), String> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, text)
        .and_then(|()| fs::rename(&temporary, path))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

fn config() -> Result<Config, String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let path = std::env::var("AGENTCTL_ENGINE_CONFIG")
        .unwrap_or_else(|_| format!("{home}/.config/agentctl/engine.json"));
    let mut config = json!({"tickets": "~/tickets", "max_ticket_tokens": 6_000_000,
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
        serde_json::from_str::<String>(value).unwrap_or_else(|_| value.to_owned())
    };
    // ponytail: no nested lists or fenced-code rules; the old adapter in git history has them.
    let (mut inside, mut fenced, mut criteria) = (false, false, Vec::new());
    for line in body.lines() {
        if line.starts_with("```") || line.starts_with("~~~") {
            fenced = !fenced;
        } else if fenced {
        } else if let Some(heading) = line.strip_prefix("## ") {
            inside = ACCEPTANCE.iter().any(|name| heading.contains(name));
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            let item = ["[ ] ", "[x] ", "[X] "]
                .iter()
                .fold(item, |i, b| i.strip_prefix(b).unwrap_or(i));
            if inside && !item.trim().is_empty() {
                criteria.push(item.trim().to_owned());
            }
        }
    }
    let ticket = Ticket {
        state: field("state"),
        title: field("title"),
        criteria,
    };
    Ok((text, ticket))
}

/// Sets the `state` line of the frontmatter, and keeps every other byte.
fn set_started(path: &Path) -> Result<(), String> {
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
    lines.push("state: \"started\"");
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
    if ["completed", "canceled"].contains(&ticket.state.as_str()) {
        return Err(format!("{id} is {}", ticket.state));
    }
    if ticket.criteria.is_empty() {
        return Err(format!("{id} has no list under an acceptance heading"));
    }
    let repo = PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?);
    let base = git(&repo, &["rev-parse", "HEAD"])?;
    if let Ok(behind) = git(&repo, &["rev-list", "--count", "HEAD..@{upstream}"])
        && behind != "0"
    {
        return Err(format!(
            "HEAD is {behind} commits behind its upstream; update it first"
        ));
    }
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
    eprintln!(
        "agentctl: {id}: base {base}, branch {branch}, worktree {}",
        worktree.display()
    );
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
    })
}

fn drive(arg: &str) -> Result<Record, String> {
    let file = record_file(arg)?;
    let lock = File::create(file.with_extension("lock")).map_err(|e| e.to_string())?;
    lock.try_lock()
        .map_err(|_| format!("{arg} is already running"))?;
    let config = config()?;
    let mut record = match fs::read_to_string(&file) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?,
        Err(_) => new_record(&config, arg, &ticket_id(arg)?)?,
    };
    match &record.blocked {
        Some(reason) if reason.starts_with(FIX_LIMIT) => return Ok(record),
        _ => record.blocked = None,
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
            _ if view(&record)["state"] == "ready" => return Ok(record),
            _ => record.phase = "check".into(),
        }
    }
}

fn start(record: &mut Record) -> Result<(), String> {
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
    set_started(&record.ticket_path)?;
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
        record.blocked = Some(format!("{FIX_LIMIT} ({MAX_FIXES}): {reason}"));
    } else {
        record.fixes += 1;
        record.phase = "implement".into();
        record.feedback = Some(reason);
    }
}

fn checks(record: &Record) -> Result<(Vec<String>, u64), String> {
    let text = git(
        &record.repo,
        &["show", &format!("{}:.agentctl.json", record.base)],
    )
    .map_err(|_| format!("no .agentctl.json at the base commit {}", record.base))?;
    let config: Value = serde_json::from_str(&text).map_err(|e| format!(".agentctl.json: {e}"))?;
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

/// The token limit of the next AI run: its own, or what is left of the ticket's budget.
fn token_limit(record: &Record, config: &Config, agent: &Agent) -> u64 {
    let used: u64 = record
        .ai_runs
        .iter()
        .filter_map(|r| r["tokens"]["total"].as_u64())
        .sum();
    agent
        .max_tokens
        .min(config.max_ticket_tokens.saturating_sub(used))
}

fn implement(record: &mut Record, config: &Config, log: &Path) -> Result<(), String> {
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
    let limit = token_limit(record, config, &config.implementer);
    let run = ai::implement(
        &config.implementer,
        &record.worktree,
        &prompt,
        limit,
        &tools,
        log,
    )?;
    record.ai_runs.push(run.record(&config.implementer));
    if let Some(reason) = run.outcome.stopped {
        return block(record, format!("implement stopped: {reason}"));
    }
    let evidence = run.text.rfind('}').and_then(|end| {
        let start = run.text[..end].rfind("{\"")?;
        serde_json::from_str::<Value>(&run.text[start..=end]).ok()
    });
    let evidence = evidence.unwrap_or(Value::Null);
    let wt = &record.worktree;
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
    let dirty = git(wt, &["status", "--porcelain", "--untracked-files=all"])?;
    if !dirty.is_empty() {
        faults.push(format!("uncommitted changes:\n{dirty}"));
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
    let head = git(&record.worktree, &["rev-parse", "HEAD"])?;
    let (mut results, mut failure) = (Vec::new(), None);
    for command in &commands {
        let mut output = String::new();
        let argv = ["sh", "-c", &format!("exec 2>&1\n{command}")].map(String::from);
        let outcome = ai::supervise(&argv, &record.worktree, seconds, log, |line| {
            output.extend(line.map(|line| format!("{line}\n")));
            None
        })?;
        results.push(json!({"command": command, "exit": outcome.exit, "seconds": outcome.seconds}));
        if outcome.exit != Some(0) || outcome.stopped.is_some() {
            let tail = &output[output.floor_char_boundary(output.len().saturating_sub(3000))..];
            let why = outcome
                .stopped
                .unwrap_or(format!("exit {:?}", outcome.exit));
            failure = Some(format!(
                "check `{command}` failed ({why}). Output tail:\n{tail}"
            ));
            break;
        }
    }
    record.check = json!({"head": head, "passed": failure.is_none(), "commands": results});
    record.head = Some(head);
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
    let limit = token_limit(record, config, &config.reviewer);
    let run = ai::review(&config.reviewer, &record.worktree, &prompt, limit, log)?;
    record.ai_runs.push(run.record(&config.reviewer));
    if let Some(reason) = run.outcome.stopped {
        return block(record, format!("review stopped: {reason}"));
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
    let findings: Vec<&str> = lines.filter(|line| line.starts_with("- ")).collect();
    let models: Vec<&String> = run.models.iter().collect();
    record.review =
        json!({"head": head, "verdict": verdict, "findings": findings, "models": models});
    if snapshot(&record.worktree)? != before {
        record.review["verdict"] = json!("void");
        record.blocked =
            Some("review void: HEAD or the working tree changed during the review".into());
    } else if verdict == "PASS" {
        record.phase = "ready".into();
        write_pr(record, file)?;
    } else if verdict == "CHANGES" && !findings.is_empty() {
        fail(record, format!("review findings:\n{}", findings.join("\n")));
    } else {
        record.review["verdict"] = json!("invalid");
        let start: String = run.text.chars().take(300).collect();
        record.blocked = Some(format!(
            "review answer has no PASS or CHANGES with findings: {start}"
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
