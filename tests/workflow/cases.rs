//! Acceptance cases A1–A39a, A43 and A44 of `docs/m0-architecture.md`.

use crate::support::*;
use agentctl::workflow::model::*;
use agentctl::workflow::policy::{ProjectPolicy, Signal};
use agentctl::workflow::rules::{Choice, Purpose, Rule};
use std::collections::BTreeSet;

const W: &str = "w1";

/// An attempt is live, and its change needs one reviewer.
fn live(policy: ProjectPolicy) -> (World, Change) {
    let mut world = World::new();
    world.start(W, policy);
    (world, change("head-1", &[AUTHORITY]))
}

fn subject_of(change: &Change) -> Subject {
    pr(1, change).subject()
}

/// A routine candidate in `Verifying`. Nothing but the last check is missing.
fn routine_with(policy: ProjectPolicy, brief: Brief, change: &Change) -> World {
    let mut world = World::new();
    world.start_with(W, policy, brief);
    world.candidate(W, 1, change);
    world
}

fn routine() -> World {
    routine_with(policy(), brief(1), &change("head-1", &[ROUTINE]))
}

fn signals(workflow: &Workflow) -> Vec<Signal> {
    let decision = workflow.review.as_ref().expect("a stored decision");
    let signals = decision.signals.keys().copied();
    signals.filter(|signal| signal.slots() > 0).collect()
}

/// State after A14: one round used, one open blocking finding, no attempt left.
fn blocked_without_attempts() -> World {
    let (mut world, change) = live(one_attempt());
    world.candidate(W, 1, &change);
    world.pass(W, 10);
    let decision = world.review_blocks(W, finding("unbounded output", AUTHORITY));
    assert!(decision.rules.contains(&Rule::R13a));
    world
}

#[test]
fn a01_a_check_that_passed_before_the_settlement_is_used_on_entry() {
    let (mut world, change) = live(policy());
    let passed = check(&subject_of(&change), 10, JobStatus::Passed, Some(good()));
    let early = world.tell(W, [passed]);
    assert_eq!(early.outcomes[0].1, Outcome::Pending);

    let decision = world.candidate(W, 1, &change);
    assert_eq!(decision.rules, [Rule::R4, Rule::R10]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.rounds_used), (Phase::Reviewing, 1));
    assert!(w.pending.is_empty());
    assert_eq!(world.planned(W), ["review:1.0:review-a:0"]);
    assert!(world.ever(W, "check:").is_empty());
}

#[test]
fn a02_the_reverse_order_waits_for_the_started_run_and_gives_the_same_result() {
    let (mut first, change) = live(policy());
    let subject = subject_of(&change);
    let passed = check(&subject, 10, JobStatus::Passed, Some(good()));
    first.tell(W, [passed.clone()]);
    first.candidate(W, 1, &change);

    let (mut second, _) = live(policy());
    second.tell(W, [check(&subject, 10, JobStatus::Started, None)]);
    let waiting = second.candidate(W, 1, &change);
    assert_eq!(waiting.rules, [Rule::R4, Rule::R6]);
    assert_eq!(second.wf(W).phase, Phase::Verifying);
    assert!(second.planned(W).is_empty());
    let decision = second.tell(W, [passed]);
    assert_eq!(decision.rules, [Rule::R10]);
    assert_eq!(second.result(W), first.result(W));
}

#[test]
fn a03_polling_the_same_check_again_changes_nothing() {
    let (mut world, change) = live(policy());
    world.candidate(W, 1, &change);
    world.pass(W, 10);
    let before = world.wf(W);
    let again = world.pass(W, 10);
    assert_eq!(again.outcomes[0].1, Outcome::Applied);
    assert!(again.rules.is_empty());
    assert_eq!(world.wf(W), before);
}

#[test]
fn a04_a_failed_check_leads_to_a_repair_or_a_hold_in_both_orders() {
    for (policy, rule) in [(policy(), Rule::R7), (one_attempt(), Rule::R8)] {
        let mut results = Vec::new();
        for check_first in [true, false] {
            let (mut world, change) = live(policy.clone());
            let subject = subject_of(&change);
            let failed = check(&subject, 10, JobStatus::Failed, Some(failing(ROUTINE)));
            let decision = if check_first {
                world.tell(W, [failed]);
                world.candidate(W, 1, &change)
            } else {
                world.candidate(W, 1, &change);
                world.tell(W, [failed])
            };
            assert_eq!(decision.rules.last(), Some(&rule));
            assert!(world.ever(W, "check:").is_empty());
            let w = world.wf(W);
            if rule == Rule::R7 {
                assert_eq!((w.phase, w.attempts_used), (Phase::Implementing, 2));
                assert_eq!(world.planned(W), ["attempt:2"]);
            } else {
                assert_eq!((w.phase, w.attempts_used), (Phase::Verifying, 1));
                assert_eq!(holds(&w), [Hold::OwnerDirection]);
                assert!(world.planned(W).is_empty());
            }
            results.push(world.result(W));
        }
        assert_eq!(results[0], results[1]);
    }
}

#[test]
fn a05_a_check_on_another_head_does_not_count() {
    let (mut world, change) = live(policy());
    let mut other = subject_of(&change);
    other.head = "head-0".into();
    world.tell(W, [check(&other, 10, JobStatus::Passed, Some(good()))]);
    let decision = world.candidate(W, 1, &change);
    assert_eq!(decision.rules, [Rule::R4, Rule::R6]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.rounds_used), (Phase::Verifying, 0));
    assert_eq!(w.current_check("contract"), None);
}

#[test]
fn a06_a_check_without_a_run_is_requested_once_or_opens_a_hold() {
    let (mut world, change) = live(policy());
    world.candidate(W, 1, &change);
    let subject = subject_of(&change);
    let no_run = Body::NoRun {
        subject: subject.clone(),
        check: "contract".into(),
    };
    world.tell(W, [no_run.clone(), no_run.clone()]);
    let request = format!("check:{}:contract", subject.key());
    assert_eq!(world.planned(W), std::slice::from_ref(&request));
    world.run(W);
    world.tell(W, [no_run.clone()]);
    assert_eq!(world.ever(W, "check:"), [request]);

    let refusing = ProjectPolicy {
        request_checks: false,
        ..policy()
    };
    let (mut world, change) = live(refusing);
    world.candidate(W, 1, &change);
    let decision = world.tell(W, [no_run]);
    assert_eq!(decision.rules, [Rule::R6, Rule::X6]);
    let check = "contract".to_owned();
    assert_eq!(
        holds(&world.wf(W)),
        missing(Prerequisite::CheckRun {
            check: check.clone()
        })
    );
    assert!(world.ever(W, "check:").is_empty());

    let (mut world, change) = live(policy());
    world.candidate(W, 1, &change);
    let waited = |minutes| Body::Waited {
        subject: subject.clone(),
        check: check.clone(),
        minutes,
    };
    world.tell(W, [waited(59)]);
    assert!(world.wf(W).holds.is_empty());
    world.tell(W, [waited(60)]);
    assert_eq!(
        holds(&world.wf(W)),
        missing(Prerequisite::CheckResult {
            check: check.clone()
        })
    );
    // The final result is the fresh evidence for exactly this prerequisite.
    let decision = world.pass(W, 10);
    assert_eq!(decision.rules, [Rule::R10]);
    assert!(world.wf(W).holds.is_empty());
}

#[test]
fn a06a_a_run_that_starts_on_its_own_drops_the_request_or_is_followed_by_a_newer_one() {
    let no_run = |subject: &Subject| Body::NoRun {
        subject: subject.clone(),
        check: "contract".into(),
    };
    let (mut world, change) = live(policy());
    world.candidate(W, 1, &change);
    let subject = subject_of(&change);
    world.tell(W, [no_run(&subject)]);
    let started = check(&subject, 10, JobStatus::Started, None);
    let at = world.now();
    let read_before_claim = Observation {
        facts: vec![fact(at, started.clone())],
        merge: MergeRead::Open,
    };
    let owner = owner();
    let claimed = world.store.claim(&owner, W, &read_before_claim).unwrap();
    assert_eq!(claimed, None);
    assert_eq!(world.wf(W).ledger.effects[1].state, EffectState::Dropped);
    world.pass(W, 10);
    let (mut normal, _) = live(policy());
    normal.candidate(W, 1, &change);
    normal.pass(W, 10);
    assert_eq!(world.result(W), normal.result(W));

    let (mut world, _) = live(policy());
    world.candidate(W, 1, &change);
    world.tell(W, [no_run(&subject)]);
    let request = world.claim(W).unwrap();
    world.tell(W, [started]);
    let applied = EffectResult::Applied(Receipt::CheckRequested);
    world.settle(W, request.sequence, &applied);
    assert_eq!(world.pass(W, 10).rules, [Rule::R10]);
    let second = world.tell(W, [check(&subject, 11, JobStatus::Started, None)]);
    assert_eq!(second.rules, [Rule::X7, Rule::R6]);
    assert_eq!(world.wf(W).phase, Phase::Verifying);
}

#[test]
fn a07_a_failed_attempt_never_makes_the_open_pr_a_candidate() {
    let mut results = Vec::new();
    for pr_first in [true, false] {
        let (mut world, change) = live(policy());
        let observed = Body::Source(pr(1, &change));
        let failed = Body::Settled {
            dispatch: world.attempt(W),
            result: Settlement::Failed,
        };
        let order = if pr_first {
            [observed, failed]
        } else {
            [failed, observed]
        };
        assert_eq!(world.tell(W, order).rules, [Rule::R5]);
        let w = world.wf(W);
        assert_eq!(w.phase, Phase::Implementing);
        assert_eq!(w.candidate, None);
        assert_eq!(holds(&w), [Hold::AttemptFailed { attempt: 1 }]);
        results.push(world.result(W));
    }
    assert_eq!(results[0], results[1]);
}

#[test]
fn a08_a_failed_rerun_voids_the_approval_and_a_later_merge_is_not_accepted() {
    for (policy, rule) in [(policy(), Rule::R7), (one_attempt(), Rule::R8)] {
        let mut world = World::new();
        world.reviewed_and_approved(W, policy);
        let merged = |world: &mut World| {
            let at = world.now();
            world.merge_at(W, at)
        };
        let decision = world.fail(W, 11);
        assert_eq!(decision.rules, [Rule::X7, rule]);
        let w = world.wf(W);
        assert!(w.approvals[0].void.is_some());
        assert_eq!(w.gate, None);

        let merge = merged(&mut world);
        let decision = world.see(W, Vec::new(), merge);
        assert_eq!(decision.rules, [Rule::X1]);
        let after = world.wf(W);
        assert_eq!(after.phase, w.phase);
        assert_eq!(after.delivery, None);
        assert!(holds(&after).contains(&Hold::UnacceptedMerge {
            commit: "merge-of-1".into()
        }));
    }
}

#[test]
fn a09_a_passed_rerun_needs_a_recheck_and_a_new_decision() {
    let mut world = World::new();
    world.reviewed_and_approved(W, policy());
    let old_gate = world.wf(W).gate.unwrap().native.unwrap();
    let decision = world.pass(W, 11);
    assert_eq!(decision.rules, [Rule::X7, Rule::R9]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.rounds_used), (Phase::Reviewing, 1));
    assert_eq!(world.planned(W), ["review:1.1:review-a:0"]);

    let decision = world.review_passes(W, None);
    assert_eq!(decision.rules, [Rule::R16]);
    let late = world.tell(
        W,
        [Body::GateRevoked {
            gate: old_gate.clone(),
        }],
    );
    assert_eq!(late.outcomes[0].1, Outcome::Late);
    let w = world.wf(W);
    assert_eq!((w.phase, w.rounds_used), (Phase::AwaitingOwner, 1));
    assert!(w.approvals[0].void.is_some());

    assert_ne!(world.gate(W), old_gate);
    assert_eq!(world.decide(W, Choice::Approve).rules, [Rule::R17]);
    let at = world.now();
    let merge = world.merge_at(W, at);
    assert_eq!(world.see(W, Vec::new(), merge).rules, [Rule::R21]);
}

#[test]
fn a10_a_rerun_that_started_before_the_merge_prevents_the_delivery_in_both_orders() {
    let mut results = Vec::new();
    for merge_seen_first in [false, true] {
        let mut world = World::new();
        world.reviewed_and_approved(W, policy());
        let started = world.now();
        let merge_at = started + 5;
        let merge = world.merge_at(W, merge_at);
        let subject = world.subject(W);
        let start = fact(started, check(&subject, 11, JobStatus::Started, None));
        let failed = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
        let failed = fact(started, failed);
        // A sync that sees the merge also reads the checks. The facts can come in any order.
        let facts = if merge_seen_first {
            vec![failed.clone(), start]
        } else {
            vec![start, failed.clone()]
        };
        let decision = world.see(W, facts, merge.clone());
        assert_eq!(decision.rules, [Rule::X7, Rule::X1]);
        world.see(W, vec![failed], merge);

        let w = world.wf(W);
        assert_eq!((w.phase, w.attempts_used), (Phase::Verifying, 1));
        assert_eq!(w.merge.as_ref().unwrap().commit, "merge-of-1");
        assert_eq!(w.delivery, None);
        assert!(world.planned(W).is_empty());
        assert!(world.ever(W, "ticket").is_empty());
        results.push(world.result(W));
    }
    assert_eq!(results[0], results[1]);
}

#[test]
fn a11_a_rerun_after_the_merge_is_recorded_and_does_not_undo_the_delivery() {
    let mut results = Vec::new();
    for merge_seen_first in [true, false] {
        let mut world = World::new();
        world.reviewed_and_approved(W, policy());
        let merged = world.now();
        let merge = world.merge_at(W, merged);
        let failed = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
        let failed = fact(merged + 5, failed);
        let mut rules = Vec::new();
        if merge_seen_first {
            rules.extend(world.see(W, Vec::new(), merge.clone()).rules);
        }
        rules.extend(world.see(W, vec![failed], merge).rules);
        assert_eq!(rules, [Rule::R21]);
        let w = world.wf(W);
        assert_eq!((w.phase, w.attempts_used), (Phase::Reconciling, 1));
        assert!(w.holds.is_empty());
        assert_eq!(w.current_check("contract").unwrap().passed(), Some(false));
        let Some(Delivery::Merge { approval, .. }) = &w.delivery else {
            panic!("no delivery");
        };
        assert_eq!(approval.as_ref().unwrap().void, None);
        assert_eq!(world.planned(W), ["ticket"]);
        results.push(world.result(W));
    }
    assert_eq!(results[0], results[1]);
}

#[test]
fn a11a_an_unknown_order_never_helps_acceptance() {
    let mut results = Vec::new();
    for unknown_order in [false, true] {
        let mut world = World::new();
        world.reviewed_and_approved(W, policy());
        let started = world.now();
        let merge = world.merge_at(W, started + 5);
        let body = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
        let at = (!unknown_order).then_some(started);
        let decision = world.see(W, vec![Fact { at, body }], merge);
        assert_eq!(decision.rules, [Rule::X7, Rule::X1]);
        results.push(world.result(W));
    }
    assert_eq!(results[0], results[1]);

    // The same time is not an order either.
    let mut world = World::new();
    world.reviewed_and_approved(W, policy());
    let same = world.now();
    let merge = world.merge_at(W, same);
    let body = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
    world.see(W, vec![fact(same, body)], merge);
    assert_eq!(world.result(W), results[0]);
}

#[test]
fn a11b_without_a_merge_state_the_new_result_stays_pending() {
    let waiting = || {
        let mut world = World::new();
        world.reviewed_and_approved(W, policy());
        let at = world.now();
        let body = world.result_of(W, 11, JobStatus::Failed, failing(ROUTINE));
        let decision = world.see(W, vec![fact(at, body)], MergeRead::Unknown);
        assert_eq!(decision.outcomes[0].1, Outcome::Pending);
        assert_eq!(decision.rules, [Rule::X6]);
        let w = world.wf(W);
        assert_eq!((w.phase, w.attempts_used), (Phase::AwaitingMerge, 1));
        assert_eq!(holds(&w), missing(Prerequisite::MergeState));
        assert!(world.planned(W).is_empty());
        (world, at)
    };
    let (mut open, _) = waiting();
    let decision = open.see(W, Vec::new(), MergeRead::Open);
    assert_eq!(decision.rules, [Rule::X7, Rule::R7]);
    assert!(open.wf(W).holds.is_empty());

    let (mut earlier_rerun, at) = waiting();
    let merge = earlier_rerun.merge_at(W, at + 5);
    let decision = earlier_rerun.see(W, Vec::new(), merge);
    assert_eq!(decision.rules, [Rule::X7, Rule::X1]);

    let (mut earlier_merge, at) = waiting();
    let merge = earlier_merge.merge_at(W, at - 5);
    let decision = earlier_merge.see(W, Vec::new(), merge);
    assert_eq!(decision.rules, [Rule::R21]);
    assert!(earlier_merge.wf(W).holds.is_empty());
}

#[test]
fn a12_an_older_attempt_that_arrives_late_changes_nothing() {
    let (mut world, change) = live(policy());
    world.candidate(W, 1, &change);
    let attempt = |number, status| {
        let Body::Check(fact) = check(&subject_of(&change), 10, status, Some(good())) else {
            unreachable!()
        };
        Body::Check(CheckFact {
            attempt: number,
            ..fact
        })
    };
    world.tell(W, [attempt(2, JobStatus::Passed)]);
    let before = world.result(W);
    let late = world.tell(W, [attempt(1, JobStatus::Failed)]);
    assert_eq!(late.outcomes[0].1, Outcome::Late);
    assert_eq!(world.result(W), before);
    assert_eq!(world.wf(W).current_check("contract").unwrap().attempt, 2);
}

#[test]
fn a13_the_first_attempt_can_be_the_only_one() {
    let (mut world, change) = live(one_attempt());
    world.candidate(W, 1, &change);
    assert_eq!(world.fail(W, 10).rules, [Rule::R8]);
    assert_eq!(holds(&world.wf(W)), [Hold::OwnerDirection]);
    assert!(world.planned(W).is_empty());

    let mut world = routine_with(one_attempt(), brief(1), &change_of("head-1", ROUTINE));
    world.pass(W, 10);
    assert_eq!(world.decide(W, Choice::Decline).rules, [Rule::R19]);
    let decision = world.tell(W, [Body::BriefAccepted(brief(2))]);
    assert_eq!(decision.rules, [Rule::R2a]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.attempts_used), (Phase::Planning, 1));
    assert_eq!(holds(&w), [Hold::OwnerDirection]);
    assert!(world.planned(W).is_empty());
}

fn change_of(head: &str, path: &str) -> Change {
    change(head, &[path])
}

#[test]
fn a14_a_blocking_finding_without_attempts_holds_for_the_owner() {
    let mut world = blocked_without_attempts();
    let w = world.wf(W);
    assert_eq!(
        (w.phase, w.attempts_used, w.rounds_used),
        (Phase::Reviewing, 1, 1)
    );
    assert_eq!(holds(&w), [Hold::OwnerDirection]);
    assert!(w.active.as_ref().unwrap().closed);
    assert_eq!(w.unresolved_findings().len(), 1);
    assert!(world.planned(W).is_empty());
}

#[test]
fn a15_a_repair_outside_the_admitted_scope_is_not_dispatched() {
    let (mut world, change) = live(policy());
    world.candidate(W, 1, &change);
    let outside = world.result_of(W, 10, JobStatus::Failed, failing("deploy/prod.yml"));
    assert_eq!(world.tell(W, [outside]).rules, [Rule::R8]);
    assert!(world.planned(W).is_empty());
    let scope = Instruction::GrantScope(vec!["deploy/**".into()]);
    assert_eq!(world.instruct(W, scope).rules, [Rule::R7]);

    let (mut world, change) = live(policy());
    world.candidate(W, 1, &change);
    world.pass(W, 10);
    let outside = RaisedFinding {
        repair_paths: paths(&["deploy/prod.yml"]),
        ..finding("open port", AUTHORITY)
    };
    assert_eq!(world.review_blocks(W, outside).rules, [Rule::R13a]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.attempts_used), (Phase::Reviewing, 1));
    assert_eq!(holds(&w), [Hold::OwnerDirection]);
    assert!(world.planned(W).is_empty());
}

#[test]
fn a16_one_granted_attempt_gives_exactly_one_repair() {
    let mut world = blocked_without_attempts();
    let decision = world.instruct(W, Instruction::GrantAttempts(1));
    assert_eq!(decision.rules, [Rule::R13]);
    assert_eq!(world.run(W), ["attempt:2"]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.attempts_used), (Phase::Implementing, 2));
    assert!(w.holds.is_empty());

    let repaired = extended(&change_of("head-1", AUTHORITY), "head-2", &[AUTHORITY]);
    world.candidate(W, 1, &repaired);
    assert_eq!(world.fail(W, 11).rules, [Rule::R8]);
    let w = world.wf(W);
    assert_eq!(w.attempts_used, 2);
    assert_eq!(holds(&w), [Hold::OwnerDirection]);
    assert_eq!(world.ever(W, "attempt:"), ["attempt:1", "attempt:2"]);
}

#[test]
fn a17_a_moved_base_keeps_the_finding_and_the_hold() {
    for status in [JobStatus::Passed, JobStatus::Failed] {
        let mut world = blocked_without_attempts();
        let mut moved = change_of("head-1", AUTHORITY);
        moved.base = "base-2".into();
        let decision = world.tell(W, [Body::Source(pr(1, &moved))]);
        assert_eq!(decision.rules, [Rule::X2, Rule::R6]);
        let subject = world.subject(W);
        let check = "contract".to_owned();
        world.tell(W, [Body::NoRun { subject, check }]);
        let w = world.wf(W);
        assert_eq!(w.phase, Phase::Verifying);
        assert_eq!(holds(&w), [Hold::OwnerDirection]);
        assert_eq!(w.current_check("contract"), None);
        assert!(world.planned(W).is_empty(), "the hold blocks the request");

        let body = world.result_of(W, 11, status, good());
        assert_eq!(world.tell(W, [body]).rules, [Rule::R8]);
        let w = world.wf(W);
        assert_eq!((w.phase, w.rounds_used), (Phase::Verifying, 1));
        assert_eq!(holds(&w), [Hold::OwnerDirection]);
        assert!(w.has_carried_finding());
        assert_eq!(w.gate, None);
    }
}

#[test]
fn a17a_a_passed_rerun_does_not_remove_the_finding() {
    let mut world = blocked_without_attempts();
    let subject = world.subject(W);
    let started = world.tell(W, [check(&subject, 11, JobStatus::Started, None)]);
    assert_eq!(started.rules, [Rule::X7, Rule::R6]);
    assert_eq!(world.pass(W, 11).rules, [Rule::R8]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.rounds_used), (Phase::Verifying, 1));
    assert_eq!(holds(&w), [Hold::OwnerDirection]);
    assert!(w.has_carried_finding());
}

#[test]
fn a18_a_settlement_or_decision_before_the_receipt_waits_for_it() {
    let mut world = World::new();
    world.admit(W, policy());
    world.tell(W, [Body::BriefAccepted(brief(1))]);
    let dispatch = world.claim(W).unwrap();
    let change = change_of("head-1", ROUTINE);
    let settled = Body::Settled {
        dispatch: "native-w1-1".into(),
        result: Settlement::Succeeded {
            head: "head-1".into(),
            signals: BTreeSet::new(),
            fixes: Default::default(),
        },
    };
    let early = world.tell(W, [settled, Body::Source(pr(1, &change))]);
    assert_eq!(early.outcomes[0].1, Outcome::Pending);
    assert_eq!(world.wf(W).phase, Phase::Implementing);
    let stored = EffectResult::Applied(receipt(W, &dispatch));
    let decision = world.settle(W, dispatch.sequence, &stored);
    assert_eq!(decision.rules, [Rule::R3, Rule::R4, Rule::R6]);
    assert!(world.wf(W).pending.is_empty());

    world.pass(W, 10);
    let request = world.claim(W).unwrap();
    let Receipt::GateOpened { native: gate } = receipt(W, &request) else {
        panic!("not a Gate");
    };
    let choice = Choice::Approve;
    let early = world.tell(W, [Body::GateDecided { gate, choice }]);
    assert_eq!(early.outcomes[0].1, Outcome::Pending);
    let stored = EffectResult::Applied(receipt(W, &request));
    world.settle(W, request.sequence, &stored);
    assert_eq!(world.wf(W).phase, Phase::AwaitingMerge);
}

#[test]
fn a19_a_rerun_during_the_first_round_needs_a_second_round() {
    let (mut world, change) = live(policy());
    world.candidate(W, 1, &change);
    world.pass(W, 10);
    world.run(W);
    let late_verdict = world.verdict(W, "review-a", Vec::new(), None);
    assert_eq!(world.pass(W, 11).rules, [Rule::X7, Rule::R10]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.rounds_used), (Phase::Reviewing, 2));
    assert_eq!(w.rounds[0].outcome, Some(RoundOutcome::Superseded));
    // The verdict of the superseded round stays in history.
    let late = world.tell(W, [late_verdict]);
    assert_eq!(late.outcomes[0].1, Outcome::Late);
    assert_eq!(world.wf(W).phase, Phase::Reviewing);
}

fn two_checks() -> ProjectPolicy {
    ProjectPolicy {
        required_checks: set(&["lint", "test"]),
        contract_check: Some("test".into()),
        ..policy()
    }
}

fn job(subject: &Subject, name: &str, attempt: u32, status: JobStatus) -> Body {
    Body::Check(CheckFact {
        subject: subject.clone(),
        check: name.into(),
        run: 10,
        attempt,
        job: format!("job-{name}"),
        status,
        report: (name == "test").then(good),
    })
}

#[test]
fn a20_two_jobs_of_one_run_are_two_facts() {
    let mut results = Vec::new();
    for order in [["lint", "test"], ["test", "lint"]] {
        let (mut world, change) = live(two_checks());
        world.candidate(W, 1, &change);
        let subject = subject_of(&change);
        let facts = world.wf(W).ledger.facts.len();
        let jobs = order.map(|name| job(&subject, name, 1, JobStatus::Passed));
        let first = world.tell(W, [jobs[0].clone(), jobs[0].clone()]);
        assert_eq!(first.rules, [Rule::R6, Rule::R6]);
        let second = world.tell(W, [jobs[1].clone(), jobs[1].clone()]);
        assert_eq!(second.rules, [Rule::R10]);
        let w = world.wf(W);
        assert_eq!(w.ledger.facts.len(), facts + 2);
        assert!(w.holds.is_empty());
        results.push(world.result(W));
    }
    assert_eq!(results[0], results[1]);
}

#[test]
fn a21_a_rerun_of_one_job_keeps_the_result_of_the_other() {
    let (mut world, change) = live(two_checks());
    world.candidate(W, 1, &change);
    let subject = subject_of(&change);
    world.tell(
        W,
        ["lint", "test"].map(|name| job(&subject, name, 1, JobStatus::Passed)),
    );
    let rerun = world.tell(W, [job(&subject, "test", 2, JobStatus::Started)]);
    assert_eq!(rerun.rules, [Rule::X7, Rule::R6]);
    let w = world.wf(W);
    let lint = w.current_check("lint").unwrap();
    assert_eq!((lint.attempt, lint.passed()), (1, Some(true)));
    assert_eq!(w.current_check("test").unwrap().passed(), None);
}

#[test]
fn a22_a_routine_change_with_complete_evidence_needs_no_review() {
    let mut world = routine();
    let decision = world.pass(W, 10);
    assert_eq!(decision.rules, [Rule::R8a]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.rounds_used), (Phase::AwaitingOwner, 0));
    let gate = w.gate.as_ref().unwrap();
    assert_eq!(gate.purpose, Purpose::Accept);
    assert_eq!(gate.outcome, ReviewOutcome::NotRequired);
    let stored = w.review.as_ref().unwrap();
    assert_eq!(stored.slots, 0);
    assert_eq!(Some(&stored.binding), w.binding_digest().as_ref());
    assert_eq!(Some(&stored.evidence), w.evidence_digest().as_ref());
    assert_eq!(stored.contract, Some(Contract::Unchanged));
    assert!(stored.signals[&Signal::Routine].contains(ROUTINE));
    assert!(w.rounds.is_empty());
    assert!(world.ever(W, "review:").is_empty());
    assert_eq!(world.planned(W), ["gate:1"]);
}

#[test]
fn a23_each_missing_or_unclear_input_needs_one_reviewer() {
    let undeclared = Brief {
        signals: None,
        ..brief(1)
    };
    let edited = Change {
        edited_suites: set(&["tests/status.rs"]),
        ..change("head-1", &[ROUTINE, "tests/status.rs"])
    };
    let uncovered = Report {
        coverage: Default::default(),
        ..good()
    };
    let plain = change("head-1", &[ROUTINE]);
    let unknown_path = change("head-1", &[ROUTINE, "assets/logo.svg"]);
    let cases = [
        (undeclared, plain.clone(), good(), Signal::Unclear),
        (brief(1), unknown_path, good(), Signal::Unclear),
        (brief(1), edited, good(), Signal::ChecksChanged),
        (brief(1), plain, uncovered, Signal::Uncovered),
    ];
    for (brief, change, report, signal) in cases {
        let mut world = routine_with(policy(), brief, &change);
        assert_eq!(world.pass_with(W, 10, report).rules, [Rule::R10]);
        assert_eq!(signals(&world.wf(W)), [signal]);
        assert_eq!(world.slots(W), ["review-a"]);
    }
}

#[test]
fn a24_a_migration_needs_two_slots_or_holds() {
    let migration = change("head-1", &[ROUTINE, MIGRATION]);
    let mut world = routine_with(policy(), brief(1), &migration);
    assert_eq!(world.pass(W, 10).rules, [Rule::R10]);
    assert_eq!(
        world.planned(W),
        ["review:1.0:review-a:0", "review:1.0:review-b:0"]
    );

    let mut single = policy();
    single.roles.reviewers.truncate(1);
    let mut world = routine_with(single, brief(1), &migration);
    assert_eq!(world.pass(W, 10).rules, [Rule::X6]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.rounds_used), (Phase::Verifying, 0));
    assert_eq!(holds(&w), missing(Prerequisite::Reviewers));
    assert!(world.planned(W).is_empty());
}

#[test]
fn a25_new_evidence_or_a_moved_base_needs_a_new_decision_and_gate() {
    let mut world = routine();
    world.pass(W, 10);
    let first = world.gate(W);
    assert_eq!(world.pass(W, 11).rules, [Rule::X7, Rule::R8a]);
    let second = world.gate(W);
    assert_ne!(first, second);

    let mut moved = change("head-1", &[ROUTINE]);
    moved.base = "base-2".into();
    let decision = world.tell(W, [Body::Source(pr(1, &moved))]);
    assert_eq!(decision.rules, [Rule::X2, Rule::R6]);
    assert!(world.wf(W).holds.is_empty(), "only the base moved");
    assert_eq!(world.pass(W, 12).rules, [Rule::R8a]);
    let third = world.gate(W);
    assert_ne!(second, third);
    let choice = Choice::Approve;
    for gate in [first, second] {
        let choice = choice.clone();
        let late = world.tell(W, [Body::GateDecided { gate, choice }]);
        assert_eq!(late.outcomes[0].1, Outcome::Late);
    }
    assert_eq!(world.wf(W).phase, Phase::AwaitingOwner);
    assert!(world.ever(W, "review:").is_empty());
}

#[test]
fn a26_no_reviewer_starts_while_a_check_is_missing_running_or_failed() {
    for (status, policy, rule) in [
        (None, policy(), Rule::R6),
        (Some(JobStatus::Started), policy(), Rule::R6),
        (Some(JobStatus::Failed), policy(), Rule::R7),
        (Some(JobStatus::Failed), one_attempt(), Rule::R8),
    ] {
        let (mut world, change) = live(policy);
        let mut decision = world.candidate(W, 1, &change);
        if let Some(status) = status {
            let body = world.result_of(W, 10, status, good());
            decision = world.tell(W, [body]);
        }
        assert_eq!(decision.rules.last(), Some(&rule));
        assert_eq!(world.wf(W).rounds_used, 0);
        assert!(world.ever(W, "review:").is_empty());
    }
}

#[test]
fn a27_a_reviewer_without_a_usable_verdict_is_neither_passed_nor_not_required() {
    let stale = |world: &mut World| {
        let Body::ReviewerSettled { dispatch, verdict } =
            world.verdict(W, "review-a", Vec::new(), None)
        else {
            unreachable!()
        };
        let verdict = verdict.map(|verdict| Verdict {
            evidence: "old evidence".into(),
            ..verdict
        });
        Body::ReviewerSettled { dispatch, verdict }
    };
    let none = |world: &mut World| Body::ReviewerSettled {
        dispatch: world.wf(W).active.unwrap().slots[0]
            .reviewer
            .clone()
            .unwrap(),
        verdict: None,
    };
    for settle in [stale as fn(&mut World) -> Body, none] {
        let (mut world, change) = live(policy());
        world.candidate(W, 1, &change);
        world.pass(W, 10);
        world.run(W);
        let body = settle(&mut world);
        assert_eq!(world.tell(W, [body]).rules, [Rule::R15]);
        let w = world.wf(W);
        let slot = "review-a".to_owned();
        assert_eq!(holds(&w), [Hold::ReviewInconclusive { round: 1, slot }]);
        assert_eq!((w.phase, w.gate), (Phase::Reviewing, None));
        assert_eq!(w.rounds[0].outcome, None);
    }
}

#[test]
fn a28_a_repair_cannot_remove_the_reviewers_that_the_pr_needed() {
    let migration = change("head-1", &[ROUTINE, MIGRATION]);
    let mut world = routine_with(policy(), brief(1), &migration);
    world.pass(W, 10);
    world.review_blocks(W, finding("lost rows", MIGRATION));
    let id = world.raised_by(W);
    world.run(W);
    let repaired = Change {
        paths: paths(&[ROUTINE]),
        ..extended(&migration, "head-2", &[MIGRATION])
    };
    world.fixed(W, 1, &repaired, &[(&id, "commit-head-2")]);
    assert_eq!(world.pass(W, 11).rules, [Rule::R10]);
    let w = world.wf(W);
    assert_eq!(w.rounds_used, 2);
    assert_eq!(signals(&w), []);
    let stored = w.review.as_ref().unwrap();
    assert_eq!((stored.floor, stored.slots), (2, 2));
    assert_eq!(stored.floor_source.as_ref().unwrap().round, 1);
    assert_eq!(world.slots(W), ["review-a", "review-b"]);
}

#[test]
fn a29_a_restart_uses_the_stored_decision_and_repeats_no_effect() {
    let reviewed = change("head-1", &[AUTHORITY]);
    for (change, prefix) in [
        (change("head-1", &[ROUTINE]), "gate:"),
        (reviewed, "review:"),
    ] {
        let mut world = routine_with(policy(), brief(1), &change);
        world.pass(W, 10);
        let decision = world.wf(W).review;
        let effect = world.claim(W).unwrap();
        let owner = owner();
        world.store.recover(&owner, W).unwrap();

        let unknown = Hold::EffectUnknown {
            effect: effect.sequence,
        };
        assert_eq!(holds(&world.wf(W)), [unknown]);
        assert_eq!(world.pass(W, 10).rules, []);
        assert_eq!(world.claim(W), None);
        assert_eq!(world.ever(W, prefix).len(), 1);
        assert_eq!(world.wf(W).review, decision);

        let found = EffectResult::Applied(receipt(W, &effect));
        world.settle(W, effect.sequence, &found);
        assert!(world.wf(W).holds.is_empty());
        assert_eq!(world.claim(W), None);
        assert_eq!(world.ever(W, prefix).len(), 1);
    }
}

#[test]
fn a30_a_changed_contract_needs_two_reviewers_on_a_routine_path() {
    let mut world = routine();
    let changed = Report {
        contract: Some(Contract::Changed),
        ..good()
    };
    assert_eq!(world.pass_with(W, 10, changed).rules, [Rule::R10]);
    let w = world.wf(W);
    assert_eq!(w.attempts_used, 1, "a changed contract is not supplemented");
    assert_eq!(signals(&w), [Signal::PublicContract]);
    assert_eq!(world.slots(W), ["review-a", "review-b"]);
}

fn without_contract(missing: bool) -> Report {
    let incomplete = Contract::Incomplete {
        missing: vec!["error of an unknown project".into()],
    };
    Report {
        contract: (!missing).then_some(incomplete),
        ..good()
    }
}

#[test]
fn a31_incomplete_contract_evidence_counts_as_a_changed_contract() {
    let unnamed = ProjectPolicy {
        contract_check: None,
        ..policy()
    };
    for (policy, report) in [
        (one_attempt(), without_contract(true)),
        (one_attempt(), without_contract(false)),
        (unnamed, good()),
    ] {
        let change = change("head-1", &[ROUTINE]);
        let mut world = routine_with(policy, brief(1), &change);
        assert_eq!(world.pass_with(W, 10, report).rules, [Rule::R10]);
        assert_eq!(signals(&world.wf(W)), [Signal::PublicContract]);
        assert_eq!(world.slots(W), ["review-a", "review-b"]);
    }
}

#[test]
fn a32_a_later_workflow_on_the_same_pr_keeps_the_reviewer_floor() {
    let mut world = World::new();
    let migration = change("head-1", &[ROUTINE, MIGRATION]);
    world.start("w0", policy());
    world.candidate("w0", 1, &migration);
    world.pass("w0", 10);
    world.run("w0");
    world.cancel("w0");

    world.start(W, policy());
    let decision = world.candidate(W, 1, &change("head-2", &[ROUTINE]));
    assert_eq!(
        decision.rules,
        [Rule::R4, Rule::R6],
        "earlier checks do not count"
    );
    assert_eq!(world.pass(W, 11).rules, [Rule::R10]);
    let w = world.wf(W);
    assert_eq!(w.rounds_used, 1);
    assert_eq!(signals(&w), []);
    let source = w.review.unwrap().floor_source.unwrap();
    assert_eq!((source.workflow.as_str(), source.round), ("w0", 1));
    assert_eq!(world.slots(W), ["review-a", "review-b"]);
}

#[test]
fn a33_two_slots_need_two_known_model_families() {
    for family in [Some("family-2"), None] {
        let mut policy = policy();
        policy.roles.reviewers[1] = reviewer("review-b", "critic", family);
        let migration = change("head-1", &[MIGRATION]);
        let mut world = routine_with(policy, brief(1), &migration);
        assert_eq!(world.pass(W, 10).rules, [Rule::X6]);
        let w = world.wf(W);
        assert_eq!(holds(&w), missing(Prerequisite::Reviewers));
        assert_eq!(w.rounds_used, 0);
        assert!(world.planned(W).is_empty());
    }
}

/// Three rounds, each with a blocking finding. The repair of each one claims a fix.
fn three_blocked_rounds() -> World {
    let (mut world, mut change) = live(policy());
    world.candidate(W, 1, &change);
    for round in 1..=3u64 {
        world.pass(W, 10 + round);
        assert_eq!(u64::from(world.wf(W).rounds_used), round);
        let decision = world.review_blocks(W, finding(&format!("class {round}"), AUTHORITY));
        if round == 3 {
            assert_eq!(decision.rules, [Rule::R14]);
            break;
        }
        assert_eq!(decision.rules, [Rule::R13]);
        world.run(W);
        let head = format!("head-{}", round + 1);
        change = extended(&change, &head, &[AUTHORITY]);
        let fix = format!("commit-{head}");
        let open = world.wf(W).unresolved_findings();
        let fixes: Vec<_> = open.iter().map(|id| (id.as_str(), fix.as_str())).collect();
        world.fixed(W, 1, &change, &fixes);
    }
    world
}

/// Neither an approval nor a merge can turn a `Disposition` Gate into an acceptance.
fn assert_only_a_disposition(mut make: impl FnMut() -> World, outcome: ReviewOutcome) {
    let mut world = make();
    let w = world.wf(W);
    let gate = w.gate.as_ref().unwrap();
    assert_eq!(w.phase, Phase::AwaitingOwner);
    assert_eq!(
        (gate.purpose, gate.outcome),
        (Purpose::Disposition, outcome)
    );
    assert_eq!(gate.rounds_used, 3);
    let approved = world.decide(W, Choice::Approve);
    assert_eq!(approved.outcomes[0].1, Outcome::NotApplicable);
    let after = world.wf(W);
    assert_eq!(after.phase, Phase::AwaitingOwner);
    assert!(after.approvals.is_empty());

    let mut world = make();
    let at = world.now();
    let merge = world.merge_at(W, at);
    assert_eq!(world.see(W, Vec::new(), merge).rules, [Rule::X1]);
    assert_eq!(world.wf(W).delivery, None);

    let mut world = make();
    let follow_up = Choice::FollowUp("DEMO-next".into());
    assert_eq!(world.decide(W, follow_up).rules, [Rule::R20, Rule::R24]);
    assert_eq!(world.wf(W).follow_ups.last().unwrap(), "DEMO-next");
}

#[test]
fn a34_a_finding_in_round_three_leads_to_a_disposition() {
    let mut world = three_blocked_rounds();
    let w = world.wf(W);
    assert_eq!(w.gate.as_ref().unwrap().unresolved.len(), 1);
    assert_eq!(w.rounds_used, 3);
    assert_only_a_disposition(three_blocked_rounds, ReviewOutcome::Blocked);
}

/// Rounds 1 and 2 are superseded, round 3 passes, and then a repair changes the patch.
fn patch_after_three_rounds(mut world: World, first: &Change, answer: Option<Answer>) -> World {
    world.candidate(W, 2, first);
    world.pass(W, 11);
    world.pass(W, 12);
    assert_eq!(world.pass(W, 13).rules, [Rule::X7, Rule::R10]);
    assert_eq!(world.review_passes(W, answer).rules, [Rule::R16]);
    assert_eq!(world.fail(W, 14).rules, [Rule::X7, Rule::R7]);
    world.run(W);
    world.candidate(W, 2, &extended(first, "head-9", &[AUTHORITY]));
    assert_eq!(world.pass(W, 15).rules, [Rule::R11]);
    world
}

#[test]
fn a35_a_new_patch_after_three_rounds_is_exhausted() {
    let make = || {
        let (world, change) = live(policy());
        patch_after_three_rounds(world, &change, None)
    };
    let mut world = make();
    let w = world.wf(W);
    assert!(w.unresolved_findings().is_empty());
    let outcomes: Vec<_> = w
        .rounds
        .iter()
        .map(|round| round.outcome.unwrap())
        .collect();
    let superseded = RoundOutcome::Superseded;
    assert_eq!(outcomes, [superseded, superseded, RoundOutcome::Passed]);
    assert_only_a_disposition(make, ReviewOutcome::Exhausted);
}

#[test]
fn a35a_old_answers_do_not_resolve_a_finding_for_a_new_head() {
    let make = || {
        let mut world = World::new();
        let earlier = change("head-0", &[AUTHORITY]);
        world.earlier_pr("w0", 1, &earlier, finding("open port", AUTHORITY));
        world.start(W, policy());
        let answer = Answer::DoesNotApply("another grant".into());
        let first = change("head-1", &[AUTHORITY]);
        patch_after_three_rounds(world, &first, Some(answer))
    };
    let mut world = make();
    let id = world.raised_by("w0");
    let gate = world.wf(W).gate.unwrap();
    assert_eq!(gate.unresolved, BTreeSet::from([id.clone()]));
    assert_eq!(gate.decision.findings[&id], FindingReport::Undecided);
    assert_only_a_disposition(make, ReviewOutcome::Blocked);
}

/// State after A36.
fn supplemented() -> World {
    let mut world = routine();
    let decision = world.pass_with(W, 10, without_contract(false));
    assert_eq!(decision.rules, [Rule::R7a]);
    world
}

#[test]
fn a36_an_incomplete_contract_report_is_supplemented_first() {
    let mut world = supplemented();
    let w = world.wf(W);
    assert_eq!((w.phase, w.attempts_used), (Phase::Implementing, 2));
    let attempt = w.attempt.as_ref().unwrap();
    assert_eq!(attempt.kind, AttemptKind::Supplement);
    assert_eq!(
        attempt.brief.missing_comparisons,
        ["error of an unknown project"]
    );
    assert_eq!((w.rounds_used, w.gate), (0, None));
    assert_eq!(world.planned(W), ["attempt:2"]);
}

#[test]
fn a37_after_the_supplement_the_report_decides_and_there_is_no_second_one() {
    let changed = Report {
        contract: Some(Contract::Changed),
        ..good()
    };
    for (report, rule) in [
        (good(), Rule::R8a),
        (changed, Rule::R10),
        (without_contract(false), Rule::R10),
    ] {
        let mut world = supplemented();
        world.run(W);
        let first = change("head-1", &[ROUTINE]);
        world.candidate(W, 1, &extended(&first, "head-2", &["tests/new.rs"]));
        assert_eq!(world.pass_with(W, 11, report).rules, [rule]);
        let w = world.wf(W);
        assert_eq!((w.attempts_used, w.supplements_used), (2, 1));
        if rule == Rule::R10 {
            assert_eq!(world.slots(W), ["review-a", "review-b"]);
        }
    }
}

#[test]
fn a38_no_supplement_if_it_cannot_avoid_the_two_reviewers() {
    let incomplete = || without_contract(false);
    let routine_change = change("head-1", &[ROUTINE]);

    let mut no_attempt = routine_with(one_attempt(), brief(1), &routine_change);
    no_attempt.pass_with(W, 10, incomplete());

    // An open round of this workflow: the contract report gets worse in a rerun.
    let mut round_opened = routine_with(policy(), brief(1), &change("head-1", &[AUTHORITY]));
    round_opened.pass(W, 10);
    round_opened.pass_with(W, 11, incomplete());

    let mut floor = World::new();
    floor.start("w0", policy());
    floor.candidate("w0", 1, &change("head-0", &[MIGRATION]));
    floor.pass("w0", 9);
    floor.cancel("w0");
    floor.start(W, policy());
    floor.candidate(W, 1, &routine_change);
    floor.pass_with(W, 10, incomplete());

    let mut signal = routine_with(policy(), brief(1), &change("head-1", &[MIGRATION]));
    signal.pass_with(W, 10, incomplete());

    for mut world in [no_attempt, round_opened, floor, signal] {
        let w = world.wf(W);
        assert_eq!((w.phase, w.supplements_used), (Phase::Reviewing, 0));
        assert_eq!(world.slots(W), ["review-a", "review-b"]);
    }
}

fn edited_test() -> Change {
    Change {
        edited_suites: set(&["tests/local_ci.rs"]),
        ..change("head-1", &[ROUTINE, "tests/local_ci.rs"])
    }
}

#[test]
fn a39_a_proven_edit_of_a_test_adds_no_signal() {
    let mut world = routine_with(policy(), brief(1), &edited_test());
    let proven = Report {
        base_suites: set(&["tests/local_ci.rs"]),
        proven_edits: set(&["tests/local_ci.rs"]),
        ..good()
    };
    assert_eq!(world.pass_with(W, 10, proven).rules, [Rule::R8a]);
    assert_eq!(signals(&world.wf(W)), []);
}

#[test]
fn a39a_a_base_run_of_another_suite_proves_nothing() {
    let mut world = routine_with(policy(), brief(1), &edited_test());
    let other = Report {
        base_suites: set(&["tests/fixture_interface.rs"]),
        proven_edits: set(&["tests/local_ci.rs"]),
        ..good()
    };
    assert_eq!(world.pass_with(W, 10, other).rules, [Rule::R10]);
    assert_eq!(signals(&world.wf(W)), [Signal::ChecksChanged]);
    assert_eq!(world.slots(W), ["review-a"]);
}

#[test]
fn a43_the_repair_brief_has_short_outputs_and_a_reference_to_the_log() {
    let mut world = routine();
    let long = "x".repeat(100_000);
    let failure = failing(ROUTINE).failures.remove(0);
    let report = Report {
        failures: (0..3)
            .map(|_| Failure {
                output: long.clone(),
                ..failure.clone()
            })
            .collect(),
        failure_total: 3,
        log: Some("log-of-5-megabytes".into()),
        ..good()
    };
    let failed = world.result_of(W, 10, JobStatus::Failed, report);
    assert_eq!(world.tell(W, [failed]).rules, [Rule::R7]);
    let effect = world.claim(W).unwrap();
    let Intent::DispatchAttempt { brief, kind, .. } = &effect.intent else {
        panic!("not an attempt");
    };
    assert_eq!(*kind, AttemptKind::Repair);
    let failed = &brief.failures[0];
    assert_eq!((failed.check.as_str(), failed.total), ("contract", 3));
    assert_eq!(failed.log.as_deref(), Some("log-of-5-megabytes"));
    assert_eq!(failed.failures.len(), 3);
    for failure in &failed.failures {
        assert_eq!(failure.scenario, "S1");
        assert_eq!(failure.output.chars().count(), 400);
    }
    let stored = EffectResult::Applied(receipt(W, &effect));
    world.settle(W, effect.sequence, &stored);
    let repaired = extended(&change("head-1", &[ROUTINE]), "head-2", &[ROUTINE]);
    let decision = world.candidate(W, 1, &repaired);
    assert_eq!(
        decision.rules,
        [Rule::R4, Rule::R6],
        "every check runs again"
    );
}

#[test]
fn a44_a_repeated_class_of_finding_needs_a_prevention() {
    for (prevention, in_scope) in [("tests/limits.rs", true), ("clippy.toml", false)] {
        let (mut world, first) = live(policy());
        world.candidate(W, 1, &first);
        world.pass(W, 10);
        world.review_blocks(W, finding("unbounded output", AUTHORITY));
        let one = world.raised_by(W);
        assert!(!world.wf(W).ledger.findings[&one].needs_prevention);
        world.run(W);
        let second = extended(&first, "head-2", &[AUTHORITY]);
        world.fixed(W, 1, &second, &[(&one, "commit-head-2")]);
        world.pass(W, 11);
        let repeated = RaisedFinding {
            prevention_paths: paths(&[prevention]),
            ..finding("unbounded output", AUTHORITY)
        };
        assert_eq!(world.review_blocks(W, repeated).rules, [Rule::R13]);

        let w = world.wf(W);
        let two = w.ledger.findings.values().find(|finding| finding.id != one);
        let two = two.unwrap();
        assert!(two.needs_prevention);
        let brief = &w.attempt.as_ref().unwrap().brief;
        assert!(brief.findings.contains(&two.id));
        assert_eq!(brief.preventions.contains(&two.id), in_scope);
        let linked = w.follow_ups.contains(&format!("prevention:{}", two.id));
        assert_eq!(linked, !in_scope);

        // The prevention alone leaves the finding open.
        world.run(W);
        let third = extended(&second, "head-3", &["tests/limits.rs"]);
        world.candidate(W, 1, &third);
        assert_eq!(world.pass(W, 12).rules, [Rule::R7]);
        assert!(world.wf(W).has_carried_finding());
    }
}
