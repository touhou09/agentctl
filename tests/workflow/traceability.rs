//! Compares the test map with the architecture and with what the named tests really do.
//!
//! A name proves nothing. So this module runs the named tests again with a trace, and compares
//! the rules and holds in the trace with those that the architecture expects.

use std::collections::{BTreeMap, BTreeSet};

const ARCHITECTURE: &str = include_str!("../../docs/m0-architecture.md");
const MAP: &str = include_str!("../../docs/m1-workflow-engine.md");
/// The module of each source. A unit test has another binary, so it has no module here.
const SOURCES: &[(&str, &str)] = &[
    ("cases", include_str!("cases.rs")),
    ("findings", include_str!("findings.rs")),
    ("invariants", include_str!("invariants.rs")),
    ("properties", include_str!("properties.rs")),
    ("rules", include_str!("rules.rs")),
    ("storage", include_str!("storage.rs")),
    ("traceability", include_str!("traceability.rs")),
    ("", include_str!("../../src/access.rs")),
    ("", include_str!("../../src/store.rs")),
    ("", include_str!("../../src/workflow/policy.rs")),
    ("", include_str!("../../src/workflow/rules.rs")),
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

/// Names and modules of the functions that have a `#[test]` attribute.
fn tests() -> BTreeMap<&'static str, &'static str> {
    let mut names = BTreeMap::new();
    for (module, source) in SOURCES {
        for part in source.split("#[test]\n").skip(1) {
            let declaration = part.trim_start().strip_prefix("fn ");
            let name = declaration.and_then(|rest| rest.split('(').next());
            names.extend(name.map(|name| (name, *module)));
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
                assert!(tests.contains_key(name), "{key}: {name} does not exist");
            }
        }
    }
    for cell in rows(section(MAP, "### Exit criteria of M1")).values() {
        for name in named(cell) {
            assert!(tests.contains_key(name), "{name} does not exist");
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

/// What one test did, from its trace.
#[derive(Default)]
struct Done {
    rules: BTreeSet<String>,
    opened: BTreeSet<String>,
    cleared: BTreeSet<String>,
}

/// Runs the named tests in a second process and reads their trace.
fn run(names: &BTreeSet<&str>) -> BTreeMap<String, Done> {
    let tests = tests();
    let path = std::env::temp_dir().join(format!("agentctl-trace-{}", std::process::id()));
    std::fs::write(&path, "").unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .arg("--exact")
        .args(names.iter().map(|name| format!("{}::{name}", tests[name])))
        .env("AGENTCTL_TRACE", &path)
        .output()
        .unwrap();
    let trace = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    let report = String::from_utf8_lossy(&output.stdout);
    let expected = format!("ok. {} passed; 0 failed; 0 ignored", names.len());
    assert!(report.contains(&expected), "{report}");

    let mut done: BTreeMap<String, Done> = BTreeMap::new();
    let mut open: BTreeMap<(&str, &str), BTreeSet<String>> = BTreeMap::new();
    for line in trace.lines() {
        let fields: Vec<_> = line.split('\t').collect();
        let [test, workflow, rules, holds] = fields[..] else {
            panic!("{line}");
        };
        let list = |text: &str| -> BTreeSet<String> {
            let items = text.split(',').filter(|item| !item.is_empty());
            items.map(str::to_owned).collect()
        };
        let name = test.rsplit("::").next().unwrap();
        let test_done = done.entry(name.to_owned()).or_default();
        let names = list(rules).into_iter();
        let names = names.map(|rule| rule.trim_start_matches('R').to_owned());
        test_done.rules.extend(names);
        let now = list(holds);
        let before = open
            .insert((test, workflow), now.clone())
            .unwrap_or_default();
        test_done.cleared.extend(before.difference(&now).cloned());
        test_done.opened.extend(now);
    }
    done
}

/// The rules that an expected result requires. Each entry lists alternatives.
fn required_rules(expected: &str) -> Vec<Vec<String>> {
    let mut required = Vec::new();
    // A sentence with a negation names what must not happen.
    let negative = |text: &str| {
        let words: Vec<_> = text.split(|c: char| !c.is_alphanumeric()).collect();
        let no = |word: &&str| ["No", "no", "not", "never", "Never"].contains(word);
        words.iter().any(no)
    };
    for sentence in expected
        .split(['.', ',', ';'])
        .filter(|text| !negative(text))
    {
        let words: Vec<_> = sentence.split_whitespace().collect();
        let name = |word: &str| word.trim_matches(|c: char| !c.is_alphanumeric()).to_owned();
        for (index, word) in words.iter().enumerate() {
            if word.eq_ignore_ascii_case("rule") {
                let mut rules = vec![name(words[index + 1])];
                if words.get(index + 2) == Some(&"or") {
                    rules.push(name(words[index + 3]));
                }
                required.push(rules);
            }
            let word = name(word);
            let alternative = index > 0 && words[index - 1] == "or";
            if word.len() == 2 && word.starts_with('X') && !alternative {
                required.push(vec![word]);
            }
        }
    }
    required
}

#[test]
fn every_named_test_shows_the_rule_or_hold_that_it_stands_for() {
    let map = |heading| rows(section(MAP, heading));
    let headings = ["### Acceptance cases", "### Rules", "### Holds"];
    let cells = headings
        .iter()
        .flat_map(|heading| map(heading).into_values());
    let done = run(&cells.flat_map(named).collect());
    let all = |cell: &str, what: fn(&Done) -> &BTreeSet<String>| -> BTreeSet<String> {
        let tests = named(cell).into_iter().filter_map(|name| done.get(name));
        tests.flat_map(|test| what(test).iter().cloned()).collect()
    };

    let mut wrong = Vec::new();
    for (rule, cell) in map("### Rules") {
        if !all(cell, |test| &test.rules).contains(rule) {
            wrong.push(format!("rule {rule} did not run in {cell}"));
        }
    }
    for (hold, cell) in map("### Holds") {
        let hold = hold.trim_matches('`');
        let opened = all(cell, |test| &test.opened).contains(hold);
        if !opened || !all(cell, |test| &test.cleared).contains(hold) {
            wrong.push(format!("hold {hold} was not opened and cleared in {cell}"));
        }
    }
    let mut compared = 0;
    let cases = map("### Acceptance cases");
    for (case, row) in rows(section(ARCHITECTURE, "### Acceptance cases")) {
        let expected = row.trim_end_matches(" |").rsplit(" | ").next().unwrap();
        let rules = all(cases[case], |test| &test.rules);
        for alternatives in required_rules(expected) {
            compared += 1;
            if !alternatives.iter().any(|rule| rules.contains(rule)) {
                wrong.push(format!("{case} needs rule {alternatives:?}, got {rules:?}"));
            }
        }
        for part in expected.split("old `").skip(1) {
            compared += 1;
            let hold = part.split('`').next().unwrap();
            if !all(cases[case], |test| &test.opened).contains(hold) {
                wrong.push(format!("{case} needs hold {hold}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(compared > 60, "only {compared} expectations were read");
}

#[test]
fn every_invariant_has_a_regression_test_and_no_test_is_ignored() {
    let tests = tests();
    let invariants = rows(section(MAP, "## Invariants"));
    assert_eq!(invariants.len(), 16);
    for (id, cell) in invariants {
        let number: u32 = id[1..].parse().unwrap();
        let prefix = format!("i{number:02}_");
        assert!(tests.keys().any(|name| name.starts_with(&prefix)), "{id}");
        for name in named(cell.rsplit(" | ").next().unwrap()) {
            assert_eq!(tests.get(name), Some(&"properties"), "{id}: {name}");
        }
    }
    let properties = include_str!("properties.rs");
    for seed in include_str!("seeds.txt").lines() {
        let known = seed.starts_with('#') || {
            let (name, number) = seed.split_once(' ').unwrap();
            number.parse::<u64>().is_ok() && properties.contains(&format!("seeds(\"{name}\""))
        };
        assert!(known, "no property uses the seed {seed:?}");
    }
    let ignored = ["#[ig", "nore"].concat();
    assert!(SOURCES.iter().all(|(_, source)| !source.contains(&ignored)));
}
