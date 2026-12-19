//! One named test per defect that an invariant of `docs/m1-workflow-engine.md` rules out.
//!
//! The expected values come from the architecture and not from the engine.

use crate::support::*;
use agentctl::access::Principal;
use agentctl::workflow::model::*;
use agentctl::workflow::policy::{ProjectPolicy, Signal};
use agentctl::workflow::rules::{Choice, Purpose, Rule};
use std::collections::{BTreeMap, BTreeSet};

const W: &str = "w1";
const MERGED: u64 = 2000;

fn candidate(path: &str) -> World {
    let mut world = World::new();
    world.start(W, policy());
    world.candidate(W, 1, &change("head-1", &[path]));
    world
}

fn gated() -> World {
    let mut world = candidate(ROUTINE);
    world.pass(W, 10);
    world
}

fn approved() -> World {
    let mut world = gated();
    world.decide(W, Choice::Approve);
    world
}

fn delivered() -> World {
    let mut world = approved();
    let merge = world.merge_at(W, MERGED);
    assert_eq!(world.see(W, Vec::new(), merge).rules, [Rule::R21]);
    world
}

/// `Reviewing` with started reviewers.
fn reviewing(path: &str) -> World {
    let mut world = candidate(path);
    world.pass(W, 10);
    world.run(W);
    world
}

/// PR 1 has an open finding, and `id` works on PR 2 with a shared path.
fn undecided(world: &mut World, id: &str) {
    world.start(id, policy());
    world.candidate(id, 2, &change("head-2", &[AUTHORITY]));
    world.pass(id, 10);
    assert_eq!(world.wf(id).active.unwrap().must_answer.len(), 1);
}

fn with_earlier_finding() -> World {
    let mut world = World::new();
    let raised = finding("class", AUTHORITY);
    world.earlier_pr("w0", 1, &change("head-0", &[AUTHORITY]), raised);
    world
}

fn does_not_apply() -> Option<Answer> {
    Some(Answer::DoesNotApply("other code".into()))
}

fn reconciled(at: u64, body: Body) -> Body {
    Body::Reconciled(Box::new(fact(at, body)))
}

/// The merge is recorded, the owner has to decide, and nothing writes the ticket.
#[track_caller]
fn assert_unaccepted(world: &mut World) {
    let hold = Hold::UnacceptedMerge {
        commit: "merge-of-1".into(),
    };
    let w = world.wf(W);
    assert!(holds(&w).contains(&hold), "{:?} {:?}", w.phase, w.holds);
    assert!(w.merge.is_some());
    assert_eq!(world.claim(W), None);
    assert!(world.planned(W).is_empty());
}

// ------------------------------------------------------------------ I1 merge-time authorization

#[test]
fn i01_a_revocation_before_the_merge_counts_after_a_later_rerun_voided_the_approval() {
    let mut world = approved();
    let gate = world.wf(W).gate.unwrap().native.unwrap();
    let rerun = world.result_of(W, 11, JobStatus::Passed, good());
    world.see(W, vec![fact(3000, rerun)], MergeRead::Open);
    let merge = world.merge_at(W, MERGED);
    let revoked = fact(1500, Body::GateRevoked { gate });
    let decision = world.see(W, vec![revoked], merge);
    assert!(decision.rules.contains(&Rule::X1), "{:?}", decision.rules);
    assert_eq!(world.wf(W).delivery, None);
    assert_unaccepted(&mut world);
}

#[test]
fn i01_a_failed_attempt_before_the_merge_counts_after_a_newer_run() {
    let mut world = delivered();
    let newer = world.result_of(W, 12, JobStatus::Passed, good());
    let failed = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
    world.see(W, vec![fact(2500, newer)], MergeRead::Open);
    assert!(world.wf(W).holds.is_empty(), "it started after the merge");
    world.see(W, vec![fact(1500, failed)], MergeRead::Open);
    assert_unaccepted(&mut world);
    assert!(world.wf(W).delivery.is_some(), "the receipt stays");
}

#[test]
fn i01_two_voiding_facts_give_the_same_judgement_in_both_orders() {
    for lint_first in [true, false] {
        let mut world = World::new();
        let two_checks = ProjectPolicy {
            required_checks: set(&["contract", "lint"]),
            ..policy()
        };
        world.start(W, two_checks);
        world.candidate(W, 1, &change("head-1", &[ROUTINE]));
        let subject = world.subject(W);
        let lint = |run, status| {
            Body::Check(CheckFact {
                subject: subject.clone(),
                check: "lint".into(),
                run,
                attempt: 1,
                job: "lint".into(),
                status,
                report: None,
            })
        };
        world.tell(W, [lint(20, JobStatus::Passed)]);
        world.pass(W, 10);
        world.decide(W, Choice::Approve);
        let failed = fact(1500, lint(21, JobStatus::Failed));
        let rerun = world.result_of(W, 11, JobStatus::Passed, good());
        let mut facts = vec![failed, fact(2500, rerun)];
        if !lint_first {
            facts.reverse();
        }
        for fact in facts {
            world.see(W, vec![fact], MergeRead::Open);
        }
        let merge = world.merge_at(W, MERGED);
        world.see(W, Vec::new(), merge);
        assert_eq!(world.wf(W).delivery, None, "lint first: {lint_first}");
        assert_unaccepted(&mut world);
    }
}

#[test]
fn i01_a_check_of_the_merged_head_counts_after_the_head_moved() {
    let mut world = approved();
    let merge = world.merge_at(W, MERGED);
    let failed = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
    let moved = Body::Source(pr(1, &change("head-2", &[ROUTINE])));
    world.see(W, vec![fact(3000, moved)], MergeRead::Open);
    world.see(W, vec![fact(1500, failed)], MergeRead::Open);
    world.see(W, Vec::new(), merge);
    assert_eq!(world.wf(W).delivery, None);
    assert_unaccepted(&mut world);
}

#[test]
fn i01_an_owner_change_before_the_merge_counts_when_it_is_seen_late() {
    let stricter = ProjectPolicy {
        max_attempts: 3,
        ..policy()
    };
    let change_policy = |id: &str| Body::Owner {
        id: id.into(),
        instruction: Instruction::ChangePolicy(Box::new(stricter.clone())),
    };
    // After the delivery.
    let mut world = delivered();
    world.see(W, vec![fact(1500, change_policy("late"))], MergeRead::Open);
    assert_unaccepted(&mut world);
    // During a repair that a later failure started.
    let mut world = approved();
    let merge = world.merge_at(W, MERGED);
    let failed = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
    world.see(W, vec![fact(3000, failed)], MergeRead::Open);
    assert_eq!(world.wf(W).phase, Phase::Implementing);
    world.see(W, vec![fact(1500, change_policy("late"))], MergeRead::Open);
    world.see(W, Vec::new(), merge);
    assert_eq!(world.wf(W).delivery, None);
    assert_unaccepted(&mut world);
}

#[test]
fn i01_an_acceptance_change_before_the_merge_counts_after_the_delivery() {
    let mut world = delivered();
    let mut more = brief(2);
    more.acceptance.insert("S2".into(), "more".into());
    let changed = Body::Owner {
        id: "late".into(),
        instruction: Instruction::ChangeAcceptance(more),
    };
    world.see(W, vec![fact(1500, changed)], MergeRead::Open);
    assert_unaccepted(&mut world);
}

#[test]
fn i01_a_finding_on_the_merged_head_counts_after_the_head_moved() {
    let mut world = approved();
    world.start("w2", policy());
    let shared = change("head-9", &[ROUTINE, AUTHORITY]);
    world.candidate("w2", 2, &shared);
    world.pass("w2", 10);
    world.run("w2");
    let moved = Body::Source(pr(1, &change("head-2", &["src/other/b.rs"])));
    world.see(W, vec![fact(3000, moved)], MergeRead::Open);
    let raised = finding("wrong status", ROUTINE);
    let blocking = world.verdict("w2", "review-a", vec![raised], None);
    // Only the head that was approved has a path of the finding.
    world.see("w2", vec![fact(1500, blocking)], MergeRead::Open);
    let merge = world.merge_at(W, MERGED);
    let MergeRead::Merged(merge) = merge else {
        unreachable!()
    };
    let merge = Merge {
        head: "head-1".into(),
        ..merge
    };
    world.see(W, Vec::new(), MergeRead::Merged(merge));
    assert_eq!(world.wf(W).delivery, None);
    assert_unaccepted(&mut world);
}

#[test]
fn i01_a_finding_of_another_pr_after_the_merge_does_not_count() {
    let mut world = reviewing(AUTHORITY);
    let passed = world.verdict(W, "review-a", Vec::new(), None);
    world.tell(W, [passed]);
    world.decide(W, Choice::Approve);
    world.start("w2", policy());
    world.candidate("w2", 2, &change("head-9", &[AUTHORITY]));
    world.pass("w2", 10);
    world.run("w2");
    let raised = finding("open port", AUTHORITY);
    let blocking = world.verdict("w2", "review-a", vec![raised], None);
    world.see("w2", vec![fact(3000, blocking)], MergeRead::Open);
    let merge = world.merge_at(W, MERGED);
    let decision = world.see(W, Vec::new(), merge);
    assert!(decision.rules.contains(&Rule::R21), "{:?}", decision.rules);
    let w = world.wf(W);
    assert_eq!((w.phase, w.holds.len()), (Phase::Reconciling, 0));
}

#[test]
fn i01_one_early_fact_decides_the_date_of_a_whole_observation() {
    let mut world = reviewing(AUTHORITY);
    let passed = world.verdict(W, "review-a", Vec::new(), None);
    world.tell(W, [passed]);
    world.decide(W, Choice::Approve);
    world.start("w2", policy());
    world.candidate("w2", 2, &change("head-9", &[AUTHORITY]));
    world.pass("w2", 10);
    world.run("w2");
    let raised = finding("open port", AUTHORITY);
    let blocking = world.verdict("w2", "review-a", vec![raised], None);
    let later = Body::Unavailable {
        item: "another source".into(),
    };
    let facts = vec![fact(1500, blocking), fact(3000, later)];
    world.see("w2", facts, MergeRead::Open);
    let merge = world.merge_at(W, MERGED);
    world.see(W, Vec::new(), merge);
    assert_unaccepted(&mut world);
}

// -------------------------------------------------------------------------------- I2 corrections

#[test]
fn i02_a_verdict_corrected_to_blocking_ends_the_gate_and_the_approval() {
    for approve in [false, true] {
        let mut world = reviewing(AUTHORITY);
        let passed = world.verdict(W, "review-a", Vec::new(), None);
        let raised = finding("lost rows", AUTHORITY);
        let blocking = world.verdict(W, "review-a", vec![raised], None);
        world.tell(W, [passed]);
        if approve {
            world.decide(W, Choice::Approve);
        }
        world.tell(W, [blocking.clone()]);
        world.tell(W, [reconciled(1030, blocking)]);
        let w = world.wf(W);
        let classes: Vec<_> = w.ledger.findings.values().map(|f| &f.class).collect();
        assert_eq!(classes, ["lost rows"]);
        assert_eq!(w.phase, Phase::Implementing, "the finding needs a repair");
        assert_eq!(w.gate, None);
        assert_eq!(world.planned(W), ["attempt:2"]);
        let merge = world.merge_at(W, MERGED);
        world.see(W, Vec::new(), merge);
        assert_eq!(world.wf(W).delivery, None);
        assert_unaccepted(&mut world);
    }
}

#[test]
fn i02_a_verdict_corrected_to_unusable_is_not_a_pass() {
    let mut world = reviewing(AUTHORITY);
    let passed = world.verdict(W, "review-a", Vec::new(), None);
    let Body::ReviewerSettled { dispatch, .. } = passed.clone() else {
        unreachable!()
    };
    world.tell(W, [passed]);
    assert_eq!(world.wf(W).phase, Phase::AwaitingOwner);
    let verdict = None;
    let nothing = Body::ReviewerSettled { dispatch, verdict };
    world.tell(W, [nothing.clone(), reconciled(1030, nothing)]);
    let w = world.wf(W);
    assert_eq!(w.gate, None);
    assert_eq!((w.phase, w.rounds_used), (Phase::Reviewing, 2));
}

#[test]
fn i02_corrections_after_the_delivery_reopen_the_decision() {
    // The owner declined.
    let mut world = delivered();
    let gate = world.wf(W).gate.unwrap().native.unwrap();
    let choice = Choice::Decline;
    let declined = Body::GateDecided { gate, choice };
    world.tell(W, [declined.clone(), reconciled(1050, declined)]);
    assert_unaccepted(&mut world);
    assert!(world.wf(W).delivery.is_some(), "the receipt stays");

    // The approved check run had failed.
    let mut world = delivered();
    let failed = world.result_of(W, 10, JobStatus::Failed, failing(ROUTINE));
    world.tell(W, [failed.clone(), reconciled(1040, failed)]);
    assert_unaccepted(&mut world);

    // The reviewer had raised a finding.
    let mut world = reviewing(AUTHORITY);
    let passed = world.verdict(W, "review-a", Vec::new(), None);
    let blocking = world.verdict(W, "review-a", vec![finding("bug", AUTHORITY)], None);
    world.tell(W, [passed]);
    world.decide(W, Choice::Approve);
    let merge = world.merge_at(W, MERGED);
    world.see(W, Vec::new(), merge);
    world.tell(W, [blocking.clone(), reconciled(1050, blocking)]);
    assert_eq!(world.wf(W).ledger.findings.len(), 1);
    assert_unaccepted(&mut world);

    // The attempt had failed.
    let mut world = delivered();
    let dispatch = world.wf(W).dispatches[0].native.clone();
    let result = Settlement::Failed;
    let failed = Body::Settled { dispatch, result };
    world.tell(W, [failed.clone(), reconciled(1020, failed)]);
    assert_unaccepted(&mut world);
}

#[test]
fn i02_a_settlement_corrected_to_failed_never_reaches_a_gate() {
    let mut world = candidate(ROUTINE);
    let dispatch = world.wf(W).dispatches[0].native.clone();
    let result = Settlement::Failed;
    let failed = Body::Settled { dispatch, result };
    world.tell(W, [failed.clone(), reconciled(1020, failed)]);
    let failed_attempt = [Hold::AttemptFailed { attempt: 1 }];
    let w = world.wf(W);
    assert_eq!(
        (w.phase, holds(&w)),
        (Phase::Implementing, failed_attempt.to_vec())
    );
    world.pass(W, 10);
    let w = world.wf(W);
    assert_eq!(
        (w.phase, holds(&w)),
        (Phase::Implementing, failed_attempt.to_vec())
    );
    assert!(world.planned(W).is_empty());
}

#[test]
fn i02_a_settlement_corrected_to_succeeded_makes_the_candidate() {
    let mut world = World::new();
    world.start(W, policy());
    let succeeded = world.succeeded(W, "head-1", &[]);
    let dispatch = world.attempt(W);
    let result = Settlement::Failed;
    let source = Body::Source(pr(1, &change("head-1", &[ROUTINE])));
    world.tell(W, [Body::Settled { dispatch, result }, source]);
    assert_eq!(world.wf(W).holds.len(), 1);
    world.tell(W, [succeeded.clone(), reconciled(1020, succeeded)]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.holds.len()), (Phase::Verifying, 0));
    assert_eq!(w.attempts_used, 1);
}

#[test]
fn i02_a_corrected_brief_or_ticket_replaces_the_stored_value() {
    let mut world = approved();
    let mut other = brief(1);
    other.acceptance.insert("S2".into(), "more".into());
    let corrected = Body::BriefAccepted(other.clone());
    world.tell(W, [corrected.clone(), reconciled(1010, corrected)]);
    let w = world.wf(W);
    assert_eq!(w.brief, Some(other));
    assert_eq!(w.phase, Phase::Reviewing, "S2 has no assertion");
    assert!(w.approvals[0].void.is_some());

    let mut world = delivered();
    let ticket = |column: &str| Body::Ticket {
        ticket_id: "DEMO-w1".into(),
        version: 2,
        column: column.into(),
    };
    let done = ticket("Done");
    world.tell(W, [ticket("Doing"), done.clone()]);
    assert_eq!(world.wf(W).phase, Phase::Reconciling);
    world.tell(W, [reconciled(2100, done)]);
    assert_eq!(world.wf(W).phase, Phase::Completed);
}

#[test]
fn i02_a_corrected_owner_instruction_waits_for_a_new_one() {
    let mut world = approved();
    let grant = |count| Body::Owner {
        id: "grant".into(),
        instruction: Instruction::GrantAttempts(count),
    };
    world.tell(W, [grant(1), grant(2), reconciled(1060, grant(2))]);
    let w = world.wf(W);
    assert_eq!(w.granted_attempts, 1, "the grants never add up");
    assert_eq!(w.phase, Phase::AwaitingOwner);
    assert_eq!(holds(&w), [Hold::OwnerDirection]);
    assert!(w.approvals[0].void.is_some());
    assert_eq!(world.claim(W), None);
}

#[test]
fn i02_a_corrected_finding_is_added_and_the_old_one_stays() {
    let mut world = reviewing(AUTHORITY);
    let first = world.verdict(W, "review-a", vec![finding("first", AUTHORITY)], None);
    let second = world.verdict(W, "review-a", vec![finding("second", AUTHORITY)], None);
    let passed = world.verdict(W, "review-a", Vec::new(), None);
    world.tell(W, [first, second.clone(), reconciled(1030, second)]);
    world.tell(W, [passed.clone(), reconciled(1030, passed)]);
    let w = world.wf(W);
    let findings = w.ledger.findings.values();
    let stored: Vec<_> = findings.map(|f| (f.class.as_str(), &f.withdrawn)).collect();
    assert_eq!(stored, [("first", &None), ("second", &None)]);
    assert_eq!(w.rounds[0].outcome, Some(RoundOutcome::Superseded));
    assert_eq!((w.phase, &w.gate), (Phase::Implementing, &None));
}

#[test]
fn i02_every_new_conflict_can_be_answered_also_with_an_old_value() {
    let mut world = gated();
    let passed = world.result_of(W, 10, JobStatus::Passed, good());
    let failed = world.result_of(W, 10, JobStatus::Failed, failing(ROUTINE));
    for _ in 0..2 {
        for value in [&failed, &passed] {
            world.tell(W, [value.clone()]);
            assert!(matches!(holds(&world.wf(W))[..], [Hold::Conflict { .. }]));
            world.tell(W, [reconciled(1040, value.clone())]);
            assert!(world.wf(W).holds.is_empty());
        }
    }
}

#[test]
fn i02_the_same_wrong_value_can_be_refused_more_than_once() {
    let mut world = gated();
    let passed = world.result_of(W, 10, JobStatus::Passed, good());
    let failed = world.result_of(W, 10, JobStatus::Failed, failing(ROUTINE));
    for _ in 0..3 {
        world.tell(W, [failed.clone()]);
        assert_eq!(world.wf(W).holds.len(), 1);
        world.tell(W, [reconciled(1040, passed.clone())]);
        assert!(world.wf(W).holds.is_empty());
    }
    assert_eq!(world.wf(W).phase, Phase::AwaitingOwner);
}

/// The repair of w1 names the fix of its own finding, and the next round accepts it.
fn fixed() -> (World, String) {
    let mut world = reviewing(AUTHORITY);
    world.review_blocks(W, finding("open port", AUTHORITY));
    let id = world.raised_by(W);
    world.run(W);
    let repair = extended(&change("head-1", &[AUTHORITY]), "fix", &[AUTHORITY]);
    world.fixed(W, 1, &repair, &[(&id, "commit-fix")]);
    world.pass(W, 11);
    world.run(W);
    (world, id)
}

#[test]
fn i02_a_false_answer_accepts_no_fix() {
    let (mut world, id) = fixed();
    let accepted = world.verdict(W, "review-a", Vec::new(), Some(Answer::Fixed));
    let blocking = world.verdict(W, "review-a", Vec::new(), Some(Answer::StillBlocking));
    world.tell(W, [accepted]);
    assert_eq!(world.wf(W).ledger.findings[&id].fixes.len(), 1);
    world.tell(W, [blocking.clone(), reconciled(1080, blocking)]);
    let w = world.wf(W);
    let source = &w.ledger.findings[&id];
    assert_eq!((source.fixes.len(), source.changes.len()), (0, 2));
    assert_eq!(w.unresolved_findings(), BTreeSet::from([id]));
    assert_eq!((w.phase, &w.gate), (Phase::Implementing, &None));
}

#[test]
fn i02_a_settlement_without_the_fix_leaves_the_finding_carried() {
    let (mut world, id) = fixed();
    assert_eq!(world.wf(W).finding_reports()[&id], FindingReport::Undecided);
    let named = world.wf(W).dispatches;
    let role = Role::Attempt(2);
    let dispatch = named
        .iter()
        .find(|d| d.role == role)
        .unwrap()
        .native
        .clone();
    let result = Settlement::Succeeded {
        head: "fix".into(),
        signals: BTreeSet::new(),
        fixes: BTreeMap::new(),
    };
    let without = Body::Settled { dispatch, result };
    world.tell(W, [without.clone(), reconciled(1060, without)]);
    let w = world.wf(W);
    assert_eq!(w.finding_reports()[&id], FindingReport::Carried);
    assert_eq!(w.phase, Phase::Implementing, "the finding needs a repair");
    assert_eq!(world.planned(W), ["attempt:3"]);
}

// --------------------------------------------------------------------------- I3 and I4 findings

#[test]
fn i03_a_superseded_round_keeps_the_finding_of_a_settled_slot() {
    for moved_base in [false, true] {
        let mut world = reviewing(MIGRATION);
        let raised = finding("problem", MIGRATION);
        let blocking = world.verdict(W, "review-a", vec![raised], None);
        assert_eq!(world.tell(W, [blocking]).rules, [Rule::R12]);
        if moved_base {
            let mut moved = change("head-1", &[MIGRATION]);
            moved.base = "base-2".into();
            world.tell(W, [Body::Source(pr(1, &moved))]);
        }
        world.pass(W, 11);
        let w = world.wf(W);
        let stored: Vec<_> = w.ledger.findings.values().collect();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].class, "problem");
        assert_eq!(stored[0].changes[0].1.base, "base-1", "where it was raised");
        assert_eq!(w.phase, Phase::Implementing, "it is carried: repair first");
        assert_eq!(world.planned(W), ["attempt:2"]);
    }
    // A stop closes the round in the same way.
    let mut world = reviewing(MIGRATION);
    let raised = finding("problem", MIGRATION);
    let blocking = world.verdict(W, "review-a", vec![raised], None);
    world.tell(W, [blocking]);
    world.cancel(W);
    assert_eq!(world.wf(W).ledger.findings.len(), 1);
}

#[test]
fn i04_an_operator_or_the_owner_cannot_withdraw_the_finding_of_a_reviewer() {
    let mut world = with_earlier_finding();
    let id = world.raised_by("w0");
    let owner = owner();
    for principal in [operator(&["w0"]), owner] {
        assert!(!world.withdraw_as(&principal, &id), "{principal:?}");
        assert_eq!(world.wf("w0").ledger.findings[&id].withdrawn, None);
    }
}

#[test]
fn i04_only_the_session_that_raised_the_finding_in_its_project_can_withdraw_it() {
    let mut world = with_earlier_finding();
    let id = world.raised_by("w0");
    let session = world.wf("w0").ledger.findings[&id].reviewer.clone();
    let own = reviewer_session(&session);
    let other_project = Principal {
        project_id: "other-project".into(),
        ..own.clone()
    };
    for wrong in [reviewer_session("another session"), other_project] {
        assert!(!world.withdraw_as(&wrong, &id));
        assert_eq!(world.wf("w0").ledger.findings[&id].withdrawn, None);
    }
    assert!(world.withdraw_as(&own, &id));
    assert!(world.wf("w0").ledger.findings[&id].withdrawn.is_some());
}

// --------------------------------------------------------------------- I5 and I6 review decision

fn job(world: &mut World, job: &str, status: JobStatus, contract: Contract) -> Body {
    let report = Report {
        contract: Some(contract),
        ..good()
    };
    let report = (status != JobStatus::Started).then_some(report);
    Body::Check(CheckFact {
        subject: world.subject(W),
        check: "contract".into(),
        run: 10,
        attempt: 1,
        job: job.into(),
        status,
        report,
    })
}

#[test]
fn i05_one_changed_contract_report_needs_two_reviewers_whatever_the_job_name() {
    for changed in ["job-1", "job-2"] {
        let mut world = candidate(ROUTINE);
        let facts: Vec<_> = ["job-1", "job-2"]
            .into_iter()
            .flat_map(|name| [(name, JobStatus::Started), (name, JobStatus::Passed)])
            .collect();
        for status in [JobStatus::Started, JobStatus::Passed] {
            for (name, _) in facts.iter().filter(|(_, s)| *s == status) {
                let contract = if *name == changed {
                    Contract::Changed
                } else {
                    Contract::Unchanged
                };
                let body = job(&mut world, name, status, contract);
                world.tell(W, [body]);
            }
        }
        let w = world.wf(W);
        assert_eq!(w.phase, Phase::Reviewing, "{changed} reports the change");
        let decision = w.review.unwrap();
        assert_eq!(decision.slots, 2);
        assert!(decision.signals.contains_key(&Signal::PublicContract));
    }
}

#[test]
fn i05_one_incomplete_contract_report_needs_the_supplement() {
    let mut world = candidate(ROUTINE);
    let missing = vec!["exit codes".to_owned()];
    let incomplete = Contract::Incomplete { missing };
    let first = job(&mut world, "job-1", JobStatus::Started, Contract::Unchanged);
    let second = job(&mut world, "job-2", JobStatus::Started, Contract::Unchanged);
    let unchanged = job(&mut world, "job-1", JobStatus::Passed, Contract::Unchanged);
    let incomplete = job(&mut world, "job-2", JobStatus::Passed, incomplete);
    let decision = world.tell(W, [first, second, unchanged, incomplete]);
    assert!(decision.rules.contains(&Rule::R7a), "{:?}", decision.rules);
    let brief = world.wf(W).attempt.unwrap().brief;
    assert_eq!(brief.missing_comparisons, ["exit codes"]);
}

#[test]
fn i06_a_declared_earlier_pr_with_a_floor_voids_the_approval() {
    let mut world = approved();
    world.start("w2", policy());
    world.candidate("w2", 2, &change("head-9", &[MIGRATION]));
    world.pass("w2", 10);
    world.cancel("w2");
    let follows = Follows {
        line: Line::Pr(2),
        risks: BTreeMap::new(),
    };
    let follow_up = Brief {
        follows: Some(follows),
        ..brief(2)
    };
    world.instruct(W, Instruction::ChangeAcceptance(follow_up));
    let w = world.wf(W);
    assert!(w.approvals[0].void.is_some());
    assert_eq!(w.phase, Phase::Reviewing);
    assert_eq!(w.review.unwrap().slots, 2, "the floor of PR 2 applies");
    let merge = world.merge_at(W, MERGED);
    assert_eq!(world.see(W, Vec::new(), merge).rules, [Rule::X1]);
}

#[test]
fn i06_a_completed_diff_report_for_the_same_head_voids_the_approval() {
    let mut world = approved();
    let mut complete = change("head-1", &[ROUTINE, "tests/t.rs"]);
    complete.edited_suites = paths(&["tests/t.rs"]);
    world.tell(W, [Body::Source(pr(1, &complete))]);
    let w = world.wf(W);
    assert!(w.approvals[0].void.is_some());
    assert_eq!(w.phase, Phase::Reviewing);
    assert_eq!(w.review.unwrap().slots, 1, "the edited test is not proven");
    let merge = world.merge_at(W, MERGED);
    assert_eq!(world.see(W, Vec::new(), merge).rules, [Rule::X1]);
}

#[test]
fn i06_a_new_floor_of_the_followed_pr_reaches_the_open_gate() {
    let mut world = World::new();
    world.start("w2", policy());
    world.candidate("w2", 2, &change("head-9", &[MIGRATION]));
    let follows = Follows {
        line: Line::Pr(2),
        risks: BTreeMap::new(),
    };
    let follow_up = Brief {
        follows: Some(follows),
        ..brief(1)
    };
    world.start_with(W, policy(), follow_up);
    world.candidate(W, 1, &change("head-1", &["migrations/3.sql"]));
    world.pass(W, 10);
    world.review_passes(W, None);
    assert_eq!(world.wf(W).phase, Phase::AwaitingOwner);
    // The round of the followed PR changes its risks and its recorded signals.
    world.pass("w2", 10);
    world.claim(W);
    let w = world.wf(W);
    let current = (w.binding_digest(), w.evidence_digest());
    if let Some(gate) = &w.gate {
        assert_eq!(
            (Some(gate.binding.clone()), Some(gate.evidence.clone())),
            current
        );
    }
    let stored = w.review.as_ref().map(|review| &review.follow_up);
    let now = w.decide_review().unwrap().follow_up;
    assert_eq!(stored, Some(&now));
}

#[test]
fn i06_a_change_that_arrives_through_a_third_pr_voids_the_approval() {
    let mut world = World::new();
    world.start("w3", policy());
    world.candidate("w3", 3, &change("head-3", &[ROUTINE]));
    world.pass("w3", 10);
    let follows = Follows {
        line: Line::Pr(3),
        risks: BTreeMap::new(),
    };
    let follow_up = Brief {
        follows: Some(follows),
        ..brief(1)
    };
    world.start_with(W, policy(), follow_up);
    world.candidate(W, 1, &change("head-1", &["src/other/b.rs"]));
    world.pass(W, 10);
    world.decide(W, Choice::Approve);
    // The finding of PR 2 is a new risk of PR 3, and PR 1 depends on the risks of PR 3.
    world.start("w2", policy());
    world.candidate("w2", 2, &change("head-2", &[ROUTINE, AUTHORITY]));
    world.pass("w2", 10);
    world.review_blocks("w2", finding("wrong status", ROUTINE));
    let decision = world.see(W, Vec::new(), MergeRead::Open);
    assert_eq!(decision.rules[0], Rule::X7);
    let w = world.wf(W);
    assert!(w.approvals[0].void.is_some());
    assert_eq!(w.gate.map(|gate| gate.number), Some(2), "a new decision");
}

#[test]
fn i06_a_higher_floor_of_the_followed_pr_voids_the_approval() {
    let mut world = World::new();
    let risky = Brief {
        signals: Some(BTreeSet::from([Signal::Migration])),
        ..brief(1)
    };
    world.start_with("w3", policy(), risky);
    world.candidate("w3", 3, &change("head-3", &[ROUTINE]));
    // PR 1 has the commit of PR 3, so it is not independent, and it lists the open risk.
    let follows = Follows {
        line: Line::Pr(3),
        risks: BTreeMap::from([("review:w3".to_owned(), "known".to_owned())]),
    };
    let follow_up = Brief {
        follows: Some(follows),
        ..brief(1)
    };
    world.start_with(W, policy(), follow_up);
    let mut stacked = change("head-1", &["src/other/b.rs"]);
    stacked.commits.push(commit("head-3", &[ROUTINE]));
    world.candidate(W, 1, &stacked);
    world.pass(W, 10);
    world.decide(W, Choice::Approve);
    let before = world.wf(W).review.unwrap();
    assert_eq!((before.slots, before.floor), (0, 0));

    world.pass("w3", 10);
    assert_eq!(world.wf("w3").ledger.lines[&Line::Pr(3)].floor, 2);
    world.see(W, Vec::new(), MergeRead::Open);
    let w = world.wf(W);
    assert!(w.approvals[0].void.is_some());
    let after = w.review.unwrap();
    assert_eq!(after.follow_up, before.follow_up, "only the floor changed");
    assert_eq!((w.phase, after.slots), (Phase::Reviewing, 2));
}

// ---------------------------------------------------------------------------- I7 stale effects

#[test]
fn i07_a_repair_outside_the_new_scope_is_not_claimed() {
    let mut world = candidate(ROUTINE);
    world.fail(W, 10);
    assert_eq!(world.planned(W), ["attempt:2"]);
    let mut narrower = brief(2);
    narrower.scope = vec!["tests/**".into()];
    narrower.acceptance.insert("S2".into(), "more".into());
    world.instruct(W, Instruction::ChangeAcceptance(narrower));
    assert_eq!(world.claim(W), None);
    let w = world.wf(W);
    assert_eq!(
        (w.phase, holds(&w)),
        (Phase::Implementing, vec![Hold::OwnerDirection])
    );
    // A scope that covers the repair starts the same attempt on the current binding.
    world.instruct(W, Instruction::GrantScope(vec!["src/status/**".into()]));
    let effect = world.claim(W).unwrap();
    let w = world.wf(W);
    assert_eq!((effect.key.as_str(), w.attempts_used), ("attempt:2", 2));
    assert_eq!(effect.binding, w.binding_digest());
}

#[test]
fn i07_a_planned_repair_follows_the_acceptance_and_the_newest_failure() {
    let mut world = candidate(ROUTINE);
    world.fail(W, 10);
    let mut more = brief(2);
    more.acceptance.insert("S2".into(), "more".into());
    world.instruct(W, Instruction::ChangeAcceptance(more));
    let planned = |world: &mut World| {
        let effects = world.wf(W).ledger.effects;
        let mut planned = effects.into_iter();
        planned.find(|e| e.state == EffectState::Planned).unwrap()
    };
    let current = world.wf(W).binding_digest();
    assert_eq!(planned(&mut world).binding, current);

    let other = world.result_of(W, 11, JobStatus::Failed, failing("src/other/b.rs"));
    world.tell(W, [other]);
    let effect = world.claim(W).unwrap();
    assert_eq!(
        (effect.key.as_str(), effect.evidence),
        ("attempt:2", world.wf(W).evidence_digest())
    );
    let Intent::DispatchAttempt { brief, .. } = effect.intent else {
        unreachable!()
    };
    let failure = &brief.failures[0].failures[0];
    assert_eq!(failure.repair_paths, paths(&["src/other/b.rs"]));
}

#[test]
fn i07_a_lower_limit_stops_an_attempt_that_never_started() {
    let mut world = candidate(ROUTINE);
    world.fail(W, 10);
    world.instruct(W, Instruction::ChangePolicy(Box::new(one_attempt())));
    assert_eq!(world.claim(W), None);
    assert_eq!(holds(&world.wf(W)), [Hold::OwnerDirection]);
    world.instruct(W, Instruction::GrantAttempts(1));
    assert_eq!(world.claim(W).unwrap().key, "attempt:2");
}

// ------------------------------------------------------------------------------ I8 PR ownership

#[test]
fn i08_a_source_change_cannot_take_the_pr_of_another_open_workflow() {
    let mut world = gated();
    world.start("w2", policy());
    world.candidate("w2", 2, &change("head-2", &[ROUTINE]));
    world.pass("w2", 10);
    let first = Body::Source(pr(1, &change("head-1", &[ROUTINE])));
    world.tell("w2", [first]);
    let owner_of = |w: &Workflow, number| w.ledger.lines[&Line::Pr(number)].active_workflow.clone();
    let w2 = world.wf("w2");
    assert_eq!(owner_of(&w2, 1).as_deref(), Some(W));
    assert_eq!(owner_of(&w2, 2).as_deref(), Some("w2"));
    assert!(
        w2.holds
            .iter()
            .any(|open| matches!(open.hold, Hold::Conflict { .. }))
    );
    assert_eq!((w2.phase, &w2.gate), (Phase::Verifying, &None));
    // The branch owner accepts the move, but the PR still belongs to the first workflow.
    for open in &w2.holds {
        if let Hold::ForeignChange { change } = &open.hold {
            let change = change.clone();
            world.tell("w2", [Body::ForeignChangeAccepted { change }]);
        }
    }
    world.pass("w2", 30);
    assert_ne!(world.wf("w2").phase, Phase::AwaitingOwner);
    assert_eq!(world.claim("w2"), None);
    assert_eq!(world.wf(W).phase, Phase::AwaitingOwner);

    // After the first workflow ended, the second one can have the PR.
    world.cancel(W);
    world.see("w2", Vec::new(), MergeRead::Open);
    let w2 = world.wf("w2");
    assert_eq!(w2.candidate.as_ref().unwrap().line, Line::Pr(1));
    assert_eq!(owner_of(&w2, 1).as_deref(), Some("w2"));
    assert_eq!(owner_of(&w2, 2), None);
}

// ----------------------------------------------------------------------------- I9 and I10 order

#[test]
fn i09_the_same_merge_with_another_content_is_a_conflict() {
    let mut world = delivered();
    let same = world.merge_at(W, MERGED);
    assert_eq!(world.see(W, Vec::new(), same.clone()).rules, []);
    assert!(
        world.wf(W).holds.is_empty(),
        "the same value is a duplicate"
    );
    let MergeRead::Merged(mut other) = same.clone() else {
        unreachable!()
    };
    other.head = "head-2".into();
    let decision = world.see(W, Vec::new(), MergeRead::Merged(other.clone()));
    assert!(matches!(
        holds(&decision.workflow)[..],
        [Hold::Conflict { .. }]
    ));
    assert_eq!(world.claim(W), None);

    let MergeRead::Merged(first) = same else {
        unreachable!()
    };
    for (value, accepted) in [(first, true), (other, false)] {
        let mut world = delivered();
        let second = Merge {
            head: "head-2".into(),
            ..value.clone()
        };
        world.see(W, Vec::new(), MergeRead::Merged(second));
        world.tell(W, [reconciled(MERGED, Body::Merged(value))]);
        if accepted {
            assert!(world.wf(W).holds.is_empty());
            assert_eq!(world.planned(W), ["ticket"]);
        } else {
            assert_unaccepted(&mut world);
        }
    }
}

#[test]
fn i09_a_second_merge_of_the_pr_is_a_conflict() {
    let mut world = delivered();
    let MergeRead::Merged(mut other) = world.merge_at(W, MERGED) else {
        unreachable!()
    };
    other.commit = "another-commit".into();
    world.see(W, Vec::new(), MergeRead::Merged(other));
    let w = world.wf(W);
    assert!(matches!(holds(&w)[..], [Hold::Conflict { .. }]));
    assert_eq!(w.merge.unwrap().commit, "merge-of-1");
    assert_eq!(world.claim(W), None);
}

#[test]
fn i09_a_choice_that_the_gate_does_not_offer_is_not_its_decision() {
    let mut world = candidate(AUTHORITY);
    for run in [10, 11, 12] {
        world.pass(W, run);
    }
    world.review_passes(W, None);
    world.fail(W, 13);
    world.run(W);
    world.candidate(W, 1, &change("head-2", &[AUTHORITY]));
    world.pass(W, 14);
    let gate = world.wf(W).gate.unwrap();
    assert_eq!(gate.purpose, Purpose::Disposition);
    let refused = world.decide(W, Choice::Approve);
    assert_eq!(refused.outcomes[0].1, Outcome::NotApplicable);
    let stopped = world.decide(W, Choice::Stop);
    assert_eq!(stopped.outcomes[0].1, Outcome::Applied);
    assert_eq!(stopped.rules[0], Rule::R20);
    let w = world.wf(W);
    assert_eq!((w.phase, w.holds.len()), (Phase::Cancelled, 0));
}

#[test]
fn i09_reading_a_refused_choice_again_is_no_conflict() {
    let mut world = gated();
    let gate = world.gate(W);
    let choice = Choice::Stop;
    let refused = Body::GateDecided { gate, choice };
    assert_eq!(
        world.tell(W, [refused.clone()]).outcomes[0].1,
        Outcome::NotApplicable
    );
    world.decide(W, Choice::Approve);
    world.tell(W, [refused]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.holds.len()), (Phase::AwaitingMerge, 0));
}

#[test]
fn i09_a_choice_that_came_before_its_gate_and_does_not_fit_is_not_the_decision() {
    let mut world = candidate(AUTHORITY);
    for run in [10, 11, 12] {
        world.pass(W, run);
    }
    world.review_blocks(W, finding("bug", AUTHORITY));
    let request = world.claim(W).unwrap();
    let gate = format!("native-{W}-{}", request.sequence);
    let decided = |choice| Body::GateDecided {
        gate: gate.clone(),
        choice,
    };
    let early = world.tell(W, [decided(Choice::Approve)]);
    assert_eq!(early.outcomes[0].1, Outcome::Pending);
    let opened = EffectResult::Applied(receipt(W, &request));
    world.settle(W, request.sequence, &opened);
    assert_eq!(world.wf(W).phase, Phase::AwaitingOwner);
    let stopped = world.tell(W, [decided(Choice::Stop)]);
    assert_eq!(stopped.outcomes[0].1, Outcome::Applied);
    assert!(world.wf(W).holds.is_empty());
}

#[test]
fn i10_a_head_that_returns_while_the_merge_state_is_unknown_stays_the_last_head() {
    let mut world = approved();
    let first = Body::Source(pr(1, &change("head-1", &[ROUTINE])));
    let second = Body::Source(pr(1, &change("head-2", &[ROUTINE])));
    let facts = vec![fact(1100, second), fact(1200, first)];
    world.see(W, facts, MergeRead::Unknown);
    let decision = world.see(W, Vec::new(), MergeRead::Open);
    assert_eq!(decision.rules, [Rule::X2]);
    let w = world.wf(W);
    assert_eq!(w.candidate.unwrap().change.head, "head-1");
    assert!(w.approvals[0].void.is_some(), "the head moved in between");
    assert_eq!(w.holds.len(), 2, "two foreign changes");
}

#[test]
fn i10_waiting_owner_instructions_keep_their_order() {
    let mut world = approved();
    for (id, max_attempts) in [("policy-9", 5), ("policy-10", 7)] {
        let next = ProjectPolicy {
            max_attempts,
            ..policy()
        };
        let instruction = Instruction::ChangePolicy(Box::new(next));
        let id = id.into();
        let at = world.now();
        let facts = vec![fact(at, Body::Owner { id, instruction })];
        world.see(W, facts, MergeRead::Unknown);
    }
    world.see(W, Vec::new(), MergeRead::Open);
    assert_eq!(world.wf(W).policy.max_attempts, 7);
}

// --------------------------------------------------------------- I11 and I12 authority and limits

#[test]
fn i11_an_operator_without_the_authority_cannot_claim_the_ticket_write() {
    let mut world = delivered();
    let nothing = Observation {
        facts: Vec::new(),
        merge: MergeRead::Open,
    };
    let claimed = world.store.claim(&operator(&[W]), W, &nothing);
    assert!(!matches!(claimed, Ok(Some(_))), "{claimed:?}");
    assert_eq!(
        world.planned(W),
        ["ticket"],
        "it waits for an allowed caller"
    );
    assert_eq!(world.claim(W).unwrap().key, "ticket");
}

#[test]
fn i12_a_failed_supplement_is_not_repeated() {
    for pushed in [false, true] {
        let mut world = candidate(ROUTINE);
        let missing = vec!["exit codes".to_owned()];
        let report = Report {
            contract: Some(Contract::Incomplete { missing }),
            ..good()
        };
        assert_eq!(world.pass_with(W, 10, report).rules, [Rule::R7a]);
        world.run(W);
        let dispatch = world.attempt(W);
        if pushed {
            let partial = extended(&change("head-1", &[ROUTINE]), "head-2", &["tests/x.rs"]);
            world.tell(W, [Body::Source(pr(1, &partial))]);
        }
        let failed = Body::Settled {
            dispatch: dispatch.clone(),
            result: Settlement::Failed,
        };
        world.tell(W, [failed]);
        assert_eq!(holds(&world.wf(W)), [Hold::AttemptFailed { attempt: 2 }]);
        world.tell(W, [Body::AttemptClosed { dispatch }]);
        let w = world.wf(W);
        assert_eq!((w.attempts_used, w.supplements_used), (2, 1));
        if pushed {
            // Nobody confirmed the head that the failed attempt left.
            assert_eq!(w.phase, Phase::Verifying);
            assert!(matches!(holds(&w)[..], [Hold::ForeignChange { .. }]));
        } else {
            assert_eq!(w.phase, Phase::Reviewing);
            assert_eq!(w.review.unwrap().slots, 2, "the contract is not proven");
        }
        let supplements = w.ledger.effects.iter().filter(|effect| {
            let kind = AttemptKind::Supplement;
            matches!(&effect.intent, Intent::DispatchAttempt { kind: k, .. } if *k == kind)
        });
        assert_eq!(supplements.count(), 1);
    }
}

// ----------------------------------------------------------------------------- I13 stored answers

/// The last verdict of the round, with a bound answer to every open finding.
fn last_answer(world: &mut World, id: &str) -> Observation {
    world.run(id);
    let slot = world.slots(id)[0].clone();
    let body = world.verdict(id, &slot, Vec::new(), does_not_apply());
    let at = world.now();
    Observation {
        facts: vec![fact(at, body)],
        merge: MergeRead::Open,
    }
}

#[test]
fn i13_a_later_workflow_can_give_the_same_answer_for_the_same_head() {
    let mut world = with_earlier_finding();
    undecided(&mut world, W);
    world.review_passes(W, does_not_apply());
    world.cancel(W);
    undecided(&mut world, "w2");
    let last = last_answer(&mut world, "w2");
    let decision = world.store.observe(&owner(), "w2", &last).unwrap();
    assert_eq!(decision.rules, [Rule::R16]);
}

#[test]
fn i13_a_recheck_of_a_returned_base_or_policy_stores_its_answer() {
    let longer = ProjectPolicy {
        check_timeout_minutes: 61,
        ..policy()
    };
    let by_policy = |policy: ProjectPolicy| Body::Owner {
        id: format!("policy-{}", policy.check_timeout_minutes),
        instruction: Instruction::ChangePolicy(Box::new(policy)),
    };
    let first = change("head-2", &[AUTHORITY]);
    let mut moved = first.clone();
    moved.base = "base-2".into();
    let by_base = |change: &Change| Body::Source(pr(2, change));
    let ways = [
        [by_policy(longer), by_policy(policy())],
        [by_base(&moved), by_base(&first)],
    ];
    for [away, back] in ways {
        let mut world = with_earlier_finding();
        undecided(&mut world, W);
        world.review_passes(W, does_not_apply());
        world.tell(W, [away]);
        if world.wf(W).phase == Phase::Reviewing {
            world.review_passes(W, does_not_apply());
        }
        world.tell(W, [back]);
        let last = last_answer(&mut world, W);
        let decision = world.store.observe(&owner(), W, &last).unwrap();
        assert_eq!(decision.rules, [Rule::R16]);
    }
}

#[test]
fn i13_a_claim_can_carry_the_verdict_that_closes_the_round() {
    let mut world = with_earlier_finding();
    undecided(&mut world, W);
    let last = last_answer(&mut world, W);
    let claimed = world.store.claim(&owner(), W, &last).unwrap();
    assert_eq!(claimed.unwrap().key, "gate:1");
    assert_eq!(world.wf(W).phase, Phase::AwaitingOwner);
}

// -------------------------------------------------------------------------- I14 to I16 evidence

#[test]
fn i14_the_gate_shows_the_verdict_of_every_slot() {
    let mut world = reviewing(MIGRATION);
    let mut reviewers = BTreeSet::new();
    for slot in world.slots(W) {
        let body = world.verdict(W, &slot, Vec::new(), None);
        let Body::ReviewerSettled { dispatch, .. } = &body else {
            unreachable!()
        };
        reviewers.insert(dispatch.clone());
        world.tell(W, [body]);
    }
    let w = world.wf(W);
    let gate = w.gate.unwrap();
    let request = w.ledger.effects.last().unwrap();
    assert_eq!(request.key, "gate:1");
    for text in [
        serde_json::to_string(&gate).unwrap(),
        serde_json::to_string(request).unwrap(),
    ] {
        for reviewer in &reviewers {
            assert!(text.contains(reviewer.as_str()), "{reviewer} is missing");
        }
        assert_eq!(text.matches("\"verdict\":{").count(), 2);
        assert!(text.contains("outcome_digest"));
    }
}

#[test]
fn i14_a_disposition_gate_shows_the_settled_verdicts() {
    let mut world = candidate(AUTHORITY);
    for run in [10, 11, 12] {
        world.pass(W, run);
    }
    world.review_blocks(W, finding("bug", AUTHORITY));
    let gate = world.wf(W).gate.unwrap();
    assert_eq!(gate.outcome, ReviewOutcome::Blocked);
    let text = serde_json::to_string(&gate).unwrap();
    assert!(text.contains("\"class\":\"bug\""));
}

#[test]
fn i15_the_receipt_of_an_old_recheck_does_not_take_the_new_slot() {
    let mut world = World::new();
    world.reviewed_and_approved(W, policy());
    world.pass(W, 11);
    let old = world.claim(W).unwrap();
    world.pass(W, 12);
    let new = world.claim(W).unwrap();
    for effect in [&old, &new] {
        let applied = EffectResult::Applied(receipt(W, effect));
        world.settle(W, effect.sequence, &applied);
    }
    let active = world.wf(W).active.unwrap();
    let verdict = |effect: &Effect, binding: &str, evidence: &str| Body::ReviewerSettled {
        dispatch: format!("native-{W}-{}", effect.sequence),
        verdict: Some(Verdict {
            binding: binding.into(),
            evidence: evidence.into(),
            findings: Vec::new(),
            answers: BTreeMap::new(),
        }),
    };
    let Intent::DispatchReviewer {
        binding, evidence, ..
    } = &old.intent
    else {
        unreachable!()
    };
    let late = world.tell(W, [verdict(&old, binding, evidence)]);
    assert_eq!(late.outcomes[0].1, Outcome::Late);
    assert!(world.wf(W).holds.is_empty());
    let current = world.tell(W, [verdict(&new, &active.binding, &active.evidence)]);
    assert_eq!(current.rules, [Rule::R16]);
}

#[test]
fn i16_a_worker_that_changes_its_model_back_is_seen_every_time() {
    let mut world = World::new();
    world.start(W, policy());
    let dispatch = world.attempt(W);
    for (model, expected) in [("other", 1), ("maker-model", 0), ("other", 1)] {
        let effective = Effective {
            provider: Some("maker".into()),
            model: Some(model.into()),
            effort: Some("high".into()),
            worktree: Some("worktree-w1".into()),
        };
        let dispatch = dispatch.clone();
        let read = Body::DispatchRead {
            dispatch,
            effective,
        };
        world.tell(W, [read]);
        assert_eq!(world.wf(W).holds.len(), expected, "{model}");
    }
}

// ------------------------------------------------------------------------------ review round 2
//
// The tests of one cause stay together here. The prefix names the invariant.

fn corrected(at: u64, body: Body) -> Body {
    Body::Reconciled(Box::new(fact(at, body)))
}

/// The verdict of the reviewer that the effect starts, also before its receipt.
fn early_verdict(world: &mut World, request: &Effect, findings: Vec<RaisedFinding>) -> Body {
    let active = world.wf(W).active.unwrap();
    Body::ReviewerSettled {
        dispatch: format!("native-{W}-{}", request.sequence),
        verdict: Some(Verdict {
            binding: active.binding,
            evidence: active.evidence,
            findings,
            answers: BTreeMap::new(),
        }),
    }
}

fn classes(w: &Workflow) -> Vec<String> {
    let findings = w.ledger.findings.values();
    findings.map(|finding| finding.class.clone()).collect()
}

#[test]
fn i02_a_correction_before_the_receipt_reaches_the_waiting_verdict() {
    // In both directions the reviewer raised the finding once, so it stays.
    for blocks_first in [false, true] {
        let mut world = candidate(AUTHORITY);
        world.pass(W, 10);
        let request = world.claim(W).unwrap();
        let blocking = early_verdict(&mut world, &request, vec![finding("bug", AUTHORITY)]);
        let passed = early_verdict(&mut world, &request, Vec::new());
        let (old, new) = if blocks_first {
            (blocking, passed)
        } else {
            (passed, blocking)
        };
        world.tell(W, [old, new.clone(), corrected(1050, new)]);
        assert!(world.wf(W).holds.is_empty(), "the conflict is answered");
        let applied = EffectResult::Applied(receipt(W, &request));
        world.settle(W, request.sequence, &applied);
        world.see(W, Vec::new(), MergeRead::Open);
        let w = world.wf(W);
        assert_eq!(classes(&w), ["bug"], "blocks first: {blocks_first}");
        assert_eq!((w.phase, &w.gate), (Phase::Implementing, &None));
    }
}

#[test]
fn i02_a_correction_of_an_early_check_replaces_the_waiting_value() {
    let mut world = World::new();
    world.start(W, policy());
    let change = change("head-1", &[ROUTINE]);
    let subject = pr(1, &change).subject();
    let passed = check(&subject, 10, JobStatus::Passed, Some(good()));
    let failed = check(&subject, 10, JobStatus::Failed, Some(failing(ROUTINE)));
    world.tell(W, [passed, failed.clone(), corrected(1050, failed)]);
    assert!(world.wf(W).holds.is_empty(), "the conflict is answered");
    let decision = world.candidate(W, 1, &change);
    assert_eq!(decision.rules, [Rule::R4, Rule::R7]);
    assert_eq!(world.planned(W), ["attempt:2"]);
}

#[test]
fn i02_a_correction_before_the_gate_receipt_gives_no_approval() {
    for approved_first in [true, false] {
        let mut world = gated();
        let request = world.claim(W).unwrap();
        let gate = format!("native-{W}-{}", request.sequence);
        let decided = |choice| Body::GateDecided {
            gate: gate.clone(),
            choice,
        };
        let mut values = [decided(Choice::Approve), decided(Choice::Decline)];
        if !approved_first {
            values.reverse();
        }
        let [old, new] = values;
        world.tell(W, [old, new.clone(), corrected(1050, new)]);
        world.settle(
            W,
            request.sequence,
            &EffectResult::Applied(receipt(W, &request)),
        );
        world.see(W, Vec::new(), MergeRead::Open);
        let w = world.wf(W);
        assert!(w.approvals.iter().all(|approval| approval.void.is_some()));
        assert_ne!(w.phase, Phase::AwaitingMerge);
        assert_eq!(holds(&w), [Hold::OwnerDirection], "the owner decides again");
    }
}

#[test]
fn i03_a_finding_corrected_while_another_slot_is_open_stays() {
    for reruns in [0, 2] {
        let mut world = reviewing(MIGRATION);
        for run in 0..reruns {
            world.pass(W, 11 + run);
            world.run(W);
        }
        let blocking = world.verdict(W, "review-a", vec![finding("bug", MIGRATION)], None);
        let passed = world.verdict(W, "review-a", Vec::new(), None);
        let other = world.verdict(W, "review-b", Vec::new(), None);
        world.tell(
            W,
            [blocking, passed.clone(), corrected(1050, passed), other],
        );
        let w = world.wf(W);
        assert_eq!(classes(&w), ["bug"]);
        let round = w.rounds.last().unwrap();
        assert_eq!(round.outcome, Some(RoundOutcome::Blocked));
        if reruns == 0 {
            assert_eq!((w.phase, &w.gate), (Phase::Implementing, &None));
        } else {
            let gate = w.gate.expect("the rounds are used up");
            let expected = (Purpose::Disposition, ReviewOutcome::Blocked);
            assert_eq!((gate.purpose, gate.outcome), expected);
        }
    }
}

#[test]
fn i03_the_reviewer_can_still_withdraw_a_finding_of_an_open_round() {
    let mut world = reviewing(MIGRATION);
    let blocking = world.verdict(W, "review-a", vec![finding("bug", MIGRATION)], None);
    let passed = world.verdict(W, "review-a", Vec::new(), None);
    world.tell(W, [blocking, passed.clone(), corrected(1050, passed)]);
    let w = world.wf(W);
    let source = w.ledger.findings.values().next().expect("a stored finding");
    let (id, session) = (source.id.clone(), source.reviewer.clone());
    assert!(world.withdraw_as(&reviewer_session(&session), &id));
    world.see(W, Vec::new(), MergeRead::Open);
    world.review_passes(W, None);
    let gate = world.wf(W).gate.expect("nothing is open any more");
    assert_eq!(gate.outcome, ReviewOutcome::Passed);
}

/// w1 works on `ROUTINE`. w2 is in review with a change that shares this path. `MIGRATION`
/// needs two reviewers, and `AUTHORITY` needs one.
fn two_prs(approval: Option<u64>, path: &str) -> World {
    let mut world = gated();
    let gate = world.gate(W);
    if let Some(at) = approval {
        let choice = Choice::Approve;
        let approved = fact(at, Body::GateDecided { gate, choice });
        world.see(W, vec![approved], MergeRead::Open);
    }
    world.start("w2", policy());
    world.candidate("w2", 2, &change("head-9", &[path, ROUTINE]));
    world.pass("w2", 10);
    world.run("w2");
    world
}

fn assert_accepted(world: &mut World) {
    let w = world.wf(W);
    assert_eq!((w.phase, holds(&w)), (Phase::Reconciling, Vec::new()));
    assert_eq!(world.planned(W), ["ticket"]);
}

/// w2 blocks at `at`. The other slot passes at 3000.
fn slot_blocks(world: &mut World, at: u64) {
    let blocking = world.verdict("w2", "review-a", vec![finding("bug", ROUTINE)], None);
    let other = world.verdict("w2", "review-b", Vec::new(), None);
    world.see("w2", vec![fact(at, blocking)], MergeRead::Open);
    world.see("w2", vec![fact(3000, other)], MergeRead::Open);
}

#[test]
fn i01_a_finding_counts_from_its_own_verdict_and_not_from_the_end_of_the_round() {
    for (at, accepted) in [(1500, false), (2500, true)] {
        let mut world = two_prs(Some(1200), MIGRATION);
        let merge = world.merge_at(W, MERGED);
        slot_blocks(&mut world, at);
        world.see(W, Vec::new(), merge);
        if accepted {
            assert_accepted(&mut world);
        } else {
            assert_unaccepted(&mut world);
        }
    }
}

#[test]
fn i01_a_verdict_that_waits_for_its_receipt_keeps_its_date() {
    for (at, accepted) in [(1500, false), (2500, true)] {
        let mut world = approved();
        world.start("w2", policy());
        world.candidate("w2", 2, &change("head-9", &[AUTHORITY, ROUTINE]));
        world.pass("w2", 10);
        let request = world.claim("w2").unwrap();
        let active = world.wf("w2").active.unwrap();
        let verdict = Body::ReviewerSettled {
            dispatch: format!("native-w2-{}", request.sequence),
            verdict: Some(Verdict {
                binding: active.binding,
                evidence: active.evidence,
                findings: vec![finding("bug", ROUTINE)],
                answers: BTreeMap::new(),
            }),
        };
        world.see("w2", vec![fact(at, verdict)], MergeRead::Open);
        let merge = world.merge_at(W, MERGED);
        world.see(W, Vec::new(), merge);
        world.settle(
            "w2",
            request.sequence,
            &EffectResult::Applied(receipt("w2", &request)),
        );
        if accepted {
            assert_accepted(&mut world);
        } else {
            assert_unaccepted(&mut world);
        }
    }
}

#[test]
fn i01_an_older_fact_in_the_same_read_does_not_move_a_later_finding() {
    for (repeated, delivered) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut world = two_prs(Some(1200), AUTHORITY);
        let merge = world.merge_at(W, MERGED);
        if delivered {
            world.see(W, Vec::new(), merge.clone());
        }
        // The old fact changes nothing in the ledger, whether it is known or new.
        let old = if repeated {
            world.result_of("w2", 10, JobStatus::Passed, good())
        } else {
            let column = "Doing".to_owned();
            let ticket_id = "DEMO-w2".to_owned();
            Body::Ticket {
                ticket_id,
                version: 1,
                column,
            }
        };
        let blocking = world.verdict("w2", "review-a", vec![finding("bug", ROUTINE)], None);
        let facts = vec![fact(1100, old), fact(3000, blocking)];
        world.see("w2", facts, MergeRead::Open);
        world.see(W, Vec::new(), merge);
        assert_accepted(&mut world);
    }
}

#[test]
fn i01_an_approval_that_is_read_late_counts_with_its_own_date() {
    // The finding and the revocation are known before the approval is read.
    for read in [MergeRead::Unknown, MergeRead::Open] {
        for (finding_at, revoked, accepted) in [
            (3000, None, true),
            (1500, None, false),
            (3000, Some(1500), false),
            (3000, Some(2500), true),
        ] {
            for together in [true, false] {
                let mut world = two_prs(None, MIGRATION);
                let gate = world.gate(W);
                let merge = world.merge_at(W, MERGED);
                slot_blocks(&mut world, finding_at);
                if let Some(at) = revoked {
                    let gate = gate.clone();
                    world.see(W, Vec::new(), read.clone());
                    world.see(W, vec![fact(at, Body::GateRevoked { gate })], read.clone());
                }
                let choice = Choice::Approve;
                let approval = fact(1200, Body::GateDecided { gate, choice });
                if together {
                    world.see(W, vec![approval], merge);
                } else {
                    world.see(W, vec![approval], read.clone());
                    world.see(W, Vec::new(), merge);
                }
                let w = world.wf(W);
                let case = (read.clone(), finding_at, revoked, together);
                assert_eq!(w.delivery.is_some(), accepted, "{case:?} {:?}", w.holds);
                if accepted {
                    assert_accepted(&mut world);
                } else {
                    assert_unaccepted(&mut world);
                }
            }
        }
    }
}

#[test]
fn i01_the_least_favorable_date_counts_if_one_fact_has_two_dates() {
    let orders = [[3000, 1500], [1500, 3000]];
    // A revocation. The second reading comes before, with or after the merge.
    for dates in orders {
        for delivered in [false, true] {
            let mut world = approved();
            let gate = world.gate(W);
            let merge = world.merge_at(W, MERGED);
            let revoked = |at| vec![fact(at, Body::GateRevoked { gate: gate.clone() })];
            world.see(W, revoked(dates[0]), MergeRead::Open);
            if delivered {
                world.see(W, Vec::new(), merge.clone());
            }
            world.see(W, revoked(dates[1]), merge);
            assert_unaccepted(&mut world);
        }
    }
    // A failed run, first read while the merge state is unknown.
    for dates in orders {
        let mut world = approved();
        let merge = world.merge_at(W, MERGED);
        let failed = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
        for at in dates {
            world.see(W, vec![fact(at, failed.clone())], MergeRead::Unknown);
        }
        world.see(W, Vec::new(), merge);
        assert_unaccepted(&mut world);
    }
    // For an approval the later date is the least favorable one.
    for dates in [[1200, 2500], [2500, 1200]] {
        let mut world = gated();
        let gate = world.gate(W);
        let merge = world.merge_at(W, MERGED);
        for at in dates {
            let (gate, choice) = (gate.clone(), Choice::Approve);
            let approved = fact(at, Body::GateDecided { gate, choice });
            world.see(W, vec![approved], MergeRead::Open);
        }
        world.see(W, Vec::new(), merge);
        assert_unaccepted(&mut world);
    }
}

#[test]
fn i01_a_second_date_of_a_verdict_also_counts_for_the_other_prs() {
    let mut world = two_prs(Some(1200), AUTHORITY);
    let merge = world.merge_at(W, MERGED);
    let blocking = world.verdict("w2", "review-a", vec![finding("bug", ROUTINE)], None);
    world.see("w2", vec![fact(3000, blocking.clone())], MergeRead::Open);
    world.see(W, Vec::new(), merge);
    assert_accepted(&mut world);
    world.see("w2", vec![fact(1500, blocking)], MergeRead::Open);
    assert_unaccepted(&mut world);
}

#[test]
fn i01_a_corrected_finding_of_another_pr_keeps_its_original_date() {
    for (dates, accepted) in [([1500, 3000], false), ([2500, 3000], true)] {
        let mut world = two_prs(Some(1200), AUTHORITY);
        let merge = world.merge_at(W, MERGED);
        let blocking = world.verdict("w2", "review-a", vec![finding("bug", ROUTINE)], None);
        let passed = world.verdict("w2", "review-a", Vec::new(), None);
        let [given, confirmed] = dates;
        world.see("w2", vec![fact(given, passed)], MergeRead::Open);
        world.see("w2", vec![fact(given, blocking.clone())], MergeRead::Open);
        let answer = fact(confirmed, corrected(given, blocking));
        world.see("w2", vec![answer], MergeRead::Open);
        world.see(W, Vec::new(), merge);
        if accepted {
            assert_accepted(&mut world);
        } else {
            assert_unaccepted(&mut world);
        }
    }
}

#[test]
fn i01_a_lost_effect_of_another_workflow_does_not_undo_a_delivery() {
    for crash in [true, false] {
        let mut world = World::new();
        world.start("w3", policy());
        world.candidate("w3", 3, &change("head-3", &[ROUTINE]));
        world.pass("w3", 10);
        let follows = Some(Follows {
            line: Line::Pr(3),
            risks: BTreeMap::new(),
        });
        let follow_up = Brief {
            follows,
            ..brief(1)
        };
        world.start_with(W, policy(), follow_up);
        world.candidate(W, 1, &change("head-1", &["src/other/b.rs"]));
        world.pass(W, 10);
        world.decide(W, Choice::Approve);
        let merge = world.merge_at(W, MERGED);
        world.see(W, Vec::new(), merge);
        assert_accepted(&mut world);

        let lost = world.claim("w3").unwrap();
        if crash {
            let owner = owner();
            world.store.recover(&owner, "w3").unwrap();
        } else {
            world.settle("w3", lost.sequence, &EffectResult::Unknown);
        }
        assert_accepted(&mut world);
        let applied = EffectResult::Applied(receipt("w3", &lost));
        world.settle("w3", lost.sequence, &applied);
        assert_accepted(&mut world);
    }
}

#[test]
fn i02_a_corrected_verdict_of_a_replaced_reviewer_counts() {
    // The correction comes while the round is open, or after its Gate.
    for closed in [false, true] {
        let mut world = reviewing(AUTHORITY);
        let blocking = world.verdict(W, "review-a", vec![finding("bug", AUTHORITY)], None);
        let Body::ReviewerSettled { dispatch, .. } = blocking.clone() else {
            unreachable!()
        };
        let silent = Body::ReviewerSettled {
            dispatch: dispatch.clone(),
            verdict: None,
        };
        let replace = Body::ReplaceReviewer {
            slot: "review-a".into(),
            pin: pin("critic", Some("family-3")),
        };
        world.tell(W, [silent, replace]);
        world.run(W);
        let passed = world.verdict(W, "review-a", Vec::new(), None);
        let correction = [blocking.clone(), corrected(1060, blocking)];
        if closed {
            world.tell(W, [passed]);
            world.tell(W, correction);
        } else {
            world.tell(W, correction);
            world.tell(W, [passed]);
        }
        let w = world.wf(W);
        assert_eq!(classes(&w), ["bug"], "closed: {closed}");
        let source = w.ledger.findings.values().next().unwrap();
        assert_eq!(source.reviewer, dispatch, "only this reviewer can withdraw");
        assert_eq!((w.phase, &w.gate), (Phase::Implementing, &None));
    }
}

#[test]
fn i02_a_false_check_behind_an_approval_voids_it_whatever_its_date_is() {
    for merged_first in [true, false] {
        let mut world = approved();
        let merge = world.merge_at(W, MERGED);
        let failed = world.result_of(W, 10, JobStatus::Failed, failing(ROUTINE));
        if merged_first {
            world.see(W, Vec::new(), merge.clone());
        }
        let read = if merged_first {
            merge.clone()
        } else {
            MergeRead::Open
        };
        world.see(W, vec![fact(3000, failed.clone())], read.clone());
        world.see(W, vec![fact(3010, corrected(3000, failed))], read);
        world.see(W, Vec::new(), merge);
        assert_unaccepted(&mut world);
    }
}

#[test]
fn i02_a_corrected_check_after_the_merge_does_not_undo_the_delivery() {
    let mut world = delivered();
    let failed = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
    let passed = world.result_of(W, 11, JobStatus::Passed, good());
    world.see(W, vec![fact(3000, passed)], MergeRead::Open);
    world.see(W, vec![fact(3000, failed.clone())], MergeRead::Open);
    world.see(
        W,
        vec![fact(3010, corrected(3000, failed))],
        MergeRead::Open,
    );
    assert_accepted(&mut world);
}

#[test]
fn i02_an_answer_corrected_after_the_round_resolves_nothing() {
    let (mut world, id) = fixed();
    let blocking = world.verdict(W, "review-a", Vec::new(), Some(Answer::StillBlocking));
    let accepted = world.verdict(W, "review-a", Vec::new(), Some(Answer::Fixed));
    world.tell(W, [blocking, accepted.clone(), corrected(1080, accepted)]);
    let w = world.wf(W);
    assert_eq!(w.unresolved_findings(), BTreeSet::from([id]));
    assert_eq!(w.gate, None);
}

#[test]
fn i09_a_corrected_merge_leaves_one_open_decision() {
    let mut world = gated();
    let MergeRead::Merged(first) = world.merge_at(W, MERGED) else {
        unreachable!()
    };
    let second = Merge {
        commit: "other".into(),
        ..first.clone()
    };
    world.see(W, Vec::new(), MergeRead::Merged(first));
    let read = MergeRead::Merged(second.clone());
    world.see(W, Vec::new(), read.clone());
    let answer = fact(3000, corrected(MERGED, Body::Merged(second)));
    world.see(W, vec![answer], read);
    let commit = "other".to_owned();
    let hold = Hold::UnacceptedMerge {
        commit: commit.clone(),
    };
    assert_eq!(holds(&world.wf(W)), [hold]);
    let choice = MergeChoice::Deliver;
    world.instruct(W, Instruction::ResolveMerge { commit, choice });
    assert_accepted(&mut world);
}

/// Claims with one more fact from the read just before the claim.
fn claim_with(world: &mut World, body: Body) -> Option<Effect> {
    let observation = Observation {
        facts: vec![fact(1500, body)],
        merge: MergeRead::Open,
    };
    world.store.claim(&owner(), W, &observation).unwrap()
}

#[test]
fn i07_a_repair_that_did_not_start_ends_with_the_head_that_it_was_for() {
    let foreign = |w: &Workflow| {
        let mut open = w.holds.iter();
        open.any(|open| matches!(open.hold, Hold::ForeignChange { .. }))
    };
    let mut based = change("head-1", &[ROUTINE]);
    based.base = "base-2".into();
    for (next, changed) in [(change("head-2", &[MIGRATION]), true), (based, false)] {
        let mut world = candidate(ROUTINE);
        world.fail(W, 10);
        assert_eq!(world.planned(W), ["attempt:2"]);
        let moved = Body::Source(pr(1, &next));
        assert_eq!(claim_with(&mut world, moved), None);
        let w = world.wf(W);
        assert_eq!((w.phase, foreign(&w)), (Phase::Verifying, changed));
        assert_eq!(w.candidate.unwrap().change, next);
        assert!(world.planned(W).is_empty());
    }
}

#[test]
fn i07_an_attempt_that_did_not_start_ends_with_its_reason() {
    let incomplete = Report {
        contract: Some(Contract::Incomplete {
            missing: vec!["exit codes".into()],
        }),
        ..good()
    };
    for supplement in [false, true] {
        let mut world = candidate(ROUTINE);
        if supplement {
            world.pass_with(W, 10, incomplete.clone());
        } else {
            world.fail(W, 10);
        }
        assert_eq!(world.planned(W), ["attempt:2"]);
        let passed = world.result_of(W, 11, JobStatus::Passed, good());
        let effect = claim_with(&mut world, passed).expect("the next work");
        assert!(
            matches!(effect.intent, Intent::RequestGate(_)),
            "{effect:?}"
        );
        assert_eq!(world.wf(W).phase, Phase::AwaitingOwner);
    }
    // A failure replaces a supplement by a repair. The number was never used.
    let mut world = candidate(ROUTINE);
    world.pass_with(W, 10, incomplete);
    let failed = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
    let effect = claim_with(&mut world, failed).expect("a repair");
    let Intent::DispatchAttempt { number, kind, .. } = effect.intent else {
        panic!("no attempt");
    };
    assert_eq!((number, kind), (2, AttemptKind::Repair));
    assert_eq!(world.wf(W).attempts_used, 2);
}

/// The source is only read after a settlement, and the contract report is not complete.
fn supplemented() -> (World, String) {
    let mut world = World::new();
    world.start(W, policy());
    let dispatch = world.attempt(W);
    let settled = world.succeeded(W, "head-1", &[]);
    let found = Some(pr(1, &change("head-1", &[ROUTINE])));
    world.tell(
        W,
        [settled, Body::SourceAfterSettlement { dispatch, found }],
    );
    let missing = vec!["exit codes".into()];
    let report = Report {
        contract: Some(Contract::Incomplete { missing }),
        ..good()
    };
    world.pass_with(W, 10, report);
    assert_eq!(world.run(W), ["attempt:2"]);
    let dispatch = world.attempt(W);
    (world, dispatch)
}

#[test]
fn i12_a_supplement_that_left_another_head_ends_without_a_crash() {
    for succeeded in [true, false] {
        let (mut world, dispatch) = supplemented();
        let settled = if succeeded {
            world.succeeded(W, "head-2", &[])
        } else {
            let (dispatch, result) = (dispatch.clone(), Settlement::Failed);
            Body::Settled { dispatch, result }
        };
        let found = Some(pr(1, &change("head-3", &[ROUTINE])));
        let read = Body::SourceAfterSettlement {
            dispatch: dispatch.clone(),
            found,
        };
        world.tell(W, [settled, read, Body::AttemptClosed { dispatch }]);
        let w = world.wf(W);
        assert_eq!(w.phase, Phase::Verifying);
        assert!(matches!(holds(&w)[..], [Hold::ForeignChange { .. }]));
        assert_eq!(w.candidate.unwrap().change.head, "head-3");
    }
}

#[test]
fn i16_a_head_that_returns_after_a_read_after_settlement_is_a_new_fact() {
    let mut world = candidate(ROUTINE);
    world.fail(W, 10);
    world.run(W);
    let dispatch = world.attempt(W);
    let settled = world.succeeded(W, "head-2", &[]);
    let found = Some(pr(1, &change("head-2", &[ROUTINE])));
    world.tell(
        W,
        [settled, Body::SourceAfterSettlement { dispatch, found }],
    );
    let back = Body::Source(pr(1, &change("head-1", &[ROUTINE])));
    let decision = world.tell(W, [back]);
    assert_eq!(decision.rules, [Rule::X2]);
    assert_eq!(world.wf(W).candidate.unwrap().change.head, "head-1");
}

#[test]
fn i01_an_earlier_date_moves_only_what_the_same_verdict_said() {
    let mut world = two_prs(Some(1200), MIGRATION);
    let merge = world.merge_at(W, MERGED);
    let passed = world.verdict("w2", "review-a", Vec::new(), None);
    let blocking = world.verdict("w2", "review-b", vec![finding("bug", ROUTINE)], None);
    let given = vec![fact(2700, passed.clone()), fact(2800, blocking)];
    world.see("w2", given, MergeRead::Open);
    world.see(W, Vec::new(), merge);
    assert_accepted(&mut world);
    world.see("w2", vec![fact(1500, passed)], MergeRead::Open);
    assert_accepted(&mut world);
}

#[test]
fn i01_a_confirmed_verdict_with_an_earlier_date_counts_from_this_date() {
    let mut world = two_prs(Some(1200), AUTHORITY);
    let merge = world.merge_at(W, MERGED);
    let blocking = world.verdict("w2", "review-a", vec![finding("bug", ROUTINE)], None);
    let passed = world.verdict("w2", "review-a", Vec::new(), None);
    world.see("w2", vec![fact(3000, blocking.clone())], MergeRead::Open);
    world.see("w2", vec![fact(3000, passed)], MergeRead::Open);
    world.see(W, Vec::new(), merge);
    assert_accepted(&mut world);
    let answer = fact(3100, corrected(1500, blocking));
    world.see("w2", vec![answer], MergeRead::Open);
    assert_unaccepted(&mut world);
}

#[test]
fn i02_a_round_that_a_correction_ends_leaves_no_open_question() {
    let mut world = reviewing(MIGRATION);
    let Body::ReviewerSettled { dispatch, .. } = world.verdict(W, "review-a", Vec::new(), None)
    else {
        unreachable!()
    };
    let silent = Body::ReviewerSettled {
        dispatch,
        verdict: None,
    };
    let passed = world.verdict(W, "review-b", Vec::new(), None);
    let blocking = world.verdict(W, "review-b", vec![finding("bug", MIGRATION)], None);
    world.tell(W, [silent, passed]);
    let slot = "review-a".to_owned();
    let question = Hold::ReviewInconclusive { round: 1, slot };
    assert_eq!(holds(&world.wf(W)), [question]);
    world.tell(W, [blocking.clone(), corrected(1060, blocking)]);
    let w = world.wf(W);
    assert_eq!(classes(&w), ["bug"]);
    assert_eq!((w.phase, holds(&w)), (Phase::Implementing, Vec::new()));
}

#[test]
fn i12_a_supplement_that_never_started_can_be_planned_again() {
    let mut world = candidate(ROUTINE);
    let version = |base: &str| {
        let mut next = change("head-1", &[ROUTINE]);
        next.base = base.into();
        pr(1, &next)
    };
    let incomplete = |base: &str, run| {
        let mut report = good();
        report.contract = Some(Contract::Incomplete {
            missing: vec!["exit codes".into()],
        });
        let subject = version(base).subject();
        check(&subject, run, JobStatus::Passed, Some(report))
    };
    world.tell(W, [incomplete("base-1", 10)]);
    world.tell(W, [Body::Source(version("base-2"))]);
    world.tell(W, [incomplete("base-2", 11)]);
    // The stored result of the first base still asks for the supplement.
    world.tell(W, [Body::Source(version("base-1"))]);
    let w = world.wf(W);
    let attempt = w.attempt.as_ref().unwrap();
    assert_eq!((attempt.kind, attempt.number), (AttemptKind::Supplement, 2));
    assert_eq!((w.phase, w.rounds_used), (Phase::Implementing, 0));
    assert_eq!(world.planned(W), ["attempt:2"]);
}

/// Two open PRs that follow each other, so each change of one comes back through the other.
#[test]
fn i06_a_change_that_comes_back_through_another_pr_is_stored_once() {
    for mutual in [false, true] {
        let mut world = World::new();
        let follows = |line| Brief {
            follows: Some(Follows {
                line: Line::Pr(line),
                risks: BTreeMap::new(),
            }),
            ..brief(1)
        };
        world.start_with(W, policy(), follows(2));
        let other = if mutual { follows(1) } else { brief(1) };
        world.start_with("w2", policy(), other);
        world.candidate("w2", 2, &change("head-9", &[AUTHORITY, ROUTINE]));
        world.candidate(W, 1, &change("head-1", &[AUTHORITY, ROUTINE]));
        world.pass("w2", 10);
        world.pass(W, 10);
        world.run("w2");
        world.run(W);
        let blocking = world.verdict(W, "review-a", vec![finding("bug", ROUTINE)], None);
        world.tell(W, [blocking]);
        let source = world.raised_by(W);
        let finds = world.wf("w2").ledger.findings.contains_key(&source);
        assert!(finds, "mutual: {mutual}");
        // Each side still works: the Store refuses no call because of its own change.
        for id in [W, "w2"] {
            world.run(id);
            world.see(id, Vec::new(), MergeRead::Open);
        }
        assert_eq!(classes(&world.wf(W)), ["bug"]);
    }
}

#[test]
fn i01_each_finding_of_one_read_has_the_date_of_its_own_fact() {
    // An older fact that is new changes nothing for a later finding. With the merge of w2 in the
    // same read, both facts are applied as one step.
    for merged in [false, true] {
        let mut world = two_prs(Some(1200), AUTHORITY);
        let merge = world.merge_at(W, MERGED);
        let state = if merged {
            world.merge_at("w2", 2800)
        } else {
            MergeRead::Open
        };
        let blocking = world.verdict("w2", "review-a", vec![finding("bug", ROUTINE)], None);
        let ticket = Body::Ticket {
            ticket_id: "DEMO-w2".into(),
            version: 7,
            column: "Doing".into(),
        };
        let read = vec![fact(1500, ticket), fact(2500, blocking)];
        world.see("w2", read, state);
        assert_eq!(classes(&world.wf("w2")), ["bug"], "merged: {merged}");
        world.see(W, Vec::new(), merge);
        assert_accepted(&mut world);
    }

    // With two findings, the first one decides.
    for dates in [[1500, 2500], [2500, 1500]] {
        let mut world = two_prs(Some(1200), MIGRATION);
        let merge = world.merge_at(W, MERGED);
        let mut read = Vec::new();
        for (slot, at) in ["review-a", "review-b"].into_iter().zip(dates) {
            let raised = vec![finding(slot, ROUTINE)];
            read.push(fact(at, world.verdict("w2", slot, raised, None)));
        }
        world.see("w2", read, MergeRead::Open);
        world.see(W, Vec::new(), merge);
        assert_unaccepted(&mut world);
    }
}

#[test]
fn i02_a_finding_from_a_correction_names_the_change_that_was_reviewed() {
    let mut world = reviewing(AUTHORITY);
    let passed = world.verdict(W, "review-a", Vec::new(), None);
    let blocking = world.verdict(W, "review-a", vec![finding("bug", AUTHORITY)], None);
    world.tell(W, [passed]);
    world.tell(W, [Body::Source(pr(1, &change("head-2", &[AUTHORITY])))]);
    world.tell(W, [blocking.clone(), corrected(1060, blocking)]);
    let w = world.wf(W);
    assert_eq!(w.candidate.as_ref().unwrap().change.head, "head-2");
    let finding = w.ledger.findings.values().next().unwrap();
    let heads: Vec<_> = finding
        .changes
        .iter()
        .map(|(_, c)| c.head.as_str())
        .collect();
    assert_eq!(heads, ["head-1"]);
}
