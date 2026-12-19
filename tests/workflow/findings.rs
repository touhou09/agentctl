//! Acceptance cases A40–A42g: findings and reviewer floors across PRs.

use crate::support::*;
use agentctl::store::Store;
use agentctl::workflow::model::*;
use agentctl::workflow::rules::{Choice, Rule};
use std::collections::{BTreeMap, BTreeSet};

const SHARED: &str = "src/grants/b.rs";
const FIX: &str = "src/other/y.rs";

fn features(mut change: Change, names: &[&'static str]) -> Change {
    change.features = set(names);
    change
}

/// PR 1 had a round with two reviewers and has an open finding in `AUTHORITY`.
fn original() -> Change {
    let mut change = change("head-0", &[AUTHORITY]);
    change.commits.push(commit("head-0b", &[SHARED, MIGRATION]));
    change.paths.extend(paths(&[SHARED, MIGRATION]));
    features(change, &["F1", "F3"])
}

fn earlier() -> (World, String) {
    let mut world = World::new();
    let raised = RaisedFinding {
        features: set(&["F1"]),
        ..finding("open port", AUTHORITY)
    };
    world.earlier_pr("w0", 1, &original(), raised);
    let id = world.raised_by("w0");
    (world, id)
}

fn risks(world: &mut World) -> BTreeMap<String, String> {
    let record = &world.wf("w0").ledger.lines[&Line::Pr(1)];
    let risks = record.risks.iter().map(|risk| risk.id.clone());
    risks.map(|id| (id, "another feature".into())).collect()
}

/// A follow-up on PR 2 up to the result of its last check.
fn follow_up(world: &mut World, change: &Change, risks: BTreeMap<String, String>) -> Decision {
    let follows = Some(Follows {
        line: Line::Pr(1),
        risks,
    });
    let brief = Brief {
        follows,
        ..brief(1)
    };
    world.start_with("w1", policy(), brief);
    world.candidate("w1", 2, change);
    world.pass("w1", 20)
}

#[test]
fn a40_a_proven_independent_follow_up_is_decided_from_its_own_inputs() {
    let (mut world, id) = earlier();
    let listed = risks(&mut world);
    assert!(listed.contains_key(&id));
    let change = features(change("head-1", &[ROUTINE]), &["F2"]);
    let decision = follow_up(&mut world, &change, listed);
    assert_eq!(decision.rules, [Rule::R8a]);
    let w = world.wf("w1");
    let stored = w.review.as_ref().unwrap();
    let proof = stored.follow_up.as_ref().unwrap();
    assert_eq!(proof.points, [true; 4]);
    assert_eq!(proof.earlier_head.as_deref(), Some("head-0"));
    assert_eq!(stored.findings[&id], FindingReport::Absent);
    assert!(stored.open_risks.contains(&id));
    assert!(w.gate.unwrap().decision.open_risks.contains(&id));
    assert_eq!(w.ledger.lines[&Line::Pr(1)].floor, 2);
    assert_eq!(w.ledger.lines[&Line::Pr(2)].floor, 0);
}

#[test]
fn a41_a_follow_up_without_the_proof_keeps_the_earlier_floor() {
    let plain = features(change("head-1", &[ROUTINE]), &["F2"]);
    let shared_path = features(change("head-1", &[ROUTINE, SHARED]), &["F2"]);
    let mut shared_commit = plain.clone();
    let mut copied = original().commits[1].clone();
    copied.sha = "head-1b".into();
    shared_commit.commits.push(copied);
    let shared_feature = features(plain.clone(), &["F3"]);
    for (change, unlisted, point) in [
        (shared_commit, false, 0),
        (shared_path, false, 1),
        (shared_feature, false, 2),
        (plain, true, 3),
    ] {
        let (mut world, id) = earlier();
        let mut listed = risks(&mut world);
        if unlisted {
            listed.remove(&id);
        }
        assert_eq!(follow_up(&mut world, &change, listed).rules, [Rule::R10]);
        let w = world.wf("w1");
        let stored = w.review.as_ref().unwrap();
        let mut expected = [true; 4];
        expected[point] = false;
        assert_eq!(stored.follow_up.as_ref().unwrap().points, expected);
        assert_eq!((stored.floor, stored.slots), (2, 2));
        let reviewer = world.claim("w1").unwrap();
        let Intent::DispatchReviewer { open_risks, .. } = reviewer.intent else {
            panic!("not a reviewer");
        };
        assert!(open_risks.contains(&id));
    }
}

/// Copies of the change of PR 1 under new SHAs.
fn copies() -> Vec<Change> {
    let original = original();
    let renamed = |index: usize| Commit {
        sha: format!("copy-{index}"),
        ..original.commits[index].clone()
    };
    let mut cherry_picked = extended(&original, "copy", &[ROUTINE]);
    cherry_picked.commits = vec![commit("copy", &[ROUTINE]), renamed(0), renamed(1)];
    let rebased = Change {
        base: "base-2".into(),
        head: "copy-1".into(),
        commits: vec![renamed(0), renamed(1)],
        ..original.clone()
    };
    let squashed = Change {
        head: "copy".into(),
        commits: vec![commit("copy", &[AUTHORITY, SHARED, MIGRATION])],
        ..original.clone()
    };
    let only_the_commit = Change {
        commits: vec![renamed(0)],
        ..change("copy-0", &[AUTHORITY])
    };
    vec![cherry_picked, rebased, squashed, only_the_commit]
}

#[test]
fn a42_a_copy_of_a_change_with_a_finding_is_blocked_under_a_new_sha() {
    for copy in copies() {
        for (policy, rule) in [(policy(), Rule::R7), (one_attempt(), Rule::R8)] {
            let (mut world, id) = earlier();
            world.start("w1", policy);
            world.candidate("w1", 2, &copy);
            assert_eq!(world.pass("w1", 20).rules, [rule]);
            let w = world.wf("w1");
            assert_eq!(w.finding_reports()[&id], FindingReport::Carried);
            let decision = w.decide_review().unwrap();
            assert_eq!(decision.floor, 2);
            assert_eq!(decision.floor_source.unwrap().line, Line::Pr(1));
            assert_eq!((w.rounds_used, &w.gate), (0, &None));
            if rule == Rule::R7 {
                assert_eq!(w.attempt.unwrap().brief.findings, [id]);
            }
        }
    }
}

#[test]
fn a42a_an_edited_copy_or_an_incomplete_comparison_needs_a_review_round() {
    let edited = change("copy", &[AUTHORITY]);
    let touches_the_feature = features(change("copy", &[ROUTINE]), &["F1"]);
    let unreadable = Change {
        comparable: false,
        ..change("copy", &[ROUTINE])
    };
    for copy in [edited, touches_the_feature, unreadable] {
        let (mut world, id) = earlier();
        world.start("w1", policy());
        world.candidate("w1", 2, &copy);
        assert_eq!(world.pass("w1", 20).rules, [Rule::R10]);
        let w = world.wf("w1");
        assert_eq!(w.finding_reports()[&id], FindingReport::Undecided);
        assert_eq!(w.review.unwrap().floor, 2);
        assert_eq!(world.slots("w1"), ["review-a", "review-b"]);
        let reviewer = world.claim("w1").unwrap();
        let Intent::DispatchReviewer { must_answer, .. } = reviewer.intent else {
            panic!("not a reviewer");
        };
        assert_eq!(must_answer, BTreeSet::from([id]));
    }
}

/// PR 1 with a finding in `AUTHORITY`. Its repair changes `fixed` and names the fix.
fn repaired(fixed: &str) -> (World, String) {
    let mut world = World::new();
    world.start("w0", policy());
    let first = change("head-0", &[AUTHORITY]);
    world.candidate("w0", 1, &first);
    world.pass("w0", 10);
    world.review_blocks("w0", finding("open port", AUTHORITY));
    let id = world.raised_by("w0");
    world.run("w0");
    let second = extended(&first, "fix", &[fixed]);
    world.fixed("w0", 1, &second, &[(&id, "commit-fix")]);
    assert_eq!(world.pass("w0", 11).rules, [Rule::R10]);
    (world, id)
}

#[test]
fn a42b_every_slot_must_answer_the_finding() {
    let (mut world, id) = repaired(AUTHORITY);
    world.run("w0");
    let silent = world.verdict("w0", "review-a", Vec::new(), None);
    assert_eq!(world.tell("w0", [silent]).rules, [Rule::R15]);
    let w = world.wf("w0");
    assert_eq!(w.unresolved_findings(), BTreeSet::from([id.clone()]));
    assert!(w.ledger.findings[&id].fixes.is_empty());

    let (mut world, id) = repaired(AUTHORITY);
    let decision = world.review_passes("w0", Some(Answer::Fixed));
    assert_eq!(decision.rules, [Rule::R16]);
    let w = world.wf("w0");
    assert!(w.unresolved_findings().is_empty());
    let source = &w.ledger.findings[&id];
    assert_eq!(source.withdrawn, None);
    assert_eq!(source.fixes[0].patch, "commit-fix");
    assert_eq!(source.fixes[0].paths, paths(&[AUTHORITY]));

    // A reason is part of the answer "does not apply".
    let (mut world, _) = repaired(AUTHORITY);
    let decision = world.review_passes("w0", Some(Answer::DoesNotApply(" ".into())));
    assert_eq!(decision.rules, [Rule::R15]);
}

#[test]
fn a42c_a_new_sha_with_the_same_change_stays_blocked() {
    for (policy, rule) in [(policy(), Rule::R7), (one_attempt(), Rule::R8)] {
        let granted = policy.max_attempts == 1;
        let mut world = World::new();
        world.start("w1", policy);
        let first = change("head-1", &[AUTHORITY]);
        world.candidate("w1", 1, &first);
        world.pass("w1", 10);
        world.review_blocks("w1", finding("open port", AUTHORITY));
        if granted {
            world.instruct("w1", Instruction::GrantAttempts(1));
        }
        world.run("w1");
        let mut rebased = first.clone();
        rebased.base = "base-2".into();
        rebased.head = "head-2".into();
        rebased.commits[0].sha = "head-2".into();
        world.candidate("w1", 1, &rebased);
        assert_eq!(world.pass("w1", 11).rules, [rule]);
        let w = world.wf("w1");
        assert!(w.has_carried_finding());
        assert_eq!(w.rounds_used, 1);
    }
}

#[test]
fn a42d_an_answer_for_one_pr_never_changes_the_finding_of_another() {
    let directory = std::env::temp_dir().join(format!("agentctl-a42d-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("state.db");
    let mut world = World::with(Store::open(&path).unwrap());
    let a = change("head-0", &[AUTHORITY]);
    world.earlier_pr("w0", 1, &a, finding("open port", AUTHORITY));
    let id = world.raised_by("w0");
    let source = world.wf("w0").ledger.findings[&id].clone();

    let b = change("head-b", &[AUTHORITY]);
    world.start("w1", policy());
    world.candidate("w1", 2, &b);
    assert_eq!(world.pass("w1", 20).rules, [Rule::R10]);
    let answer = Answer::DoesNotApply("another port".into());
    let decision = world.review_passes("w1", Some(answer));
    assert_eq!(decision.rules, [Rule::R16]);

    // Restart.
    let clock = world.clock;
    world = World::with(Store::open(&path).unwrap());
    world.clock = clock;
    assert_eq!(world.wf("w1").phase, Phase::AwaitingOwner);
    assert!(world.wf("w1").unresolved_findings().is_empty());
    assert_eq!(world.wf("w1").ledger.findings[&id], source);

    let mut copy_of_a = extended(&a, "head-c", &[ROUTINE]);
    copy_of_a.commits[0].sha = "copy-a".into();
    let mut copy_of_b = extended(&b, "head-d", &[ROUTINE]);
    copy_of_b.commits[0].sha = "copy-b".into();
    for (workflow, number, copy, report, rule) in [
        ("w2", 3, copy_of_a, FindingReport::Carried, Rule::R7),
        ("w3", 4, copy_of_b, FindingReport::Undecided, Rule::R10),
    ] {
        world.start(workflow, policy());
        world.candidate(workflow, number, &copy);
        assert_eq!(world.pass(workflow, 30).rules, [rule]);
        assert_eq!(world.wf(workflow).finding_reports()[&id], report);
    }

    let next = extended(&b, "head-b2", &[ROUTINE]);
    let moved = world.tell("w1", [Body::Source(pr(2, &next))]);
    assert_eq!(moved.rules, [Rule::X2, Rule::R6]);
    let w = world.wf("w1");
    assert_eq!(w.finding_reports()[&id], FindingReport::Undecided);
    assert_eq!(w.unresolved_findings(), BTreeSet::from([id]));
    std::fs::remove_dir_all(&directory).unwrap();
}

fn relation(in_base: bool, lines_changed: bool) -> FixRead {
    FixRead::Compared {
        in_base,
        lines_left: in_base,
        lines_changed,
    }
}

/// The report of the finding for a new PR, and the rule after its last check.
fn report(world: &mut World, id: &str, change: &Change) -> (FindingReport, Rule) {
    let number = 100 + world.now();
    let workflow = format!("w{number}");
    world.start(&workflow, policy());
    world.candidate(&workflow, number, change);
    let decision = world.pass(&workflow, 40);
    let report = world.wf(&workflow).decide_review().unwrap().findings[id];
    (report, *decision.rules.last().unwrap())
}

fn with_fix(head: &str, touched: &[&str], read: FixRead) -> Change {
    Change {
        base: "merged-base".into(),
        fixes: BTreeMap::from([("commit-fix".to_owned(), read)]),
        ..change(head, touched)
    }
}

fn copy_of_the_original(read: FixRead) -> Change {
    let mut copy = change("head-0", &[AUTHORITY]);
    copy.head = "copy".into();
    copy.commits[0].sha = "copy".into();
    copy.fixes = BTreeMap::from([("commit-fix".to_owned(), read)]);
    copy
}

#[test]
fn a42e_an_accepted_fix_counts_only_where_the_base_contains_it() {
    let (mut world, id) = repaired(AUTHORITY);
    world.review_passes("w0", Some(Answer::Fixed));
    let merged = || relation(true, false);
    for (change, expected) in [
        (copy_of_the_original(merged()), FindingReport::Carried),
        (
            with_fix("same-path", &[AUTHORITY], merged()),
            FindingReport::Absent,
        ),
        (
            with_fix("revert", &[AUTHORITY], relation(true, true)),
            FindingReport::Undecided,
        ),
        (
            with_fix("not-merged", &[AUTHORITY], relation(false, false)),
            FindingReport::Undecided,
        ),
    ] {
        let (found, rule) = report(&mut world, &id, &change);
        assert_eq!(found, expected, "{}", change.head);
        assert_eq!(rule == Rule::R7, expected == FindingReport::Carried);
    }
}

#[test]
fn a42f_a_finding_that_still_blocks_a_copy_also_blocks_the_copies_of_that_copy() {
    let mut world = World::new();
    let a = change("head-0", &[AUTHORITY]);
    world.earlier_pr("w0", 1, &a, finding("open port", AUTHORITY));
    let id = world.raised_by("w0");

    // Another open PR has the same change as B and already has its Gate.
    let b = change("head-b", &[AUTHORITY]);
    let mut same_as_b = b.clone();
    same_as_b.head = "head-e".into();
    same_as_b.commits[0].sha = "head-e".into();
    world.start("w2", policy());
    world.candidate("w2", 3, &same_as_b);
    world.pass("w2", 20);
    world.review_passes("w2", Some(Answer::DoesNotApply("another port".into())));
    let gate = world.gate("w2");

    world.start("w1", policy());
    world.candidate("w1", 2, &b);
    world.pass("w1", 20);
    let decision = world.review_passes("w1", Some(Answer::StillBlocking));
    assert_eq!(decision.rules, [Rule::R13]);

    // The other candidate waits until its merge state was read. Its Gate cannot be used.
    let waiting = world.wf("w2");
    assert_eq!(waiting.finding_reports()[&id], FindingReport::Carried);
    assert_eq!(holds(&waiting), missing(Prerequisite::MergeState));
    let choice = Choice::Approve;
    let at = world.now();
    let approval = fact(at, Body::GateDecided { gate, choice });
    let refused = world.see("w2", vec![approval], MergeRead::Unknown);
    assert_eq!(refused.outcomes[0].1, Outcome::Late);
    let decision = world.see("w2", Vec::new(), MergeRead::Open);
    assert_eq!(decision.rules, [Rule::X7, Rule::R7]);
    assert_eq!(world.wf("w2").gate, None);

    let mut d = extended(&b, "head-d", &[ROUTINE]);
    d.commits[0].sha = "copy-b".into();
    assert_eq!(
        report(&mut world, &id, &d),
        (FindingReport::Carried, Rule::R7)
    );
}

#[test]
fn a42g_the_paths_of_the_fix_count_and_not_only_the_paths_of_the_finding() {
    let (mut world, id) = repaired(FIX);
    world.review_passes("w0", Some(Answer::Fixed));
    let kept = || relation(true, false);
    for (change, expected) in [
        (
            with_fix("reverts-y", &[FIX], relation(true, true)),
            FindingReport::Undecided,
        ),
        (
            with_fix("other-line-of-y", &[FIX], kept()),
            FindingReport::Absent,
        ),
        (
            with_fix("only-x", &[AUTHORITY], kept()),
            FindingReport::Absent,
        ),
        (
            with_fix("unrelated", &[ROUTINE], kept()),
            FindingReport::Absent,
        ),
        (copy_of_the_original(kept()), FindingReport::Carried),
        (
            with_fix("unreadable", &[ROUTINE], FixRead::Unreadable),
            FindingReport::Undecided,
        ),
        (
            copy_of_the_original(FixRead::Unreadable),
            FindingReport::Carried,
        ),
    ] {
        let (found, _) = report(&mut world, &id, &change);
        assert_eq!(found, expected, "{}", change.head);
    }
}

#[test]
fn only_the_reviewer_who_raised_a_finding_can_withdraw_it() {
    let (mut world, id) = earlier();
    let source = world.wf("w0").ledger.findings[&id].clone();
    world.start("w1", policy());
    world.candidate("w1", 2, &change("copy", &[AUTHORITY]));
    world.pass("w1", 20);
    let mut withdraw = |reviewer: &str, reason: &str| {
        let session = reviewer_session(reviewer);
        let store = &mut world.store;
        store.withdraw(&session, &id, reason, Some(5000))
    };
    assert!(withdraw("another reviewer", "not a fault").is_err());
    assert!(withdraw(&source.reviewer, " ").is_err());
    withdraw(&source.reviewer, "not a fault").unwrap();

    // The report of the open candidate changed, so its round is superseded.
    let decision = world.see("w1", Vec::new(), MergeRead::Open);
    assert_eq!(decision.rules, [Rule::X7, Rule::R10]);
    let w = world.wf("w1");
    assert!(w.finding_reports().is_empty());
    assert_eq!(w.rounds[0].outcome, Some(RoundOutcome::Superseded));
    assert_eq!(w.ledger.lines[&Line::Pr(1)].floor, 2);
}
