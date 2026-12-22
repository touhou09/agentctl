//! Turns an Epic into Story > Task > Subtask with fixed rules and no model.
//!
//! An outcome heading is a Story. Entries about the same code name or command are one Task.
//! Each acceptance entry is one Subtask. IDs come from the Epic's own names, so they do not
//! change when entries move or when others are added.

use super::{Epic, Plan, Story, Subtask, Task};
use std::collections::BTreeSet;

struct Entry<'a> {
    id: &'a str,
    text: &'a str,
    /// The leading words of each code span. The first one is the subject.
    names: Vec<Vec<&'a str>>,
}

pub(super) fn derive(epic: &Epic) -> Plan {
    let text_of = |id: &String| {
        let entry = epic.acceptance.iter().find(|(known, _)| known == id);
        entry.map_or("", |(_, text)| text.as_str())
    };
    let entries: Vec<Entry> = epic
        .outcomes
        .iter()
        .flat_map(|(_, ids)| ids)
        .map(|id| Entry {
            id,
            text: text_of(id),
            names: names(text_of(id)),
        })
        .collect();
    let dependencies = dependencies(&entries);

    let prefix = match slug(&epic.title).replace('-', "_") {
        name if name.starts_with(|c: char| c.is_ascii_lowercase()) => name,
        _ => format!("epic_{}", &epic.digest[..8.min(epic.digest.len())]),
    };
    let paths = match epic.scope.is_empty() {
        true if epic.tauri_app => vec!["src-tauri/src/".to_owned()],
        true => vec!["src/".to_owned()],
        false => epic.scope.clone(),
    };
    let mut used = BTreeSet::new();
    // Two long names can be equal after they were cut.
    let mut unique = |id: String, entry: &str| match used.insert(id.clone()) {
        true => id,
        false => format!("{id}.{entry}"),
    };

    let mut rows = entries.iter().zip(dependencies);
    let mut stories = Vec::new();
    for (heading, ids) in &epic.outcomes {
        let title = match heading.is_empty() {
            true => &epic.title,
            false => heading,
        };
        let first = ids.first().map_or("", String::as_str);
        let name = Some(slug(title)).filter(|name| !name.is_empty());
        let name = name.unwrap_or_else(|| first.to_owned());
        let mut tasks: Vec<(Option<&[&str]>, Task)> = Vec::new();
        for (entry, depends_on) in rows.by_ref().take(ids.len()) {
            let subject = entry.names.first().map(Vec::as_slice);
            let subtask = subtask(epic, entry, depends_on, &prefix, &paths);
            let same = tasks.iter_mut().find(|(known, _)| match (known, subject) {
                (Some(known), Some(subject)) => subject.starts_with(known),
                _ => false,
            });
            if let Some((_, task)) = same {
                task.subtasks.push(subtask);
                continue;
            }
            let code = slug(&subject.unwrap_or_default().join(" "));
            let id = match code.is_empty() {
                true => format!("T.{}", entry.id),
                false => format!("T.{name}.{code}"),
            };
            let title = match subject {
                Some(words) => words.join(" "),
                None => subtask.title.clone(),
            };
            tasks.push((
                subject,
                Task {
                    id: unique(id, entry.id),
                    title,
                    depends_on: Vec::new(),
                    subtasks: vec![subtask],
                },
            ));
        }
        let risks = epic.risks.iter().filter(|(id, _)| ids.contains(id));
        stories.push(Story {
            id: unique(format!("S.{name}"), first),
            title: title.clone(),
            risks: risks.map(|(_, risk)| *risk).collect(),
            depends_on: Vec::new(),
            tasks: tasks.into_iter().map(|(_, task)| task).collect(),
        });
    }
    Plan {
        token_limit: None,
        autonomy: None,
        stories,
        open_questions: epic.open_questions.clone(),
    }
}

fn subtask(
    epic: &Epic,
    entry: &Entry,
    depends_on: Vec<String>,
    prefix: &str,
    paths: &[String],
) -> Subtask {
    let test = format!(
        "{prefix}_{}",
        entry.id.to_lowercase().replace(['-', '.'], "_")
    );
    let keeps = epic.keep.iter().any(|id| id == entry.id);
    Subtask {
        id: format!("ST.{}", entry.id),
        title: entry.text.chars().take(72).collect(),
        covers: vec![entry.id.to_owned()],
        acceptance: entry.text.to_owned(),
        test_file: format!(
            "{}tests/{test}.rs",
            if epic.tauri_app { "src-tauri/" } else { "" }
        ),
        tests: vec![test],
        paths: if keeps { Vec::new() } else { paths.to_vec() },
        depends_on,
        keeps,
    }
}

/// The words of each code span before its arguments: `slugify("a b")` gives `slugify`.
fn names(text: &str) -> Vec<Vec<&str>> {
    text.split('`')
        .skip(1)
        .step_by(2)
        .map(|span| span.split('(').next().unwrap_or(span))
        .map(|span| span.split_whitespace().collect::<Vec<_>>())
        .filter(|words| !slug(&words.join(" ")).is_empty())
        .collect()
}

/// An entry waits for the entries in its `(after A1, A2)`. It also waits for the first earlier
/// entry about a name that it mentions, unless the stated order says the opposite.
fn dependencies(entries: &[Entry]) -> Vec<Vec<String>> {
    let stated: Vec<Vec<&str>> = entries.iter().map(|entry| after(entry.text)).collect();
    let mut edges: Vec<BTreeSet<usize>> = stated
        .iter()
        .map(|ids| {
            let position = |id: &&str| entries.iter().position(|entry| entry.id == *id);
            ids.iter().filter_map(position).collect()
        })
        .collect();
    for index in 0..entries.len() {
        for name in &entries[index].names {
            let first = entries[..index].iter().position(|earlier| {
                let subject = earlier.names.first();
                subject.is_some_and(|subject| name.starts_with(subject))
            });
            if let Some(first) = first.filter(|first| !reaches(&edges, *first, index)) {
                edges[index].insert(first);
            }
        }
    }
    (0..entries.len())
        .map(|index| {
            let mut ids: Vec<String> = edges[index]
                .iter()
                .map(|dependency| format!("ST.{}", entries[*dependency].id))
                .collect();
            // The plan validation names an unknown ID.
            let unknown = stated[index]
                .iter()
                .filter(|id| entries.iter().all(|entry| entry.id != **id));
            ids.extend(unknown.map(|id| format!("ST.{id}")));
            ids
        })
        .collect()
}

fn reaches(edges: &[BTreeSet<usize>], from: usize, to: usize) -> bool {
    let mut seen = BTreeSet::new();
    let mut open = vec![from];
    while let Some(index) = open.pop() {
        if index == to {
            return true;
        }
        if seen.insert(index) {
            open.extend(&edges[index]);
        }
    }
    false
}

fn after(text: &str) -> Vec<&str> {
    let list = text
        .trim_end()
        .strip_suffix(')')
        .and_then(|text| text.rsplit_once("(after "))
        .map_or("", |(_, list)| list);
    let ids = list.split(',').map(str::trim);
    ids.filter(|id| !id.is_empty()).collect()
}

/// Lowercase ASCII words with hyphens, at most 24 bytes. Empty for text in another script,
/// because a part of its words would be a wrong name.
fn slug(text: &str) -> String {
    if text.chars().any(|c| c.is_alphabetic() && !c.is_ascii()) {
        return String::new();
    }
    let words: Vec<String> = text
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let mut slug = words.join("-");
    slug.truncate(24);
    slug.trim_end_matches('-').to_owned()
}
