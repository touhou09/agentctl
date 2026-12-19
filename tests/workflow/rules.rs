//! Rules and holds that the acceptance cases do not show on their own.

use crate::support::*;
use agentctl::workflow::engine;
use agentctl::workflow::model::*;
use agentctl::workflow::policy::ProjectPolicy;
use agentctl::workflow::rules::{Choice, Purpose, Rule};
use std::collections::{BTreeMap, BTreeSet};

const W: &str = "w1";

/// `AwaitingOwner` for a routine change.
fn gated() -> World {
    let mut world = World::new();
    world.start(W, policy());
    world.candidate(W, 1, &change("head-1", &[ROUTINE]));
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
    let at = world.now();
    let merge = world.merge_at(W, at);
    assert_eq!(world.see(W, Vec::new(), merge).rules, [Rule::R21]);
    world
}

fn ticket(version: u64, column: &str) -> Body {
    Body::Ticket {
        ticket_id: "DEMO-w1".into(),
        version,
        column: column.into(),
    }
}

/// A revocation that happened before the merge but is seen after the delivery.
fn unaccepted_in_reconciling() -> World {
    let mut world = delivered();
    let gate = world.wf(W).gate.unwrap().native.unwrap();
    let before_merge = world.wf(W).merge.unwrap().at - 1;
    let revoked = fact(before_merge, Body::GateRevoked { gate });
    world.see(W, vec![revoked], MergeRead::Open);
    world
}

fn resolve(choice: MergeChoice) -> Instruction {
    Instruction::ResolveMerge {
        commit: "merge-of-1".into(),
        choice,
    }
}

// ------------------------------------------------------------------------------- phase rules

#[test]
fn r01_admission_needs_a_complete_request_and_a_valid_policy() {
    let admit = |admission, policy| engine::admit(admission, policy, Ledger::default());
    let accepted = admit(admission(W), policy()).unwrap();
    assert_eq!(accepted.rules, [Rule::R1]);
    trace(&accepted.workflow, &accepted.rules);
    let w = accepted.workflow;
    assert_eq!((w.phase, w.attempts_used), (Phase::Planning, 0));
    assert_eq!(w.policy, policy(), "the snapshot is complete");

    let no_ticket = Admission {
        ticket_id: String::new(),
        ..admission(W)
    };
    let other_project = ProjectPolicy {
        project_id: "other-project".into(),
        ..policy()
    };
    let no_checks = ProjectPolicy {
        required_checks: BTreeSet::new(),
        ..policy()
    };
    assert!(admit(no_ticket, policy()).is_err());
    assert!(admit(admission(W), other_project).is_err());
    assert!(admit(admission(W), no_checks).is_err());
}

#[test]
fn r02_the_first_attempt_waits_for_the_brief_and_the_support_roles() {
    let mut with_research = policy();
    with_research.roles.research = Some(pin("finder", Some("family-4")));
    let admission = Admission {
        support: BTreeSet::from([Support::Research]),
        ..admission(W)
    };
    let mut world = World::new();
    let owner = owner();
    let admit = |world: &mut World, key: &str, admission: &Admission, policy| {
        let store = &mut world.store;
        store.admit(&owner, key, admission.clone(), policy).unwrap()
    };
    admit(&mut world, "key", &admission, with_research);
    assert_eq!(world.run(W), ["support:Research"]);
    let incomplete = Brief {
        acceptance: BTreeMap::new(),
        ..brief(1)
    };
    let refused = world.tell(W, [Body::BriefAccepted(incomplete)]);
    assert_eq!(refused.outcomes[0].1, Outcome::NotApplicable);
    let early = world.tell(W, [Body::BriefAccepted(brief(2))]);
    assert_eq!(early.rules, []);
    let settled = Body::Settled {
        dispatch: world.wf(W).dispatches[0].native.clone(),
        result: Settlement::Failed,
    };
    assert_eq!(world.tell(W, [settled]).rules, [Rule::R2]);
    assert_eq!(world.wf(W).attempts_used, 1);
    assert_eq!(world.planned(W), ["attempt:1"]);

    // A role that the request needs and the policy does not pin is missing.
    let mut world = World::new();
    admit(&mut world, "key", &admission, policy());
    let support = Prerequisite::Support(Support::Research);
    assert_eq!(holds(&world.wf(W)), missing(support));
    assert!(world.planned(W).is_empty());
}

#[test]
fn r03_the_receipt_must_match_worker_checkout_model_and_effort() {
    type Spoil = fn(&mut Effective);
    let spoils: [Spoil; 5] = [
        |effective| effective.effort = None,
        |effective| effective.effort = Some("low".into()),
        |effective| effective.model = Some("cheaper-model".into()),
        |effective| effective.provider = None,
        |effective| effective.worktree = Some("another-worktree".into()),
    ];
    for spoil in spoils {
        let mut world = World::new();
        world.admit(W, policy());
        world.tell(W, [Body::BriefAccepted(brief(1))]);
        let effect = world.claim(W).unwrap();
        let Receipt::Dispatched {
            native,
            session,
            effective: right,
        } = receipt(W, &effect)
        else {
            unreachable!()
        };
        let mut wrong = right.clone();
        spoil(&mut wrong);
        let applied = EffectResult::Applied(Receipt::Dispatched {
            native: native.clone(),
            session,
            effective: wrong.clone(),
        });
        let decision = world.settle(W, effect.sequence, &applied);
        assert_eq!(decision.rules, [Rule::X6]);
        let pin = Prerequisite::Pin {
            dispatch: native.clone(),
        };
        let w = world.wf(W);
        assert_eq!(holds(&w), missing(pin.clone()));
        assert_eq!(w.attempts_used, 1);
        assert!(world.planned(W).is_empty(), "the worker is not restarted");

        // A general statement is not the evidence. The full worker record is.
        let read = |effective| Body::DispatchRead {
            dispatch: native.clone(),
            effective,
        };
        world.tell(W, [Body::Available { item: pin }, read(wrong)]);
        assert_eq!(world.wf(W).holds.len(), 1);
        assert_eq!(world.tell(W, [read(right)]).rules, [Rule::R3]);
        assert!(world.wf(W).holds.is_empty());
    }
}

#[test]
fn r05_a_success_that_the_source_does_not_confirm_is_a_failed_attempt() {
    let wrong_head = pr(1, &change("head-0", &[ROUTINE]));
    let closed = Candidate {
        open: false,
        ..pr(1, &change("head-1", &[ROUTINE]))
    };
    for found in [None, Some(wrong_head), Some(closed)] {
        let mut world = World::new();
        world.start(W, policy());
        let settled = world.succeeded(W, "head-1", &[]);
        assert_eq!(world.tell(W, [settled]).rules, []);
        let dispatch = world.attempt(W);
        let read = Body::SourceAfterSettlement { dispatch, found };
        assert_eq!(world.tell(W, [read]).rules, [Rule::R5]);
        let w = world.wf(W);
        assert_eq!(holds(&w), [Hold::AttemptFailed { attempt: 1 }]);
        assert_eq!(w.candidate, None);
    }
}

#[test]
fn r12_one_pass_waits_for_the_other_slot() {
    let mut world = World::new();
    world.start(W, policy());
    world.candidate(W, 1, &change("head-1", &[MIGRATION]));
    world.pass(W, 10);
    world.run(W);
    let first = world.verdict(W, "review-a", Vec::new(), None);
    assert_eq!(world.tell(W, [first]).rules, [Rule::R12]);
    assert_eq!(world.wf(W).phase, Phase::Reviewing);
    let second = world.verdict(W, "review-b", Vec::new(), None);
    assert_eq!(world.tell(W, [second]).rules, [Rule::R16]);
    let gate = world.wf(W).gate.unwrap();
    assert_eq!(
        (gate.purpose, gate.outcome),
        (Purpose::Accept, ReviewOutcome::Passed)
    );
}

/// Work without code: the artifact is the candidate.
fn artifact_world() -> World {
    let mut world = World::new();
    let admission = Admission {
        repository: None,
        ..admission(W)
    };
    let owner = owner();
    let store = &mut world.store;
    store.admit(&owner, "key", admission, policy()).unwrap();
    world.tell(W, [Body::BriefAccepted(brief(1))]);
    world.run(W);
    let artifact = Candidate {
        line: Line::Artifact(W.into()),
        base_ref: None,
        ..pr(1, &change("artifact-1", &[]))
    };
    let settled = world.succeeded(W, "artifact-1", &[]);
    world.tell(W, [settled, Body::Source(artifact)]);
    assert_eq!(world.pass(W, 10).rules, [Rule::R10], "no diff is unclear");
    world.review_passes(W, None);
    world
}

#[test]
fn r18_an_approved_artifact_is_delivered_without_a_merge() {
    let mut world = artifact_world();
    assert_eq!(world.decide(W, Choice::Approve).rules, [Rule::R18]);
    let w = world.wf(W);
    assert_eq!(w.phase, Phase::Reconciling);
    let Some(Delivery::Artifact { digest, .. }) = &w.delivery else {
        panic!("no delivery");
    };
    assert_eq!(digest, "artifact-1");
    assert_eq!(world.planned(W), ["ticket"]);
}

#[test]
fn a_false_approval_of_an_artifact_needs_the_decision_of_the_owner() {
    let mut world = artifact_world();
    let gate = world.gate(W);
    world.decide(W, Choice::Approve);
    let declined = Body::GateDecided {
        gate,
        choice: Choice::Decline,
    };
    let at = world.now();
    let confirmed = Body::Reconciled(Box::new(fact(at, declined.clone())));
    world.tell(W, [declined, confirmed]);
    let commit = "artifact-1".to_owned();
    let hold = Hold::UnacceptedMerge {
        commit: commit.clone(),
    };
    assert_eq!(holds(&world.wf(W)), [hold]);
    assert_eq!(world.claim(W), None);

    let choice = MergeChoice::Deliver;
    world.instruct(W, Instruction::ResolveMerge { commit, choice });
    let w = world.wf(W);
    assert_eq!((w.phase, w.holds.len()), (Phase::Reconciling, 0));
    let Some(Delivery::Artifact { reconciled_by, .. }) = &w.delivery else {
        panic!("no artifact");
    };
    assert!(reconciled_by.is_some());
    assert_eq!(world.planned(W), ["ticket"]);
}

#[test]
fn r19_a_declined_gate_returns_to_planning_and_waits_for_the_owner() {
    let mut world = gated();
    assert_eq!(world.decide(W, Choice::Decline).rules, [Rule::R19]);
    let w = world.wf(W);
    assert_eq!((w.phase, &w.brief), (Phase::Planning, &None));
    assert_eq!(holds(&w), [Hold::OwnerDirection]);
    let brief = Instruction::ChangeAcceptance(brief(2));
    assert_eq!(world.instruct(W, brief).rules, [Rule::R2]);
    assert_eq!(world.wf(W).attempts_used, 2);
}

#[test]
fn r22_a_pr_closed_without_a_merge_waits_for_the_owner() {
    let mut world = approved();
    let closed = Candidate {
        open: false,
        ..pr(1, &change("head-1", &[ROUTINE]))
    };
    assert_eq!(world.tell(W, [Body::Source(closed)]).rules, [Rule::R22]);
    let w = world.wf(W);
    assert_eq!(w.phase, Phase::AwaitingMerge);
    assert_eq!(holds(&w), [Hold::OwnerDirection]);
    world.instruct(W, Instruction::NewGate);
    let w = world.wf(W);
    assert_eq!(w.phase, Phase::AwaitingOwner);
    assert!(w.approvals[0].void.is_some());
    assert_eq!(world.planned(W), ["gate:2"]);
}

#[test]
fn r23_the_ticket_completes_the_workflow_whoever_moved_it() {
    let mut world = delivered();
    assert_eq!(world.tell(W, [ticket(1, "Doing")]).rules, []);
    assert_eq!(world.tell(W, [ticket(2, "Done")]).rules, [Rule::R23]);
    assert_eq!(world.wf(W).phase, Phase::Completed);
    assert!(world.planned(W).is_empty(), "no write is needed any more");
}

#[test]
fn r24_a_stop_waits_for_every_live_attempt() {
    let mut world = World::new();
    world.start(W, policy());
    let stop = Body::Stop { id: "stop".into() };
    assert_eq!(world.tell(W, [stop]).rules, [Rule::X4]);
    assert_eq!(world.wf(W).phase, Phase::Stopping);
    assert_eq!(world.run(W), ["stop:native-w1-1"]);
    assert_eq!(
        world.wf(W).phase,
        Phase::Stopping,
        "a stop is no settlement"
    );
    let settled = Body::Settled {
        dispatch: "native-w1-1".into(),
        result: Settlement::Fenced,
    };
    assert_eq!(world.tell(W, [settled]).rules, [Rule::R24]);
    assert_eq!(world.wf(W).phase, Phase::Cancelled);

    // An attempt that was never claimed never started.
    let mut world = World::new();
    world.admit(W, policy());
    world.tell(W, [Body::BriefAccepted(brief(1))]);
    let stop = Body::Stop { id: "stop".into() };
    assert_eq!(world.tell(W, [stop]).rules, [Rule::X4, Rule::R24]);
    assert_eq!(world.claim(W), None);
}

// ------------------------------------------------------------------------ cross-cutting rules

#[test]
fn x2_same_head_retarget_and_policy_change_void_the_approval() {
    let retargeted = Candidate {
        base_ref: Some("release".into()),
        ..pr(1, &change("head-1", &[ROUTINE]))
    };
    let mut world = approved();
    let decision = world.tell(W, [Body::Source(retargeted)]);
    assert_eq!(decision.rules, [Rule::X2]);
    let w = world.wf(W);
    assert_eq!(w.phase, Phase::Verifying);
    assert!(matches!(holds(&w)[..], [Hold::ForeignChange { .. }]));
    assert!(world.planned(W).is_empty());

    let mut world = approved();
    let before = world.wf(W).binding_digest();
    let stricter = ProjectPolicy {
        max_attempts: 3,
        ..policy()
    };
    let change = Instruction::ChangePolicy(Box::new(stricter));
    let decision = world.instruct(W, change);
    assert_eq!(decision.rules, [Rule::X2, Rule::R8a]);
    let w = world.wf(W);
    assert_ne!(w.binding_digest(), before);
    assert!(w.approvals[0].void.is_some());
    assert!(w.holds.is_empty(), "the owner changed the policy");
    assert_eq!(world.planned(W), ["gate:2"]);
}

#[test]
fn x2_a_changed_acceptance_needs_a_new_decision() {
    let mut world = approved();
    let mut stricter = brief(2);
    stricter.acceptance.insert("S2".into(), "new".into());
    let instruction = Instruction::ChangeAcceptance(stricter);
    let decision = world.instruct(W, instruction);
    assert_eq!(decision.rules, [Rule::X2, Rule::R10], "S2 is uncovered");
    assert!(world.wf(W).approvals[0].void.is_some());
}

#[test]
fn x2_a_head_that_moves_and_returns_is_three_facts() {
    let mut world = approved();
    let a = Body::Source(pr(1, &change("head-1", &[ROUTINE])));
    let b = Body::Source(pr(1, &change("head-2", &[ROUTINE])));
    let journal = world.wf(W).ledger.facts.len();
    assert_eq!(world.tell(W, [a.clone()]).rules, [], "the same value");
    assert_eq!(world.wf(W).ledger.facts.len(), journal);
    assert_eq!(world.tell(W, [b.clone()]).rules, [Rule::X2, Rule::R6]);
    assert_eq!(world.tell(W, [a.clone()]).rules, [Rule::X2]);
    assert_eq!(world.wf(W).ledger.facts.len(), journal + 2);
    assert_eq!(world.tell(W, [b]).rules, [Rule::X2, Rule::R6]);
    let w = world.wf(W);
    assert_eq!(w.ledger.facts.len(), journal + 3);
    assert_eq!(
        w.holds.len(),
        3,
        "each foreign change needs its own decision"
    );
    assert!(
        w.approvals[0].void.is_some(),
        "A does not revive the approval"
    );
}

#[test]
fn x3_a_gate_revoked_before_the_merge_prevents_the_delivery() {
    let mut world = approved();
    let gate = world.wf(W).gate.unwrap().native.unwrap();
    let revoked = Body::GateRevoked { gate };
    assert_eq!(world.tell(W, [revoked.clone()]).rules, [Rule::X3]);
    let w = world.wf(W);
    assert_eq!(w.phase, Phase::AwaitingOwner);
    assert_eq!(holds(&w), [Hold::OwnerDirection]);
    assert!(world.planned(W).is_empty());
    let mut renewed = world;
    renewed.instruct(W, Instruction::NewGate);
    assert_eq!(renewed.planned(W), ["gate:2"]);
    let gate = renewed.wf(W).gate.unwrap();
    assert_eq!(gate.outcome, ReviewOutcome::NotRequired);
    assert_eq!(renewed.decide(W, Choice::Approve).rules, [Rule::R17]);

    // The same revocation, seen together with a later merge and an unknown order.
    for at in [true, false] {
        let mut world = approved();
        let now = world.now();
        let merge = world.merge_at(W, now + 5);
        let body = revoked.clone();
        let at = at.then_some(now);
        let decision = world.see(W, vec![Fact { at, body }], merge);
        assert_eq!(decision.rules, [Rule::X3, Rule::X1]);
        assert_eq!(world.wf(W).delivery, None);
    }
}

#[test]
fn x4_a_stop_after_the_delivery_keeps_the_receipt() {
    let mut world = delivered();
    let receipt = world.wf(W).delivery;
    let stop = Body::Stop { id: "stop".into() };
    assert_eq!(world.tell(W, [stop]).rules, [Rule::X4, Rule::R24]);
    let w = world.wf(W);
    assert_eq!((w.phase, &w.delivery), (Phase::Cancelled, &receipt));
}

#[test]
fn x1_a_merge_before_the_approval_or_of_another_head_is_not_accepted() {
    let mut early = gated();
    let at = early.now();
    let merge = early.merge_at(W, at);
    assert_eq!(early.see(W, Vec::new(), merge).rules, [Rule::X1]);

    let mut other = approved();
    let at = other.now();
    let MergeRead::Merged(merge) = other.merge_at(W, at) else {
        unreachable!()
    };
    let other_base = Merge {
        base: "base-2".into(),
        ..merge
    };
    let decision = other.see(W, Vec::new(), MergeRead::Merged(other_base));
    assert_eq!(decision.rules, [Rule::X1]);

    // An approval without a provable order counts as later.
    let mut unknown = gated();
    let gate = unknown.gate(W);
    let choice = Choice::Approve;
    let approval = Fact {
        at: None,
        body: Body::GateDecided { gate, choice },
    };
    let at = unknown.now();
    let merge = unknown.merge_at(W, at);
    assert_eq!(unknown.see(W, vec![approval], merge).rules, [Rule::X1]);
    for mut world in [early, other, unknown] {
        let w = world.wf(W);
        assert_eq!(w.delivery, None);
        assert!(w.merge.is_some(), "the merge stays recorded");
        assert!(world.planned(W).is_empty());
    }
}

#[test]
fn x1_equal_times_never_help_the_acceptance() {
    // The approval has the time of the merge.
    let mut world = approved();
    let at = world.wf(W).approvals[0].at.unwrap();
    let merge = world.merge_at(W, at);
    assert_eq!(world.see(W, Vec::new(), merge).rules, [Rule::X1]);
    assert_eq!(world.wf(W).delivery, None);

    // The revocation has the time of the merge, which is seen later.
    let mut world = approved();
    let gate = world.wf(W).gate.unwrap().native.unwrap();
    let at = world.now();
    let revoked = fact(at, Body::GateRevoked { gate });
    let before = world.see(W, vec![revoked], MergeRead::Open);
    assert_eq!(before.rules, [Rule::X3]);
    let merge = world.merge_at(W, at);
    assert_eq!(world.see(W, Vec::new(), merge).rules, [Rule::X1]);
    assert_eq!(world.wf(W).delivery, None);

    // The same revocation, seen after the delivery.
    let mut world = delivered();
    let gate = world.wf(W).gate.unwrap().native.unwrap();
    let at = world.wf(W).merge.unwrap().at;
    let revoked = fact(at, Body::GateRevoked { gate });
    world.see(W, vec![revoked], MergeRead::Open);
    let commit = "merge-of-1".to_owned();
    assert_eq!(holds(&world.wf(W)), [Hold::UnacceptedMerge { commit }]);
}

#[test]
fn x1_a_merge_is_not_accepted_while_evidence_is_in_conflict() {
    let mut world = approved();
    let failed = world.result_of(W, 10, JobStatus::Failed, failing(ROUTINE));
    let conflict = world.tell(W, [failed]);
    assert_eq!(conflict.outcomes[0].1, Outcome::Conflict);
    let w = world.wf(W);
    assert_eq!(w.phase, Phase::AwaitingMerge);
    assert!(
        w.approvals[0].void.is_none(),
        "only the conflict is in the way"
    );
    let at = world.now();
    let merge = world.merge_at(W, at);
    assert_eq!(world.see(W, Vec::new(), merge).rules, [Rule::X1]);
    let w = world.wf(W);
    assert_eq!(w.delivery, None);
    let commit = "merge-of-1".to_owned();
    assert!(holds(&w).contains(&Hold::UnacceptedMerge { commit }));
    assert!(world.planned(W).is_empty());
}

#[test]
fn a_merge_found_late_is_judged_by_the_record_as_of_the_merge() {
    let mut world = approved();
    let merged = world.now();
    let merge = world.merge_at(W, merged);
    // The source returned an old merge state, so the rerun caused X7 and a repair.
    assert_eq!(world.fail(W, 11).rules, [Rule::X7, Rule::R7]);
    assert_eq!(world.planned(W), ["attempt:2"]);
    let decision = world.see(W, Vec::new(), merge);
    assert_eq!(decision.rules, [Rule::R21]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.attempts_used), (Phase::Reconciling, 2));
    assert!(w.holds.is_empty());
    assert_eq!(world.planned(W), ["ticket"], "the repair is dropped");

    // The same with a foreign change, whose hold is cleared too.
    let mut world = approved();
    let merged = world.now();
    let merge = world.merge_at(W, merged);
    let foreign = Body::Source(pr(1, &change("head-2", &[ROUTINE])));
    world.tell(W, [foreign]);
    assert_eq!(world.wf(W).holds.len(), 1);
    assert_eq!(world.see(W, Vec::new(), merge).rules, [Rule::R21]);
    assert!(world.wf(W).holds.is_empty());
}

// -------------------------------------------------------------------------------------- holds

#[test]
fn hold_attempt_failed_needs_proof_and_a_remaining_attempt() {
    for limit in [2, 1] {
        let mut world = World::new();
        world.start(
            W,
            ProjectPolicy {
                max_attempts: limit,
                ..policy()
            },
        );
        let dispatch = world.attempt(W);
        let failed = Body::Settled {
            dispatch: dispatch.clone(),
            result: Settlement::Fenced,
        };
        world.tell(W, [failed]);
        assert!(world.planned(W).is_empty());
        world.tell(W, [Body::AttemptClosed { dispatch }]);
        if limit == 1 {
            let w = world.wf(W);
            assert_eq!(holds(&w), [Hold::AttemptFailed { attempt: 1 }]);
            world.instruct(W, Instruction::GrantAttempts(1));
        }
        let w = world.wf(W);
        assert!(w.holds.is_empty());
        assert_eq!(w.attempts_used, 2);
        assert_eq!(world.planned(W), ["attempt:2"]);
    }
}

#[test]
fn hold_effect_unknown_needs_the_receipt_or_the_proof_that_nothing_happened() {
    for applied in [true, false] {
        let mut world = World::new();
        world.admit(W, policy());
        world.tell(W, [Body::BriefAccepted(brief(1))]);
        let effect = world.claim(W).unwrap();
        let unknown = world.settle(W, effect.sequence, &EffectResult::Unknown);
        assert_eq!(unknown.rules, [Rule::X5]);
        let hold = Hold::EffectUnknown {
            effect: effect.sequence,
        };
        assert_eq!(holds(&world.wf(W)), [hold]);
        assert_eq!(world.claim(W), None);

        let result = if applied {
            EffectResult::Applied(receipt(W, &effect))
        } else {
            EffectResult::NotApplied
        };
        world.settle(W, effect.sequence, &result);
        let w = world.wf(W);
        assert!(w.holds.is_empty());
        assert_eq!(w.attempts_used, 1, "the same attempt");
        let again = if applied { vec![] } else { vec!["attempt:1"] };
        assert_eq!(world.planned(W), again);
    }
}

#[test]
fn hold_prerequisite_names_the_item_and_needs_evidence_for_exactly_it() {
    let mut world = gated();
    let external = |item: &str| Prerequisite::External { item: item.into() };
    let lost = |item: &str| Body::Unavailable { item: item.into() };
    let back = |item: &str| Body::Available {
        item: external(item),
    };
    assert_eq!(world.tell(W, [lost("gate source")]).rules, [Rule::X6]);
    assert_eq!(world.claim(W), None);
    let other = world.tell(W, [back("ticket source")]);
    assert_eq!(other.outcomes[0].1, Outcome::NotApplicable);
    assert_eq!(holds(&world.wf(W)), missing(external("gate source")));
    world.tell(W, [back("gate source")]);
    assert!(world.wf(W).holds.is_empty());
    // The same loss again is a new fact.
    world.tell(W, [lost("gate source")]);
    assert_eq!(holds(&world.wf(W)), missing(external("gate source")));
    world.tell(W, [back("gate source")]);

    // An effect that the authority refused twice waits twice.
    for _ in 0..2 {
        let effect = world.claim(W).unwrap();
        world.settle(W, effect.sequence, &EffectResult::NotApplied);
        let item = Prerequisite::Effect { key: effect.key };
        assert_eq!(holds(&world.wf(W)), missing(item.clone()));
        assert!(world.planned(W).is_empty());
        world.tell(W, [Body::Available { item }]);
        assert_eq!(world.planned(W), ["gate:1"]);
    }

    // Reviewers come from the policy, so a new policy is the evidence.
    let mut single = policy();
    single.roles.reviewers.truncate(1);
    let mut world = World::new();
    world.start(W, single);
    world.candidate(W, 1, &change("head-1", &[MIGRATION]));
    world.pass(W, 10);
    assert_eq!(holds(&world.wf(W)), missing(Prerequisite::Reviewers));
    let complete = Instruction::ChangePolicy(Box::new(policy()));
    assert_eq!(world.instruct(W, complete).rules, [Rule::X2, Rule::R10]);
    assert!(world.wf(W).holds.is_empty());
}

#[test]
fn hold_conflict_is_cleared_by_the_value_of_the_source() {
    for confirmed in [JobStatus::Passed, JobStatus::Failed] {
        let mut world = gated();
        let passed = world.result_of(W, 10, JobStatus::Passed, good());
        let failed = world.result_of(W, 10, JobStatus::Failed, failing(ROUTINE));
        let conflict = world.tell(W, [failed.clone()]);
        assert_eq!(conflict.outcomes[0].1, Outcome::Conflict);
        let w = world.wf(W);
        assert!(matches!(holds(&w)[..], [Hold::Conflict { .. }]));
        assert_eq!(w.current_check("contract").unwrap().passed(), Some(true));
        assert_eq!(world.claim(W), None);

        let truth = if confirmed == JobStatus::Passed {
            passed
        } else {
            failed
        };
        let at = world.now();
        let decision = world.tell(W, [Body::Reconciled(Box::new(fact(at, truth)))]);
        let w = world.wf(W);
        assert!(w.holds.is_empty());
        if confirmed == JobStatus::Passed {
            assert_eq!(w.phase, Phase::AwaitingOwner);
        } else {
            assert_eq!(decision.rules, [Rule::X7, Rule::R7]);
        }
    }

    // An approval that the source reports as a refusal allows no merge.
    let mut world = approved();
    let gate = world.wf(W).gate.unwrap().native.unwrap();
    let choice = Choice::Decline;
    let declined = Body::GateDecided { gate, choice };
    world.tell(W, [declined.clone()]);
    let at = world.now();
    world.tell(W, [Body::Reconciled(Box::new(fact(at, declined)))]);
    let w = world.wf(W);
    assert_eq!(w.phase, Phase::AwaitingOwner);
    assert_eq!(holds(&w), [Hold::OwnerDirection]);
    assert!(w.approvals[0].void.is_some());
}

#[test]
fn hold_foreign_change_needs_the_decision_on_exactly_that_change() {
    let mut world = gated();
    let foreign = Body::Source(pr(1, &change("head-2", &[ROUTINE])));
    assert_eq!(world.tell(W, [foreign]).rules, [Rule::X2, Rule::R6]);
    world.pass(W, 11);
    let w = world.wf(W);
    assert_eq!(w.phase, Phase::Verifying, "the Gate waits for the hold");
    let [Hold::ForeignChange { change }] = &holds(&w)[..] else {
        panic!("no hold");
    };
    let accept = |change: &str| Body::ForeignChangeAccepted {
        change: change.into(),
    };
    let wrong = world.tell(W, [accept("another change")]);
    assert_eq!(wrong.outcomes[0].1, Outcome::NotApplicable);
    assert_eq!(world.tell(W, [accept(change)]).rules, [Rule::R8a]);
    assert_eq!(world.planned(W), ["gate:2"]);
}

#[test]
fn hold_review_inconclusive_needs_an_allowed_replacement_for_the_slot() {
    let mut world = World::new();
    world.start(W, policy());
    world.candidate(W, 1, &change("head-1", &[MIGRATION]));
    world.pass(W, 10);
    world.run(W);
    let first = world.verdict(W, "review-a", Vec::new(), None);
    let Body::ReviewerSettled { dispatch, .. } = world.verdict(W, "review-b", vec![], None) else {
        unreachable!()
    };
    let verdict = None;
    world.tell(W, [first, Body::ReviewerSettled { dispatch, verdict }]);
    let slot = "review-b".to_owned();
    let inconclusive = Hold::ReviewInconclusive {
        round: 1,
        slot: slot.clone(),
    };
    assert_eq!(holds(&world.wf(W)), std::slice::from_ref(&inconclusive));

    let reader = pin("reader", Some("family-2"));
    let critic = pin("critic", Some("family-3"));
    let guest = pin("guest", Some("family-9"));
    let by_policy = |slot: &str, pin: &_| Body::ReplaceReviewer {
        slot: slot.into(),
        pin: Clone::clone(pin),
    };
    // The same family, a pin outside the policy and a slot that already passed are refused.
    for refused in [
        by_policy("review-b", &reader),
        by_policy("review-b", &guest),
        by_policy("review-a", &critic),
    ] {
        let decision = world.tell(W, [refused]);
        assert_eq!(decision.outcomes[0].1, Outcome::NotApplicable);
        assert_eq!(holds(&world.wf(W)), std::slice::from_ref(&inconclusive));
    }
    let allowed = Instruction::ReplaceReviewer { slot, pin: guest };
    world.instruct(W, allowed);
    let w = world.wf(W);
    assert!(w.holds.is_empty());
    assert_eq!(w.rounds_used, 1, "the round number does not change");
    assert_eq!(world.run(W), ["review:1.0:review-b:1"]);
    let verdict = world.verdict(W, "review-b", Vec::new(), None);
    assert_eq!(world.tell(W, [verdict]).rules, [Rule::R16]);
}

#[test]
fn hold_owner_direction_stays_while_the_instruction_does_not_help() {
    let mut world = World::new();
    world.start(W, one_attempt());
    world.candidate(W, 1, &change("head-1", &[ROUTINE]));
    world.fail(W, 10);
    for useless in [
        Instruction::NewGate,
        Instruction::GrantScope(vec!["src/more/**".into()]),
        Instruction::GrantAttempts(0),
        Instruction::GrantScope(vec!["**/../x".into()]),
    ] {
        world.instruct(W, useless);
        assert_eq!(holds(&world.wf(W)), [Hold::OwnerDirection]);
        assert!(world.planned(W).is_empty());
    }
    let granted = world.instruct(W, Instruction::GrantAttempts(1));
    assert_eq!(granted.rules, [Rule::R7]);
    assert_eq!(world.wf(W).policy, one_attempt(), "the snapshot stays");
}

#[test]
fn hold_unaccepted_merge_stops_the_rules_until_the_owner_decides() {
    let mut world = unaccepted_in_reconciling();
    let w = world.wf(W);
    let commit = "merge-of-1".to_owned();
    assert_eq!(w.phase, Phase::Reconciling);
    assert_eq!(holds(&w), [Hold::UnacceptedMerge { commit }]);
    assert!(w.delivery.is_some(), "the receipt stays recorded");
    assert!(world.planned(W).is_empty(), "before any ticket write");
    world.tell(W, [ticket(1, "Done")]);
    assert_eq!(world.wf(W).phase, Phase::Reconciling);
    let other = Instruction::ResolveMerge {
        commit: "another-merge".into(),
        choice: MergeChoice::Deliver,
    };
    let refused = world.instruct(W, other);
    assert_eq!(refused.outcomes[0].1, Outcome::NotApplicable);
    let decision = world.instruct(W, resolve(MergeChoice::Deliver));
    assert_eq!(decision.rules, [Rule::R23]);
    let Some(Delivery::Merge { reconciled_by, .. }) = world.wf(W).delivery else {
        panic!("no delivery");
    };
    assert!(reconciled_by.is_some());

    let mut world = unaccepted_in_reconciling();
    let next = MergeChoice::FollowUp("DEMO-next".into());
    assert_eq!(world.instruct(W, resolve(next)).rules, [Rule::R24]);
    let w = world.wf(W);
    assert_eq!(w.phase, Phase::Cancelled);
    assert_eq!(w.follow_ups, ["DEMO-next"]);
    assert!(w.delivery.is_some());

    let mut world = unaccepted_in_reconciling();
    let stop = Body::Stop { id: "stop".into() };
    assert_eq!(world.tell(W, [stop]).rules, [Rule::X4, Rule::R24]);
}

#[test]
fn hold_ticket_write_keeps_the_delivery_and_needs_the_owner_or_the_ticket() {
    for authorized in [true, false] {
        let mut world = delivered();
        let effect = world.claim(W).unwrap();
        assert!(matches!(effect.intent, Intent::WriteTicket { .. }));
        world.settle(W, effect.sequence, &EffectResult::NotApplied);
        let w = world.wf(W);
        assert_eq!(holds(&w), [Hold::TicketWrite]);
        assert!(w.delivery.is_some());
        assert!(world.planned(W).is_empty());
        if authorized {
            world.instruct(W, Instruction::AuthorizeTicketWrite);
            assert_eq!(world.planned(W), ["ticket"]);
        } else {
            assert_eq!(world.tell(W, [ticket(7, "Done")]).rules, [Rule::R23]);
            let w = world.wf(W);
            assert_eq!((w.phase, w.holds.len()), (Phase::Completed, 0));
        }
    }
}

#[test]
fn a_requested_stop_ignores_holds() {
    let mut world = World::new();
    world.start(W, policy());
    world.tell(
        W,
        [
            Body::Unavailable {
                item: "check source".into(),
            },
            Body::Stop { id: "stop".into() },
        ],
    );
    assert_eq!(world.wf(W).holds.len(), 1);
    assert_eq!(world.run(W), ["stop:native-w1-1"]);
}

#[test]
fn a_reviewer_must_be_another_session_than_every_attempt() {
    let mut world = World::new();
    world.start(W, policy());
    world.candidate(W, 1, &change("head-1", &[AUTHORITY]));
    world.pass(W, 10);
    let implementer = world.wf(W).dispatches[0].session.clone();
    let effect = world.claim(W).unwrap();
    let Receipt::Dispatched {
        native, effective, ..
    } = receipt(W, &effect)
    else {
        unreachable!()
    };
    let same_session = Receipt::Dispatched {
        native: native.clone(),
        session: implementer,
        effective,
    };
    world.settle(W, effect.sequence, &EffectResult::Applied(same_session));
    let pin = Prerequisite::Pin { dispatch: native };
    assert_eq!(holds(&world.wf(W)), missing(pin));
    let verdict = world.verdict(W, "review-a", Vec::new(), None);
    world.tell(W, [verdict]);
    let w = world.wf(W);
    assert_eq!((w.phase, w.gate), (Phase::Reviewing, None));
}

#[test]
fn equal_inputs_give_an_equal_decision_and_only_the_history_can_differ() {
    let decide = |history: bool| {
        let mut world = World::new();
        if history {
            world.start("w0", policy());
            world.candidate("w0", 1, &change("head-0", &[MIGRATION]));
            world.pass("w0", 9);
            world.cancel("w0");
        }
        world.start(W, policy());
        world.candidate(W, 1, &change("head-1", &[ROUTINE]));
        world.pass(W, 10);
        world.wf(W).review.unwrap()
    };
    assert_eq!(decide(false), decide(false));
    assert_eq!(decide(true), decide(true));
    let (fresh, later) = (decide(false), decide(true));
    assert_eq!((fresh.slots, later.slots), (0, 2));
    assert_eq!(fresh.signals, later.signals);
    assert_eq!(fresh.evidence, later.evidence);
}

/// A small generator, so that the sequence is the same on every run.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

#[test]
fn no_sequence_of_facts_breaks_the_limits() {
    let mut reached = BTreeSet::new();
    for seed in 1..=60 {
        let mut random = Random(seed * 7919);
        let mut world = World::new();
        world.start(W, policy());
        let mut latest = change("head-1", &[MIGRATION]);
        world.candidate(W, 1, &latest);
        let mut before = world.wf(W);
        for step in 2..60u64 {
            let current = world.wf(W);
            if current.phase.terminal() {
                break;
            }
            match random.below(9) {
                0 | 1 => drop(world.pass(W, step)),
                2 => drop(world.fail(W, step)),
                3 if current.active.as_ref().is_some_and(|round| !round.closed) => {
                    world.run(W);
                    if world.wf(W).holds.is_empty() {
                        world.review_passes(W, Some(Answer::Fixed));
                    }
                }
                4 if current.active.as_ref().is_some_and(|round| !round.closed) => {
                    world.run(W);
                    if world.wf(W).holds.is_empty() {
                        world.review_blocks(W, finding("class", MIGRATION));
                    }
                }
                5 if current.phase == Phase::Implementing => {
                    world.run(W);
                    let w = world.wf(W);
                    if w.holds.is_empty() && w.attempt.is_some_and(|a| a.settled.is_none()) {
                        let head = format!("head-{step}");
                        latest = extended(&latest, &head, &[ROUTINE]);
                        let fix = format!("commit-{head}");
                        let open = w.ledger.findings.keys();
                        let fixes: Vec<_> = open.map(|id| (id.as_str(), fix.as_str())).collect();
                        world.fixed(W, 1, &latest, &fixes);
                    }
                }
                6 => drop(world.instruct(W, Instruction::GrantAttempts(1))),
                7 if current.gate.is_some() && current.holds.is_empty() => {
                    let choice = if random.below(2) == 0 {
                        Choice::Approve
                    } else {
                        Choice::Decline
                    };
                    if current.phase == Phase::AwaitingOwner {
                        world.decide(W, choice);
                    }
                }
                8 if current.phase == Phase::AwaitingMerge || random.below(6) == 0 => {
                    let at = world.now();
                    let merge = world.merge_at(W, at);
                    world.see(W, Vec::new(), merge);
                }
                _ => {}
            }
            let after = world.wf(W);
            reached.insert(after.phase);
            assert!(after.attempts_used >= before.attempts_used);
            assert!(after.rounds_used >= before.rounds_used && after.rounds_used <= 3);
            assert!(after.rounds.iter().all(|round| !round.slots.is_empty()));
            let floor = |w: &Workflow| w.ledger.lines[&Line::Pr(1)].floor;
            assert!(floor(&after) >= floor(&before));
            assert!(before.delivery.is_none() || after.delivery.is_some());
            if after.phase == Phase::AwaitingMerge && before.phase != Phase::AwaitingMerge {
                let gate = after.gate.as_ref().unwrap();
                assert_eq!(gate.purpose, Purpose::Accept);
                assert!(after.unresolved_findings().is_empty());
            }
            if !after.holds.is_empty() {
                assert_eq!(engine::claimable(&after).count(), 0);
            }
            before = after;
        }
    }
    for phase in [
        Phase::Implementing,
        Phase::Verifying,
        Phase::Reviewing,
        Phase::AwaitingOwner,
        Phase::AwaitingMerge,
        Phase::Reconciling,
    ] {
        assert!(reached.contains(&phase), "{phase:?} was never reached");
    }
}
