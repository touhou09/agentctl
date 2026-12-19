//! Generated sequences of facts, receipts, restarts and competing workflows.
//!
//! Each property has its own model of the contract and never asks the engine for the expected
//! value. A seed always gives the same sequence. A failure prints the seed and the steps, and
//! writes the seed to `failed-seeds.txt` in the temporary directory of the Cargo target.
//!
//! - `AGENTCTL_SEED=<n>` runs one seed.
//! - `AGENTCTL_CASES=<n>` runs more seeds than the default.

use crate::support::*;
use agentctl::store::Store;
use agentctl::workflow::engine;
use agentctl::workflow::model::*;
use agentctl::workflow::policy::{ProjectPolicy, Signal};
use agentctl::workflow::rules::{Choice, Purpose};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::PathBuf;

const W: &str = "w1";

fn number(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

fn check_seeds(name: &str, cases: u64, property: impl Fn(&mut Random, &mut Vec<String>)) {
    let saved = include_str!("seeds.txt").lines();
    let saved = saved.filter_map(|line| line.strip_prefix(name)?.trim().parse().ok());
    let seeds: Vec<u64> = match number("AGENTCTL_SEED") {
        Some(seed) => vec![seed],
        None => saved
            .chain(1..=number("AGENTCTL_CASES").unwrap_or(cases))
            .collect(),
    };
    for seed in seeds {
        let mut steps = Vec::new();
        let run = || property(&mut Random::new(seed), &mut steps);
        if let Err(failure) = catch_unwind(AssertUnwindSafe(run)) {
            let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
            let file = directory.join("failed-seeds.txt");
            let open = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&file);
            let _ = open.and_then(|mut file| writeln!(file, "{name} {seed}"));
            eprintln!("steps:\n  {}", steps.join("\n  "));
            eprintln!("add this line to tests/workflow/seeds.txt: {name} {seed}");
            resume_unwind(failure);
        }
    }
}

fn shuffle<T>(random: &mut Random, values: &mut [T]) {
    for index in (1..values.len()).rev() {
        values.swap(index, random.below(index as u64 + 1) as usize);
    }
}

fn unaccepted(w: &Workflow) -> bool {
    w.holds
        .iter()
        .any(|open| matches!(open.hold, Hold::UnacceptedMerge { .. }))
}

fn open_effects(w: &Workflow) -> Vec<&Effect> {
    let effects = w.ledger.effects.iter();
    effects
        .filter(|effect| effect.state == EffectState::Planned)
        .collect()
}

/// I1 and I10. The model: the approval counts exactly if every voiding fact is provably later
/// than the merge.
#[test]
fn a_merge_is_judged_by_the_dates_of_the_facts_and_not_by_their_arrival() {
    const MERGED: u64 = 2000;
    let mut judged = [0, 0];
    let results = std::cell::RefCell::new(&mut judged);
    check_seeds("merge-order", 400, |random, steps| {
        let mut world = World::new();
        world.start(W, policy());
        world.candidate(W, 1, &change("head-1", &[ROUTINE]));
        world.pass(W, 10);
        world.decide(W, Choice::Approve);
        let gate = world.wf(W).gate.unwrap().native.unwrap();
        let merge = world.merge_at(W, MERGED);

        // Groups keep their inner order, because one object changes in the order of its source.
        let mut groups: Vec<Vec<Fact>> = Vec::new();
        let mut accepted = true;
        let mut date = |random: &mut Random| {
            let at = match random.below(12) {
                0 => None,
                1 => Some(MERGED),
                2..=5 => Some(1100 + random.below(800)),
                _ => Some(2100 + random.below(800)),
            };
            accepted &= at.is_some_and(|at| at > MERGED);
            at
        };
        for index in 0..random.below(4) {
            let body = match random.below(6) {
                0 => Body::GateRevoked { gate: gate.clone() },
                1 => Body::Owner {
                    id: format!("policy-{index}"),
                    instruction: Instruction::ChangePolicy(Box::new(ProjectPolicy {
                        check_timeout_minutes: 70 + index,
                        ..policy()
                    })),
                },
                2 => {
                    let away = Candidate {
                        base_ref: Some(format!("release-{index}")),
                        ..pr(1, &change("head-1", &[ROUTINE]))
                    };
                    let back = pr(1, &change("head-1", &[ROUTINE]));
                    let left = date(random);
                    let returned = left.map(|at| at + 1);
                    groups.push(vec![
                        Fact {
                            at: left,
                            body: Body::Source(away),
                        },
                        Fact {
                            at: returned,
                            body: Body::Source(back),
                        },
                    ]);
                    continue;
                }
                _ => {
                    let status =
                        *random.pick(&[JobStatus::Started, JobStatus::Passed, JobStatus::Failed]);
                    let report = match status {
                        JobStatus::Failed => failing(ROUTINE),
                        _ => good(),
                    };
                    world.result_of(W, 11 + random.below(1000), status, report)
                }
            };
            let at = date(random);
            groups.push(vec![Fact { at, body }]);
        }
        // Two different contents under one key are a conflict, which has its own property.
        let runs = groups.iter().flatten().filter_map(|fact| match &fact.body {
            Body::Check(check) => Some(check.run),
            _ => None,
        });
        let runs: Vec<_> = runs.collect();
        let revocations = groups
            .iter()
            .flatten()
            .filter(|fact| matches!(fact.body, Body::GateRevoked { .. }))
            .count();
        if runs.iter().collect::<BTreeSet<_>>().len() != runs.len() || revocations > 1 {
            return;
        }

        // Merge the groups at random. Some facts are read twice.
        let mut facts = Vec::new();
        shuffle(random, &mut groups);
        while !groups.is_empty() {
            let index = random.below(groups.len() as u64) as usize;
            facts.push(groups[index].remove(0));
            if groups[index].is_empty() {
                groups.remove(index);
            }
        }
        if !facts.is_empty() && random.one_in(3) {
            let again = facts[0].clone();
            if !matches!(again.body, Body::Source(_)) {
                facts.push(again);
            }
        }

        let discovered = random.below(facts.len() as u64 + 1) as usize;
        for (index, fact) in facts.into_iter().enumerate() {
            let known = index >= discovered;
            let read = match (known, random.below(4)) {
                (true, 0..=1) => merge.clone(),
                (_, 2) => MergeRead::Unknown,
                _ => MergeRead::Open,
            };
            steps.push(format!("{fact:?} with {read:?}"));
            world.see(W, vec![fact], read.clone());
            if !known && random.one_in(3) && read == MergeRead::Open {
                steps.push(format!("run {:?}", world.run(W)));
            }
        }
        steps.push("the merge is read".into());
        world.see(W, Vec::new(), merge.clone());
        world.see(W, Vec::new(), merge);

        let w = world.wf(W);
        results.borrow_mut()[usize::from(accepted)] += 1;
        assert!(w.merge.is_some());
        assert_eq!(
            (!unaccepted(&w), w.delivery.is_some() || !accepted),
            (accepted, true),
            "{:?} {:?}",
            w.phase,
            w.holds
        );
        let keys: Vec<_> = open_effects(&w).iter().map(|e| e.key.clone()).collect();
        if accepted {
            assert_eq!((w.phase, holds(&w)), (Phase::Reconciling, Vec::new()));
            assert_eq!(keys, ["ticket"]);
        } else {
            assert!(keys.is_empty(), "{keys:?}");
            assert_eq!(world.claim(W), None);
        }
    });
    let one_seed = number("AGENTCTL_SEED").is_some();
    assert!(
        one_seed || judged.iter().all(|count| *count > 50),
        "{judged:?}"
    );
}

/// What the model knows about a reviewer request.
struct Request {
    effect: Effect,
    epoch: u64,
    started: bool,
    settled: bool,
}

/// I2, I3, I13, I14 and I15. The model: an epoch ends with each new evidence. A verdict counts
/// only for the request of its epoch. One counted finding on the patch forbids a passed Gate.
#[test]
fn a_passed_gate_needs_the_current_verdict_of_every_slot_and_no_finding() {
    let mut gates = [0, 0];
    let counted = std::cell::RefCell::new(&mut gates);
    check_seeds("review-round", 250, |random, steps| {
        let mut world = World::new();
        let raised_before = random.one_in(2);
        if raised_before {
            let earlier = change("head-0", &[MIGRATION]);
            world.earlier_pr("w0", 2, &earlier, finding("earlier", MIGRATION));
        }
        world.start(W, policy());
        world.candidate(W, 1, &change("head-1", &[MIGRATION]));
        let mut run = 10;
        world.pass(W, run);
        let (mut epoch, mut base) = (1, 1);
        let mut requests: Vec<Request> = Vec::new();
        let mut passed: BTreeSet<String> = BTreeSet::new();
        let mut raised: BTreeSet<String> = BTreeSet::new();
        if raised_before {
            raised.insert("earlier".into());
        }

        for step in 0..30 {
            let w = world.wf(W);
            if w.phase != Phase::Reviewing {
                break;
            }
            match random.below(8) {
                0 if random.one_in(2) => {
                    run += 1;
                    epoch += 1;
                    passed.clear();
                    steps.push(format!("run {run} passes"));
                    world.pass(W, run);
                }
                1 if random.one_in(2) => {
                    // The base moves to a new or to the first value, and its checks pass.
                    base = if base == 1 { 2 } else { 1 };
                    run += 1;
                    epoch += 1;
                    passed.clear();
                    steps.push(format!("base-{base} and run {run}"));
                    let mut moved = change("head-1", &[MIGRATION]);
                    moved.base = format!("base-{base}");
                    world.tell(W, [Body::Source(pr(1, &moved))]);
                    if world.wf(W).phase == Phase::Verifying {
                        world.pass(W, run);
                    }
                }
                2 | 3 => {
                    if let Some(effect) = world.claim(W) {
                        steps.push(format!("claim {}", effect.key));
                        requests.push(Request {
                            effect,
                            epoch,
                            started: false,
                            settled: false,
                        });
                    }
                }
                4 | 5 => {
                    let open = requests.iter().position(|r| !r.started);
                    if let Some(index) = open {
                        let effect = &requests[index].effect;
                        steps.push(format!("receipt {}", effect.key));
                        let applied = EffectResult::Applied(receipt(W, effect));
                        world.settle(W, effect.sequence, &applied);
                        requests[index].started = true;
                    }
                }
                _ => {
                    let open = |r: &&mut Request| r.started && !r.settled;
                    let mut live: Vec<_> = requests.iter_mut().filter(open).collect();
                    if live.is_empty() {
                        continue;
                    }
                    let index = random.below(live.len() as u64) as usize;
                    let request = &mut live[index];
                    let Intent::DispatchReviewer {
                        slot,
                        binding,
                        evidence,
                        must_answer,
                        ..
                    } = request.effect.intent.clone()
                    else {
                        unreachable!()
                    };
                    let class = format!("class-{step}");
                    let blocks = random.one_in(4);
                    let corrected = random.one_in(4);
                    let answer = Answer::DoesNotApply("other lines".into());
                    let verdict = |blocks: bool| {
                        let findings = if blocks {
                            vec![finding(&class, MIGRATION)]
                        } else {
                            Vec::new()
                        };
                        Body::ReviewerSettled {
                            dispatch: format!("native-{W}-{}", request.effect.sequence),
                            verdict: Some(Verdict {
                                binding: binding.clone(),
                                evidence: evidence.clone(),
                                findings,
                                answers: must_answer
                                    .iter()
                                    .map(|id| (id.clone(), answer.clone()))
                                    .collect(),
                            }),
                        }
                    };
                    request.settled = true;
                    let counts = request.epoch == epoch;
                    steps.push(format!(
                        "verdict {} counts {counts} blocks {blocks} corrected {corrected}",
                        request.effect.key
                    ));
                    let first = world.tell(W, [verdict(blocks)]);
                    let expected = if counts {
                        Outcome::Applied
                    } else {
                        Outcome::Late
                    };
                    assert_eq!(first.outcomes[0].1, expected);
                    // A second reading of the same verdict changes nothing.
                    let stored = world.wf(W);
                    world.tell(W, [verdict(blocks)]);
                    assert_eq!(world.wf(W), stored);
                    if counts && blocks {
                        raised.insert(class.clone());
                    }
                    if counts {
                        passed.insert(slot.clone());
                    }
                    if corrected && counts && !blocks {
                        let at = world.now();
                        let other = verdict(true);
                        let confirmed = Body::Reconciled(Box::new(fact(at, other.clone())));
                        world.tell(W, [other, confirmed]);
                        raised.insert(class);
                    }
                }
            }

            // Every finding that counted is stored, or it is in a slot of the open round.
            let w = world.wf(W);
            let stored = w.ledger.findings.values().map(|f| f.class.clone());
            let open = w.active.iter().filter(|round| !round.closed);
            let in_slots = open
                .flat_map(|round| &round.slots)
                .filter_map(|slot| slot.verdict.as_ref())
                .flat_map(|verdict| &verdict.findings)
                .map(|finding| finding.class.clone());
            let known: BTreeSet<_> = stored.chain(in_slots).collect();
            assert_eq!(known, raised);
        }

        let w = world.wf(W);
        let own = raised.iter().any(|class| class != "earlier");
        match &w.gate {
            Some(gate) if gate.purpose == Purpose::Accept => {
                counted.borrow_mut()[0] += 1;
                assert_eq!(gate.outcome, ReviewOutcome::Passed);
                assert!(!own, "{raised:?}");
                let slots: BTreeSet<String> = paths(&["review-a", "review-b"]);
                assert_eq!(passed, slots);
            }
            Some(_) => assert_eq!(w.rounds_used, 3),
            None if own => {
                counted.borrow_mut()[1] += 1;
                let repairs = w.phase == Phase::Implementing;
                assert!(repairs || w.phase == Phase::Reviewing, "{:?}", w.phase);
            }
            None => assert_eq!(w.phase, Phase::Reviewing),
        }
    });
    let one_seed = number("AGENTCTL_SEED").is_some();
    assert!(
        one_seed || gates.iter().all(|count| *count > 20),
        "{gates:?}"
    );
}

/// I5 and I6. The model is the table of signals in the development workflow.
#[test]
fn the_review_level_follows_every_reported_input() {
    check_seeds("review-level", 300, |random, steps| {
        let touched: Vec<&str> = [ROUTINE, AUTHORITY, MIGRATION, "unknown/file"]
            .into_iter()
            .filter(|path| *path == ROUTINE || random.one_in(4))
            .collect();
        let mut candidate = change("head-1", &touched);
        let edited = random.one_in(4);
        if edited {
            candidate.edited_suites = paths(&["tests/t.rs"]);
        }
        let declared = random.one_in(4);
        let mut accepted = brief(1);
        if declared {
            accepted.signals = Some(BTreeSet::from([Signal::Concurrency]));
        }
        let mut contracts = Vec::new();
        for _ in 0..1 + random.below(3) {
            contracts.push(match random.below(6) {
                0 => Contract::Changed,
                1 => Contract::Incomplete {
                    missing: vec!["exit codes".into()],
                },
                _ => Contract::Unchanged,
            });
        }
        let uncovered = random.one_in(5);
        let proven = random.one_in(2);

        let has = |path: &str| touched.contains(&path);
        let changed = contracts.contains(&Contract::Changed);
        let incomplete = contracts
            .iter()
            .any(|c| matches!(c, Contract::Incomplete { .. }));
        let one =
            has(AUTHORITY) || has("unknown/file") || declared || uncovered || edited && !proven;
        let slots = match (has(MIGRATION) || changed, one) {
            (true, _) => 2,
            (false, true) => 1,
            (false, false) => 0,
        };
        steps.push(format!("{touched:?} {contracts:?} edited {edited}"));
        steps.push(format!("declared {declared} uncovered {uncovered}"));

        let mut world = World::new();
        world.start_with(W, policy(), accepted);
        world.candidate(W, 1, &candidate);
        let subject = world.subject(W);
        let body = |index: usize, status, report| {
            Body::Check(CheckFact {
                subject: subject.clone(),
                check: "contract".into(),
                run: 10,
                attempt: 1,
                job: format!("job-{index}"),
                status,
                report,
            })
        };
        let mut order: Vec<usize> = (0..contracts.len()).collect();
        for index in &order {
            world.tell(W, [body(*index, JobStatus::Started, None)]);
        }
        shuffle(random, &mut order);
        for index in order {
            let mut report = good();
            report.contract = Some(contracts[index].clone());
            if uncovered && index == 0 {
                let failed = BTreeMap::from([("other".to_owned(), AssertionResult::NotRun)]);
                report.coverage = BTreeMap::from([("S1".to_owned(), failed)]);
            }
            if edited && proven {
                report.base_suites = paths(&["tests/t.rs"]);
                report.proven_edits = paths(&["tests/t.rs"]);
            }
            world.tell(W, [body(index, JobStatus::Passed, Some(report))]);
        }

        let w = world.wf(W);
        if incomplete && !changed && slots < 2 {
            let kind = w.attempt.as_ref().map(|attempt| attempt.kind);
            assert_eq!(kind, Some(AttemptKind::Supplement));
            return;
        }
        let decision = w.review.as_ref().expect("a decision");
        assert_eq!(decision.slots, slots, "{:?}", decision.signals);
        let phase = if slots == 0 {
            Phase::AwaitingOwner
        } else {
            Phase::Reviewing
        };
        assert_eq!(w.phase, phase);
        assert_eq!(w.rounds_used, u32::from(slots > 0));
    });
}

/// I10 and I16. The model: the last value that each source gave is the current one.
#[test]
fn the_last_value_of_each_source_wins_whatever_the_merge_state_was() {
    check_seeds("source-order", 250, |random, steps| {
        let mut world = World::new();
        world.start(W, policy());
        world.candidate(W, 1, &change("head-1", &[ROUTINE]));
        world.pass(W, 10);
        world.decide(W, Choice::Approve);
        let (mut head, mut minutes, mut moved) = (1, 60, false);
        for index in 0..1 + random.below(7) {
            let body = if random.one_in(2) {
                let next = 1 + random.below(3);
                moved |= next != head;
                head = next;
                Body::Source(pr(1, &change(&format!("head-{head}"), &[ROUTINE])))
            } else {
                let next = 60 + random.below(3);
                moved |= next != minutes;
                minutes = next;
                let next = ProjectPolicy {
                    check_timeout_minutes: minutes,
                    ..policy()
                };
                Body::Owner {
                    // The names sort in another order than the instructions.
                    id: format!("policy-{}", 20 - index),
                    instruction: Instruction::ChangePolicy(Box::new(next)),
                }
            };
            let read = if random.one_in(2) {
                MergeRead::Unknown
            } else {
                MergeRead::Open
            };
            steps.push(format!("{body:?} with {read:?}"));
            let at = world.now();
            world.see(W, vec![fact(at, body)], read);
        }
        world.see(W, Vec::new(), MergeRead::Open);
        let w = world.wf(W);
        assert!(w.pending.is_empty());
        let current = w.candidate.as_ref().unwrap();
        assert_eq!(current.change.head, format!("head-{head}"));
        assert_eq!(w.policy.check_timeout_minutes, minutes);
        assert_eq!(w.approvals[0].void.is_some(), moved);
        let phase_is_kept = w.phase == Phase::AwaitingMerge;
        assert_eq!(phase_is_kept, !moved, "{:?}", w.phase);
    });
}

fn in_scope(patterns: &[String], path: &str) -> bool {
    patterns
        .iter()
        .any(|pattern| match pattern.strip_suffix("**") {
            Some(directory) => path.starts_with(directory),
            None => pattern == path,
        })
}

/// I7, I8, I12 and I13 over competing workflows, caller mistakes, lost receipts and restarts.
#[test]
fn competing_workflows_keep_every_stored_invariant() {
    let ids = ["w1", "w2", "w3"];
    check_seeds("state-machine", 40, |random, steps| {
        let name = format!(
            "agentctl-machine-{}-{}",
            std::process::id(),
            random.below(1 << 40)
        );
        let directory = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&directory).unwrap();
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let mut world = World::with(Store::open(&path_of(&directory)).unwrap());
            let mut flying: Vec<(&str, Effect)> = Vec::new();
            for id in ids {
                world.start(id, policy());
            }
            let mut run = 10;
            for step in 0..45u64 {
                let id = *random.pick(&ids);
                let w = world.wf(id);
                if w.phase.terminal() {
                    continue;
                }
                let line = 1 + random.below(2);
                let path = *random.pick(&[ROUTINE, AUTHORITY, MIGRATION]);
                let head = format!("head-{}", random.below(4));
                let source = Body::Source(pr(line, &change(&head, &[path])));
                let live = w.dispatches.iter().rfind(|dispatch| !dispatch.settled);
                run += 1;
                let body = match random.below(14) {
                    0..=2 => match (&w.attempt, live) {
                        (Some(attempt), Some(live))
                            if attempt.settled.is_none()
                                && live.role == Role::Attempt(attempt.number) =>
                        {
                            let result = if random.one_in(4) {
                                Settlement::Failed
                            } else {
                                Settlement::Succeeded {
                                    head: head.clone(),
                                    signals: BTreeSet::new(),
                                    fixes: BTreeMap::new(),
                                }
                            };
                            let dispatch = live.native.clone();
                            let at = world.now();
                            let settled = fact(at, Body::Settled { dispatch, result });
                            world.see(id, vec![settled], MergeRead::Open);
                            source
                        }
                        _ => continue,
                    },
                    3 | 4 if w.candidate.is_some() => {
                        let incomplete = Contract::Incomplete {
                            missing: vec!["exit codes".into()],
                        };
                        let contract = random
                            .pick(&[Contract::Unchanged, Contract::Unchanged, incomplete])
                            .clone();
                        let report = Report {
                            contract: Some(contract),
                            ..good()
                        };
                        world.result_of(id, run, JobStatus::Passed, report)
                    }
                    5 if w.candidate.is_some() => {
                        world.result_of(id, run, JobStatus::Failed, failing(path))
                    }
                    6 if random.one_in(3) => source,
                    7 | 8 => {
                        let Some(active) = w.active.as_ref().filter(|round| !round.closed) else {
                            continue;
                        };
                        let mut started = active.slots.iter();
                        let Some(slot) =
                            started.find(|slot| slot.reviewer.is_some() && slot.result.is_none())
                        else {
                            continue;
                        };
                        let raised = if random.one_in(4) {
                            vec![finding("class", path)]
                        } else {
                            Vec::new()
                        };
                        let slot = slot.slot.clone();
                        let answer = Answer::DoesNotApply("other lines".into());
                        world.verdict(id, &slot, raised, Some(answer))
                    }
                    9 => {
                        let mut next = brief(2);
                        if random.one_in(2) {
                            next.scope = vec!["tests/**".into(), format!("{path}")];
                        }
                        let instruction = match random.below(4) {
                            0 => Instruction::ChangeAcceptance(next),
                            1 => Instruction::GrantScope(vec![path.into()]),
                            2 => Instruction::GrantAttempts(1),
                            _ => Instruction::ChangePolicy(Box::new(ProjectPolicy {
                                check_timeout_minutes: 60 + random.below(2),
                                max_attempts: 2 + random.below(3) as u32,
                                ..policy()
                            })),
                        };
                        Body::Owner {
                            id: format!("instruction-{step}"),
                            instruction,
                        }
                    }
                    10 => match w.attempt.as_ref().filter(|a| a.failed && !a.closed) {
                        Some(attempt) => {
                            let role = Role::Attempt(attempt.number);
                            let mut all = w.dispatches.iter();
                            let dispatch = all.find(|d| d.role == role).unwrap();
                            Body::AttemptClosed {
                                dispatch: dispatch.native.clone(),
                            }
                        }
                        None => continue,
                    },
                    11 if random.one_in(6) => Body::Stop {
                        id: format!("stop-{step}"),
                    },
                    _ => {
                        let changes: Vec<_> = holds(&w)
                            .into_iter()
                            .filter_map(|hold| match hold {
                                Hold::ForeignChange { change } => Some(change),
                                _ => None,
                            })
                            .collect();
                        match changes.first() {
                            Some(change) => Body::ForeignChangeAccepted {
                                change: change.clone(),
                            },
                            None => continue,
                        }
                    }
                };
                steps.push(format!("{id} {:?}: {body:?}", w.phase));
                let at = world.now();
                let merge = if random.one_in(5) {
                    MergeRead::Unknown
                } else {
                    MergeRead::Open
                };
                let observation = Observation {
                    facts: vec![fact(at, body)],
                    merge,
                };
                let owner = owner();
                // Half of the facts arrive with the read of a claim.
                if random.one_in(2) {
                    let claimed = world.store.claim(&owner, id, &observation).unwrap();
                    flying.extend(claimed.map(|effect| (id, effect)));
                } else {
                    world.store.observe(&owner, id, &observation).unwrap();
                }
                flying.extend(world.claim(id).map(|effect| (id, effect)));
                while !flying.is_empty() && !random.one_in(4) {
                    let index = random.below(flying.len() as u64) as usize;
                    let (id, effect) = flying.remove(index);
                    let result = match random.below(8) {
                        0 => EffectResult::NotApplied,
                        _ => EffectResult::Applied(receipt(id, &effect)),
                    };
                    steps.push(format!("{id} {}: {result:?}", effect.key));
                    world.settle(id, effect.sequence, &result);
                }
                if random.one_in(10) {
                    steps.push("restart".into());
                    let before: Vec<_> = ids.map(|id| world.wf(id)).into();
                    let clock = world.clock;
                    drop(world);
                    world = World::with(Store::open(&path_of(&directory)).unwrap());
                    world.clock = clock;
                    assert_eq!(before, Vec::from(ids.map(|id| world.wf(id))));
                }
                assert_invariants(&mut world, &ids);
            }
        }));
        let _ = std::fs::remove_dir_all(&directory);
        if let Err(failure) = outcome {
            resume_unwind(failure);
        }
    });
}

fn path_of(directory: &std::path::Path) -> PathBuf {
    directory.join("state.db")
}

fn assert_invariants(world: &mut World, ids: &[&str]) {
    let mut owners: BTreeMap<Line, &str> = BTreeMap::new();
    for id in ids {
        let w = world.wf(id);
        if let Some(candidate) = w.candidate.as_ref().filter(|_| !w.phase.terminal()) {
            let other = owners.insert(candidate.line.clone(), id);
            assert_eq!(other, None, "{:?} has two open workflows", candidate.line);
            let record = &w.ledger.lines[&candidate.line];
            assert_eq!(record.active_workflow.as_deref(), Some(*id));
        }
        let planned = open_effects(&w);
        let stops = |effect: &&Effect| matches!(effect.intent, Intent::Stop { .. });
        assert!(w.holds.is_empty() || engine::claimable(&w).all(|effect| stops(&effect)));
        let mut scope = w.brief.as_ref().map_or_else(Vec::new, |b| b.scope.clone());
        scope.extend(w.granted_scope.clone());
        for effect in planned {
            assert_eq!(effect.binding, w.binding_digest(), "{id} {}", effect.key);
            if let Intent::DispatchAttempt { number, brief, .. } = &effect.intent {
                let failures = brief.failures.iter().flat_map(|check| &check.failures);
                let needed = failures.flat_map(|failure| &failure.repair_paths);
                let findings = brief.findings.iter().map(|id| &w.ledger.findings[id]);
                let mut needed = needed.chain(findings.flat_map(|f| &f.repair_paths));
                assert!(needed.all(|path| in_scope(&scope, path)), "{id} {brief:?}");
                assert!(*number <= w.policy.max_attempts + w.granted_attempts);
            }
        }
        let supplements: BTreeSet<_> = w
            .ledger
            .effects
            .iter()
            .filter_map(|effect| match &effect.intent {
                Intent::DispatchAttempt {
                    number,
                    kind: AttemptKind::Supplement,
                    ..
                } => Some(number),
                _ => None,
            })
            .collect();
        assert!(supplements.len() <= 1, "{id} {supplements:?}");
        if let Some(gate) = &w.gate {
            let used = (Some(gate.binding.clone()), Some(gate.evidence.clone()));
            if used != (w.binding_digest(), w.evidence_digest()) {
                // Another workflow changed the evidence. Nothing starts before the merge read.
                let waits = Hold::Prerequisite(Prerequisite::MergeState);
                assert!(holds(&w).contains(&waits), "{id} has an old Gate");
                assert_eq!(engine::claimable(&w).count(), 0);
            }
        }
        assert!(w.rounds_used <= 3);
    }
}
