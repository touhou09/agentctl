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
use std::sync::atomic::{AtomicU64, Ordering};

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

/// A database on disk, so that a property can also read the stored rows.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("agentctl-{name}-{}-{number}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&directory).unwrap();
        Self(directory)
    }

    fn world(&self) -> World {
        World::with(Store::open(&path_of(&self.0)).unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn corrected(at: u64, inner: Fact) -> Fact {
    fact(at, Body::Reconciled(Box::new(inner)))
}

/// One step of another workflow or of the approved one, in a generated order.
enum Step {
    Facts(&'static str, Vec<Fact>),
    Receipt(&'static str, Box<Effect>),
}

/// I1, I2, I3 and I9 over three workflows. w1 has the merge, w2 reviews a change that shares its
/// path, and w1 follows the PR of w3. The model: the merge counts exactly if the latest date of
/// the approval is before it, and the earliest date of each voiding fact is after it. A finding
/// counts from the verdict that raised it, whatever the other slots and the receipts do.
#[test]
fn a_merge_is_judged_by_the_dates_of_every_workflow() {
    const MERGED: u64 = 2000;
    let mut judged = [0, 0];
    let results = std::cell::RefCell::new(&mut judged);
    check_seeds("merge-others", 400, |random, steps| {
        let mut world = World::new();
        let follows = random.one_in(3);
        let mut accepted_brief = brief(1);
        if follows {
            world.start("w3", policy());
            world.candidate("w3", 3, &change("head-3", &["src/other/b.rs"]));
            world.pass("w3", 10);
            accepted_brief.follows = Some(Follows {
                line: Line::Pr(3),
                risks: BTreeMap::new(),
            });
        }
        world.start_with(W, policy(), accepted_brief);
        world.candidate(W, 1, &change("head-1", &[ROUTINE]));
        world.pass(W, 10);
        let gate = world.gate(W);
        let merge = world.merge_at(W, MERGED);

        // Most dates are after the merge. Otherwise almost no sequence is accepted.
        let date = |random: &mut Random| match random.below(14) {
            0 => None,
            1 => Some(MERGED),
            2..=3 => Some(1300 + random.below(600)),
            _ => Some(2100 + random.below(800)),
        };
        // `None` is the earliest date of a voiding fact and the latest one of an approval.
        let mut void: Vec<Option<u64>> = Vec::new();
        let mut approved: Vec<Option<u64>> = vec![Some(1200)];

        let mut slots: Vec<Vec<Step>> = Vec::new();
        world.start("w2", policy());
        let path = *random.pick(&[MIGRATION, AUTHORITY]);
        world.candidate("w2", 2, &change("head-2", &[path, ROUTINE]));
        let checked = world.result_of("w2", 10, JobStatus::Passed, good());
        world.see("w2", vec![fact(1100, checked.clone())], MergeRead::Open);
        while let Some(effect) = world.claim("w2") {
            let active = world.wf("w2").active.unwrap();
            let verdict = |blocks: bool| Body::ReviewerSettled {
                dispatch: format!("native-w2-{}", effect.sequence),
                verdict: Some(Verdict {
                    binding: active.binding.clone(),
                    evidence: active.evidence.clone(),
                    findings: if blocks {
                        vec![finding(&format!("class-{}", effect.sequence), ROUTINE)]
                    } else {
                        Vec::new()
                    },
                    answers: BTreeMap::new(),
                }),
            };
            let blocks = random.one_in(3);
            let at = date(random);
            let mut own = vec![Step::Facts(
                "w2",
                vec![Fact {
                    at,
                    body: verdict(blocks),
                }],
            )];
            if blocks {
                void.push(at);
            }
            if random.one_in(3) {
                // The source gave the other value for the same event. The finding that one of
                // them raised stays until its reviewer withdraws it.
                let inner = Fact {
                    at,
                    body: verdict(!blocks),
                };
                own.push(Step::Facts("w2", vec![inner.clone()]));
                own.push(Step::Facts("w2", vec![corrected(2950, inner)]));
                void.push(at);
            } else if random.one_in(5) {
                // The same verdict is read again with another date.
                let again = date(random);
                own.push(Step::Facts(
                    "w2",
                    vec![Fact {
                        at: again,
                        body: verdict(blocks),
                    }],
                ));
                if blocks {
                    void.push(again);
                }
            }
            let place = random.below(own.len() as u64 + 1) as usize;
            own.insert(place, Step::Receipt("w2", Box::new(effect)));
            slots.push(own);
        }

        // The own facts of w1. The approval is known at the latest together with the merge.
        let mut own = Vec::new();
        let approve = |at| Fact {
            at,
            body: Body::GateDecided {
                gate: gate.clone(),
                choice: Choice::Approve,
            },
        };
        if random.one_in(4) {
            let at = date(random);
            let mut revoked = vec![at];
            if random.one_in(3) {
                revoked.push(date(random));
            }
            for at in revoked {
                let gate = gate.clone();
                let body = Body::GateRevoked { gate };
                own.push(Step::Facts(W, vec![Fact { at, body }]));
                void.push(at);
            }
        }
        if random.one_in(4) {
            let at = date(random);
            let body = world.result_of(W, 11, JobStatus::Passed, good());
            own.push(Step::Facts(W, vec![Fact { at, body }]));
            void.push(at);
        }
        slots.push(own);

        // Merge the steps at random. Each group keeps its order.
        let mut order = Vec::new();
        while !slots.is_empty() {
            let index = random.below(slots.len() as u64) as usize;
            if slots[index].is_empty() {
                slots.remove(index);
            } else {
                order.push(slots[index].remove(0));
            }
        }
        let late = random.below(order.len() as u64 + 1) as usize;
        let discovered = late + random.below((order.len() - late) as u64 + 1) as usize;
        let mut merge_read = false;
        let mut approval_read = false;
        for (index, step) in order.into_iter().enumerate() {
            let read_for = |id: &str, random: &mut Random, known: bool| {
                if id != W {
                    MergeRead::Open
                } else if known {
                    merge.clone()
                } else {
                    (*random.pick(&[MergeRead::Open, MergeRead::Unknown])).clone()
                }
            };
            if index >= late && !approval_read {
                approval_read = true;
                let read = read_for(W, random, false);
                steps.push(format!("approval at 1200 with {read:?}"));
                world.see(W, vec![approve(Some(1200))], read);
            }
            if index >= discovered && !merge_read && random.one_in(2) {
                merge_read = true;
                steps.push("the merge is read".into());
                world.see(W, Vec::new(), merge.clone());
            }
            match step {
                Step::Facts(id, mut facts) => {
                    if id == "w2" && random.one_in(4) {
                        // An old fact comes again in the same read.
                        facts.insert(0, fact(1100, checked.clone()));
                    }
                    let read = read_for(id, random, merge_read);
                    steps.push(format!("{id} {facts:?} with {read:?}"));
                    world.see(id, facts, read);
                }
                Step::Receipt(id, effect) => {
                    steps.push(format!("{id} receipt {}", effect.key));
                    let applied = EffectResult::Applied(receipt(id, &effect));
                    world.settle(id, effect.sequence, &applied);
                }
            }
        }
        let mut last = Vec::new();
        if !approval_read {
            last.push(approve(Some(1200)));
        } else if random.one_in(8) {
            let at = date(random);
            steps.push(format!("the approval is read again with {at:?}"));
            approved.push(at);
            last.push(approve(at));
        }
        world.see(W, last, merge.clone());
        world.see(W, Vec::new(), merge);

        let before = |at: &Option<u64>| at.is_some_and(|at| at < MERGED);
        let after = |at: &Option<u64>| at.is_some_and(|at| at > MERGED);
        let accepted = approved.iter().all(before) && void.iter().all(after);
        steps.push(format!("approved {approved:?} void {void:?}"));
        results.borrow_mut()[usize::from(accepted)] += 1;
        for lost in [false, true] {
            if lost && follows {
                // agentctl loses an effect now, so this cannot be earlier than the merge.
                let Some(effect) = world.claim("w3") else {
                    break;
                };
                steps.push("w3 loses the result of its effect".into());
                if random.one_in(2) {
                    world.store.recover(&owner(), "w3").unwrap();
                } else {
                    world.settle("w3", effect.sequence, &EffectResult::Unknown);
                }
            }
            let w = world.wf(W);
            assert_eq!(!unaccepted(&w), accepted, "{:?} {:?}", w.phase, w.holds);
            let keys: Vec<_> = open_effects(&w).iter().map(|e| e.key.clone()).collect();
            if accepted {
                assert_eq!((w.phase, holds(&w)), (Phase::Reconciling, Vec::new()));
                assert_eq!(keys, ["ticket"]);
            } else {
                assert!(keys.is_empty(), "{keys:?}");
            }
        }
    });
    let one_seed = number("AGENTCTL_SEED").is_some();
    assert!(
        one_seed || judged.iter().all(|count| *count > 50),
        "{judged:?}"
    );
}

/// What the model knows about the reviewer of one slot.
struct Given {
    slot: String,
    /// The answer to the earlier finding in the last value of the source.
    answer: Option<Answer>,
}

/// I2, I3, I9, I13 and I15. Each slot gives a verdict, sometimes a corrected one, before or after
/// its receipt and before or after the other slot. A silent reviewer is replaced, and its source
/// can correct the silence later. The model: every finding of a given value is stored, the
/// answers are exactly those of the last values, and a stored finding never leads to a pass.
#[test]
fn a_verdict_counts_the_same_in_every_order_of_receipts_and_corrections() {
    let mut ends = [0, 0, 0];
    let counted = std::cell::RefCell::new(&mut ends);
    check_seeds("verdict-order", 250, |random, steps| {
        let scratch = Scratch::new("verdicts");
        let mut world = scratch.world();
        let path = *random.pick(&[MIGRATION, AUTHORITY]);
        world.earlier_pr(
            "w0",
            2,
            &change("head-0", &[path]),
            finding("earlier", path),
        );
        let earlier = world.raised_by("w0");
        world.start(W, policy());
        world.candidate(W, 1, &change("head-1", &[path]));
        let used = random.below(3);
        for run in 0..=used {
            // Each new result supersedes the open round.
            world.pass(W, 10 + run);
        }
        let round = used + 1;
        let active = world.wf(W).active.unwrap();
        let mut raised = BTreeSet::from(["earlier".to_owned()]);
        let mut given: Vec<Given> = Vec::new();
        let mut groups: Vec<Vec<Step>> = Vec::new();
        let mut silent: Vec<(String, Effect, usize)> = Vec::new();
        let mut changed = false;

        let verdict = |effect: &Effect, class: Option<&str>, answer: &Option<Answer>| {
            let answers = answer.iter().map(|given| (earlier.clone(), given.clone()));
            Body::ReviewerSettled {
                dispatch: format!("native-{W}-{}", effect.sequence),
                verdict: Some(Verdict {
                    binding: active.binding.clone(),
                    evidence: active.evidence.clone(),
                    findings: class.iter().map(|class| finding(class, path)).collect(),
                    answers: answers.collect(),
                }),
            }
        };
        let resolves = Some(Answer::DoesNotApply("other lines".into()));
        let other = Some(Answer::DoesNotApply("another reason".into()));
        while let Some(effect) = world.claim(W) {
            let Intent::DispatchReviewer { slot, .. } = effect.intent.clone() else {
                unreachable!()
            };
            let mut own = Vec::new();
            if random.one_in(4) {
                // The reviewer ends without a verdict. It is replaced below.
                let silence = Body::ReviewerSettled {
                    dispatch: format!("native-{W}-{}", effect.sequence),
                    verdict: None,
                };
                own.push(Step::Facts(W, vec![fact(1500, silence)]));
                silent.push((slot, effect.clone(), groups.len()));
            } else {
                let class = format!("class-{slot}");
                let blocks = random.one_in(4);
                let first = blocks.then_some(class.as_str());
                let mut answer = resolves.clone();
                own.push(Step::Facts(
                    W,
                    vec![fact(1500, verdict(&effect, first, &answer))],
                ));
                if blocks {
                    raised.insert(class.clone());
                }
                if random.one_in(2) {
                    changed = true;
                    let blocks = !blocks && random.one_in(2);
                    let second = blocks.then_some(class.as_str());
                    answer = (*random.pick(&[&other, &other, &None])).clone();
                    let inner = fact(1500, verdict(&effect, second, &answer));
                    own.push(Step::Facts(W, vec![inner.clone()]));
                    own.push(Step::Facts(W, vec![corrected(1600, inner)]));
                    if blocks {
                        raised.insert(class);
                    }
                }
                given.push(Given { slot, answer });
            }
            let place = random.below(own.len() as u64 + 1) as usize;
            own.insert(place, Step::Receipt(W, Box::new(effect)));
            groups.push(own);
        }
        let mut order = Vec::new();
        while !groups.iter().all(Vec::is_empty) {
            let index = random.below(groups.len() as u64) as usize;
            if !groups[index].is_empty() {
                order.push(groups[index].remove(0));
            }
        }
        let play = |world: &mut World, steps: &mut Vec<String>, step: Step| match step {
            Step::Facts(id, facts) => {
                steps.push(format!("{facts:?}"));
                world.see(id, facts, MergeRead::Open);
            }
            Step::Receipt(id, effect) => {
                steps.push(format!("receipt {}", effect.key));
                let applied = EffectResult::Applied(receipt(id, &effect));
                world.settle(id, effect.sequence, &applied);
            }
        };
        for step in order {
            play(&mut world, steps, step);
        }
        let mut complete = true;
        for (slot, effect, _) in silent {
            let names = ["critic", "reader"];
            let family = |name| {
                if name == "critic" {
                    "family-3"
                } else {
                    "family-2"
                }
            };
            for name in names {
                let pin = pin(name, Some(family(name)));
                let slot = slot.clone();
                world.tell(W, [Body::ReplaceReviewer { slot, pin }]);
            }
            let claimed = world.claim(W);
            complete &= claimed.is_some();
            // If the other slot blocks, the round is closed and needs no second reviewer.
            let reviews =
                |effect: &Effect| matches!(effect.intent, Intent::DispatchReviewer { .. });
            let claimed = claimed.filter(reviews);
            let mut late = Vec::new();
            if random.one_in(2) {
                let class = format!("late-{slot}");
                let inner = fact(1500, verdict(&effect, Some(&class), &resolves));
                late.push(Step::Facts(W, vec![inner.clone()]));
                late.push(Step::Facts(W, vec![corrected(1600, inner)]));
                raised.insert(class);
                changed = true;
                if claimed.is_none() {
                    let (slot, answer) = (slot.clone(), resolves.clone());
                    given.push(Given { slot, answer });
                }
            }
            if let Some(next) = claimed {
                let passed = fact(1700, verdict(&next, None, &resolves));
                let place = random.below(2) as usize * late.len();
                late.insert(place, Step::Facts(W, vec![passed]));
                let place = random.below(late.len() as u64 + 1) as usize;
                late.insert(place, Step::Receipt(W, Box::new(next)));
                let answer = resolves.clone();
                given.push(Given { slot, answer });
            }
            for step in late {
                play(&mut world, steps, step);
            }
        }
        world.see(W, Vec::new(), MergeRead::Open);

        let w = world.wf(W);
        let stored = w.ledger.findings.values().map(|f| f.class.clone());
        assert_eq!(stored.collect::<BTreeSet<_>>(), raised);
        let own = raised.len() > 1;
        let unanswered = given.iter().any(|given| given.answer.is_none());
        match &w.gate {
            Some(gate) if gate.purpose == Purpose::Accept => {
                counted.borrow_mut()[0] += 1;
                assert_eq!(gate.outcome, ReviewOutcome::Passed);
                assert!(!own && !unanswered && complete, "{raised:?}");
            }
            Some(gate) => {
                counted.borrow_mut()[1] += 1;
                // Rules 11 and 14: `blocked` names an unresolved finding.
                let expected = if own || unanswered {
                    ReviewOutcome::Blocked
                } else {
                    ReviewOutcome::Exhausted
                };
                assert_eq!((w.rounds_used, gate.outcome), (3, expected));
                assert!(own || unanswered || changed);
            }
            None if own && round < 3 => {
                counted.borrow_mut()[2] += 1;
                let waits = w.active.as_ref().is_some_and(|round| !round.closed);
                assert!(w.phase == Phase::Implementing || waits, "{:?}", w.phase);
            }
            None => assert!(own || unanswered || changed || !complete),
        }

        // The rows of the round are the last values, and nothing else.
        let history = w.rounds[round as usize - 1].history.len();
        if history > 0 && complete {
            let expected: BTreeSet<_> = given
                .iter()
                .filter_map(|given| {
                    let answer = serde_json::to_string(given.answer.as_ref()?).unwrap();
                    Some((given.slot.clone(), answer))
                })
                .collect();
            let connection = rusqlite::Connection::open(path_of(&scratch.0)).unwrap();
            let mut rows = connection
                .prepare(
                    "SELECT slot, answer FROM finding_answers
                     WHERE workflow_id = 'w1' AND round = ?1 AND recheck = 0",
                )
                .unwrap();
            let rows = rows
                .query_map([round], |row| Ok((row.get(0)?, row.get(1)?)))
                .unwrap();
            let rows: BTreeSet<(String, String)> = rows.map(Result::unwrap).collect();
            assert_eq!(rows, expected);
        }
    });
    let one_seed = number("AGENTCTL_SEED").is_some();
    assert!(one_seed || ends.iter().all(|count| *count > 10), "{ends:?}");
}

/// I7, I12 and I16. A repair or a supplement is planned, and the sources change before it starts.
/// The model keeps the last head and the last result of it. An attempt can start only if this
/// result still asks for it and no change of another party is open.
#[test]
fn a_planned_attempt_starts_only_for_the_current_head_and_its_last_result() {
    let mut starts = [0, 0, 0];
    let counted = std::cell::RefCell::new(&mut starts);
    check_seeds("stale-attempt", 300, |random, steps| {
        #[derive(Clone, Copy, Debug, PartialEq)]
        enum Last {
            Nothing,
            Failed(u64),
            Incomplete,
            Passed,
        }
        let mut world = World::new();
        world.start(W, policy());
        let version = |head: u64, base: u64| {
            let mut next = change(&format!("head-{head}"), &[ROUTINE]);
            next.base = format!("base-{base}");
            pr(1, &next)
        };
        let settled = world.succeeded(W, "head-1", &[]);
        let only_after = random.one_in(2);
        let read = if only_after {
            let dispatch = world.attempt(W);
            let found = Some(version(1, 1));
            Body::SourceAfterSettlement { dispatch, found }
        } else {
            Body::Source(version(1, 1))
        };
        world.tell(W, [settled, read]);
        steps.push(format!("head-1, only after the settlement: {only_after}"));

        let (mut head, mut base) = (1, 1);
        let mut results: BTreeMap<(u64, u64), Last> = BTreeMap::new();
        let mut run = 10;
        for step in 0..1 + random.below(6) {
            let kind = if step == 0 {
                random.below(2)
            } else {
                random.below(7)
            };
            run += 1;
            let body = match kind {
                0 => {
                    results.insert((head, base), Last::Failed(run));
                    world_check(&version(head, base), run, JobStatus::Failed, false)
                }
                1 => {
                    results.insert((head, base), Last::Incomplete);
                    world_check(&version(head, base), run, JobStatus::Passed, true)
                }
                2 => {
                    results.insert((head, base), Last::Passed);
                    world_check(&version(head, base), run, JobStatus::Passed, false)
                }
                3 => {
                    base = 3 - base;
                    Body::Source(version(head, base))
                }
                4 | 5 => {
                    head = 1 + random.below(3);
                    Body::Source(version(head, base))
                }
                _ => {
                    let open = holds(&world.wf(W)).into_iter();
                    let mut open = open.filter_map(|hold| match hold {
                        Hold::ForeignChange { change } => Some(change),
                        _ => None,
                    });
                    let Some(change) = open.next() else {
                        continue;
                    };
                    Body::ForeignChangeAccepted { change }
                }
            };
            steps.push(format!("{body:?}"));
            let read = (*random.pick(&[MergeRead::Open, MergeRead::Unknown])).clone();
            let at = world.now();
            world.see(W, vec![fact(at, body)], read);
        }

        let claimed = world.claim(W);
        let w = world.wf(W);
        let current = w.candidate.as_ref().unwrap();
        let now = version(head, base);
        assert_eq!(
            current.subject(),
            now.subject(),
            "the work has the last head"
        );
        let foreign = holds(&w)
            .iter()
            .any(|hold| matches!(hold, Hold::ForeignChange { .. }));
        let last = *results.get(&(head, base)).unwrap_or(&Last::Nothing);
        steps.push(format!(
            "last {last:?} foreign {foreign} claimed {claimed:?}"
        ));
        if foreign {
            assert_eq!(claimed, None);
            return;
        }
        let Some(effect) = claimed else {
            assert!(matches!(last, Last::Nothing), "{last:?} {:?}", w.holds);
            return;
        };
        match (&effect.intent, last) {
            (
                Intent::DispatchAttempt {
                    number,
                    kind,
                    brief,
                    ..
                },
                Last::Failed(_) | Last::Incomplete,
            ) => {
                counted.borrow_mut()[0] += 1;
                let failed = matches!(last, Last::Failed(_));
                let wanted = if failed {
                    AttemptKind::Repair
                } else {
                    AttemptKind::Supplement
                };
                // Nothing started since the first attempt, so the next one is the second.
                assert_eq!((*kind, *number, w.attempts_used), (wanted, 2, 2));
                let logs = brief
                    .failures
                    .iter()
                    .map(|check| check.log.clone().unwrap());
                let expected = match last {
                    Last::Failed(run) => vec![format!("log-of-{run}")],
                    _ => Vec::new(),
                };
                assert_eq!(logs.collect::<Vec<_>>(), expected);
                if failed {
                    return;
                }
                // The supplement ends in every way, and the source is read in either form.
                let sequence = effect.sequence;
                let applied = EffectResult::Applied(receipt(W, &effect));
                world.settle(W, sequence, &applied);
                let dispatch = world.attempt(W);
                let left = 1 + random.below(4);
                let result = if random.one_in(2) {
                    world.succeeded(W, &format!("head-{}", 1 + random.below(4)), &[])
                } else {
                    let (dispatch, result) = (dispatch.clone(), Settlement::Failed);
                    Body::Settled { dispatch, result }
                };
                let read = if random.one_in(2) {
                    let dispatch = dispatch.clone();
                    let found = Some(version(left, base));
                    Body::SourceAfterSettlement { dispatch, found }
                } else {
                    Body::Source(version(left, base))
                };
                steps.push(format!("{result:?} {read:?} closed"));
                world.tell(W, [result, read, Body::AttemptClosed { dispatch }]);
                let w = world.wf(W);
                if w.phase == Phase::Verifying {
                    counted.borrow_mut()[1] += 1;
                    assert_eq!(w.candidate.unwrap().change.head, format!("head-{left}"));
                }
                assert!(w.supplements_used == 1);
            }
            (Intent::RequestGate(_), Last::Passed) => counted.borrow_mut()[2] += 1,
            other => panic!("{other:?}"),
        }
    });
    let one_seed = number("AGENTCTL_SEED").is_some();
    assert!(
        one_seed || starts.iter().all(|count| *count > 10),
        "{starts:?}"
    );
}

fn world_check(candidate: &Candidate, run: u64, status: JobStatus, incomplete: bool) -> Body {
    let mut report = match status {
        JobStatus::Failed => failing(ROUTINE),
        _ => good(),
    };
    report.log = Some(format!("log-of-{run}"));
    if incomplete {
        report.contract = Some(Contract::Incomplete {
            missing: vec!["exit codes".into()],
        });
    }
    check(&candidate.subject(), run, status, Some(report))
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
                assert_holds_stop_claims(&directory, &mut world, &ids);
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

/// Asks the Store itself, on a copy, because a claim can change the workflow.
fn assert_holds_stop_claims(directory: &std::path::Path, world: &mut World, ids: &[&str]) {
    let held: Vec<_> = ids
        .iter()
        .filter(|id| !world.wf(id).holds.is_empty())
        .collect();
    if held.is_empty() {
        return;
    }
    let copy = directory.join("copy.db");
    let source = rusqlite::Connection::open(path_of(directory)).unwrap();
    let _ = std::fs::remove_file(&copy);
    let path = copy.to_str().unwrap();
    source.execute("VACUUM INTO ?1", [path]).unwrap();
    let mut copy = Store::open(&copy).unwrap();
    for id in held {
        let nothing_new = Observation {
            facts: Vec::new(),
            merge: MergeRead::Unknown,
        };
        let claimed = copy.claim(&owner(), id, &nothing_new).unwrap();
        let stops = |effect: &Effect| matches!(effect.intent, Intent::Stop { .. });
        assert!(claimed.as_ref().is_none_or(stops), "{id} {claimed:?}");
    }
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
