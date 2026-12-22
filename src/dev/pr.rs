//! The PR stage after an owner approval: push the approved revision, open one PR, read its
//! state. Nothing here can force-push, push the default branch or merge.

use super::{Position, Result, Workspace, refuse};
use serde_json::{Value, json};
use std::process::Command;

const REMOTE: &str = "origin";
const FIELDS: &str = "number,url,state,isCrossRepository,headRefOid,statusCheckRollup,\
reviewDecision,mergeable,mergeCommit";

pub(super) fn open(workspace: &mut Workspace, revision: &str) -> Result<Value> {
    let _lock = workspace.lock()?;
    let state = workspace.state()?;
    let facts = workspace.facts()?;
    if revision != facts.head {
        return refuse(
            "wrong_revision",
            "Give the full revision of the current HEAD.",
        );
    }
    if !facts.clean {
        return refuse(
            "dirty_worktree",
            "The worktree has changes. Nothing was pushed.",
        );
    }
    // Also proves the branch, the current evidence and an approval of exactly this revision.
    if !matches!(state.position(workspace, &facts), Position::OwnerMerge) {
        return refuse(
            "not_approved",
            "The owner approves this revision first. See: agentctl dev status",
        );
    }
    let branch = state.branch.as_str();
    let repo = repository(workspace)?;
    let base = default_branch(workspace)?;
    if branch == base {
        return refuse("default_branch", "The work branch is the default branch.");
    }
    let Some(prs) = list(workspace, &repo, branch) else {
        return refuse("pr_unknown", "The PR lookup failed. Nothing was pushed.");
    };
    let found = pick(&prs, Some(revision));
    if let Some(done) = found.filter(|pr| pr["state"] != "OPEN") {
        return Ok(answer(done, false, revision, branch, &base));
    }
    let refspec = format!("{revision}:refs/heads/{branch}");
    if let Err(reason) = run(workspace, "git", &["push", "--porcelain", REMOTE, &refspec]) {
        return refuse(
            "push_rejected",
            format!("The push failed and nothing was forced: {reason}"),
        );
    }
    if let Some(pr) = found {
        return Ok(answer(pr, false, revision, branch, &base));
    }
    let title = format!("--title={}", state.epic.title);
    let body = format!(
        "--body=Approved revision: {revision}\n\nThe local integration check passed at this \
         revision, and the owner approved it with `agentctl dev approve`."
    );
    let create = [
        "pr", "create", "--base", &base, "--head", branch, &title, &body, "-R", &repo,
    ];
    let Ok(url) = run(workspace, "gh", &create) else {
        return refuse(
            "pr_unknown",
            "The PR may or may not exist. Run the same command again: it looks up first.",
        );
    };
    let url = url.trim().lines().last().unwrap_or_default();
    let number = url.rsplit('/').next().and_then(|n| n.parse::<u64>().ok());
    let pr = json!({"number": number, "url": url, "state": "OPEN"});
    Ok(answer(&pr, true, revision, branch, &base))
}

pub(super) fn status(workspace: &mut Workspace) -> Result<Value> {
    let state = workspace.state()?;
    let repo = repository(workspace)?;
    let approved = state.approval.as_ref().map(|a| a.revision.as_str());
    let next = |action: &str, reason: &str| json!({"action": action, "reason": reason});
    let unknown = |next: Value| {
        json!({
            "pr": null, "approved_revision": approved, "head": null, "head_approved": false,
            "ci": "unknown", "review": "unknown", "mergeable": "unknown", "merge_commit": null,
            "next": next
        })
    };
    let Some(prs) = list(workspace, &repo, &state.branch) else {
        return Ok(unknown(next("recheck", "lookup_failed")));
    };
    let Some(pr) = pick(&prs, approved) else {
        let mut action = next("await_approval", "no_pr");
        let head = workspace.git_ok(&["rev-parse", "--verify", "HEAD"])?;
        if let Some(revision) = approved.filter(|revision| *revision == head.trim()) {
            action = next("open_pr", "no_pr");
            action["then"] = json!(format!("agentctl dev pr open {revision}"));
        }
        return Ok(unknown(action));
    };
    let head = pr["headRefOid"].as_str();
    let head_approved = head.is_some() && head == approved;
    let ci = ci(&pr["statusCheckRollup"]);
    let review = match &pr["reviewDecision"] {
        Value::Null => "none",
        value => match value.as_str() {
            Some("") => "none",
            Some("APPROVED") => "approved",
            Some("CHANGES_REQUESTED") => "changes_requested",
            Some("REVIEW_REQUIRED") => "required",
            _ => "unknown",
        },
    };
    let mergeable = match pr["mergeable"].as_str() {
        Some("MERGEABLE") => "yes",
        Some("CONFLICTING") => "no",
        _ => "unknown",
    };
    let next = match pr["state"].as_str() {
        Some("MERGED") => {
            let mut action = next("merged", "approved_head");
            action["then"] = json!(format!(
                "agentctl dev finish {}",
                approved.unwrap_or_default()
            ));
            action
        }
        Some("CLOSED") => next("closed", "owner_decides"),
        _ if !head_approved => next("reapprove", "head_not_approved"),
        _ if ci == "failed" => next("fix_needed", "ci_failed"),
        _ if review == "changes_requested" => next("fix_needed", "changes_requested"),
        _ if mergeable == "no" => next("fix_needed", "conflict"),
        _ if ci == "unknown" => next("recheck", "ci_unknown"),
        _ if review == "unknown" => next("recheck", "review_unknown"),
        _ if mergeable == "unknown" => next("recheck", "mergeable_unknown"),
        _ if ci == "pending" => next("wait_ci", "ci_pending"),
        _ if review == "required" => next("await_review", "review_required"),
        Some("OPEN") => next("owner_merge", "ready"),
        _ => next("recheck", "state_unknown"),
    };
    Ok(json!({
        "pr": summary(pr), "approved_revision": approved, "head": head,
        "head_approved": head_approved, "ci": ci, "review": review, "mergeable": mergeable,
        "merge_commit": pr["mergeCommit"]["oid"], "next": next
    }))
}

/// One result for all checks. A known failure wins; anything unread is never a pass.
fn ci(rollup: &Value) -> &'static str {
    let Some(checks) = rollup.as_array() else {
        return "unknown";
    };
    let results: Vec<&str> = checks
        .iter()
        .map(|check| {
            let field = |name: &str| check[name].as_str();
            match (field("state"), field("status"), field("conclusion")) {
                (Some("SUCCESS"), ..) => "passed",
                (Some("PENDING" | "EXPECTED"), ..) => "pending",
                (Some("FAILURE" | "ERROR"), ..) => "failed",
                (Some(_), ..) => "unknown",
                (None, Some("COMPLETED"), Some("SUCCESS" | "NEUTRAL" | "SKIPPED")) => "passed",
                (
                    None,
                    Some("COMPLETED"),
                    Some(
                        "FAILURE" | "CANCELLED" | "TIMED_OUT" | "ACTION_REQUIRED"
                        | "STARTUP_FAILURE" | "STALE",
                    ),
                ) => "failed",
                (None, Some("COMPLETED"), _) => "unknown",
                (None, Some(_), _) => "pending",
                _ => "unknown",
            }
        })
        .collect();
    ["failed", "unknown", "pending", "passed"]
        .into_iter()
        .find(|result| results.contains(result))
        .unwrap_or("none")
}

/// The one rule of `pr open` and `pr status`: the open PR, else a merged or closed PR whose head
/// is `revision`. `None`: the approved revision needs a new PR.
fn pick<'a>(prs: &'a [Value], revision: Option<&str>) -> Option<&'a Value> {
    prs.iter().find(|pr| pr["state"] == "OPEN").or_else(|| {
        let revision = revision?;
        prs.iter().find(|pr| pr["headRefOid"] == revision)
    })
}

/// The PRs of `repo` with `branch` as head, newest first. `None` if the lookup failed.
fn list(workspace: &Workspace, repo: &str, branch: &str) -> Option<Vec<Value>> {
    let args = [
        "pr", "list", "--head", branch, "--state", "all", "--json", FIELDS, "-R", repo,
    ];
    let prs: Vec<Value> = serde_json::from_str(&run(workspace, "gh", &args).ok()?).ok()?;
    // A fork can use the same branch name. Its PR is not this one.
    Some(
        prs.into_iter()
            .filter(|pr| pr["isCrossRepository"] != true)
            .collect(),
    )
}

/// `HOST/OWNER/REPO` of `origin`, which every `gh` call names. Every URL that a push to `origin`
/// uses, after `pushurl`, `insteadOf` and `pushInsteadOf`, must lead to the same repository.
fn repository(workspace: &Workspace) -> Result<String> {
    let urls = |args: &[&str]| -> Vec<Option<String>> {
        let output = run(workspace, "git", args).unwrap_or_default();
        output.lines().map(parse).collect()
    };
    let Some(Some(repo)) = urls(&["remote", "get-url", REMOTE]).into_iter().next() else {
        return refuse(
            "remote_unknown",
            "The GitHub repository of origin is unknown.",
        );
    };
    let pushes = urls(&["remote", "get-url", "--push", "--all", REMOTE]);
    if pushes.is_empty() || pushes.iter().any(|push| push.as_ref() != Some(&repo)) {
        return refuse(
            "remote_mismatch",
            format!("A push to origin goes elsewhere than {repo}."),
        );
    }
    Ok(repo)
}

/// `host/owner/repo` in lower case from an https, ssh or scp-like URL; `None` for anything else.
fn parse(url: &str) -> Option<String> {
    let (host, path) = match url.split_once("://") {
        Some(("https" | "ssh", rest)) => rest.split_once('/')?,
        Some(_) => return None,
        None => url
            .split_once(':')
            .filter(|(host, _)| !host.contains('/'))?,
    };
    let host = host.rsplit('@').next()?.split(':').next()?;
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let names = [host].into_iter().chain(path.split('/'));
    let valid = |name: &&str| {
        !name.is_empty()
            && !matches!(*name, "." | "..")
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    let names: Vec<&str> = names.take_while(valid).collect();
    (names.len() == 3 && path.split('/').count() == 2).then(|| names.join("/").to_ascii_lowercase())
}

pub(super) fn default_branch(workspace: &Workspace) -> Result<String> {
    let found = run(workspace, "git", &["ls-remote", "--symref", REMOTE, "HEAD"])
        .ok()
        .and_then(|output| {
            output.lines().find_map(|line| {
                let rest = line.strip_prefix("ref: refs/heads/")?;
                Some(rest.strip_suffix("\tHEAD")?.to_owned())
            })
        });
    match found {
        Some(branch) => Ok(branch),
        None => refuse(
            "remote_unknown",
            "The default branch of origin is unknown. Nothing was pushed.",
        ),
    }
}

/// Standard output, or the last line of the error. No command may prompt for input.
fn run(workspace: &Workspace, program: &str, args: &[&str]) -> std::result::Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .current_dir(&workspace.root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
        .env_remove("GH_REPO")
        .output()
        .map_err(|error| error.to_string())?;
    match output.status.success() {
        true => Ok(String::from_utf8_lossy(&output.stdout).into_owned()),
        false => Err(String::from_utf8_lossy(&output.stderr)
            .lines()
            .last()
            .unwrap_or_default()
            .to_owned()),
    }
}

fn summary(pr: &Value) -> Value {
    json!({"number": pr["number"], "url": pr["url"], "state": pr["state"]})
}

fn answer(pr: &Value, created: bool, revision: &str, branch: &str, base: &str) -> Value {
    json!({"created": created, "pr": summary(pr), "revision": revision, "branch": branch, "base": base})
}
