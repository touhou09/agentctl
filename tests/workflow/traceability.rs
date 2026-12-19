//! Compares the test map with the architecture and the test sources.

use std::collections::{BTreeMap, BTreeSet};

const ARCHITECTURE: &str = include_str!("../../docs/m0-architecture.md");
const MAP: &str = include_str!("../../docs/m1-workflow-engine.md");
const SOURCES: &[&str] = &[
    include_str!("cases.rs"),
    include_str!("findings.rs"),
    include_str!("rules.rs"),
    include_str!("storage.rs"),
    include_str!("traceability.rs"),
    include_str!("../../src/access.rs"),
    include_str!("../../src/store.rs"),
    include_str!("../../src/workflow/policy.rs"),
    include_str!("../../src/workflow/rules.rs"),
];

/// The text between a heading and the next heading of any level.
fn section<'a>(document: &'a str, heading: &str) -> &'a str {
    let start = document.find(&format!("\n{heading}\n")).expect(heading) + heading.len() + 2;
    let rest = &document[start..];
    &rest[..rest.find("\n#").unwrap_or(rest.len())]
}

/// First cell and the rest of each table row, without the header and the separator.
fn rows(section: &str) -> BTreeMap<&str, &str> {
    let lines = section.lines().filter(|line| line.starts_with("| "));
    let cells = lines.filter_map(|line| line[2..].split_once(" | "));
    cells
        .skip(1)
        .filter(|(first, _)| !first.starts_with("---"))
        .collect()
}

/// Names of functions that have a `#[test]` attribute.
fn tests() -> BTreeSet<&'static str> {
    let mut names = BTreeSet::new();
    for source in SOURCES {
        for part in source.split("#[test]\n").skip(1) {
            let declaration = part.trim_start().strip_prefix("fn ");
            names.extend(declaration.and_then(|rest| rest.split('(').next()));
        }
    }
    names
}

fn named(cell: &str) -> Vec<&str> {
    cell.split('`').skip(1).step_by(2).collect()
}

#[test]
fn every_case_rule_and_hold_of_the_architecture_has_an_existing_test() {
    let tests = tests();
    let mut rules: BTreeSet<&str> = rows(section(ARCHITECTURE, "### Phase rules"))
        .into_keys()
        .filter(|key| key.starts_with(|first: char| first.is_ascii_digit()))
        .collect();
    rules.extend(rows(section(ARCHITECTURE, "### Cross-cutting rules")).keys());
    let cases: BTreeSet<&str> = rows(section(ARCHITECTURE, "### Acceptance cases"))
        .into_keys()
        .collect();
    let holds: BTreeSet<&str> = rows(section(ARCHITECTURE, "### Holds"))
        .into_keys()
        .collect();
    assert_eq!((rules.len(), cases.len(), holds.len()), (35, 57, 9));
    for (heading, expected) in [
        ("### Acceptance cases", cases),
        ("### Rules", rules),
        ("### Holds", holds),
    ] {
        let mapped = rows(section(MAP, heading));
        let keys: BTreeSet<&str> = mapped.keys().copied().collect();
        assert_eq!(keys, expected, "{heading}");
        for (key, cell) in mapped {
            let names = named(cell);
            assert!(!names.is_empty(), "{key} names no test");
            for name in names {
                assert!(tests.contains(name), "{key}: {name} does not exist");
            }
        }
    }
    for cell in rows(section(MAP, "### Exit criteria of M1")).values() {
        for name in named(cell) {
            assert!(tests.contains(name), "{name} does not exist");
        }
    }
}

#[test]
fn the_name_of_a_case_test_starts_with_its_case() {
    for (case, cell) in rows(section(MAP, "### Acceptance cases")) {
        let digits: String = case.chars().filter(char::is_ascii_digit).collect();
        let letter = case[1 + digits.len()..].to_owned();
        let prefix = format!("a{digits:0>2}{letter}_");
        assert!(named(cell)[0].starts_with(&prefix), "{case}: {cell}");
    }
}
