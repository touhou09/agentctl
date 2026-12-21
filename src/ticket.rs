//! Local ticket commands on a folder of Markdown files, one file per ticket.
//!
//! Layout: `<root>/<project>/<KEY>-<n>.md`. KEY is the folder name in capitals. The frontmatter
//! holds the fields. The body is the description and an optional `## Comments` section.
//! The owner's configuration file names the root and allows writes. A request cannot change either.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const STATES: [&str; 7] = [
    "triage",
    "backlog",
    "todo",
    "started",
    "review",
    "completed",
    "canceled",
];
const TARGETS: [&str; 4] = ["started", "review", "completed", "canceled"];
const COMMENTS: &str = "## Comments";
/// A time in the form that the commands write, for a comment that is only tried.
const PROBE_TIME: &str = "2000-01-01T00:00:00Z";
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;
const MAX_BODY_BYTES: u64 = 1024 * 1024;
/// The most that one result gives of a description or of a thread.
const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_TITLE_CHARS: usize = 200;
/// The most that one read prints. One ticket with both of its texts at their limits is smaller.
const MAX_RESULT_BYTES: usize = 1024 * 1024;
/// The longest name of a project that gets a new ticket. With it, each file name of a write has
/// less than 255 bytes.
const MAX_NAME_BYTES: usize = 64;
/// The numbers that `create` tries after the highest number of a project.
const MAX_NAME_ATTEMPTS: u64 = 100;
/// The longest wait for the lock of the folder. One write holds it for some milliseconds.
const LOCK_WAIT: Duration = Duration::from_secs(5);

#[derive(Debug, Serialize)]
pub(crate) struct TicketError {
    code: &'static str,
    message: String,
}

type Outcome<T> = Result<T, TicketError>;

fn fail<T>(code: &'static str, message: impl Into<String>) -> Outcome<T> {
    Err(TicketError {
        code,
        message: message.into(),
    })
}

/// The message never repeats an argument, so a refused value does not reach a log or a model.
fn usage<T>() -> Outcome<T> {
    fail("invalid_usage", "Use agentctl --help for ticket commands.")
}

fn too_large<T>() -> Outcome<T> {
    fail(
        "too_large",
        "The result is larger than 1 MiB. Ask for fewer tickets, or for less of each ticket.",
    )
}

/// No command removes a file that another run left: it can hold the only copy of a text.
fn left_over<T>(file: &Path) -> Outcome<T> {
    fail(
        "guard_unavailable",
        format!(
            "An earlier command left {}. It can hold a text that is in no other file, so compare \
             it with the ticket before you remove it. Nothing was written.",
            file.display()
        ),
    )
}

fn open_code<T>() -> Outcome<T> {
    fail(
        "invalid_usage",
        "The body has fenced code without an end. Close the code, then send the body again.",
    )
}

/// Removes files of this command. The result names each file that can still be there. Such a
/// file can hold a text that is in no other file, for example a body from standard input.
fn clean(files: &[&Path]) -> String {
    let gone = |file: &&&Path| match fs::remove_file(file) {
        Ok(()) => true,
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    };
    let left = files.iter().filter(|file| !gone(file));
    left.map(|file| {
        format!(
            " The command could not remove its file {}. Compare it with the ticket before you \
             remove it.",
            file.display()
        )
    })
    .collect()
}

fn io_error(error: io::Error) -> TicketError {
    TicketError {
        code: "io_error",
        message: format!("The ticket folder is not accessible: {}.", error.kind()),
    }
}

#[derive(Deserialize)]
struct Config {
    tickets: Option<TicketConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TicketConfig {
    root: PathBuf,
    #[serde(default)]
    write: bool,
}

fn configuration() -> Outcome<TicketConfig> {
    let missing = || {
        fail(
            "not_configured",
            "Set tickets.root to an existing absolute folder in the file that AGENTCTL_CONFIG names, \
             or in $HOME/.config/agentctl/config.json.",
        )
    };
    let path = match (
        std::env::var_os("AGENTCTL_CONFIG"),
        std::env::var_os("HOME"),
    ) {
        (Some(path), _) => PathBuf::from(path),
        (None, Some(home)) => Path::new(&home).join(".config/agentctl/config.json"),
        (None, None) => return missing(),
    };
    let Ok(text) = fs::read_to_string(path) else {
        return missing();
    };
    match serde_json::from_str::<Config>(&text) {
        Ok(Config {
            tickets: Some(tickets),
        }) if tickets.root.is_absolute() && tickets.root.is_dir() => Ok(tickets),
        _ => missing(),
    }
}

/// Runs one `agentctl ticket` command and returns the JSON lines to print.
pub(crate) fn run(args: &[&str], input: &mut dyn Read) -> Outcome<Vec<Value>> {
    let Some((verb, rest)) = args.split_first() else {
        return usage();
    };
    let writes = match *verb {
        "projects" | "list" | "get" | "children" => false,
        "create" | "label" | "comment" | "move" => true,
        _ => return usage(),
    };
    let config = configuration()?;
    // The grant is checked before the arguments are read.
    if writes && !config.write {
        return fail(
            "not_permitted",
            "The configuration does not allow ticket writes.",
        );
    }
    let store = Store {
        root: config.root,
        clock: now,
    };

    let lines: Outcome<Vec<Value>> = match *verb {
        "projects" => {
            Args::parse(rest, &[], &[], &[])?.positional(0)?;
            Ok(vec![
                json!({"type": "ticket_projects", "projects": store.projects()?}),
            ])
        }
        "list" => {
            let args = Args::parse(rest, &["--since", "--limit"], &["--state", "--label"], &[])?;
            let [project] = args.positional(1)?[..] else {
                return usage();
            };
            let states = args.all("--state");
            if states.iter().any(|state| !STATES.contains(state)) {
                return usage();
            }
            let labels = args.all("--label");
            let since = match args.one("--since") {
                None => "",
                Some(time) if is_time(time) => time,
                Some(_) => return usage(),
            };
            let tickets = store.tickets(&store.projects()?, project)?;
            let mut counts = Map::new();
            for ticket in &tickets {
                let count = counts.entry(ticket.state.clone()).or_insert(json!(0));
                *count = json!(count.as_u64().unwrap_or(0) + 1);
            }
            let matched: Vec<&Summary> = tickets
                .iter()
                .filter(|ticket| states.is_empty() || states.contains(&ticket.state.as_str()))
                .filter(|ticket| {
                    labels
                        .iter()
                        .all(|label| ticket.labels.contains(&json!(label)))
                })
                .filter(|ticket| ticket.created_at.as_str() >= since)
                .collect();
            let mut list = listing(&matched, args.limit()?);
            list.insert("project".into(), json!(project));
            list.insert("states".into(), Value::Object(counts));
            Ok(vec![Value::Object(list)])
        }
        "children" => {
            let args = Args::parse(rest, &["--limit"], &[], &[])?;
            let [parent] = args.positional(1)?[..] else {
                return usage();
            };
            if ticket_key(parent).is_none() {
                return usage();
            }
            let mut tickets = Vec::new();
            let projects = store.projects()?;
            for project in &projects {
                tickets.extend(store.tickets(&projects, project)?);
            }
            tickets.sort_by(|a, b| a.order().cmp(&b.order()));
            let matched: Vec<&Summary> = tickets
                .iter()
                .filter(|ticket| ticket.parent.as_deref() == Some(parent))
                .collect();
            let mut list = listing(&matched, args.limit()?);
            list.insert("parent".into(), json!(parent));
            Ok(vec![Value::Object(list)])
        }
        "get" => {
            let args = Args::parse(rest, &[], &[], &["--meta", "--comments"])?;
            if args.positional.is_empty() {
                return usage();
            }
            let (mut lines, mut size) = (Vec::new(), 0);
            for id in &args.positional {
                let path = store.path(id)?;
                let ticket = store.read(&path)?.1;
                let (description, thread) = split_body(&ticket.body);
                let mut output = Map::new();
                output.insert("type".into(), json!("ticket"));
                output.insert("id".into(), json!(id));
                output.insert("meta".into(), ticket.meta());
                output.insert("comments".into(), json!(comment_count(thread)));
                let mut cut = Vec::new();
                let mut part = |name: &'static str, text: &str, end: bool| {
                    let text = unpadded(text);
                    let kept = bounded(text, end);
                    if kept.len() < text.len() {
                        cut.push(name);
                    }
                    json!(kept)
                };
                if !args.has("--meta") {
                    output.insert(
                        "description".into(),
                        part("description", description, false),
                    );
                }
                if args.has("--comments") {
                    let thread = thread.map_or(Value::Null, |thread| part("thread", thread, true));
                    output.insert("thread".into(), thread);
                }
                if !cut.is_empty() {
                    output.insert("cut".into(), json!(cut));
                    output.insert("file".into(), json!(path));
                }
                // The command stops at the first ticket that does not fit, so it never holds
                // much more than it can print.
                let line = Value::Object(output);
                size += line.to_string().len() + 1;
                if size > MAX_RESULT_BYTES {
                    return too_large();
                }
                lines.push(line);
            }
            Ok(lines)
        }
        "create" => {
            let args = Args::parse(
                rest,
                &["--title", "--body-file", "--parent", "--related"],
                &["--label"],
                &[],
            )?;
            let [project] = args.positional(1)?[..] else {
                return usage();
            };
            let (Some(title), Some(body_file)) = (args.one("--title"), args.one("--body-file"))
            else {
                return usage();
            };
            let labels = args.all("--label");
            let links = [args.one("--parent"), args.one("--related")];
            if !is_name(project)
                || project.len() > MAX_NAME_BYTES
                || !is_text(title)
                || labels.iter().any(|label| !is_text(label))
                || links.iter().flatten().any(|id| ticket_key(id).is_none())
            {
                return usage();
            }
            let body = read_body(body_file, input)?;
            // Fenced code without an end would hold each comment of the new ticket.
            if with_comment(&body, PROBE_TIME, "").is_none() {
                return open_code();
            }
            let mut head = vec![
                format!("title: {}", json!(title)),
                "state: \"backlog\"".to_owned(),
                format!(
                    "labels: {}",
                    flow_list(&labels.iter().map(|label| json!(label)).collect::<Vec<_>>())
                ),
            ];
            if let Some(parent) = links[0] {
                head.push(format!("parent: \"[[{parent}]]\""));
            }
            if let Some(related) = links[1] {
                head.push(format!("related: [\"[[{related}]]\"]"));
            }
            let id = store.create(project, &head.join("\n"), body.trim_start_matches('\n'))?;
            Ok(vec![json!({"type": "ticket_created", "id": id})])
        }
        "label" => {
            let args = Args::parse(rest, &[], &["--add"], &[])?;
            let [id] = args.positional(1)?[..] else {
                return usage();
            };
            let added = args.all("--add");
            if added.is_empty() || added.iter().any(|label| !is_text(label)) {
                return usage();
            }
            let labels = store.update(id, |ticket, _| {
                let mut labels = match ticket.value("labels") {
                    Some(Value::Array(labels)) if labels.iter().all(Value::is_string) => {
                        if ticket.plain_items("labels").any(foreign) {
                            return fail(
                                "invalid_ticket",
                                "A label of this ticket has no quotes, and the other writer of the \
                                 folder reads it as a number, or without the characters at its \
                                 ends. This command would write it in quotes, as text. Put the \
                                 label in quotes in the file, or give it another form.",
                            );
                        }
                        labels.clone()
                    }
                    Some(Value::Null) | None => Vec::new(),
                    // The command writes the whole list. A single value would become a list, and a
                    // number such as 1.10 would get another text. The file is corrected first.
                    Some(_) => {
                        return fail(
                            "invalid_ticket",
                            "The labels of this ticket are not a list, or a label is not text. Correct the file.",
                        );
                    }
                };
                let before = labels.len();
                for label in &added {
                    if !labels.contains(&json!(label)) {
                        labels.push(json!(label));
                    }
                }
                ticket.set("labels", Value::Array(labels.clone()));
                Ok((labels.len() > before, labels))
            })?;
            Ok(vec![
                json!({"type": "ticket_labeled", "id": id, "labels": labels}),
            ])
        }
        "comment" => {
            let args = Args::parse(rest, &["--body-file"], &[], &[])?;
            let [id] = args.positional(1)?[..] else {
                return usage();
            };
            let Some(body_file) = args.one("--body-file") else {
                return usage();
            };
            if ticket_key(id).is_none() {
                return usage();
            }
            let text = read_body(body_file, input)?;
            let text = unpadded(&text);
            if text.is_empty() {
                return usage();
            }
            store.update(id, |ticket, now| {
                let Some(body) = with_comment(&ticket.body, now, text) else {
                    return fail(
                        "invalid_ticket",
                        "The text of this ticket has fenced code without an end, so a new comment \
                         would be a part of that code. Correct the file.",
                    );
                };
                // The next comment must have a place too: fenced code without an end in this
                // body would hold it.
                if with_comment(&body, now, "").is_none() {
                    return open_code();
                }
                ticket.body = body;
                Ok((true, ()))
            })?;
            Ok(vec![json!({"type": "ticket_commented", "id": id})])
        }
        "move" => {
            let args = Args::parse(rest, &[], &[], &[])?;
            let [id, target] = args.positional(2)?[..] else {
                return usage();
            };
            if !TARGETS.contains(&target) {
                return usage();
            }
            // The decision uses the state that is read under the lock, so a concurrent close is never undone.
            let (state, moved) = store.update(id, |ticket, now| {
                let current = ticket.state();
                if already_there(&current, target) {
                    return Ok((false, (current, false)));
                }
                ticket.set("state", json!(target));
                if matches!(target, "completed" | "canceled") {
                    ticket.set(&format!("{target}_at"), json!(now));
                }
                Ok((true, (target.to_owned(), true)))
            })?;
            Ok(vec![
                json!({"type": "ticket_moved", "id": id, "state": state, "unchanged": !moved}),
            ])
        }
        _ => usage(),
    };
    let lines = lines?;
    // A write is in the folder at this point, so only a read is refused for its size.
    let size: usize = lines.iter().map(|line| line.to_string().len() + 1).sum();
    if !writes && size > MAX_RESULT_BYTES {
        return too_large();
    }
    Ok(lines)
}

struct Args<'a> {
    positional: Vec<&'a str>,
    flags: Vec<(&'a str, &'a str)>,
    switches: Vec<&'a str>,
}

impl<'a> Args<'a> {
    /// `once` and `repeated` flags take one value. A `switch` takes none. Everything else is refused.
    fn parse(
        rest: &[&'a str],
        once: &[&str],
        repeated: &[&str],
        switches: &[&str],
    ) -> Outcome<Self> {
        let mut args = Self {
            positional: Vec::new(),
            flags: Vec::new(),
            switches: Vec::new(),
        };
        let mut rest = rest.iter();
        while let Some(&arg) = rest.next() {
            if !arg.starts_with("--") {
                args.positional.push(arg);
            } else if switches.contains(&arg) && !args.switches.contains(&arg) {
                args.switches.push(arg);
            } else if repeated.contains(&arg) || (once.contains(&arg) && args.one(arg).is_none()) {
                let Some(&value) = rest.next() else {
                    return usage();
                };
                args.flags.push((arg, value));
            } else {
                return usage();
            }
        }
        Ok(args)
    }

    fn positional(&self, count: usize) -> Outcome<&[&'a str]> {
        if self.positional.len() == count {
            Ok(&self.positional)
        } else {
            usage()
        }
    }

    fn one(&self, flag: &str) -> Option<&'a str> {
        self.all(flag).first().copied()
    }

    fn all(&self, flag: &str) -> Vec<&'a str> {
        self.flags
            .iter()
            .filter(|(name, _)| *name == flag)
            .map(|(_, value)| *value)
            .collect()
    }

    fn has(&self, switch: &str) -> bool {
        self.switches.contains(&switch)
    }

    fn limit(&self) -> Outcome<usize> {
        match self.one("--limit").map(str::parse::<usize>) {
            None => Ok(DEFAULT_LIMIT),
            Some(Ok(limit)) if (1..=MAX_LIMIT).contains(&limit) => Ok(limit),
            Some(_) => usage(),
        }
    }
}

fn read_body(source: &str, input: &mut dyn Read) -> Outcome<String> {
    let mut text = String::new();
    let read = if source == "-" {
        input.take(MAX_BODY_BYTES + 1).read_to_string(&mut text)
    } else {
        File::open(source).and_then(|file| file.take(MAX_BODY_BYTES + 1).read_to_string(&mut text))
    };
    match read {
        Ok(size) if size as u64 <= MAX_BODY_BYTES => Ok(text),
        _ => fail(
            "invalid_usage",
            "The body must be readable UTF-8 text of at most 1 MiB.",
        ),
    }
}

/// A project folder name: letters, digits, `-` and `_`. It cannot hold a path.
fn is_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// A title or a label: not empty, and no control character.
fn is_text(text: &str) -> bool {
    !text.trim().is_empty() && !text.chars().any(char::is_control)
}

/// `ABC-12` gives the key `ABC` and the number 12.
fn ticket_key(id: &str) -> Option<(&str, u64)> {
    let (key, number) = id.rsplit_once('-')?;
    let digits = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    (is_name(key) && digits)
        .then(|| number.parse().ok())
        .flatten()
        .map(|number| (key, number))
}

/// The one folder whose name in capitals is `key`. Two such folders would share ticket IDs.
fn key_folder<'a>(folders: &'a [String], key: &str) -> Outcome<Option<&'a str>> {
    let mut found = folders
        .iter()
        .filter(|folder| folder.to_ascii_uppercase() == key);
    match (found.next(), found.next()) {
        (folder, None) => Ok(folder.map(String::as_str)),
        _ => fail(
            "conflict",
            "Two project folders share one key. Rename one of them.",
        ),
    }
}

/// A ticket never moves back, and a closed ticket stays closed. `review` can follow `started`.
fn already_there(current: &str, target: &str) -> bool {
    let stage = |state: &str| match state {
        "triage" => 0,
        "backlog" => 1,
        "todo" => 2,
        "started" | "review" => 3,
        _ => 4,
    };
    let (have, want) = (stage(current), stage(target));
    have > want || current == target || (have == want && target != "review")
}

fn now() -> String {
    utc(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs()))
}

/// A UTC time in the form that the commands write, `2026-01-31T00:00:00Z`, or its date alone.
/// Text in this form has the order of the times.
fn is_time(text: &str) -> bool {
    const SHAPE: &[u8] = b"dddd-dd-ddTdd:dd:ddZ";
    let bytes = text.as_bytes();
    let shaped = [10, SHAPE.len()].contains(&bytes.len())
        && bytes.iter().zip(SHAPE).all(|(byte, shape)| match shape {
            b'd' => byte.is_ascii_digit(),
            _ => byte == shape,
        });
    if !shaped {
        return false;
    }
    let part = |at: usize, len: usize| text[at..at + len].parse().unwrap_or(u16::MAX);
    let (year, month, day) = (part(0, 4), part(5, 2), part(8, 2));
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 => 28 + u16::from(leap),
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (1..=12).contains(&month)
        && (1..=days).contains(&day)
        && (bytes.len() == 10 || (part(11, 2) < 24 && part(14, 2) < 60 && part(17, 2) < 60))
}

/// At most `MAX_TEXT_BYTES` of a text: its start, or its end, where a thread has its newest comment.
fn bounded(text: &str, end: bool) -> &str {
    if text.len() <= MAX_TEXT_BYTES {
        return text;
    }
    let mut at = if end {
        text.len() - MAX_TEXT_BYTES
    } else {
        MAX_TEXT_BYTES
    };
    while !text.is_char_boundary(at) {
        at = if end { at + 1 } else { at - 1 };
    }
    if end { &text[at..] } else { &text[..at] }
}

fn utc(seconds: u64) -> String {
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // Days since 1970-01-01 to a civil date, for the proleptic Gregorian calendar.
    let shifted = days + 719_468;
    let (era, day_of_era) = (shifted / 146_097, shifted % 146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest % 3_600 / 60,
        rest % 60
    )
}

/// The scalars that this module and Obsidian write: JSON in double quotes, single quotes and plain words.
fn scalar(text: &str) -> Option<Value> {
    let text = text.trim();
    if text.starts_with(['"', '[', '{']) {
        return serde_json::from_str(text).ok();
    }
    if text.len() >= 2 && text.starts_with('\'') && text.ends_with('\'') {
        return Some(json!(text[1..text.len() - 1].replace("''", "'")));
    }
    Some(match text {
        "" | "null" | "~" => Value::Null,
        "true" => json!(true),
        "false" => json!(false),
        _ => number(text).unwrap_or_else(|| json!(text)),
    })
}

/// A plain number: an optional `-` and digits, then for a decimal number a fraction, an exponent
/// or both. `01.5` and `1e2` are numbers, and `1.`, `.5` and `+1` are text. The Python adapter of
/// the catalog reads these forms as numbers too.
fn number(text: &str) -> Option<Value> {
    if !number_form(text) {
        return None;
    }
    if !text.contains(['.', 'e', 'E']) {
        // ponytail: a whole number outside the range of i64 and u64 stays text.
        let whole = text.parse::<i64>().map(Value::from);
        return whole.or_else(|_| text.parse::<u64>().map(Value::from)).ok();
    }
    // A value that is too large for a JSON number stays text.
    serde_json::Number::from_f64(text.parse().ok()?).map(Value::Number)
}

fn number_form(text: &str) -> bool {
    fn digits(text: &str) -> Option<&str> {
        let end = text.bytes().take_while(u8::is_ascii_digit).count();
        (end > 0).then(|| &text[end..])
    }
    let rest = || {
        let rest = digits(text.strip_prefix('-').unwrap_or(text))?;
        let rest = match rest.strip_prefix('.') {
            Some(fraction) => digits(fraction)?,
            None => rest,
        };
        match rest.strip_prefix(['e', 'E']) {
            Some(exponent) => digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent)),
            None => Some(rest),
        }
    };
    rest() == Some("")
}

/// A list item without quotes that is text here and another value for the Python adapter. The
/// adapter takes the decimal digits of every script as digits, so it reads a number that has no
/// exact value here, or that has digits outside ASCII. It also takes the four separator
/// characters at the ends of an item as white space. `label` would write the item in quotes, as
/// the text that this module read, and the adapter would then read that text.
// ponytail: the standard library does not tell a decimal digit from another numeric character,
// so an item such as `Ⅳ` or `½` is refused too. A table of the decimal digits ends that.
fn foreign(item: &str) -> bool {
    let blank = |part: char| part.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&part);
    let inner = item.trim_matches(blank);
    let digit = |part: char| if part.is_numeric() { '0' } else { part };
    let form: String = inner.chars().map(digit).collect();
    inner.len() < item.len() || (number_form(&form) && number(inner).is_none())
}

/// A text without the blank lines around it. The indent of its first line stays: with four
/// spaces the line is code, and without them it can start fenced code.
fn unpadded(text: &str) -> &str {
    let text = text.trim_end();
    let first = text.len() - text.trim_start().len();
    &text[text[..first].rfind('\n').map_or(0, |end| end + 1)..]
}

fn flow_list(values: &[Value]) -> String {
    let values: Vec<String> = values.iter().map(Value::to_string).collect();
    format!("[{}]", values.join(", "))
}

/// The parts of a line that can start or end fenced code: the number of spaces before it, the
/// length of a list marker before it, the run of at least three `` ` `` or `~`, and the rest.
fn fence_mark(line: &str) -> Option<(usize, usize, &str, &str)> {
    let unindented = line.trim_start_matches(' ');
    let bullet = unindented.strip_prefix(['-', '+', '*']).or_else(|| {
        let digits = unindented.bytes().take_while(u8::is_ascii_digit).count();
        let ordered = (1..=9).contains(&digits);
        ordered.then(|| unindented[digits..].strip_prefix(['.', ')']))?
    });
    // A list marker has at least one space after it.
    let content = bullet
        .and_then(|after| Some(after.trim_start_matches(' ')).filter(|run| run.len() < after.len()))
        .unwrap_or(unindented);
    let kind = content.chars().next().filter(|kind| "`~".contains(*kind))?;
    let rest = content.trim_start_matches(kind);
    let run = &content[..content.len() - rest.len()];
    let (spaces, item) = (
        line.len() - unindented.len(),
        unindented.len() - content.len(),
    );
    (run.len() >= 3).then_some((spaces, item, run, rest))
}

/// The lines of `text` that `wanted` accepts and that are outside fenced code, with their offsets.
///
/// Fenced code starts with a `fence_mark` line that has at most three spaces before it. It ends
/// with a line of at least as many marks of the same kind and nothing after them, or with the list
/// item that holds it. Only a fence line or a wanted line with less indent ends a list item.
/// This is the rule of the Python adapter of the catalog, so both tools find the same heading.
fn unfenced(text: &str, wanted: impl Fn(&str) -> bool) -> Vec<(usize, &str)> {
    let (mut fence, mut indent, mut start) = ("", 0, 0);
    let mut found = Vec::new();
    for line in text.split('\n') {
        let at = start;
        start += line.len() + 1;
        let mark = fence_mark(line);
        if mark.is_none() && !wanted(line) {
            continue;
        }
        let (spaces, item, run, rest) = mark.unwrap_or_default();
        if spaces < indent {
            (fence, indent) = ("", 0);
        }
        if run.is_empty() {
            if fence.is_empty() {
                found.push((at, line));
            }
        } else if !fence.is_empty() {
            // The adapter also takes the four separator characters before a space as white space.
            let blank =
                |after: char| after.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&after);
            if item == 0
                && spaces <= indent + 3
                && run.starts_with(fence)
                && rest.chars().all(blank)
            {
                (fence, indent) = ("", 0);
            }
        } else if spaces <= 3 && (run.starts_with('~') || !rest.contains('`')) {
            (fence, indent) = (run, if item > 0 { spaces + item } else { 0 });
        }
    }
    found
}

/// The description, and the text under the `## Comments` heading if the heading exists.
/// The first line outside fenced code that holds only the heading starts the section.
/// The parts keep their white space: the indent of a line decides whether it starts fenced code.
fn split_body(body: &str) -> (&str, Option<&str>) {
    let heading = |line: &str| {
        let line = line.strip_suffix('\r').unwrap_or(line);
        line.trim_end_matches([' ', '\t']) == COMMENTS
    };
    match unfenced(body, heading).first() {
        Some(&(at, line)) => (&body[..at], Some(&body[at + line.len()..])),
        None => (body, None),
    }
}

/// The headings of the comments that the commands wrote, with their offsets: each is a time
/// with seconds, outside fenced code. Another heading is text, also a date alone.
fn comments(thread: &str) -> Vec<(usize, &str)> {
    let comment = |line: &str| {
        let time = line.strip_prefix("### ").map(str::trim_end);
        time.is_some_and(|time| time.len() > 10 && is_time(time))
    };
    unfenced(thread, comment)
}

fn comment_count(thread: Option<&str>) -> usize {
    thread.map_or(0, |thread| comments(thread).len())
}

/// `body` with a new comment at its end, if that comment is a comment for `get`: its heading is
/// in the comment section, outside fenced code, at the place where the command writes it. A
/// higher count of the headings is not enough, because the text can end the code and bring a
/// heading of its own. `now` is a time in the form of `PROBE_TIME`.
fn with_comment(body: &str, now: &str, text: &str) -> Option<String> {
    let heading = match split_body(body).1 {
        Some(_) => String::new(),
        None => format!("\n\n{COMMENTS}"),
    };
    let before = format!("{}{heading}\n\n", body.trim_end_matches('\n'));
    let after = format!("{before}### {now}\n\n{text}\n");
    let thread = split_body(&after).1?;
    let at = (before.len() + thread.len()).checked_sub(after.len())?;
    let written = comments(thread).iter().any(|&(line, _)| line == at);
    written.then_some(after)
}

struct Field {
    /// Empty for blank lines before the first field.
    key: String,
    lines: Vec<String>,
    value: Value,
}

/// One ticket file. Each line that a command does not change is written back as it was read.
struct Ticket {
    open: String,
    fields: Vec<Field>,
    close: String,
    body: String,
}

impl Ticket {
    /// The error text names the fault and, for a field, the line.
    fn parse(text: &str) -> Result<Self, String> {
        let no_frontmatter = "has no frontmatter between two --- lines";
        let mut lines = text.split('\n');
        let open = lines.next().unwrap_or_default();
        if open.trim() != "---" {
            return Err(no_frontmatter.into());
        }
        let mut fields: Vec<Field> = Vec::new();
        let mut close = None;
        for (index, line) in lines.by_ref().enumerate() {
            let unreadable = || format!("has an unreadable frontmatter line {}", index + 2);
            if line.trim() == "---" {
                close = Some(line);
                break;
            }
            let item = line.trim_start().strip_prefix("- ");
            let key_end = line.find(':').filter(|colon| {
                !line.starts_with(|first: char| first.is_whitespace() || "#-:".contains(first))
                    && line[colon + 1..]
                        .chars()
                        .next()
                        .is_none_or(char::is_whitespace)
            });
            let list = fields.last_mut().filter(|field| {
                !field.key.is_empty() && matches!(field.value, Value::Null | Value::Array(_))
            });
            if let (Some(item), Some(field)) = (item, list) {
                let item = scalar(item).ok_or_else(unreadable)?;
                match &mut field.value {
                    Value::Array(items) => items.push(item),
                    value => *value = json!([item]),
                }
                field.lines.push(line.to_owned());
            } else if let Some(colon) = key_end {
                fields.push(Field {
                    key: line[..colon].to_owned(),
                    lines: vec![line.to_owned()],
                    value: scalar(&line[colon + 1..]).ok_or_else(unreadable)?,
                });
            } else if !line.trim().is_empty() {
                return Err(unreadable());
            } else if let Some(field) = fields.last_mut() {
                field.lines.push(line.to_owned());
            } else {
                fields.push(Field {
                    key: String::new(),
                    lines: vec![line.to_owned()],
                    value: Value::Null,
                });
            }
        }
        let Some(close) = close else {
            return Err(no_frontmatter.into());
        };
        let ticket = Self {
            open: open.to_owned(),
            fields,
            close: close.to_owned(),
            body: lines.collect::<Vec<_>>().join("\n"),
        };
        if !STATES.contains(&ticket.state().as_str()) {
            return Err(format!(
                "has a state that is not one of {}",
                STATES.join(", ")
            ));
        }
        Ok(ticket)
    }

    fn render(&self) -> String {
        let mut lines = vec![self.open.as_str()];
        lines.extend(
            self.fields
                .iter()
                .flat_map(|field| &field.lines)
                .map(String::as_str),
        );
        lines.extend([self.close.as_str(), self.body.as_str()]);
        lines.join("\n")
    }

    /// A later field with the same key wins.
    fn value(&self, key: &str) -> Option<&Value> {
        self.fields
            .iter()
            .rfind(|field| field.key == key)
            .map(|field| &field.value)
    }

    fn text(&self, key: &str) -> String {
        match self.value(key) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        }
    }

    fn state(&self) -> String {
        self.text("state")
    }

    fn meta(&self) -> Value {
        Value::Object(
            self.fields
                .iter()
                .filter(|field| !field.key.is_empty())
                .map(|field| (field.key.clone(), field.value.clone()))
                .collect(),
        )
    }

    /// The items of the block list of a field that have no quotes, as the file has them.
    fn plain_items(&self, key: &str) -> impl Iterator<Item = &str> {
        let quoted = |item: &&str| {
            item.starts_with('"')
                || (item.len() >= 2 && item.starts_with('\'') && item.ends_with('\''))
        };
        let field = self.fields.iter().rfind(|field| field.key == key);
        let lines = field.into_iter().flat_map(|field| &field.lines);
        lines
            .filter_map(|line| line.trim_start().strip_prefix("- "))
            .map(str::trim)
            .filter(move |item| !quoted(item))
    }

    /// Replaces the lines of one field, or adds the field after the last field.
    fn set(&mut self, key: &str, value: Value) {
        let line = match &value {
            Value::Array(items) => format!("{key}: {}", flow_list(items)),
            scalar => format!("{key}: {scalar}"),
        };
        if let Some(field) = self.fields.iter_mut().rfind(|field| field.key == key) {
            let blank = field
                .lines
                .iter()
                .rposition(|line| !line.trim().is_empty())
                .map_or(0, |last| last + 1);
            field.lines.splice(..blank, [line]);
            field.value = value;
            return;
        }
        self.fields.push(Field {
            key: key.to_owned(),
            lines: vec![line],
            value,
        });
    }
}

struct Summary {
    id: String,
    number: u64,
    state: String,
    title: String,
    labels: Vec<Value>,
    parent: Option<String>,
    created_at: String,
}

impl Summary {
    fn order(&self) -> (&str, u64, &str) {
        (&self.created_at, self.number, &self.id)
    }
}

/// The rows of the `limit` most recently created tickets, oldest first.
fn listing(matched: &[&Summary], limit: usize) -> Map<String, Value> {
    let rows: Vec<Value> = matched[matched.len().saturating_sub(limit)..]
        .iter()
        .map(|ticket| {
            let mut title: String = ticket.title.chars().take(MAX_TITLE_CHARS).collect();
            if title.len() < ticket.title.len() {
                title.push('…');
            }
            json!([ticket.id, ticket.state, title])
        })
        .collect();
    let mut list = Map::new();
    list.insert("type".into(), json!("ticket_list"));
    list.insert("matched".into(), json!(matched.len()));
    list.insert("columns".into(), json!(["id", "state", "title"]));
    list.insert("rows".into(), Value::Array(rows));
    list
}

struct Store {
    root: PathBuf,
    clock: fn() -> String,
}

/// The names in a folder with their kinds. The kind of a link is "link", so a caller that asks for
/// a folder or a file never follows a link out of the root.
fn names(folder: &Path) -> Outcome<Vec<(String, fs::FileType)>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(folder).map_err(io_error)? {
        let entry = entry.map_err(io_error)?;
        if let Ok(name) = entry.file_name().into_string() {
            names.push((name, entry.file_type().map_err(io_error)?));
        }
    }
    Ok(names)
}

/// The number of `name` if it is a ticket file name of the project `key`.
fn ticket_number(name: &str, key: &str) -> Option<u64> {
    let (found, number) = ticket_key(name.strip_suffix(".md")?)?;
    (found == key).then_some(number)
}

impl Store {
    fn projects(&self) -> Outcome<Vec<String>> {
        let mut projects: Vec<String> = names(&self.root)?
            .into_iter()
            .filter(|(name, kind)| is_name(name) && kind.is_dir())
            .map(|(name, _)| name)
            .collect();
        projects.sort();
        Ok(projects)
    }

    fn path(&self, id: &str) -> Outcome<PathBuf> {
        let Some((key, _)) = ticket_key(id) else {
            return usage();
        };
        if let Some(folder) = key_folder(&self.projects()?, key)? {
            let (folder, file) = (self.root.join(folder), format!("{id}.md"));
            // The folder must hold this name as it is written here. A volume that ignores case
            // would also open a file with a name in another case, and that file is not a ticket.
            if names(&folder)?
                .iter()
                .any(|(name, kind)| *name == file && kind.is_file())
            {
                return Ok(folder.join(file));
            }
        }
        fail("not_found", "No such ticket.")
    }

    fn read(&self, path: &Path) -> Outcome<(Vec<u8>, Ticket)> {
        let ticket = fs::read(path)
            .map_err(|error| format!("cannot be read ({})", error.kind()))
            .and_then(|bytes| {
                let ticket = std::str::from_utf8(&bytes)
                    .map_err(|_| "is not UTF-8 text".to_owned())
                    .and_then(Ticket::parse)?;
                Ok((bytes, ticket))
            });
        ticket.or_else(|fault: String| {
            fail(
                "invalid_ticket",
                format!("{} {fault}. Correct the file.", path.display()),
            )
        })
    }

    /// Every ticket of one project, oldest first. One unreadable file stops the command.
    fn tickets(&self, projects: &[String], project: &str) -> Outcome<Vec<Summary>> {
        if !is_name(project) {
            return usage();
        }
        if !projects.iter().any(|folder| folder == project) {
            return fail("not_found", "No such project folder.");
        }
        let key = project.to_ascii_uppercase();
        key_folder(projects, &key)?;
        let folder = self.root.join(project);
        let mut tickets = Vec::new();
        for (name, kind) in names(&folder)? {
            let Some(number) = ticket_number(&name, &key).filter(|_| kind.is_file()) else {
                continue;
            };
            let ticket = self.read(&folder.join(&name))?.1;
            // A parent is one link. Some writers store it as a list of one link.
            let parent = match ticket.value("parent") {
                Some(Value::Array(links)) if links.len() == 1 => links.first(),
                other => other,
            };
            tickets.push(Summary {
                id: name[..name.len() - ".md".len()].to_owned(),
                number,
                state: ticket.state(),
                title: ticket.text("title"),
                labels: match ticket.value("labels") {
                    Some(Value::Array(labels)) => labels.clone(),
                    _ => Vec::new(),
                },
                parent: parent.and_then(Value::as_str).map(|parent| {
                    let link = parent
                        .strip_prefix("[[")
                        .and_then(|link| link.strip_suffix("]]"));
                    link.unwrap_or(parent).to_owned()
                }),
                created_at: ticket.text("created_at"),
            });
        }
        tickets.sort_by(|a, b| a.order().cmp(&b.order()));
        Ok(tickets)
    }

    /// The lock orders the writers that use it, which includes the earlier Python adapter.
    /// A writer that never frees the lock must not stop every later command, so the wait has an end.
    ///
    /// A new lock is made with `create_new`, which follows no link. A lock that exists is opened
    /// only if it is a regular file: a link leads out of the folder, and a pipe waits for a reader.
    // ponytail: the check and the open are two steps, so a lock file that changes between them is
    // not seen. A check of the open handle needs O_NOFOLLOW and O_NONBLOCK, which the standard
    // library does not name. Add them with the first dependency that does.
    fn lock(&self) -> Outcome<File> {
        let path = self.root.join(".tracker.lock");
        let mut options = OpenOptions::new();
        options.write(true);
        let lock = match options.clone().create_new(true).open(&path) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&path).is_ok_and(|kind| kind.is_file()) {
                    return fail(
                        "guard_unavailable",
                        format!(
                            "{} is not a regular file, so it cannot be the lock of the ticket folder. \
                             Nothing was written. Remove it.",
                            path.display()
                        ),
                    );
                }
                options.open(&path)
            }
            made => made,
        }
        .map_err(io_error)?;
        let end = Instant::now() + LOCK_WAIT;
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(lock),
                Err(fs::TryLockError::Error(error)) => return Err(io_error(error)),
                Err(fs::TryLockError::WouldBlock) if Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(fs::TryLockError::WouldBlock) => {
                    return fail(
                        "busy",
                        "Another writer holds the lock of the ticket folder. Nothing was written. Try again.",
                    );
                }
            }
        }
    }

    /// Writes a new ticket whole and links it into place. A link never replaces a file, so a
    /// writer without the lock never gets the same number.
    fn create(&self, project: &str, head: &str, body: &str) -> Outcome<String> {
        let key = project.to_ascii_uppercase();
        let folder = self.root.join(project);
        let _lock = self.lock()?;
        let projects = self.projects()?;
        if projects.iter().any(|name| name == project) {
            key_folder(&projects, &key)?;
        } else if projects.iter().any(|name| name.to_ascii_uppercase() == key) {
            // On a volume that ignores case, the two names are one folder.
            return fail(
                "conflict",
                "A project folder has this key under another name. Use the name of that folder.",
            );
        } else if let Err(error) = fs::create_dir(&folder) {
            return match error.kind() {
                io::ErrorKind::AlreadyExists => fail(
                    "conflict",
                    "The name of the project folder is in use by something that is not a project folder.",
                ),
                _ => Err(io_error(error)),
            };
        } else {
            // The folder that this call made goes again if it got no ticket. `remove_dir`
            // removes only an empty folder.
            return self
                .link_new(&folder, &key, head, body)
                .map_err(|mut failure| {
                    if fs::remove_dir(&folder).is_err() {
                        failure.message +=
                            &format!(" The new project folder {} stays.", folder.display());
                    }
                    failure
                });
        }
        self.link_new(&folder, &key, head, body)
    }

    fn link_new(&self, folder: &Path, key: &str, head: &str, body: &str) -> Outcome<String> {
        // An entry that is not a regular file is not a ticket, so it has no number.
        let highest = names(folder)?
            .iter()
            .filter(|(_, kind)| kind.is_file())
            .filter_map(|(name, _)| ticket_number(name, key))
            .max()
            .unwrap_or(0);
        if highest == u64::MAX {
            return fail(
                "conflict",
                "The highest ticket number of this project has no next number. Rename that file.",
            );
        }
        let now = (self.clock)();
        let temporary = folder.join(format!(".new-{}.md.tmp", std::process::id()));
        if fs::symlink_metadata(&temporary).is_ok() {
            return left_over(&temporary);
        }
        // A name can be in use though no ticket has it: a file with the name in another case on a
        // volume that ignores case, a link, a folder, or the ticket of a writer without the lock.
        for number in (1..=MAX_NAME_ATTEMPTS).filter_map(|step| highest.checked_add(step)) {
            let id = format!("{key}-{number}");
            let text = format!(
                "---\nid: \"{id}\"\n{head}\ncreated_at: \"{now}\"\nupdated_at: \"{now}\"\n---\n{body}"
            );
            write_new(&temporary, &text, false)?;
            let linked = fs::hard_link(&temporary, folder.join(format!("{id}.md")));
            let left = clean(&[&temporary]);
            match linked {
                Ok(()) => return Ok(id),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && left.is_empty() => {}
                Err(error) => {
                    return fail(
                        "guard_unavailable",
                        format!(
                            "This folder cannot link a new ticket into place ({error}). \
                             No ticket was written.{left}"
                        ),
                    );
                }
            }
        }
        fail(
            "conflict",
            "Other files use the next ticket names of this project. Rename or remove those files.",
        )
    }

    /// Reads, changes and replaces one ticket. `change` gets the time of the write. It returns
    /// whether to write, and a result.
    fn update<T>(
        &self,
        id: &str,
        change: impl FnOnce(&mut Ticket, &str) -> Outcome<(bool, T)>,
    ) -> Outcome<T> {
        // An ID without a ticket ends here, with no wait for the lock.
        self.path(id)?;
        let _lock = self.lock()?;
        // The folder can change during the wait, so the ticket is looked for again under the lock.
        let path = self.path(id)?;
        let (read, mut ticket) = self.read(&path)?;
        // The time is taken under the lock, so a later write never has an earlier time.
        let now = (self.clock)();
        let (write, result) = change(&mut ticket, &now)?;
        if write {
            ticket.set("updated_at", json!(now));
            replace(&path, &ticket.render(), &read, |_| ())?;
        }
        Ok(result)
    }
}

/// Replaces the file at `path` with `text`, unless the file no longer holds the bytes `read`.
///
/// An editor does not take the lock, so this is the guard of a write. `old` becomes a second name
/// of the file that is in place. The new file then replaces it. If `old` does not hold `read`,
/// an editor changed the ticket, and `old` is put back. The new file gets a second name first,
/// in the same way: an editor can have written into it already, and that edit is kept too.
///
/// Limit: a writer that puts another file in place between a link and its rename is not seen.
/// An editor that writes into the replaced file before the check, as Obsidian does, is seen. A save
/// through the path after the rename goes into the new file. It is a later edit and is not seen.
/// A reader between the two renames of a conflict sees the text of the write that is withdrawn.
/// `pause` runs before each step that can find another state, in a test.
fn replace(path: &Path, text: &str, read: &[u8], pause: impl Fn(&str)) -> Outcome<()> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = |role| path.with_file_name(format!(".{stem}.{}.{role}.md.tmp", std::process::id()));
    let (new, old, later) = (name("new"), name("old"), name("later"));
    // A name that is in use can hold the version that an earlier command kept, or the text of a
    // command that stopped. It stays, and nothing is written.
    if let Some(kept) = [&old, &later, &new]
        .into_iter()
        .find(|kept| fs::symlink_metadata(kept).is_ok())
    {
        return left_over(kept);
    }
    write_new(&new, text, true)?;
    pause("link");
    if let Err(error) = fs::hard_link(path, &old) {
        return fail(
            "guard_unavailable",
            format!(
                "This folder cannot keep the replaced file as {} ({error}). The ticket was not \
                 changed.{}",
                old.display(),
                clean(&[&new])
            ),
        );
    }
    pause("replace");
    // The new file is private up to this moment. It gets the access mode of the file that it replaces.
    let placed = fs::metadata(&old)
        .and_then(|replaced| fs::set_permissions(&new, replaced.permissions()))
        .and_then(|()| fs::rename(&new, path));
    if let Err(error) = placed {
        let mut message = format!("The ticket could not be replaced ({error}).");
        // The second name goes only if the ticket still holds the same bytes. If it does not,
        // the second name can be the last name of the ticket, and the message must not tell
        // the reader to remove it.
        if fs::read(path).is_ok_and(|now| fs::read(&old).is_ok_and(|kept| kept == now)) {
            message += " It was not changed.";
            message += &clean(&[&new, &old]);
        } else {
            // The second name leads to the file that was the ticket. An editor can have
            // written into it, so it is not always the text that the command read.
            message += &format!(
                " The command could not confirm that the ticket is still the file that it \
                 wanted to replace. That file also has the name {}. Keep it until the ticket \
                 is right again.",
                old.display()
            );
            message += &clean(&[&new]);
        }
        return fail("io_error", message);
    }
    pause("check");
    if fs::read(&old).is_ok_and(|replaced| replaced == read) {
        // If the folder refuses this, the write is still right. The file stays, and the next
        // write of a process with this number names it.
        let _ = fs::remove_file(&old);
        return Ok(());
    }
    pause("restore");
    let changed = "The ticket changed while it was written.";
    // Without the second name of the new file, the write cannot be withdrawn. Another command
    // can have kept a file under that name, so this call does not remove it.
    if let Err(error) = fs::hard_link(path, &later) {
        let state = match fs::read(path) {
            Ok(now) if now == text.as_bytes() => "The write is in place".to_owned(),
            Ok(_) => "The ticket holds another text than the write".to_owned(),
            Err(error) => format!("The command could not read the ticket ({error})"),
        };
        return fail(
            "conflict",
            format!(
                "{changed} The write could not be withdrawn ({error}). {state}. The file that \
                 the command replaced has the name {}.",
                old.display()
            ),
        );
    }
    pause("return");
    // If the replaced file cannot go back, each of the two names can be the last name of a
    // version of the editor. Both stay. The `later` name leads to the file that was in place at
    // the link, which an editor can have put there after the write.
    if let Err(error) = fs::rename(&old, path) {
        return fail(
            "conflict",
            format!(
                "{changed} The write could not be withdrawn ({error}). The file that the \
                 command replaced has the name {}. The file that had the place of the ticket \
                 after it also has the name {}.",
                old.display(),
                later.display()
            ),
        );
    }
    let again = || "Read the ticket again.".to_owned();
    let end = match fs::read(&later) {
        Ok(written) if written == text.as_bytes() => match clean(&[&later]) {
            left if left.is_empty() => again(),
            left => left.trim_start().to_owned(),
        },
        Ok(_) => format!(
            "The file that had the place of the ticket holds another text than the write. It \
             has the name {}. Compare it with the ticket before you remove it.",
            later.display()
        ),
        // Something else removed the file, so no name is left to tell.
        Err(error) if error.kind() == io::ErrorKind::NotFound => again(),
        Err(error) => format!(
            "The file that had the place of the ticket has the name {}. The command could not \
             read it ({error}).",
            later.display()
        ),
    };
    fail(
        "conflict",
        format!("{changed} The write was withdrawn. {end}"),
    )
}

/// Writes a new file. The name must be free: a name left by a stopped process can be a link to a
/// ticket, and `create_new` writes through no name that exists.
///
/// A `private` file is open to its owner only: it replaces a ticket, and it gets the access mode
/// of that ticket in the last step. Another new file gets the mode that the process gives to a
/// new file.
// ponytail: the new file gets the access mode of the ticket and nothing else of it. An access
// control list, an extended attribute or a file flag needs a call that the standard library
// does not have. A copy of the ticket onto the new file brings them on macOS, but the file is
// then open with the mode of the ticket during the copy, and the copy goes through the name.
// Keep them with the first dependency that has those calls.
fn write_new(path: &Path, text: &str, private: bool) -> Outcome<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    }
    let mut file = options.open(path).map_err(io_error)?;
    let written = file
        .write_all(text.as_bytes())
        // The text is on the disk before its file gets the name of a ticket.
        .and_then(|()| file.sync_all());
    written.map_err(|error| {
        let mut failure = io_error(error);
        failure.message += &clean(&[path]);
        failure
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    const TICKET: &str = "---\nid: \"DEMO-1\"\ntitle: \"Guarded\"\nstate: \"backlog\"\nlabels: []\n\
                          created_at: \"2026-01-01T00:00:00Z\"\nupdated_at: \"2026-01-01T00:00:00Z\"\n---\nBody\n";

    fn store(name: &str) -> (Store, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "agentctl-ticket-unit-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("demo")).unwrap();
        let path = root.join("demo/DEMO-1.md");
        fs::write(&path, TICKET).unwrap();
        let clock = || "2026-02-02T00:00:00Z".to_owned();
        (Store { root, clock }, path)
    }

    fn files(store: &Store) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(store.root.join("demo"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn start(ticket: &mut Ticket, _: &str) -> Outcome<(bool, ())> {
        ticket.set("state", json!("started"));
        Ok((true, ()))
    }

    // T10, regression: an editor does not take the lock, so the lock alone cannot protect its edit.
    #[test]
    fn an_edit_between_read_and_write_blocks_the_write_and_is_kept() {
        let (store, path) = store("guard");
        type Edit = fn(&Path, &str);
        let edits: [(&str, Edit); 2] = [
            ("Written into the file", |path, text| {
                fs::write(path, text).unwrap()
            }),
            ("Put in place as a new file", |path, text| {
                let other = path.with_file_name("editor-copy");
                fs::write(&other, text).unwrap();
                fs::rename(other, path).unwrap();
            }),
        ];
        for (title, edit) in edits {
            let before = fs::read_to_string(&path).unwrap();
            let edited = before.replace("title: \"", &format!("title: \"{title}. "));
            let refused = store.update("DEMO-1", |ticket, now| {
                edit(&path, &edited);
                start(ticket, now)
            });
            assert_eq!(refused.unwrap_err().code, "conflict", "{title}");
            assert_eq!(fs::read_to_string(&path).unwrap(), edited, "{title}");
            assert_eq!(files(&store), ["DEMO-1.md"], "{title}");
        }

        // The same command succeeds on the next attempt and keeps both edits.
        store.update("DEMO-1", start).unwrap();
        let written = fs::read_to_string(&path).unwrap();
        assert!(written.contains(
            "title: \"Put in place as a new file. Written into the file. Guarded\"\nstate: \"started\"\n"
        ));
        assert!(written.contains("updated_at: \"2026-02-02T00:00:00Z\"\n"));
        assert_eq!(files(&store), ["DEMO-1.md"]);
        fs::remove_dir_all(&store.root).unwrap();
    }

    // T11, regression: the second name is the same file, so it also sees an edit after the link.
    #[test]
    fn an_edit_written_into_the_file_in_the_last_step_blocks_the_write_and_is_kept() {
        let (store, path) = store("last-step");
        let edited = TICKET.replace("Guarded", "Edited in the last step");

        let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| {
            if step == "replace" {
                fs::write(&path, &edited).unwrap()
            }
        });

        assert_eq!(refused.unwrap_err().code, "conflict");
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        assert_eq!(files(&store), ["DEMO-1.md"]);
        fs::remove_dir_all(&store.root).unwrap();
    }

    // T19, regression: the editor can save again, into the new file, before its first edit is back.
    #[test]
    fn an_edit_of_the_replaced_file_is_kept_when_the_first_edit_goes_back() {
        let (store, path) = store("restore");
        let first = TICKET.replace("Guarded", "First edit");
        let second = TICKET.replace("Guarded", "Second edit");

        let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| {
            let edit = if step == "replace" { &first } else { &second };
            fs::write(&path, edit).unwrap()
        });

        let error = refused.unwrap_err();
        assert_eq!(error.code, "conflict");
        assert_eq!(fs::read_to_string(&path).unwrap(), first);
        let kept = format!(".DEMO-1.{}.later.md.tmp", std::process::id());
        assert_eq!(files(&store), [kept.as_str(), "DEMO-1.md"]);
        assert_eq!(
            fs::read_to_string(path.with_file_name(&kept)).unwrap(),
            second
        );
        assert!(error.message.contains(&kept), "{}", error.message);

        // The kept file is not a ticket. A write with the same process number names it and removes nothing.
        let refused = store.update("DEMO-1", start).unwrap_err();
        assert_eq!(refused.code, "guard_unavailable");
        assert!(refused.message.contains(&kept), "{}", refused.message);
        assert_eq!(fs::read_to_string(&path).unwrap(), first);
        assert_eq!(
            fs::read_to_string(path.with_file_name(&kept)).unwrap(),
            second
        );
        fs::remove_file(path.with_file_name(&kept)).unwrap();
        store.update("DEMO-1", start).unwrap();
        assert_eq!(files(&store), ["DEMO-1.md"]);
        fs::remove_dir_all(&store.root).unwrap();
    }

    // T22, regression: a name of the guard can be in use at the moment at which the guard needs it.
    #[test]
    fn a_file_under_a_name_of_the_guard_is_never_removed() {
        let (store, path) = store("kept");
        let name = |role| format!(".DEMO-1.{}.{role}.md.tmp", std::process::id());
        let (old, later) = (
            path.with_file_name(name("old")),
            path.with_file_name(name("later")),
        );
        let edited = TICKET.replace("Guarded", "Edited");

        // Before the write: no write, and the message names the file.
        fs::write(&later, "kept earlier").unwrap();
        let refused = replace(&path, "replacement", TICKET.as_bytes(), |_| ()).unwrap_err();
        assert_eq!(refused.code, "guard_unavailable");
        assert!(
            refused.message.contains(&name("later")),
            "{}",
            refused.message
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), TICKET);
        assert_eq!(fs::read_to_string(&later).unwrap(), "kept earlier");
        assert_eq!(files(&store), [name("later").as_str(), "DEMO-1.md"]);
        fs::remove_file(&later).unwrap();

        // The `new` name alone is in use, as after a stop while the new file was written.
        let new = path.with_file_name(name("new"));
        fs::write(&new, "text of a stopped command").unwrap();
        let refused = replace(&path, "replacement", TICKET.as_bytes(), |_| ()).unwrap_err();
        assert_eq!(refused.code, "guard_unavailable");
        assert!(
            refused.message.contains(&name("new")),
            "{}",
            refused.message
        );
        assert_eq!(
            fs::read_to_string(&new).unwrap(),
            "text of a stopped command"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), TICKET);
        fs::remove_file(&new).unwrap();

        // `create` has one name of its own in the project folder.
        let temporary = format!(".new-{}.md.tmp", std::process::id());
        fs::write(path.with_file_name(&temporary), "text of a stopped create").unwrap();
        let refused = store
            .create("demo", "title: \"New\"", "Body\n")
            .unwrap_err();
        assert_eq!(refused.code, "guard_unavailable");
        assert!(refused.message.contains(&temporary), "{}", refused.message);
        assert_eq!(
            fs::read_to_string(path.with_file_name(&temporary)).unwrap(),
            "text of a stopped create"
        );
        assert_eq!(files(&store), [temporary.as_str(), "DEMO-1.md"]);
        fs::remove_file(path.with_file_name(&temporary)).unwrap();

        // After the edit of a conflict: the write cannot be withdrawn, so it stays, and the message
        // names the file that holds the edit.
        let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| match step {
            "replace" => fs::write(&path, &edited).unwrap(),
            "restore" => fs::write(&later, "kept by another command").unwrap(),
            _ => (),
        })
        .unwrap_err();
        assert_eq!(refused.code, "conflict");
        assert!(
            refused.message.contains("is in place"),
            "{}",
            refused.message
        );
        assert!(
            refused.message.contains(&name("old")),
            "{}",
            refused.message
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
        assert_eq!(fs::read_to_string(&old).unwrap(), edited);
        assert_eq!(
            fs::read_to_string(&later).unwrap(),
            "kept by another command"
        );
        fs::remove_dir_all(&store.root).unwrap();
    }

    // T28, recovery: `later` can be the last name of a save of the editor.
    #[test]
    fn a_withdrawal_that_cannot_end_removes_nothing() {
        let (store, path) = store("no-return");
        let name = |role| format!(".DEMO-1.{}.{role}.md.tmp", std::process::id());
        let first = TICKET.replace("Guarded", "First edit");
        let second = TICKET.replace("Guarded", "Second edit");

        let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| match step {
            "replace" => fs::write(&path, &first).unwrap(),
            "return" => {
                // The editor saves again. Then another tool puts a folder in the place of the ticket.
                fs::write(&path, &second).unwrap();
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
            }
            _ => (),
        })
        .unwrap_err();

        assert_eq!(refused.code, "conflict");
        for (role, text) in [("old", &first), ("later", &second)] {
            let kept = path.with_file_name(name(role));
            assert_eq!(fs::read_to_string(kept).unwrap(), *text, "{role}");
            assert!(refused.message.contains(&name(role)), "{}", refused.message);
        }
        // The `later` file is the file that was in place, which is not always the write.
        assert!(
            !refused.message.contains("file of the write"),
            "{}",
            refused.message
        );
        fs::remove_dir_all(&store.root).unwrap();

        // The folder comes one step earlier, so the withdrawn file gets no second name. The
        // message does not say that the write is in place.
        let (store, path) = self::store("no-later");
        let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| match step {
            "replace" => fs::write(&path, &first).unwrap(),
            "restore" => {
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
            }
            _ => (),
        })
        .unwrap_err();
        assert_eq!(refused.code, "conflict");
        assert!(!refused.message.contains("in place"), "{}", refused.message);
        assert!(
            refused.message.contains(&name("old")),
            "{}",
            refused.message
        );
        let old = path.with_file_name(name("old"));
        assert_eq!(fs::read_to_string(old).unwrap(), first);
        fs::remove_dir_all(&store.root).unwrap();

        // The `later` name is in use, and the ticket cannot be read. The write can still be in
        // place, so the message does not say that the ticket is another file.
        {
            use std::os::unix::fs::PermissionsExt;
            let (store, path) = self::store("no-read");
            let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| match step {
                "replace" => fs::write(&path, &first).unwrap(),
                "restore" => {
                    fs::write(path.with_file_name(name("later")), "kept").unwrap();
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).unwrap();
                }
                _ => (),
            })
            .unwrap_err();
            assert_eq!(refused.code, "conflict");
            // A user with every privilege reads each file, so this case needs an ordinary user.
            if fs::read(&path).is_err() {
                assert!(
                    refused.message.contains("could not read the ticket"),
                    "{}",
                    refused.message
                );
            }
            fs::remove_dir_all(&store.root).unwrap();
        }

        // Another tool removes the `later` file after the first edit is back. The message names
        // no file that is gone.
        let (store, path) = self::store("no-later-file");
        let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| match step {
            "replace" => fs::write(&path, &first).unwrap(),
            "return" => fs::remove_file(path.with_file_name(name("later"))).unwrap(),
            _ => (),
        })
        .unwrap_err();
        assert_eq!(refused.code, "conflict");
        assert!(
            !refused.message.contains(&name("later")),
            "{}",
            refused.message
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), first);
        fs::remove_dir_all(&store.root).unwrap();
    }

    // T24, regression: the new text is not open to more readers than the ticket at any moment.
    #[test]
    fn the_new_file_is_private_until_it_replaces_the_ticket() {
        use std::os::unix::fs::PermissionsExt;
        let (store, path) = store("private");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        let new = path.with_file_name(format!(".DEMO-1.{}.new.md.tmp", std::process::id()));
        let seen = std::cell::Cell::new(0);

        replace(&path, "replacement", TICKET.as_bytes(), |step| {
            if step == "replace" {
                seen.set(mode(&new));
            }
        })
        .unwrap();

        assert_eq!(
            seen.get(),
            0o600,
            "the mode before the file has the name of the ticket"
        );
        assert_eq!(mode(&path), 0o666, "the mode of the ticket stays");
        assert_eq!(fs::read_to_string(&path).unwrap(), "replacement");
        fs::remove_dir_all(&store.root).unwrap();
    }

    // T20, recovery: a command that stops at any step leaves a whole ticket and removes no version.
    #[test]
    fn a_stop_at_each_step_leaves_a_whole_ticket() {
        let edited = TICKET.replace("Guarded", "Edited");
        let name = |role| format!(".DEMO-1.{}.{role}.md.tmp", std::process::id());
        // Each row: the step of the stop, an edit before it, the ticket after it, and the replaced file.
        for (step, edit, ticket, replaced) in [
            ("replace", false, TICKET, TICKET),
            ("check", false, "replacement", TICKET),
            ("check", true, "replacement", edited.as_str()),
            ("restore", true, "replacement", edited.as_str()),
            // Between the two actions of the withdrawal, the new file has a second name too.
            ("return", true, "replacement", edited.as_str()),
        ] {
            let (store, path) = store(&format!("stop-{step}-{edit}"));
            let stopped = std::panic::catch_unwind(|| {
                replace(&path, "replacement", TICKET.as_bytes(), |at| {
                    if edit && at == "replace" {
                        fs::write(&path, &edited).unwrap();
                    }
                    if at == step {
                        std::panic::resume_unwind(Box::new(()));
                    }
                })
            });
            assert!(stopped.is_err(), "{step}");
            assert_eq!(fs::read_to_string(&path).unwrap(), ticket, "{step} {edit}");
            let old = path.with_file_name(name("old"));
            assert_eq!(fs::read_to_string(&old).unwrap(), replaced, "{step} {edit}");

            // A later process with the same number does not remove the replaced file. It names the file.
            let refused = replace(&path, "next", ticket.as_bytes(), |_| ()).unwrap_err();
            assert_eq!(refused.code, "guard_unavailable", "{step} {edit}");
            assert!(
                refused.message.contains(&name("old")),
                "{}",
                refused.message
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), ticket, "{step} {edit}");
            // The refused command removes no file of the stopped command, also not its new file.
            let mut left = vec![name("old"), "DEMO-1.md".to_owned()];
            let more = match step {
                "replace" => Some("new"),
                "return" => Some("later"),
                _ => None,
            };
            if let Some(role) = more {
                left.insert(0, name(role));
                let file = path.with_file_name(name(role));
                assert_eq!(fs::read_to_string(&file).unwrap(), "replacement");
            }
            assert_eq!(files(&store), left, "{step} {edit}");

            // After the owner removes the files, a write works again.
            for file in &left[..left.len() - 1] {
                fs::remove_file(path.with_file_name(file)).unwrap();
            }
            replace(&path, "next", ticket.as_bytes(), |_| ()).unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), "next");
            assert_eq!(files(&store), ["DEMO-1.md"]);
            fs::remove_dir_all(&store.root).unwrap();
        }
    }

    // T12, negative: without the second name there is no guard, so there is no write.
    #[test]
    fn an_unavailable_guard_blocks_the_write() {
        let (store, path) = store("no-guard");
        let old = path.with_file_name(format!(".DEMO-1.{}.old.md.tmp", std::process::id()));
        fs::create_dir(&old).unwrap();
        fs::write(old.join("in-the-way"), "").unwrap();

        let refused = replace(&path, "replacement", TICKET.as_bytes(), |_| ());

        assert_eq!(refused.unwrap_err().code, "guard_unavailable");
        assert_eq!(fs::read_to_string(&path).unwrap(), TICKET);
        fs::remove_dir_all(&old).unwrap();
        assert_eq!(files(&store), ["DEMO-1.md"]);

        // The link itself fails. No volume links a folder, and a volume without hard links
        // links no file.
        let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| {
            if step == "link" {
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
            }
        });
        assert_eq!(refused.unwrap_err().code, "guard_unavailable");
        assert_eq!(files(&store), ["DEMO-1.md"]);
        fs::remove_dir_all(&store.root).unwrap();
    }

    // T29, recovery: when the new file cannot get the name of the ticket, the second name of the
    // replaced file can be the last name of the ticket. The command names each file that it leaves.
    #[test]
    fn a_ticket_that_cannot_be_replaced_keeps_its_text() {
        use std::os::unix::fs::PermissionsExt;
        let name = |role| format!(".DEMO-1.{}.{role}.md.tmp", std::process::id());

        {
            // Another tool puts a folder in the place of the ticket.
            let (store, path) = store("no-place");
            let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| {
                if step == "replace" {
                    fs::remove_file(&path).unwrap();
                    fs::create_dir(&path).unwrap();
                }
            })
            .unwrap_err();
            assert_eq!(refused.code, "io_error");
            assert!(
                refused.message.contains(&name("old")),
                "{}",
                refused.message
            );
            // The `old` file is the last copy of the ticket, so the message does not tell to remove it.
            assert!(
                !refused.message.contains("remove it"),
                "{}",
                refused.message
            );
            let old = path.with_file_name(name("old"));
            assert_eq!(fs::read_to_string(old).unwrap(), TICKET);
            assert_eq!(files(&store), [name("old"), "DEMO-1.md".to_owned()]);
            fs::remove_dir_all(&store.root).unwrap();
        }

        // An editor writes into the ticket, then another tool puts a folder in its place. The
        // second name holds the edit, so the message does not call it the text that was read.
        {
            let (store, path) = store("no-place-edit");
            let edit = TICKET.replace("Guarded", "Edit");
            let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| {
                if step == "replace" {
                    fs::write(&path, &edit).unwrap();
                    fs::remove_file(&path).unwrap();
                    fs::create_dir(&path).unwrap();
                }
            })
            .unwrap_err();
            assert_eq!(refused.code, "io_error");
            assert!(
                !refused.message.contains("that it read"),
                "{}",
                refused.message
            );
            let old = path.with_file_name(name("old"));
            assert_eq!(fs::read_to_string(old).unwrap(), edit);
            assert!(
                refused.message.contains(&name("old")),
                "{}",
                refused.message
            );
            fs::remove_dir_all(&store.root).unwrap();
        }

        // Another tool puts another file in the place of the ticket, and the new file is gone.
        // The ticket can be read, and it is not the text that the command read.
        {
            let (store, path) = store("no-place-other");
            let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| {
                if step == "replace" {
                    fs::remove_file(&path).unwrap();
                    fs::write(&path, "another file").unwrap();
                    fs::remove_file(path.with_file_name(name("new"))).unwrap();
                }
            })
            .unwrap_err();
            assert_eq!(refused.code, "io_error");
            assert!(
                refused.message.contains(&name("old")),
                "{}",
                refused.message
            );
            assert!(
                !refused.message.contains("remove it"),
                "{}",
                refused.message
            );
            let old = path.with_file_name(name("old"));
            assert_eq!(fs::read_to_string(old).unwrap(), TICKET);
            assert_eq!(fs::read_to_string(&path).unwrap(), "another file");
            assert_eq!(files(&store), [name("old"), "DEMO-1.md".to_owned()]);
            fs::remove_dir_all(&store.root).unwrap();
        }

        // Only the new file is gone. The ticket is the same file, so its second name goes.
        {
            let (store, path) = store("no-place-same");
            let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| {
                if step == "replace" {
                    fs::remove_file(path.with_file_name(name("new"))).unwrap();
                }
            })
            .unwrap_err();
            assert_eq!(refused.code, "io_error");
            assert_eq!(fs::read_to_string(&path).unwrap(), TICKET);
            assert_eq!(files(&store), ["DEMO-1.md"]);
            fs::remove_dir_all(&store.root).unwrap();
        }

        // The folder closes. The ticket is whole, and the command cannot remove its two files.
        let (store, path) = store("no-place-closed");
        let folder = path.parent().unwrap();
        let mode = |mode| fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
        let refused = replace(&path, "replacement", TICKET.as_bytes(), |step| {
            if step == "replace" {
                mode(0o555);
            }
        });
        mode(0o755);
        // A user with every privilege writes into a closed folder, so this case needs an ordinary user.
        if let Err(refused) = refused {
            assert_eq!(refused.code, "io_error");
            for role in ["new", "old"] {
                assert!(refused.message.contains(&name(role)), "{}", refused.message);
            }
            // The `new` file can hold a text that is in no other file.
            assert!(
                refused.message.contains("before you remove it"),
                "{}",
                refused.message
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), TICKET);
            assert_eq!(
                files(&store),
                [name("new"), name("old"), "DEMO-1.md".to_owned()]
            );
        }
        fs::remove_dir_all(&store.root).unwrap();
    }

    #[test]
    fn a_change_that_writes_nothing_leaves_the_file_and_its_time() {
        let (store, path) = store("unchanged");
        store.update("DEMO-1", |_, _| Ok((false, ()))).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), TICKET);
        assert_eq!(files(&store), ["DEMO-1.md"]);
        fs::remove_dir_all(&store.root).unwrap();
    }

    #[test]
    fn two_folders_with_one_key_are_refused() {
        let folders = ["abc".to_owned(), "ABC".to_owned(), "other".to_owned()];
        assert_eq!(key_folder(&folders, "ABC").unwrap_err().code, "conflict");
        assert_eq!(key_folder(&folders, "OTHER").unwrap(), Some("other"));
        assert_eq!(key_folder(&folders, "NONE").unwrap(), None);
        // An ID names its key in capitals.
        assert_eq!(key_folder(&folders, "other").unwrap(), None);
    }

    #[test]
    fn a_ticket_never_moves_back() {
        // Each row: the current state, then whether a move to started, review, completed, canceled does nothing.
        for (current, unchanged) in [
            ("triage", [false, false, false, false]),
            ("backlog", [false, false, false, false]),
            ("todo", [false, false, false, false]),
            ("started", [true, false, false, false]),
            ("review", [true, true, false, false]),
            ("completed", [true, true, true, true]),
            ("canceled", [true, true, true, true]),
        ] {
            for (target, expected) in TARGETS.iter().zip(unchanged) {
                assert_eq!(
                    already_there(current, target),
                    expected,
                    "{current} to {target}"
                );
            }
        }
    }

    #[test]
    fn a_time_bound_has_the_form_that_the_commands_write() {
        for time in [
            "2026-01-31T23:59:59Z",
            "2026-12-01T00:00:00Z",
            "2026-01-31",
            "2026-04-30",
            "2024-02-29",
            "2000-02-29T00:00:00Z",
        ] {
            assert!(is_time(time), "{time}");
        }
        for text in [
            "",
            "2026-01-31T23:59:59",
            "2026-01-31T23:59:59+09:00",
            "2026-01-31 23:59:59Z",
            "2026-00-10",
            "2026-13-10",
            "2026-01-00",
            "2026-01-32",
            "2026-02-29",
            "2026-02-30",
            "2100-02-29",
            "2026-04-31",
            "2026-06-31T00:00:00Z",
            "2026-01-31T24:00:00Z",
            "2026-01-31T00:60:00Z",
            "2026-01-31T00:00:60Z",
            "2026-01-31T00:00",
            "２０２６-01-31",
        ] {
            assert!(!is_time(text), "{text}");
        }
    }

    #[test]
    fn times_are_utc_calendar_dates() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_782_399), "2000-02-28T23:59:59Z");
        assert_eq!(utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(utc(1_798_761_599), "2026-12-31T23:59:59Z");
        assert_eq!(utc(4_107_542_400), "2100-03-01T00:00:00Z");
    }

    #[test]
    fn a_heading_inside_fenced_code_is_text() {
        let time = "### 2026-01-02T00:00:00Z";
        // Each row: a body, its description, and its thread.
        for (body, description, thread) in [
            (
                "Intro\n```\n## Comments\n```\nMore\n\n## Comments\n\nReal\n",
                "Intro\n```\n## Comments\n```\nMore",
                Some("Real"),
            ),
            (
                "~~~\n## Comments\n~~~\n## Comments\nT",
                "~~~\n## Comments\n~~~",
                Some("T"),
            ),
            // A fence ends with at least as many marks of its kind, and nothing after them.
            (
                "````\n```\n## Comments\n````\n## Comments\nT",
                "````\n```\n## Comments\n````",
                Some("T"),
            ),
            (
                "```\n``` x\n## Comments\n```\n## Comments\nT",
                "```\n``` x\n## Comments\n```",
                Some("T"),
            ),
            (
                "```rust\n## Comments\n```  \n## Comments\nT",
                "```rust\n## Comments\n```",
                Some("T"),
            ),
            (
                "```\n## Comments\n```\u{1c}\n## Comments\nT",
                "```\n## Comments\n```\u{1c}",
                Some("T"),
            ),
            (
                "```\n## Comments\n~~~\n## Comments\nT",
                "```\n## Comments\n~~~\n## Comments\nT",
                None,
            ),
            ("```\n## Comments\nT", "```\n## Comments\nT", None),
            // These lines do not start a fence.
            ("``` a`b\n## Comments\nT", "``` a`b", Some("T")),
            ("    ```\n## Comments\nT", "```", Some("T")),
            ("\t```\n## Comments\nT", "```", Some("T")),
            ("-```\n## Comments\nT", "-```", Some("T")),
            (
                "1234567890. ```\n## Comments\nT",
                "1234567890. ```",
                Some("T"),
            ),
            (
                "~~~ a`b\n## Comments\n~~~\n## Comments\nT",
                "~~~ a`b\n## Comments\n~~~",
                Some("T"),
            ),
            // A fence in a list item ends with the item.
            ("- ```\n  code\n## Comments\nT", "- ```\n  code", Some("T")),
            ("* ```\n## Comments\nT", "* ```", Some("T")),
            (
                "1. ```\n   ## Comments\n   ```\n## Comments\nT",
                "1. ```\n   ## Comments\n   ```",
                Some("T"),
            ),
            (
                "- ```\n  ## Comments\n- ```\n## Comments\nT",
                "- ```\n  ## Comments\n- ```",
                Some("T"),
            ),
            (
                "   ```\n## Comments\n      ```\n## Comments\n```\n## Comments\nT",
                "```\n## Comments\n      ```\n## Comments\n```",
                Some("T"),
            ),
            // Line ends.
            (
                "```\r\n## Comments\r\n```\r\n## Comments\r\nT",
                "```\r\n## Comments\r\n```",
                Some("T"),
            ),
            ("## Comments \t\r\nT", "", Some("T")),
            ("## Comments\r \nT", "## Comments\r \nT", None),
            ("## Comments x\n## Comments\nT", "## Comments x", Some("T")),
        ] {
            let (found, rest) = split_body(body);
            assert_eq!(
                (found.trim(), rest.map(str::trim)),
                (description, thread),
                "{body:?}"
            );
        }

        // Only the form of time that a command writes starts a comment.
        let dated = format!("{time}\n\n### 2026-01-03\n\nText");
        assert_eq!(comment_count(Some(&dated)), 1);
        // Four spaces before a mark start no fenced code, also in the first line of a thread.
        let indented = format!("Body\n## Comments\n\n    ~~~\n\n{time}\nActual");
        assert_eq!(comment_count(split_body(&indented).1), 1);

        let thread = format!("{time}\n\n```\n{time}\n```\n\n### Note\n\n{time}\r\n\nLast");
        assert_eq!(comment_count(Some(&thread)), 2);
        assert_eq!(comment_count(None), 0);
    }

    #[test]
    fn a_plain_number_has_one_of_the_documented_forms() {
        for (text, number) in [
            ("7", json!(7)),
            ("-7", json!(-7)),
            ("007", json!(7)),
            ("-0", json!(0)),
            (
                "12345678901234567890",
                json!(12_345_678_901_234_567_890_u64),
            ),
            ("1.5", json!(1.5)),
            ("01.5", json!(1.5)),
            ("-0.5", json!(-0.5)),
            ("01e2", json!(100.0)),
            ("1E-2", json!(0.01)),
            ("1e-07", json!(1e-7)),
        ] {
            assert_eq!(scalar(text), Some(number), "{text}");
        }
        for text in [
            "1.", ".5", "1.2.3", "-", "1e", "1e+", "+1", "1_000", "0x10", "inf", "nan", "1 000",
            "1e400", "１２",
        ] {
            assert_eq!(scalar(text), Some(json!(text)), "{text}");
        }
    }
}
