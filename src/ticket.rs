//! Local ticket commands on a folder of Markdown files, one file per ticket.
//!
//! Layout: `<root>/<project>/<KEY>-<n>.md`. KEY is the folder name in capitals. The frontmatter
//! holds the fields. The body is the description and an optional `## Comments` section.
//! The owner's configuration file names the root. A request cannot change it. The commands of
//! this module only read the folder, except `move`, which the configuration must allow.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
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
/// The targets of `transition` in the Markdown adapter of the catalog.
const TARGETS: [&str; 4] = ["started", "review", "completed", "canceled"];
/// The lock file of the Markdown adapter, so the two writers take turns.
const LOCK: &str = ".tracker.lock";
const LOCK_WAIT: Duration = Duration::from_secs(5);
const COMMENTS: &str = "## Comments";
const DEFAULT_LIMIT: usize = 50;
const MAX_LIMIT: usize = 500;
/// The most that one result gives of a description or of a thread.
const MAX_TEXT_BYTES: usize = 64 * 1024;
const MAX_TITLE_CHARS: usize = 200;
/// The most that one read prints. One ticket with both of its texts at their limits is smaller.
const MAX_RESULT_BYTES: usize = 1024 * 1024;
/// The lists and objects of a value in JSON form, one inside the other. A line of `get` puts two
/// objects around the value, and a JSON reader with a limit of 128 must take that line.
const MAX_JSON_DEPTH: usize = 125;
/// The flag of an open that does not wait at a pipe, where this file knows its value.
/// ponytail: on another system the kind is checked on the path, one step before the open.
#[cfg(target_os = "macos")]
const NO_WAIT: Option<i32> = Some(0x0004);
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
const NO_WAIT: Option<i32> = Some(0o4000);
#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
const NO_WAIT: Option<i32> = None;

#[derive(Debug, Serialize)]
pub(crate) struct TicketError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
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

fn io_error(error: io::Error) -> TicketError {
    TicketError {
        code: "io_error",
        message: format!("The ticket folder is not accessible: {}.", error.kind()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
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

/// The text of a regular file. The open of a pipe without a writer would not return, so the
/// open does not wait, and the kind is that of the open file: a pipe that takes the place of
/// the file after a check of the path is not read.
fn regular_file_text(path: &Path) -> Option<String> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    if let Some(flag) = NO_WAIT {
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, flag);
    }
    if NO_WAIT.is_none() && !fs::metadata(path).is_ok_and(|file| file.is_file()) {
        return None;
    }
    let mut file = options.open(path).ok()?;
    let mut text = String::new();
    (file.metadata().ok()?.is_file() && file.read_to_string(&mut text).is_ok()).then_some(text)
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
        // An empty or relative HOME names no folder of a user.
        (None, Some(home)) if Path::new(&home).is_absolute() => {
            Path::new(&home).join(".config/agentctl/config.json")
        }
        _ => return missing(),
    };
    let Some(text) = regular_file_text(&path) else {
        return missing();
    };
    // A struct also takes a JSON list as its fields in their order. The file must name them.
    let named = serde_json::from_str::<Value>(&text)
        .is_ok_and(|config| config.is_object() && config["tickets"].is_object());
    match serde_json::from_str::<Config>(&text) {
        Ok(Config {
            tickets: Some(tickets),
        }) if named && tickets.root.is_absolute() && tickets.root.is_dir() => Ok(tickets),
        _ => missing(),
    }
}

/// Runs one `agentctl ticket` command and returns the JSON lines to print.
/// A heading of a ticket that holds its acceptance list, in the order of the search. The exit
/// list of a parent ticket is the last choice.
const ACCEPTANCE: [&str; 4] = ["인수 조건", "확인 방법", "Acceptance", "완료 조건"];

/// The ticket as the Epic of `agentctl dev start --ticket`. This reads the ticket and writes
/// nothing.
pub(crate) fn epic(id: &str, scopes: &[&str]) -> Outcome<String> {
    let unusable = |scope: &&str| scope.is_empty() || scope.chars().any(char::is_control);
    if ticket_key(id).is_none() || scopes.iter().any(unusable) {
        return usage();
    }
    let store = Store {
        root: configuration()?.root,
    };
    let path = store.path(&store.projects()?, id)?;
    let ticket = store.read(&path)?;
    let description = split_body(&ticket.body).0;
    epic_text(id, &ticket.text("title"), description, scopes).map_or_else(
        || {
            let fault = "has no list item under an acceptance heading. Add one.";
            fail("invalid_ticket", format!("{} {fault}", path.display()))
        },
        Ok,
    )
}

/// One acceptance item for each top-level list item under the acceptance heading. A checked box
/// is a result that is already true, so it is a `keep` item. Lines inside fenced code are text.
fn epic_text(id: &str, title: &str, description: &str, scopes: &[&str]) -> Option<String> {
    let listed = |line: &str| line.starts_with("- ") || line.starts_with("* ");
    let lines = unfenced(description, |line| line.starts_with("## ") || listed(line));
    let items = ACCEPTANCE.iter().find_map(|name| {
        let (mut inside, mut items) = (false, Vec::new());
        for (_, line) in &lines {
            if let Some(heading) = line.strip_prefix("## ") {
                inside = heading.contains(name);
            } else if inside {
                let item = line[2..].trim();
                let done = ["[x] ", "[X] "]
                    .iter()
                    .find_map(|mark| item.strip_prefix(mark));
                let result = done.unwrap_or_else(|| item.strip_prefix("[ ]").unwrap_or(item));
                if !result.trim().is_empty() {
                    items.push((done.is_some(), result.trim()));
                }
            }
        }
        (!items.is_empty()).then_some(items)
    })?;
    // A title is one line in the Epic.
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = format!("# {id} {title}\n\n## Acceptance\n\n");
    for (number, (done, result)) in items.iter().enumerate() {
        let keep = if *done { " (keep)" } else { "" };
        text += &format!("- A{}{keep}: {result}\n", number + 1);
    }
    if !scopes.is_empty() {
        text += "\n## Scope\n\n";
        for scope in scopes {
            text += &format!("- {scope}\n");
        }
    }
    Some(text + "\n## Out of scope\n\n- none\n")
}

pub(crate) fn run(args: &[&str]) -> Outcome<Vec<Value>> {
    let Some((verb, rest)) = args.split_first() else {
        return usage();
    };
    // Each command checks its arguments before it reads the configuration and the folder, so an
    // argument outside its form gets one answer, with each configuration and each folder.
    let store = || configuration().map(|tickets| Store { root: tickets.root });

    let lines: Outcome<Vec<Value>> = match *verb {
        "projects" => {
            Args::parse(rest, &[], &[], &[])?.positional(0)?;
            Ok(vec![
                json!({"type": "ticket_projects", "projects": store()?.projects()?}),
            ])
        }
        "list" => {
            let args = Args::parse(rest, &["--since", "--limit"], &["--state", "--label"], &[])?;
            let [project] = args.positional(1)?[..] else {
                return usage();
            };
            let states = args.all("--state");
            if !is_name(project) || states.iter().any(|state| !STATES.contains(state)) {
                return usage();
            }
            let labels = args.all("--label");
            let since = match args.one("--since") {
                None => "",
                Some(time) if is_time(time) => time,
                Some(_) => return usage(),
            };
            let limit = args.limit()?;
            let store = store()?;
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
                        .all(|label| ticket.labels.iter().any(|own| own == label))
                })
                .filter(|ticket| ticket.created_at.as_str() >= since)
                .collect();
            let mut list = listing(&matched, limit);
            list.insert("project".into(), json!(project));
            list.insert("states".into(), Value::Object(counts));
            Ok(vec![Value::Object(list)])
        }
        "ready" => {
            let args = Args::parse(rest, &["--under", "--limit"], &[], &[])?;
            let [project] = args.positional(1)?[..] else {
                return usage();
            };
            let under = args.one("--under");
            if !is_name(project) || under.is_some_and(|id| ticket_key(id).is_none()) {
                return usage();
            }
            let limit = args.limit()?;
            let store = store()?;
            let projects = store.projects()?;
            // A parent, a child and a linked ticket can be in another project.
            let mut tickets = store.tickets(&projects, project)?;
            let own = tickets.len();
            for other in projects.iter().filter(|other| *other != project) {
                tickets.extend(store.tickets(&projects, other)?);
            }
            let by_id: HashMap<&str, &Summary> = tickets
                .iter()
                .map(|ticket| (ticket.id.as_str(), ticket))
                .collect();
            let parents: HashSet<&str> = tickets
                .iter()
                .filter_map(|ticket| ticket.parent.as_deref())
                .collect();
            let completed = |id: &String| {
                by_id
                    .get(id.as_str())
                    .is_some_and(|ticket| ticket.state == "completed")
            };
            // Whether the ticket is below `--under`, and whether it and each ticket above it are
            // free: each link goes to a completed ticket, and each parent has a file and is open.
            let place = |ticket: &Summary| {
                let (mut inside, mut free) = (under.is_none(), true);
                let (mut current, mut seen) = (ticket, vec![ticket.id.as_str()]);
                loop {
                    free &= current.links().all(completed);
                    let Some(parent) = current.parent.as_deref().filter(|id| !id.is_empty()) else {
                        break;
                    };
                    inside |= under == Some(parent);
                    match by_id.get(parent) {
                        // A closed parent holds the ticket, and the tickets above it still count
                        // for `--under`.
                        Some(next) if !seen.contains(&parent) => {
                            free &= !matches!(next.state.as_str(), "completed" | "canceled");
                            seen.push(parent);
                            current = next;
                        }
                        _ => {
                            free = false;
                            break;
                        }
                    }
                }
                (inside, free)
            };
            let (ready, blocked): (Vec<_>, Vec<_>) = tickets[..own]
                .iter()
                .filter(|ticket| matches!(ticket.state.as_str(), "backlog" | "todo"))
                .filter(|ticket| ticket.works() && !parents.contains(ticket.id.as_str()))
                .map(|ticket| (ticket, place(ticket)))
                .filter(|(_, (inside, _))| *inside)
                .partition(|(_, (_, free))| *free);
            let first: Vec<&Summary> = ready
                .iter()
                .take(limit)
                .map(|(ticket, _)| *ticket)
                .collect();
            let mut list = listing(&first, limit);
            list.insert("matched".into(), json!(ready.len()));
            list.insert("blocked".into(), json!(blocked.len()));
            list.insert("project".into(), json!(project));
            if let Some(under) = under {
                list.insert("under".into(), json!(under));
            }
            Ok(vec![Value::Object(list)])
        }
        "tree" => {
            let [root] = Args::parse(rest, &[], &[], &[])?.positional(1)?[..] else {
                return usage();
            };
            if ticket_key(root).is_none() {
                return usage();
            }
            let store = store()?;
            let projects = store.projects()?;
            // The root must have a file: an answer without it would look like an empty tree.
            store.path(&projects, root)?;
            let mut tickets = Vec::new();
            for project in &projects {
                tickets.extend(store.tickets(&projects, project)?);
            }
            tickets.sort_by(|a, b| a.order().cmp(&b.order()));
            // ponytail: one pass over all tickets for each depth; a parent-to-children map if a
            // folder gets deep. A loop of parents adds nothing new, so it ends.
            let mut inside = HashSet::from([root]);
            let mut grew = true;
            while grew {
                grew = false;
                for ticket in &tickets {
                    let below = |parent: &str| inside.contains(parent);
                    if ticket.parent.as_deref().is_some_and(below) {
                        grew |= inside.insert(&ticket.id);
                    }
                }
            }
            let states: HashMap<&str, &str> = tickets
                .iter()
                .map(|ticket| (ticket.id.as_str(), ticket.state.as_str()))
                .collect();
            let (mut rows, mut outside) = (Vec::new(), Map::new());
            for ticket in tickets
                .iter()
                .filter(|ticket| inside.contains(ticket.id.as_str()))
            {
                rows.push(json!([
                    ticket.id,
                    ticket.state,
                    ticket.short_title(),
                    ticket.level,
                    ticket.parent,
                    ticket.depends_on,
                    ticket.blocked_by
                ]));
                for link in ticket
                    .links()
                    .filter(|link| !inside.contains(link.as_str()))
                {
                    outside.insert(link.clone(), json!(states.get(link.as_str())));
                }
            }
            Ok(vec![json!({
                "type": "ticket_tree",
                "root": root,
                "columns": ["id", "state", "title", "level", "parent", "depends_on", "blocked_by"],
                "rows": rows,
                "outside": outside,
            })])
        }
        "children" => {
            let args = Args::parse(rest, &["--limit"], &[], &[])?;
            let [parent] = args.positional(1)?[..] else {
                return usage();
            };
            if ticket_key(parent).is_none() {
                return usage();
            }
            let limit = args.limit()?;
            let store = store()?;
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
            let mut list = listing(&matched, limit);
            list.insert("parent".into(), json!(parent));
            Ok(vec![Value::Object(list)])
        }
        "get" => {
            let args = Args::parse(rest, &[], &[], &["--meta", "--comments"])?;
            let ids = &args.positional;
            if ids.is_empty() || ids.iter().any(|id| ticket_key(id).is_none()) {
                return usage();
            }
            let store = store()?;
            let (mut lines, mut size) = (Vec::new(), 0);
            for id in ids {
                // The projects are listed for each ID, so a project that goes away during the
                // command gives `not_found` for its ticket, also after this listing.
                let path = store.path(&store.projects()?, id)?;
                let ticket = store.read(&path)?;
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
        "move" => {
            let args = Args::parse(rest, &["--to"], &[], &[])?;
            let [id] = args.positional(1)?[..] else {
                return usage();
            };
            let Some(to) = args.one("--to").filter(|to| TARGETS.contains(to)) else {
                return usage();
            };
            if ticket_key(id).is_none() {
                return usage();
            }
            let config = configuration()?;
            if !config.write {
                return fail(
                    "not_permitted",
                    "Set tickets.write to true in the configuration to allow moves. Nothing was written.",
                );
            }
            let store = Store { root: config.root };
            Ok(vec![store.move_ticket(id, to, &|| {})?])
        }
        _ => usage(),
    };
    let lines = lines?;
    let size: usize = lines.iter().map(|line| line.to_string().len() + 1).sum();
    if size > MAX_RESULT_BYTES {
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
    /// `once` and `repeated` flags take one value, which does not start with `--`. A `switch`
    /// takes none. Everything else is refused.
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
                // A flag is never the value of another flag.
                let Some(&value) = rest.next().filter(|value| !value.starts_with("--")) else {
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
        // A limit is digits without a sign and without a zero at the start.
        let Some(text) = self.one("--limit") else {
            return Ok(DEFAULT_LIMIT);
        };
        let digits = !text.starts_with('0') && text.bytes().all(|byte| byte.is_ascii_digit());
        match text.parse() {
            Ok(limit) if digits && (1..=MAX_LIMIT).contains(&limit) => Ok(limit),
            _ => usage(),
        }
    }
}

/// A project folder name: letters, digits, `-` and `_`. It cannot hold a path.
fn is_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// `ABC-12` gives the key `ABC` and the number 12. A key is the name of a folder in capitals, so
/// it has no small letter.
fn ticket_key(id: &str) -> Option<(&str, u64)> {
    let (key, number) = id.rsplit_once('-')?;
    let digits = !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit());
    let capitals = is_name(key) && !key.bytes().any(|byte| byte.is_ascii_lowercase());
    (capitals && digits)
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

/// A UTC time in the form of the folder format, `2026-01-31T00:00:00Z`, or its date alone.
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

/// Preserve IDs such as `1E-2` before interpreting plain numbers.
fn link(key: &str, text: &str) -> Option<Value> {
    let text = text.trim();
    (matches!(key, "parent" | "blocked_by" | "depends_on") && ticket_key(text).is_some())
        .then(|| json!(text))
}

/// The scalars that the writers of the folder and Obsidian write: JSON in double quotes, single
/// quotes and plain words.
#[cfg(test)]
fn scalar(text: &str) -> Option<Value> {
    field_value("", text, false)
}

fn field_value(key: &str, text: &str, in_list: bool) -> Option<Value> {
    if let Some(id) = link(key, text) {
        return Some(id);
    }
    // get wraps a field twice. tree wraps level once more in the rows array.
    // A block list contributes a container outside the inline JSON.
    let reserved = usize::from(key == "level") + usize::from(in_list);
    let text = text.trim();
    if text.starts_with(['"', '[', '{']) {
        let mut rest = text;
        return json(&mut rest, reserved).filter(|_| rest.is_empty());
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

/// The value in JSON form at the start of `rest`: a text, a list or an object on one line.
/// `depth` is the number of lists and objects around it. A number follows the rule of a plain
/// number, so it is exact or it is text with each of its characters, and the file stays
/// readable. As in JSON, it has no zero at its start before another digit.
fn json(rest: &mut &str, depth: usize) -> Option<Value> {
    let blank = |rest: &mut &str| *rest = rest.trim_start_matches([' ', '\t']);
    blank(rest);
    Some(match rest.chars().next()? {
        '"' => Value::String(json_text(rest)?),
        open @ ('[' | '{') if depth < MAX_JSON_DEPTH => {
            let close = if open == '[' { ']' } else { '}' };
            let (mut items, mut fields) = (Vec::new(), Map::new());
            *rest = &rest[1..];
            blank(rest);
            let mut more = !rest.starts_with(close);
            while more {
                if open == '{' {
                    blank(rest);
                    let name = json_text(rest)?;
                    blank(rest);
                    *rest = rest.strip_prefix(':')?;
                    fields.insert(name, json(rest, depth + 1)?);
                } else {
                    items.push(json(rest, depth + 1)?);
                }
                blank(rest);
                more = rest.starts_with(',');
                if more {
                    *rest = &rest[1..];
                }
            }
            *rest = rest.strip_prefix(close)?;
            if open == '[' {
                Value::Array(items)
            } else {
                Value::Object(fields)
            }
        }
        _ => {
            let word = |next: char| next.is_ascii_alphanumeric() || "+-.".contains(next);
            let (word, after) = rest.split_at(rest.find(|next| !word(next)).unwrap_or(rest.len()));
            *rest = after;
            let digits = word.strip_prefix('-').unwrap_or(word).as_bytes();
            let zero = digits.len() > 1 && digits[0] == b'0' && digits[1].is_ascii_digit();
            match word {
                "true" => json!(true),
                "false" => json!(false),
                "null" => Value::Null,
                _ if number_form(word) && !zero => number(word).unwrap_or_else(|| json!(word)),
                _ => return None,
            }
        }
    })
}

/// The text in double quotes at the start of `rest`, with the escapes of JSON.
fn json_text(rest: &mut &str) -> Option<String> {
    let mut escaped = false;
    let end = rest.strip_prefix('"')?.find(|next| {
        let end = next == '"' && !escaped;
        escaped = next == '\\' && !escaped;
        end
    })?;
    let (text, after) = rest.split_at(end + 2);
    *rest = after;
    serde_json::from_str(text).ok()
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

/// A text without the blank lines around it. The indent of its first line stays: with four
/// spaces the line is code, and without them it can start fenced code.
fn unpadded(text: &str) -> &str {
    let text = text.trim_end();
    let first = text.len() - text.trim_start().len();
    &text[text[..first].rfind('\n').map_or(0, |end| end + 1)..]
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
    let heading = |line: &str| line.trim_end_matches([' ', '\t']) == COMMENTS;
    match unfenced(body, heading).first() {
        Some(&(at, line)) => (&body[..at], Some(&body[at + line.len()..])),
        None => (body, None),
    }
}

/// The comments of a thread: each has a time with seconds as its heading, outside fenced code.
/// Another heading is text, also a date alone.
fn comment_count(thread: Option<&str>) -> usize {
    let comment = |line: &str| {
        let time = line.strip_prefix("### ").map(str::trim_end);
        time.is_some_and(|time| time.len() > 10 && is_time(time))
    };
    thread.map_or(0, |thread| unfenced(thread, comment).len())
}

struct Field {
    key: String,
    value: Value,
}

/// One ticket file: the fields of its frontmatter in the order of the file, and its body.
struct Ticket {
    fields: Vec<Field>,
    body: String,
}

/// The end of the name of a field, if the frontmatter line starts a field.
fn key_end(line: &str) -> Option<usize> {
    line.find(':').filter(|colon| {
        !line.starts_with(|first: char| first.is_whitespace() || "#-:".contains(first))
            && line[colon + 1..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
    })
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
        let mut closed = false;
        for (index, line) in lines.by_ref().enumerate() {
            let unreadable = || format!("has an unreadable frontmatter line {}", index + 2);
            // An indented `---` is no end: a field after it must not go into the description.
            if line.trim_end() == "---" {
                closed = true;
                break;
            }
            let item = line.trim_start().strip_prefix("- ");
            let key_end = key_end(line);
            let list = fields
                .last_mut()
                .filter(|field| matches!(field.value, Value::Null | Value::Array(_)));
            if let (Some(item), Some(field)) = (item, list) {
                let item = field_value(&field.key, item, true);
                let item = item.ok_or_else(unreadable)?;
                match &mut field.value {
                    Value::Array(items) => items.push(item),
                    value => *value = json!([item]),
                }
            } else if let Some(colon) = key_end {
                let (key, text) = (&line[..colon], &line[colon + 1..]);
                let value = field_value(key, text, false);
                fields.push(Field {
                    key: key.to_owned(),
                    value: value.ok_or_else(unreadable)?,
                });
            } else if !line.trim().is_empty() {
                return Err(unreadable());
            }
        }
        if !closed {
            return Err(no_frontmatter.into());
        }
        let ticket = Self {
            fields,
            body: lines.collect::<Vec<_>>().join("\n"),
        };
        if !STATES.contains(&ticket.state().as_str()) {
            return Err(format!(
                "has a state that is not one of {}",
                STATES.join(", ")
            ));
        }
        for key in ["blocked_by", "depends_on"] {
            match ticket.value(key) {
                None | Some(Value::Null | Value::String(_)) => (),
                Some(Value::Array(items)) if items.iter().all(Value::is_string) => (),
                _ => return Err(format!("has a non-text dependency in {key}")),
            }
        }
        Ok(ticket)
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
                .map(|field| (field.key.clone(), field.value.clone()))
                .collect(),
        )
    }
}

struct Summary {
    id: String,
    number: u64,
    state: String,
    title: String,
    labels: Vec<String>,
    parent: Option<String>,
    level: Value,
    depends_on: Vec<String>,
    blocked_by: Vec<String>,
    created_at: String,
}

impl Summary {
    fn order(&self) -> (&str, u64, &str) {
        (&self.created_at, self.number, &self.id)
    }

    /// Each ticket that must be completed before this one starts.
    fn links(&self) -> impl Iterator<Item = &String> {
        self.blocked_by.iter().chain(&self.depends_on)
    }

    /// Whether the level lets the ticket hold work of its own: `task`, `subtask` or no level.
    fn works(&self) -> bool {
        self.level.is_null() || matches!(self.level.as_str(), Some("task" | "subtask"))
    }

    fn short_title(&self) -> String {
        let mut title: String = self.title.chars().take(MAX_TITLE_CHARS).collect();
        if title.len() < self.title.len() {
            title.push('…');
        }
        title
    }
}

/// The rows of the `limit` most recently created tickets, oldest first.
fn listing(matched: &[&Summary], limit: usize) -> Map<String, Value> {
    let rows: Vec<Value> = matched[matched.len().saturating_sub(limit)..]
        .iter()
        .map(|ticket| json!([ticket.id, ticket.state, ticket.short_title()]))
        .collect();
    let mut list = Map::new();
    list.insert("type".into(), json!("ticket_list"));
    list.insert("matched".into(), json!(matched.len()));
    list.insert("columns".into(), json!(["id", "state", "title"]));
    list.insert("rows".into(), Value::Array(rows));
    list
}

/// `[[ABC-1]]`, the form of a link in Obsidian, gives `ABC-1`.
fn unlink(link: &str) -> &str {
    let inner = link
        .strip_prefix("[[")
        .and_then(|link| link.strip_suffix("]]"));
    inner.unwrap_or(link)
}

struct Store {
    root: PathBuf,
}

/// The names in a folder with their kinds. The kind of a link is "link", so a caller that asks for
/// a folder or a file never follows a link out of the root.
fn names(folder: &Path) -> Outcome<Vec<(String, fs::FileType)>> {
    entries(folder).map_err(io_error)
}

fn entries(folder: &Path) -> io::Result<Vec<(String, fs::FileType)>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if let Ok(name) = entry.file_name().into_string() {
            names.push((name, entry.file_type()?));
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

    fn path(&self, projects: &[String], id: &str) -> Outcome<PathBuf> {
        let Some((key, _)) = ticket_key(id) else {
            return usage();
        };
        if let Some(folder) = key_folder(projects, key)? {
            let (folder, file) = (self.root.join(folder), format!("{id}.md"));
            // The folder must hold this name as it is written here. A volume that ignores case
            // would also open a file with a name in another case, and that file is not a ticket.
            let listed = match entries(&folder) {
                // The project went away after the listing of the projects: it holds no ticket.
                Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
                listed => listed.map_err(io_error)?,
            };
            if listed
                .iter()
                .any(|(name, kind)| *name == file && kind.is_file())
            {
                return Ok(folder.join(file));
            }
        }
        fail("not_found", "No such ticket.")
    }

    /// One ticket file. Each form of a line end is one line end, as for the other reader of the
    /// folder: a carriage return alone ends a line too.
    fn read(&self, path: &Path) -> Outcome<Ticket> {
        parsed(path, fs::read(path))
    }

    /// Every ticket of one project, oldest first. One unreadable file stops the command.
    /// `project` must be one of `projects`, so it cannot hold a path.
    fn tickets(&self, projects: &[String], project: &str) -> Outcome<Vec<Summary>> {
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
            let ticket = self.read(&folder.join(&name))?;
            // A field of links is a list of links or one link.
            let links = |field: &str| -> Vec<String> {
                let links = match ticket.value(field) {
                    Some(Value::Array(links)) => links.iter().collect(),
                    Some(link) => vec![link],
                    None => Vec::new(),
                };
                let links = links.into_iter().filter_map(Value::as_str);
                links.map(|link| unlink(link).to_owned()).collect()
            };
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
                // One word in the place of a list is one label. A filter compares text, so a
                // list keeps no label of another kind.
                labels: match ticket.value("labels") {
                    Some(Value::Array(labels)) => {
                        let labels = labels.iter().filter_map(Value::as_str);
                        labels.map(str::to_owned).collect()
                    }
                    Some(Value::String(label)) => vec![label.clone()],
                    _ => Vec::new(),
                },
                parent: parent
                    .and_then(Value::as_str)
                    .map(unlink)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned),
                level: ticket.value("level").cloned().unwrap_or(Value::Null),
                depends_on: links("depends_on"),
                blocked_by: links("blocked_by"),
                created_at: ticket.text("created_at"),
            });
        }
        tickets.sort_by(|a, b| a.order().cmp(&b.order()));
        Ok(tickets)
    }
}

/// The ticket in the bytes of the file at `path`.
fn parsed(path: &Path, bytes: io::Result<Vec<u8>>) -> Outcome<Ticket> {
    let ticket = bytes
        .map_err(|error| format!("cannot be read ({})", error.kind()))
        .and_then(|bytes| {
            let text = String::from_utf8(bytes).map_err(|_| "is not UTF-8 text".to_owned())?;
            Ticket::parse(&text.replace("\r\n", "\n").replace('\r', "\n"))
        });
    ticket.or_else(|fault| {
        fail(
            "invalid_ticket",
            format!("{} {fault}. Correct the file.", path.display()),
        )
    })
}

/// Whether the adapter's `transition` moves a ticket from `from` to `to`: only forward, and
/// from `started` to `review`.
fn allowed(from: &str, to: &str) -> bool {
    let stage = |state: &str| match state {
        "triage" => 0,
        "backlog" => 1,
        "todo" => 2,
        "started" | "review" => 3,
        _ => 4,
    };
    stage(from) < stage(to) || (from == "started" && to == "review")
}

/// `text` with each frontmatter line of a key in `changes` set to its new value in JSON form,
/// and a line for each key that it does not have before the end of the frontmatter. Every other
/// byte stays, also the line end of each line.
fn changed_text(text: &str, changes: &[(&str, &str)]) -> String {
    let mut lines = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest.find(['\n', '\r']).unwrap_or(rest.len());
        let ending = if rest[end..].starts_with("\r\n") {
            2
        } else {
            usize::from(end < rest.len())
        };
        lines.push((&rest[..end], &rest[end..end + ending]));
        rest = &rest[end + ending..];
    }
    let close = lines
        .iter()
        .skip(1)
        .position(|(line, _)| line.trim_end() == "---")
        .map_or(lines.len(), |at| at + 1);
    let field = |key: &str, value: &str| format!("{key}: {}", json!(value));
    let mut out = String::new();
    let mut found = HashSet::new();
    for (at, (line, ending)) in lines.iter().enumerate() {
        if at == close {
            for (key, value) in changes.iter().filter(|(key, _)| !found.contains(key)) {
                out += &field(key, value);
                out += lines[at - 1].1;
            }
        }
        let key = key_end(line)
            .filter(|_| at > 0 && at < close)
            .map(|end| &line[..end]);
        match changes.iter().find(|(name, _)| Some(*name) == key) {
            Some((key, value)) => {
                found.insert(key);
                out += &field(key, value);
            }
            None => out += line,
        }
        out += ending;
    }
    out
}

/// The time now in UTC, in the form `2026-01-31T00:00:00Z`.
fn now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let (days, time) = (seconds / 86_400, seconds % 86_400);
    // The civil date of a day count, after Howard Hinnant's `civil_from_days`.
    let shifted = days + 719_468;
    let (era, of_era) = (shifted / 146_097, shifted % 146_097);
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let day_of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + u64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        time / 3600,
        time / 60 % 60,
        time % 60
    )
}

impl Store {
    /// The lock of the adapter on the root, held until the file closes. It waits `LOCK_WAIT`.
    fn lock(&self) -> Outcome<fs::File> {
        let path = self.root.join(LOCK);
        // A new file is made without a link, and an old one must be a regular file.
        let file = match fs::File::create_new(&path) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&path).is_ok_and(|kind| kind.is_file()) {
                    return fail(
                        "io_error",
                        format!(
                            "{} is not a regular file. Nothing was written.",
                            path.display()
                        ),
                    );
                }
                fs::OpenOptions::new().append(true).open(&path)
            }
            file => file,
        }
        .map_err(io_error)?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(fs::TryLockError::WouldBlock) if start.elapsed() < LOCK_WAIT => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(fs::TryLockError::WouldBlock) => {
                    return fail(
                        "busy",
                        "Another writer holds the lock of the ticket folder. Nothing was written. Try again.",
                    );
                }
                Err(fs::TryLockError::Error(error)) => return Err(io_error(error)),
            }
        }
    }

    /// Moves one ticket to `to` under the lock of the adapter. `before_rename` runs after the
    /// write of the temporary file, so a test can change the ticket there.
    fn move_ticket(&self, id: &str, to: &str, before_rename: &dyn Fn()) -> Outcome<Value> {
        // An unknown ticket ends before the lock, so it makes no lock file.
        self.path(&self.projects()?, id)?;
        let _lock = self.lock()?;
        let path = self.path(&self.projects()?, id)?;
        let bytes = fs::read(&path).map_err(io_error)?;
        let ticket = parsed(&path, Ok(bytes.clone()))?;
        let from = ticket.state();
        let line = |changed: bool| json!({"type": "ticket_moved", "id": id, "from": from, "to": to, "changed": changed});
        if from == to {
            return Ok(line(false));
        }
        if !allowed(&from, to) {
            return fail(
                "invalid_transition",
                format!("A ticket in the state {from} does not move to {to}."),
            );
        }
        let time = now();
        let mut changes = vec![("state", to), ("updated_at", time.as_str())];
        let closed = format!("{to}_at");
        if ["completed", "canceled"].contains(&to) {
            changes.push((closed.as_str(), time.as_str()));
        }
        let invalid = || {
            fail(
                "invalid_ticket",
                format!(
                    "{} has a form that a move cannot change. Correct the file.",
                    path.display()
                ),
            )
        };
        let Ok(text) = String::from_utf8(bytes.clone()) else {
            return invalid();
        };
        let text = changed_text(&text, &changes);
        // The new text must hold the old values and the new ones, and nothing else.
        let Ok(moved) = parsed(&path, Ok(text.clone().into_bytes())) else {
            return invalid();
        };
        let new_value = |key: &str| {
            changes
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| json!(value))
        };
        let pairs = |fields: &[Field]| -> Vec<(String, Value)> {
            fields
                .iter()
                .map(|field| (field.key.clone(), field.value.clone()))
                .collect()
        };
        let mut expected: Vec<(String, Value)> = ticket
            .fields
            .iter()
            .map(|field| {
                (
                    field.key.clone(),
                    new_value(&field.key).unwrap_or_else(|| field.value.clone()),
                )
            })
            .collect();
        for (key, value) in &changes {
            if ticket.value(key).is_none() {
                expected.push(((*key).to_owned(), json!(value)));
            }
        }
        let same = moved.body == ticket.body && pairs(&moved.fields) == expected;
        if !same {
            return invalid();
        }

        // The time in the name keeps a file that an earlier process with this pid left apart.
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temp = path.with_file_name(format!(
            ".{id}.md.{}.{nanos}.agentctl.tmp",
            std::process::id()
        ));
        let mut file = fs::File::create_new(&temp).map_err(io_error)?;
        let replaced = (|| {
            // The mode comes before the text, so no partial copy is open to more users.
            file.set_permissions(fs::metadata(&path)?.permissions())?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            before_rename();
            if fs::read(&path)? != bytes {
                return Ok(false);
            }
            fs::rename(&temp, &path).map(|()| true)
        })();
        match replaced {
            Ok(true) => Ok(line(true)),
            outcome => {
                let _ = fs::remove_file(&temp);
                match outcome {
                    Err(error) => Err(io_error(error)),
                    _ => fail(
                        "changed_meanwhile",
                        format!(
                            "{} changed during the move. It stays as it is. Try again.",
                            path.display()
                        ),
                    ),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // B4: an editor that writes the ticket after the read under the lock keeps its text.
    #[test]
    fn a_ticket_that_changed_before_the_rename_stays() {
        let root = std::env::temp_dir().join(format!("agentctl-move-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("demo")).unwrap();
        let path = root.join("demo/DEMO-1.md");
        fs::write(&path, "---\nstate: todo\n---\nBody\n").unwrap();
        let store = Store { root: root.clone() };
        let edited = "---\nstate: todo\n---\nBody of the editor\n";
        let error = store
            .move_ticket("DEMO-1", "started", &|| fs::write(&path, edited).unwrap())
            .unwrap_err();
        assert_eq!(error.code, "changed_meanwhile");
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        let mut names: Vec<_> = fs::read_dir(root.join("demo"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["DEMO-1.md"]);
        // Without the editor, the same move changes the ticket.
        assert_eq!(
            store.move_ticket("DEMO-1", "started", &|| {}).unwrap()["changed"],
            true
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_acceptance_list_of_a_ticket_becomes_an_epic() {
        let epic = |body: &str| epic_text("DEMO-1", "A\ttitle\nof two lines", body, &[]);
        let head = "# DEMO-1 A title of two lines\n\n## Acceptance\n\n";
        let tail = "\n## Out of scope\n\n- none\n";
        // A plain item, a box, a checked box, and a subheading inside the section.
        let body =
            "## Acceptance\n- one\n### part\n- [ ] two\n- [X] three\n- [ ]   \n## Notes\n- other\n";
        let items = "- A1: one\n- A2: two\n- A3 (keep): three\n";
        assert_eq!(epic(body), Some(format!("{head}{items}{tail}")));
        // The acceptance heading goes before the exit heading of a parent, in each order.
        let both = "## ✅ 완료 조건\n- [ ] exit\n## ✅ 인수 조건\n- [ ] accept\n";
        assert_eq!(epic(both), Some(format!("{head}- A1: accept\n{tail}")));
        assert_eq!(
            epic("## ✅ 완료 조건\n- [ ] exit\n"),
            Some(format!("{head}- A1: exit\n{tail}"))
        );
        assert_eq!(
            epic("## ✅ 확인 방법\n* [ ] check\n"),
            Some(format!("{head}- A1: check\n{tail}"))
        );
        // No heading, no item, an item inside fenced code, and an indented item.
        for body in [
            "- [ ] one\n",
            "## Acceptance\ntext\n",
            "## Acceptance\n```\n- [ ] one\n```\n",
            "## Acceptance\n  - [ ] one\n",
            "### Acceptance\n- [ ] one\n",
        ] {
            assert_eq!(epic(body), None, "{body:?}");
        }
        let scoped = epic_text(
            "DEMO-1",
            "T",
            "## Acceptance\n- one\n",
            &["src/a.rs", "src/b/"],
        );
        let scope = "\n## Scope\n\n- src/a.rs\n- src/b/\n";
        assert_eq!(
            scoped,
            Some(format!(
                "# DEMO-1 T\n\n## Acceptance\n\n- A1: one\n{scope}{tail}"
            ))
        );
    }

    #[test]
    fn two_folders_with_one_key_are_refused() {
        let folders = ["abc".to_owned(), "ABC".to_owned(), "other".to_owned()];
        assert_eq!(key_folder(&folders, "ABC").unwrap_err().code, "conflict");
        assert_eq!(key_folder(&folders, "OTHER").unwrap(), Some("other"));
        assert_eq!(key_folder(&folders, "NONE").unwrap(), None);
        // An ID names its key in capitals.
        assert_eq!(key_folder(&folders, "other").unwrap(), None);
        // A list of such a project stops before it reads the folder, also on a volume that
        // cannot hold the two folders.
        let store = Store {
            root: PathBuf::from("/nonexistent"),
        };
        let refused = store.tickets(&folders, "abc").err();
        assert_eq!(refused.map(|error| error.code), Some("conflict"));
        // So does a `get` of a ticket of that project.
        let refused = store.path(&folders, "ABC-1").err();
        assert_eq!(refused.map(|error| error.code), Some("conflict"));
    }

    #[test]
    fn a_time_bound_has_the_form_of_the_folder_format() {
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
            // A line with a list marker does not end a fence.
            (
                "```\n- ```\n## Comments\nT",
                "```\n- ```\n## Comments\nT",
                None,
            ),
            // A fence on a later line of a list item does not end with the item.
            (
                "- step\n  ```\n  code\n## Comments\nT",
                "- step\n  ```\n  code\n## Comments\nT",
                None,
            ),
            // Its end line has at most three spaces, as outside a list.
            (
                "- step\n  ~~~\n  code\n   ~~~\n## Comments\nT",
                "- step\n  ~~~\n  code\n   ~~~",
                Some("T"),
            ),
            (
                "- step\n  ~~~\n  code\n    ~~~\n## Comments\nT",
                "- step\n  ~~~\n  code\n    ~~~\n## Comments\nT",
                None,
            ),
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
            // A line of marks with less indent ends the item, and it starts new fenced code.
            (
                "- ~~~\n  code\n~~~\n## Comments\nT",
                "- ~~~\n  code\n~~~\n## Comments\nT",
                None,
            ),
            // The end line of fenced code on the line of a list marker has at most three spaces
            // more than the text of the item: five spaces end it, and the next marks start anew.
            (
                "- ```\n  code\n     ```\n  ```\n## Comments\nT",
                "- ```\n  code\n     ```\n  ```\n## Comments\nT",
                None,
            ),
            // Six spaces do not end it. The next marks do, and the heading is found.
            (
                "- ```\n  code\n      ```\n  ```\n## Comments\nT",
                "- ```\n  code\n      ```\n  ```",
                Some("T"),
            ),
            // A line of marks with less indent ends the item. After four spaces it starts no
            // fenced code.
            (
                "123. ~~~\n    ~~~\n## Comments\nT",
                "123. ~~~\n    ~~~",
                Some("T"),
            ),
            // `+` is a list marker, and `)` ends the number of one.
            (
                "+ ```\n  ## Comments\n  ```\n## Comments\nT",
                "+ ```\n  ## Comments\n  ```",
                Some("T"),
            ),
            (
                "1) ```\n   ## Comments\n   ```\n## Comments\nT",
                "1) ```\n   ## Comments\n   ```",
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
            // Only spaces and tabs can follow the heading. `Store::read` gives every line end as `\n`.
            ("## Comments \t\nT", "", Some("T")),
            ("## Comments x\n## Comments\nT", "## Comments x", Some("T")),
        ] {
            let (found, rest) = split_body(body);
            assert_eq!(
                (found.trim(), rest.map(str::trim)),
                (description, thread),
                "{body:?}"
            );
        }

        // Only a time with seconds starts a comment.
        let dated = format!("{time}\n\n### 2026-01-03\n\nText");
        assert_eq!(comment_count(Some(&dated)), 1);
        // One space comes before the time, and only white space follows it.
        let spaced = format!("{time} \t\n\n###  2026-01-03T00:00:00Z\n\n{time} x");
        assert_eq!(comment_count(Some(&spaced)), 1);
        // Four spaces before a mark start no fenced code, also in the first line of a thread.
        let indented = format!("Body\n## Comments\n\n    ~~~\n\n{time}\nActual");
        assert_eq!(comment_count(split_body(&indented).1), 1);

        let thread = format!("{time}\n\n```\n{time}\n```\n\n### Note\n\n{time}\n\nLast");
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
            "1.",
            ".5",
            "1.2.3",
            "-",
            "1e",
            "1e+",
            "+1",
            "1_000",
            "0x10",
            "inf",
            "nan",
            "1 000",
            "1e400",
            "１２",
            "18446744073709551616",
            // A single quote at the start only makes no quoted text.
            "'Draft",
            "'",
            // A mark of a text of more than one line is a word when no such text follows.
            "|",
            ">",
        ] {
            assert_eq!(scalar(text), Some(json!(text)), "{text}");
        }
        assert_eq!(scalar("'It''s'"), Some(json!("It's")));
        // The text between the quotes is not checked.
        assert_eq!(scalar("'x'y'"), Some(json!("x'y")));
        for (text, value) in [
            ("", Value::Null),
            ("null", Value::Null),
            ("~", Value::Null),
            ("true", json!(true)),
            ("false", json!(false)),
            ("{\"a\": 1}", json!({"a": 1})),
        ] {
            assert_eq!(scalar(text), Some(value), "{text}");
        }
        // In a value in JSON form, a number that a plain value keeps as text is text too, with
        // each of its characters. A number inside a text of that value stays as it is.
        for (text, value) in [
            (
                "[18446744073709551616, 18446744073709551615]",
                json!(["18446744073709551616", u64::MAX]),
            ),
            (
                "[-9223372036854775809, -9223372036854775808]",
                json!(["-9223372036854775809", i64::MIN]),
            ),
            (
                "[1e400, -1E+400, 1.5e3]",
                json!(["1e400", "-1E+400", 1500.0]),
            ),
            (
                "{\"1e400\": [2e400], \"text\": \"3e400 \\\" 4e400\"}",
                json!({"1e400": ["2e400"], "text": "3e400 \" 4e400"}),
            ),
            // A number follows the rule of a plain number, also near the limit of a decimal
            // number, and `-0` is the whole number 0.
            (
                "[1797693134862315708e290, 0.1234567890123456789]",
                json!([1.797_693_134_862_315_7e308, 0.123_456_789_012_345_68]),
            ),
            ("[-0, 0e5, -0.0, 1E2]", json!([0, 0.0, -0.0, 100.0])),
            // The other parts are JSON: the white space, the three words, and a field twice.
            ("[ ]", json!([])),
            ("{ }", json!({})),
            ("[\t1 ,\t\"x\" ]", json!([1, "x"])),
            (
                "{\"a\": 1, \"a\": [true, false, null]}",
                json!({"a": [true, false, null]}),
            ),
            ("\"\\u00e9\\n\\/\"", json!("é\n/")),
        ] {
            assert_eq!(scalar(text), Some(value), "{text}");
        }
        // A text that is not JSON is no value, also with a number of that kind in it.
        for text in [
            "\"open",
            "[007]",
            "[1e]",
            "[1.]",
            "[-]",
            "[00018446744073709551616]",
            "[1e400",
            "[NaN]",
            // The name of a field is a text, and a list has no comma at its start or end.
            "{1e400: 1}",
            "{1: 1}",
            "{\"a\" 1}",
            "{\"a\": 1,}",
            "{\"a\": }",
            "[1,]",
            "[,1]",
            "[1 2]",
            "[1] x",
            "\"a\" \"b\"",
            "[tru]",
            "[True]",
            "[01]",
            "[-01.5]",
            "[1.e5]",
            "[+1]",
            "[\"\\x\"]",
            "[\"a\tb\"]",
            "\"\\ud800\"",
        ] {
            assert_eq!(scalar(text), None, "{text}");
        }
        // Lists inside one another have a greatest depth.
        let nested = |depth| scalar(&format!("{}{}", "[".repeat(depth), "]".repeat(depth)));
        assert!(nested(125).is_some() && nested(126).is_none());
    }

    #[test]
    fn a_project_folder_that_went_away_holds_no_ticket() {
        let store = Store {
            root: std::env::temp_dir().join("agentctl-no-such-root"),
        };
        let listed = ["demo".to_owned()];
        assert_eq!(store.path(&listed, "DEMO-1").unwrap_err().code, "not_found");
    }
}
