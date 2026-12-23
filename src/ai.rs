//! Runs a child process under a supervisor, and reads the output of `claude` and `codex`.

use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::thread;
use std::time::{Duration, Instant};

/// Starts the command in its own process group, with stdin from /dev/null. Stops the group on
/// INT, TERM or HUP, when the command ends (so nothing it started stays), and when the engine
/// dies (its parent changes). A stop also reaches live descendants in other groups, found by
/// parent PID. Its own stdin is the run's lock, which it holds until it exits.
const SUPERVISOR: &str = r#"
use POSIX ":sys_wait_h";
my $parent = getppid;
defined(my $pid = fork) or die "fork: $!";
if (!$pid) { open STDIN, "<", "/dev/null"; setpgrp(0, 0); exec @ARGV or exit 127 }
setpgrp($pid, $pid);
sub tree {
  my %kids; my @all = ($pid);
  for (`ps -axo pid=,ppid=`) { my ($p, $pp) = split; push @{$kids{$pp}}, $p }
  for (my $i = 0; $i < @all; $i++) { push @all, @{$kids{$all[$i]} || []} }
  @all
}
sub stop {
  my @tree = tree();
  kill "TERM", -$pid, @tree; select(undef, undef, undef, 0.5); kill "KILL", -$pid, @tree; exit 143
}
$SIG{$_} = \&stop for qw(INT TERM HUP);
$SIG{CHLD} = sub {}; # wakes the select below when the command ends
while (1) {
  if (waitpid($pid, WNOHANG) == $pid) {
    my $status = $?;
    kill "KILL", -$pid;
    exit($status & 127 ? 128 + ($status & 127) : $status >> 8);
  }
  stop() if getppid != $parent;
  select(undef, undef, undef, 0.2);
}
"#;

/// Variables that would connect a child to the session that started the engine.
const SESSION_VARS: [&str; 9] = [
    "ORCA_",
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION",
    "CLAUDE_CODE_CHILD",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_MESSAGING",
    "CLAUDE_CODE_PLUGIN",
    "CLAUDE_PLUGIN",
    "CODEX_COMPANION",
];

const TICK: Duration = Duration::from_millis(200);

/// The lock of the running ticket. Each supervisor gets a copy as stdin.
pub static LOCK: OnceLock<File> = OnceLock::new();

#[derive(Deserialize, Clone)]
pub struct Agent {
    pub command: String,
    pub model: String,
    pub max_tokens: u64,
    pub max_seconds: u64,
}

/// What one supervised process did.
pub struct Outcome {
    pub exit: Option<i32>,
    pub stopped: Option<String>,
    pub seconds: f64,
}

/// Runs `argv` in `dir`, with `env` added. Each stdout line, and `None` on each quiet tick, goes
/// to `watch`; a reason from it stops the process group, like passing `max_seconds`.
pub fn supervise(
    argv: &[String],
    dir: &Path,
    env: &[(&str, &Path)],
    max_seconds: u64,
    log: &Path,
    mut watch: impl FnMut(Option<&str>) -> Option<String>,
) -> Result<Outcome, String> {
    let mut log = File::options().create(true).append(true).open(log);
    let stderr = log
        .as_ref()
        .map_or(Ok(Stdio::null()), |f| f.try_clone().map(Stdio::from));
    let mut command = Command::new("perl");
    command
        .args(["-e", SUPERVISOR, "--"])
        .args(argv)
        .envs(env.iter().copied())
        .current_dir(dir);
    for (key, _) in std::env::vars_os() {
        let key = key.to_string_lossy().into_owned();
        if SESSION_VARS.iter().any(|prefix| key.starts_with(prefix)) {
            command.env_remove(key);
        }
    }
    let lock = LOCK.get().and_then(|lock| lock.try_clone().ok());
    let spawned = command
        .stdin(lock.map_or_else(Stdio::null, Stdio::from))
        .stdout(Stdio::piped())
        .stderr(stderr.map_err(|e| e.to_string())?)
        .spawn();
    let mut child = spawned.map_err(|e| format!("cannot start {}: {e}", argv[0]))?;
    let stdout = child.stdout.take().expect("piped");
    let (send, lines) = channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if send.send(line).is_err() {
                break;
            }
        }
    });
    let start = Instant::now();
    let (mut open, mut stopped) = (true, None);
    let status = loop {
        let line = if open {
            match lines.recv_timeout(TICK) {
                Ok(line) => Some(line),
                Err(RecvTimeoutError::Disconnected) => {
                    open = false;
                    None
                }
                Err(RecvTimeoutError::Timeout) => None,
            }
        } else {
            thread::sleep(TICK);
            None
        };
        if let (Some(line), Ok(log)) = (&line, &mut log) {
            let _ = writeln!(log, "{line}");
        }
        stopped = stopped.or_else(|| watch(line.as_deref()));
        if start.elapsed() > Duration::from_secs(max_seconds) {
            stopped = stopped.or(Some(format!("time limit of {max_seconds} s")));
        }
        if stopped.is_some() {
            let _ = Command::new("kill")
                .args(["-TERM", &child.id().to_string()])
                .status();
            break child.wait();
        }
        if !open && let Some(status) = child.try_wait().transpose() {
            break status;
        }
    };
    Ok(Outcome {
        exit: status.map_err(|e| e.to_string())?.code(),
        stopped,
        seconds: (start.elapsed().as_secs_f64() * 10.0).round() / 10.0,
    })
}

/// One AI run as the record keeps it, and the text of its last answer or error.
pub struct Run {
    pub role: &'static str,
    pub text: String,
    pub models: BTreeSet<String>,
    /// Null when unknown.
    pub tokens: Value,
    /// The CLI's normal end event arrived.
    pub done: bool,
    pub outcome: Outcome,
}

impl Run {
    pub fn record(&self, agent: &Agent) -> Value {
        json!({"role": self.role, "requested_model": agent.model, "models": self.models,
               "tokens": self.tokens, "seconds": self.outcome.seconds, "done": self.done,
               "exit": self.outcome.exit, "stopped": self.outcome.stopped})
    }

    /// Why the answer does not count: the engine stopped the run, or the run did not end well.
    pub fn failure(&self) -> Option<String> {
        if let Some(reason) = &self.outcome.stopped {
            return Some(format!("{} stopped: {reason}", self.role));
        }
        let start: String = self.text.chars().take(300).collect();
        (self.outcome.exit != Some(0) || !self.done).then(|| {
            let exit = self.outcome.exit;
            format!(
                "{} failed (exit {exit:?}, end event: {}): {start}",
                self.role, self.done
            )
        })
    }
}

fn number(value: &Value, key: &str) -> u64 {
    value[key].as_u64().unwrap_or(0)
}

/// `claude -p` with no MCP server, plugin, skill or user setting, allowed only `tools`.
pub fn implement(
    agent: &Agent,
    dir: &Path,
    prompt: &str,
    limit: u64,
    tools: &[String],
    log: &Path,
) -> Result<Run, String> {
    let mut argv: Vec<String> = [
        agent.command.as_str(),
        "-p",
        prompt,
        "--model",
        &agent.model,
        "--output-format",
        "stream-json",
        "--verbose",
        "--strict-mcp-config",
        "--setting-sources",
        "project,local",
        "--disable-slash-commands",
        "--tools",
        "Bash,Read,Edit,Write,Grep,Glob",
        "--permission-mode",
        "acceptEdits",
        "--allowedTools",
    ]
    .map(String::from)
    .into();
    argv.extend(tools.iter().cloned());
    // The usage of each message, by message ID: a message repeats as its content streams.
    let (mut usage, mut models, mut text) = (Map::new(), BTreeSet::new(), String::new());
    let mut done = false;
    let keys = [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
        "output_tokens",
    ];
    let total = |usage: &Map<String, Value>| -> u64 {
        usage
            .values()
            .map(|u| keys.iter().map(|k| number(u, k)).sum::<u64>())
            .sum()
    };
    let outcome = supervise(&argv, dir, &[], agent.max_seconds, log, |line| {
        let event: Value = serde_json::from_str(line?).ok()?;
        let message = &event["message"];
        match event["type"].as_str() {
            Some("assistant") => {
                if let Some(model) = message["model"].as_str() {
                    models.insert(model.to_owned());
                }
                if let Some(id) = message["id"].as_str() {
                    usage.insert(id.to_owned(), message["usage"].clone());
                }
            }
            Some("result") => {
                text = event["result"].as_str().unwrap_or_default().to_owned();
                done = event["is_error"] == false;
                // The streamed usage of a message can stop before its last output token.
                if let Some(used) = event["modelUsage"].as_object() {
                    models.extend(used.keys().cloned());
                    let names = [
                        "inputTokens",
                        "cacheCreationInputTokens",
                        "cacheReadInputTokens",
                        "outputTokens",
                    ];
                    usage = used
                        .iter()
                        .map(|(model, u)| {
                            (
                                model.clone(),
                                keys.iter()
                                    .zip(names)
                                    .map(|(k, n)| (k.to_string(), u[n].clone()))
                                    .collect(),
                            )
                        })
                        .collect();
                }
            }
            _ => (),
        }
        let total = total(&usage);
        (total > limit).then(|| format!("token limit of {limit} (used {total})"))
    })?;
    let sum = |key: &str| usage.values().map(|u| number(u, key)).sum::<u64>();
    let tokens = json!({"input": sum(keys[0]), "cache_write": sum(keys[1]),
        "cache_read": sum(keys[2]), "output": sum(keys[3]), "total": total(&usage)});
    Ok(Run {
        role: "implement",
        text,
        models,
        tokens,
        done,
        outcome,
    })
}

/// `codex exec` in a read-only sandbox, without the user's configuration: an MCP server from it
/// can write into the worktree outside the sandbox. Its `CODEX_HOME` is the engine's own, so it
/// does not read the user's `AGENTS.md` either. Its stdout has no running token count, so the
/// engine reads the session file that codex keeps under `$CODEX_HOME/sessions`.
pub fn review(
    agent: &Agent,
    dir: &Path,
    prompt: &str,
    limit: u64,
    log: &Path,
) -> Result<Run, String> {
    let argv = [
        agent.command.as_str(),
        "exec",
        "--ignore-user-config",
        "-m",
        &agent.model,
        "-s",
        "read-only",
        "--json",
        "-C",
        &dir.to_string_lossy(),
        prompt,
    ]
    .map(String::from);
    let (mut thread, mut session, mut text) = (String::new(), None, String::new());
    let mut done = false;
    let (mut used, mut models, mut last_read) = (Value::Null, BTreeSet::new(), None::<Instant>);
    let home = engine_codex_home(log)?;
    let env = [("CODEX_HOME", home.as_path())];
    let outcome = supervise(&argv, dir, &env, agent.max_seconds, log, |line| {
        if let Some(event) = line.and_then(|line| serde_json::from_str::<Value>(line).ok()) {
            if let Some(id) = event["thread_id"].as_str() {
                thread = id.to_owned();
            }
            let error = event["error"]["message"].as_str();
            let answer =
                (event["item"]["type"] == "agent_message").then(|| event["item"]["text"].as_str());
            if let Some(found) = answer.flatten().or(error).or(event["message"].as_str()) {
                text = found.to_owned();
            }
            done |= event["type"] == "turn.completed";
        } else if last_read.is_none_or(|at| at.elapsed() > Duration::from_secs(2)) {
            last_read = Some(Instant::now());
            (used, models) = read_session(&home, &thread, &mut session);
            let total = number(&used, "total_tokens");
            return (total > limit).then(|| format!("token limit of {limit} (used {total})"));
        }
        None
    })?;
    (used, models) = read_session(&home, &thread, &mut session);
    let tokens = (!used.is_null()).then(|| {
        json!({"input": number(&used, "input_tokens"),
        "cache_read": number(&used, "cached_input_tokens"),
        "cache_write": number(&used, "cache_write_input_tokens"),
        "output": number(&used, "output_tokens"), "total": number(&used, "total_tokens")})
    });
    Ok(Run {
        role: "review",
        text,
        models,
        tokens: tokens.unwrap_or(Value::Null),
        done,
        outcome,
    })
}

/// The last token count and the models in the session file of `thread`, once it exists.
fn read_session(
    home: &Path,
    thread: &str,
    session: &mut Option<PathBuf>,
) -> (Value, BTreeSet<String>) {
    if session.is_none() && !thread.is_empty() {
        *session = find_session(&home.join("sessions"), thread);
    }
    let (mut used, mut models) = (Value::Null, BTreeSet::new());
    let text = session
        .as_ref()
        .and_then(|path| fs::read_to_string(path).ok());
    for line in text.iter().flat_map(|text| text.lines()) {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(found) = deep(&event, "total_token_usage") {
            used = found.clone();
        }
        if let Some(model) = deep(&event, "model").and_then(Value::as_str) {
            models.insert(model.to_owned());
        }
    }
    (used, models)
}

/// `codex` next to the record: links to the user's login and its lock and nothing else, so a
/// token refresh writes the one login file, under the one lock (codex puts `auth.json.lock` next
/// to the file the link names). A plain `auth.json` there stops the run and stays.
fn engine_codex_home(log: &Path) -> Result<PathBuf, String> {
    let home = log.with_file_name("codex");
    fs::create_dir_all(&home).map_err(|e| format!("cannot create {}: {e}", home.display()))?;
    for name in ["auth.json", "auth.lock"] {
        let (target, link) = (codex_home().join(name), home.join(name));
        let plain = fs::symlink_metadata(&link).is_ok_and(|m| !m.file_type().is_symlink());
        if name == "auth.json" && plain {
            return Err(format!(
                "{} is not a link and may hold the only current login: keep the newer of it and {}, delete it, then run again",
                link.display(),
                target.display()
            ));
        }
        if !fs::read_link(&link).is_ok_and(|found| found == target) {
            let _ = fs::remove_file(&link);
            std::os::unix::fs::symlink(&target, &link)
                .map_err(|e| format!("cannot link {}: {e}", link.display()))?;
        }
    }
    Ok(home)
}

fn codex_home() -> PathBuf {
    std::env::var_os("CODEX_HOME").map_or_else(
        || PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".codex"),
        PathBuf::from,
    )
}

fn find_session(dir: &Path, thread: &str) -> Option<PathBuf> {
    // ponytail: walks every session folder; walk only recent dates if it gets slow.
    for entry in fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_session(&path, thread) {
                return Some(found);
            }
        } else if path.to_string_lossy().ends_with(&format!("{thread}.jsonl")) {
            return Some(path);
        }
    }
    None
}

/// The first value of `key` at any depth.
fn deep<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    match value {
        Value::Object(map) => map
            .get(key)
            .or_else(|| map.values().find_map(|v| deep(v, key))),
        Value::Array(items) => items.iter().find_map(|v| deep(v, key)),
        _ => None,
    }
}
