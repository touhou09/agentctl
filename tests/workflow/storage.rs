//! Transactions, concurrent callers and restarts. Each test uses its own database file.

use crate::support::*;
use agentctl::access::{Caller, Principal};
use agentctl::store::{Store, StoreError};
use agentctl::workflow::engine;
use agentctl::workflow::model::*;
use agentctl::workflow::rules::{Choice, Rule};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Barrier;

const W: &str = "w1";

struct Files(PathBuf);

impl Files {
    fn new(name: &str) -> Self {
        let name = format!("agentctl-{name}-{}", std::process::id());
        let directory = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&directory).unwrap();
        Self(directory)
    }

    fn database(&self) -> PathBuf {
        self.0.join("state.db")
    }

    fn world(&self) -> World {
        World::with(Store::open(&self.database()).unwrap())
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Drops the process state and opens the same file again.
fn restart(world: World, files: &Files) -> World {
    let clock = world.clock;
    drop(world);
    let mut next = files.world();
    next.clock = clock;
    next
}

fn count(path: &Path, query: &str) -> i64 {
    let connection = Connection::open(path).unwrap();
    connection.query_row(query, [], |row| row.get(0)).unwrap()
}

#[test]
fn an_admission_is_repeated_by_key_and_refused_with_other_arguments() {
    let mut world = World::new();
    let owner = owner();
    let mut admit = |key: &str, admission| world.store.admit(&owner, key, admission, policy());
    let first = admit("key-1", admission(W)).unwrap();
    let again = admit("key-1", admission(W)).unwrap();
    assert_eq!(first.admission, again.admission);
    let other = Admission {
        ticket_id: "DEMO-9".into(),
        ..admission(W)
    };
    assert!(matches!(
        admit("key-1", other),
        Err(StoreError::KeyConflict)
    ));
    assert!(matches!(
        admit("key-2", admission(W)),
        Err(StoreError::Refused(_))
    ));
}

#[test]
fn one_worktree_has_one_owner_until_the_workflow_ends() {
    let mut world = World::new();
    world.admit(W, policy());
    let same_worktree = Admission {
        worktree_id: "worktree-w1".into(),
        ..admission("w2")
    };
    let owner = owner();
    let again = |world: &mut World| {
        let admission = same_worktree.clone();
        world.store.admit(&owner, "key-2", admission, policy())
    };
    assert!(matches!(again(&mut world), Err(StoreError::Owned)));
    world.cancel(W);
    again(&mut world).unwrap();
}

#[test]
fn a_caller_reaches_only_its_own_scope_and_never_the_owner_decisions() {
    let mut world = World::new();
    world.start(W, policy());
    world.candidate(W, 1, &change("head-1", &[ROUTINE]));
    world.pass(W, 10);
    let gate = world.gate(W);
    let principal = |project: &str, caller| Principal {
        name: "caller".into(),
        project_id: project.into(),
        caller,
    };
    let operator = |workflow: &str| Caller::Operator {
        may_admit: false,
        may_write_ticket: false,
        workflows: BTreeSet::from([workflow.to_owned()]),
    };
    let nothing = Observation {
        facts: Vec::new(),
        merge: MergeRead::Open,
    };
    for outsider in [
        principal("demo-project", Caller::External),
        principal("demo-project", operator("w2")),
        principal("other-project", Caller::Owner),
    ] {
        let store = &mut world.store;
        // Equal to the answer for a workflow that does not exist.
        for id in [W, "missing"] {
            let refused = store.observe(&outsider, id, &nothing);
            assert!(matches!(refused, Err(StoreError::NotFound)));
            let refused = store.claim(&outsider, id, &nothing);
            assert!(matches!(refused, Err(StoreError::NotFound)));
            assert!(matches!(
                store.load(&outsider, id),
                Err(StoreError::NotFound)
            ));
        }
        let refused = store.admit(&outsider, "key", admission("w3"), policy());
        assert!(matches!(refused, Err(StoreError::NotPermitted)));
    }
    let worker = principal("demo-project", operator(W));
    let before = world.wf(W);
    for body in [
        Body::GateDecided {
            gate,
            choice: Choice::Approve,
        },
        Body::Owner {
            id: "i".into(),
            instruction: Instruction::GrantAttempts(9),
        },
    ] {
        let observation = Observation {
            facts: vec![fact(1, body)],
            merge: MergeRead::Open,
        };
        let refused = world.store.observe(&worker, W, &observation);
        assert!(matches!(refused, Err(StoreError::NotPermitted)));
    }
    assert_eq!(world.wf(W), before);
    world.store.observe(&worker, W, &nothing).unwrap();
}

#[test]
fn only_one_of_many_concurrent_callers_claims_an_effect() {
    let files = Files::new("claims");
    let mut world = files.world();
    world.admit(W, policy());
    world.tell(W, [Body::BriefAccepted(brief(1))]);
    let callers = 8;
    let barrier = Barrier::new(callers);
    let path = files.database();
    let claimed: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..callers)
            .map(|_| {
                scope.spawn(|| {
                    let mut world = World::with(Store::open(&path).unwrap());
                    barrier.wait();
                    world.claim(W)
                })
            })
            .collect();
        let claims = threads.into_iter().map(|thread| thread.join().unwrap());
        claims.flatten().collect()
    });
    assert_eq!(claimed.len(), 1);
    assert_eq!(claimed[0].key, "attempt:1");
    assert_eq!(count(&path, "SELECT count(*) FROM effect_locks"), 1);
}

#[test]
fn an_effect_for_code_is_not_claimed_without_the_merge_state() {
    let files = Files::new("merge-state");
    let mut world = files.world();
    world.start(W, policy());
    world.candidate(W, 1, &change("head-1", &[ROUTINE]));
    world.pass(W, 10);
    let unreadable = Observation {
        facts: Vec::new(),
        merge: MergeRead::Unknown,
    };
    let owner = owner();
    let claimed = world.store.claim(&owner, W, &unreadable).unwrap();
    assert_eq!(claimed, None);
    assert_eq!(holds(&world.wf(W)), missing(Prerequisite::MergeState));
    assert_eq!(world.planned(W), ["gate:1"], "still planned, not in flight");
    let locks = "SELECT count(*) FROM effect_locks";
    assert_eq!(count(&files.database(), locks), 0);

    // A read that works clears the hold, and the same effect is claimed.
    assert_eq!(world.claim(W).unwrap().key, "gate:1");
    assert!(world.wf(W).holds.is_empty());
    assert_eq!(count(&files.database(), locks), 1);
}

#[test]
fn concurrent_facts_are_all_kept_and_a_duplicate_is_applied_once() {
    let files = Files::new("facts");
    let mut world = files.world();
    world.start(W, policy());
    world.candidate(W, 1, &change("head-1", &[ROUTINE]));
    let before = world.wf(W);
    let passed = world.result_of(W, 10, JobStatus::Passed, good());
    let barrier = Barrier::new(6);
    let path = files.database();
    std::thread::scope(|scope| {
        for version in 1..=6u64 {
            let (path, barrier, passed) = (&path, &barrier, &passed);
            scope.spawn(move || {
                // Not through `World`: it compares the result with the stored value, and another
                // thread can write between the two.
                let mut store = Store::open(path).unwrap();
                barrier.wait();
                let ticket = Body::Ticket {
                    ticket_id: "DEMO-w1".into(),
                    version,
                    column: format!("column {version}"),
                };
                for body in [passed.clone(), ticket] {
                    let observation = Observation {
                        facts: vec![fact(2000, body)],
                        merge: MergeRead::Open,
                    };
                    store.observe(&owner(), W, &observation).unwrap();
                }
            });
        }
    });
    let after = world.wf(W);
    assert_eq!(after.phase, Phase::AwaitingOwner);
    assert_eq!(after.gates_used, 1);
    assert_eq!(after.ledger.facts.len(), before.ledger.facts.len() + 7);
    assert_eq!(after.ticket.unwrap().version, 6);
}

#[test]
fn conflicting_effects_of_two_workflows_run_in_queue_order() {
    let mut world = World::new();
    let owner = owner();
    let mut worlds = Vec::new();
    for (id, number) in [("w1", 1), ("w2", 2)] {
        let admission = Admission {
            ticket_id: "DEMO-shared".into(),
            ..admission(id)
        };
        let store = &mut world.store;
        store.admit(&owner, id, admission, policy()).unwrap();
        world.tell(id, [Body::BriefAccepted(brief(1))]);
        world.run(id);
        world.candidate(id, number, &change(&format!("head-{id}"), &[ROUTINE]));
        world.pass(id, 10);
        world.decide(id, Choice::Approve);
        worlds.push(id);
    }
    for id in worlds {
        let at = world.now();
        let merge = world.merge_at(id, at);
        world.see(id, Vec::new(), merge);
        assert_eq!(world.planned(id), ["ticket"]);
    }
    assert_eq!(world.claim("w2"), None, "w1 is earlier in the queue");
    let first = world.claim("w1").unwrap();
    assert_eq!(world.claim("w2"), None, "w1 holds the lock");
    world.settle("w1", first.sequence, &EffectResult::Unknown);
    assert_eq!(world.claim("w2"), None, "an unknown effect keeps its lock");
    let written = EffectResult::Applied(Receipt::TicketWritten);
    world.settle("w1", first.sequence, &written);
    assert!(world.claim("w2").is_some());
}

/// The simulated authority: it applies a request once and answers a repeated ID the same way.
#[derive(Default)]
struct Authority(Vec<(String, u64)>);

impl Authority {
    fn apply(&mut self, effect: &Effect) -> Receipt {
        let id = (effect.key.clone(), effect.sequence);
        if !self.0.contains(&id) {
            self.0.push(id);
        }
        receipt(W, effect)
    }
}

#[test]
fn a_crash_around_each_step_of_an_effect_never_repeats_it() {
    // The process stops after: the plan, the claim, the application or the record.
    for stop_after in 0..4 {
        let files = Files::new(&format!("crash-{stop_after}"));
        let mut world = files.world();
        let mut authority = Authority::default();
        let owner = owner();
        world.admit(W, policy());
        world.tell(W, [Body::BriefAccepted(brief(1))]);
        let mut claimed = None;
        if stop_after >= 1 {
            claimed = world.claim(W);
        }
        if stop_after >= 2 {
            authority.apply(claimed.as_ref().unwrap());
        }
        if stop_after >= 3 {
            let effect = claimed.as_ref().unwrap();
            let result = EffectResult::Applied(receipt(W, effect));
            world.settle(W, effect.sequence, &result);
        }

        world = restart(world, &files);
        let w = world.store.recover(&owner, W).unwrap();
        let unknown: Vec<_> = w
            .ledger
            .effects
            .iter()
            .filter(|effect| effect.state == EffectState::Unknown)
            .cloned()
            .collect();
        assert_eq!(unknown.len(), usize::from(matches!(stop_after, 1 | 2)));
        for effect in unknown {
            assert_eq!(world.claim(W), None, "never repeated while it is unknown");
            let locks = "SELECT count(*) FROM effect_locks";
            assert_eq!(count(&files.database(), locks), 1);
            let known = authority.0.iter().any(|(key, _)| *key == effect.key);
            let result = if known {
                EffectResult::Applied(receipt(W, &effect))
            } else {
                EffectResult::NotApplied
            };
            world.settle(W, effect.sequence, &result);
        }
        while let Some(effect) = world.claim(W) {
            let result = EffectResult::Applied(authority.apply(&effect));
            world.settle(W, effect.sequence, &result);
        }
        let w = world.wf(W);
        assert_eq!(authority.0.len(), 1, "stopped after step {stop_after}");
        assert_eq!((w.attempts_used, w.dispatches.len()), (1, 1));
        assert!(w.holds.is_empty());
        let locks = "SELECT count(*) FROM effect_locks";
        assert_eq!(count(&files.database(), locks), 0);
    }
}

#[test]
fn a_receipt_is_stored_once_and_another_one_is_refused() {
    let mut world = World::new();
    world.admit(W, policy());
    world.tell(W, [Body::BriefAccepted(brief(1))]);
    let effect = world.claim(W).unwrap();
    let owner = owner();
    let mut settle = |receipt: Receipt| {
        let result = EffectResult::Applied(receipt);
        world.store.settle(&owner, W, effect.sequence, &result)
    };
    assert!(settle(Receipt::TicketWritten).is_err(), "another kind");
    settle(receipt(W, &effect)).unwrap();
    let again = settle(receipt(W, &effect)).unwrap();
    assert!(again.rules.is_empty());
    assert!(settle(Receipt::Stopped).is_err());
    assert_eq!(world.wf(W).dispatches.len(), 1);
}

#[test]
fn a_failure_inside_the_transaction_changes_nothing() {
    for table in ["facts", "effects", "pr_reviews", "evidence"] {
        let files = Files::new(&format!("rollback-{table}"));
        let mut world = files.world();
        world.start(W, policy());
        world.candidate(W, 1, &change("head-1", &[AUTHORITY]));
        let before = world.wf(W);
        let inject = Connection::open(files.database()).unwrap();
        for event in ["INSERT", "UPDATE"] {
            inject
                .execute_batch(&format!(
                    "CREATE TRIGGER fail_{event} BEFORE {event} ON {table}
                     BEGIN SELECT RAISE(ABORT, 'injected'); END;"
                ))
                .unwrap();
        }
        let body = world.result_of(W, 10, JobStatus::Passed, good());
        let observation = Observation {
            facts: vec![fact(2000, body)],
            merge: MergeRead::Open,
        };
        let owner = owner();
        let failed = world.store.observe(&owner, W, &observation);
        assert!(matches!(failed, Err(StoreError::Sqlite(_))), "{table}");
        assert_eq!(world.wf(W), before);

        inject
            .execute_batch("DROP TRIGGER fail_INSERT; DROP TRIGGER fail_UPDATE;")
            .unwrap();
        let mut world = restart(world, &files);
        let decision = world.store.observe(&owner, W, &observation).unwrap();
        assert_eq!(decision.rules, [Rule::R10]);
    }
}

#[test]
fn the_delivery_is_stored_before_any_ticket_write() {
    let files = Files::new("delivery");
    let mut world = files.world();
    world.reviewed_and_approved(W, policy());
    let at = world.now();
    let merge = world.merge_at(W, at);

    // A crash before the commit: the delivery cannot be stored, so no write is planned.
    let path = files.database();
    let inject = Connection::open(&path).unwrap();
    inject
        .execute_batch(
            "CREATE TRIGGER fail BEFORE INSERT ON deliveries
             BEGIN SELECT RAISE(ABORT, 'injected'); END;",
        )
        .unwrap();
    let observation = Observation {
        facts: Vec::new(),
        merge: merge.clone(),
    };
    let owner = owner();
    assert!(world.store.observe(&owner, W, &observation).is_err());
    assert!(world.planned(W).is_empty());
    assert_eq!(world.wf(W).phase, Phase::AwaitingMerge);
    inject.execute_batch("DROP TRIGGER fail;").unwrap();

    // The next sync sees the same merge and stores it once.
    let mut world = restart(world, &files);
    assert_eq!(world.see(W, Vec::new(), merge.clone()).rules, [Rule::R21]);
    let deliveries = "SELECT count(*) FROM deliveries";
    assert_eq!(count(&path, deliveries), 1);
    assert_eq!(world.planned(W), ["ticket"]);

    // A crash after the commit resumes in `Reconciling`. The merge is a duplicate.
    let mut world = restart(world, &files);
    assert_eq!(world.see(W, Vec::new(), merge).rules, []);
    assert_eq!(world.wf(W).phase, Phase::Reconciling);
    let write = world.claim(W).unwrap();
    world.settle(W, write.sequence, &EffectResult::NotApplied);
    assert_eq!(count(&path, deliveries), 1, "a refused write keeps it");
    assert!(world.ever(W, "merge").is_empty());

    let mut no_change = World::new();
    let admission = Admission {
        disposition: Disposition::NoChange,
        ..admission(W)
    };
    let store = &mut no_change.store;
    store.admit(&owner, "key", admission, policy()).unwrap();
    no_change.tell(W, [Body::BriefAccepted(brief(1))]);
    no_change.run(W);
    no_change.candidate(W, 1, &change("head-1", &[ROUTINE]));
    no_change.pass(W, 10);
    no_change.decide(W, Choice::Approve);
    let at = no_change.now();
    let merge = no_change.merge_at(W, at);
    no_change.see(W, Vec::new(), merge);
    assert_eq!(no_change.wf(W).phase, Phase::Completed);
    assert!(no_change.ever(W, "ticket").is_empty());
}

#[test]
fn the_stored_state_is_complete_and_a_replay_gives_the_same_value() {
    let files = Files::new("replay");
    let run = |world: &mut World| {
        world.reviewed_and_approved(W, policy());
        world.pass(W, 11);
        world.review_passes(W, None);
        world.wf(W)
    };
    let mut stored = files.world();
    let first = run(&mut stored);
    let mut stored = restart(stored, &files);
    assert_eq!(stored.wf(W), first, "a restart reads the same value");
    assert_eq!(
        run(&mut World::new()),
        first,
        "the engine has no other input"
    );

    // The pure function itself, without a Store, is repeatable as well.
    let body = stored.result_of(W, 12, JobStatus::Failed, failing(ROUTINE));
    let observation = Observation {
        facts: vec![fact(9000, body)],
        merge: MergeRead::Open,
    };
    let once = engine::decide(&first, &observation);
    let twice = engine::decide(&first, &observation);
    assert_eq!(once.workflow, twice.workflow);
    assert_eq!(once.rules, twice.rules);
}

#[test]
fn one_pr_has_at_most_one_workflow_that_has_not_ended() {
    let mut world = World::new();
    let first = change("head-1", &[ROUTINE]);
    world.start(W, policy());
    world.candidate(W, 1, &first);
    world.start("w2", policy());
    let settled = world.succeeded("w2", "head-1", &[]);
    world.tell("w2", [settled, Body::Source(pr(1, &first))]);
    let w = world.wf("w2");
    assert_eq!((w.phase, &w.candidate), (Phase::Implementing, &None));
    assert!(matches!(holds(&w)[..], [Hold::Conflict { .. }]));
    world.cancel(W);
    let adopted = world.tell(
        "w2",
        [Body::AttemptClosed {
            dispatch: "unrelated".into(),
        }],
    );
    assert!(adopted.rules.contains(&Rule::R4));
    assert!(world.wf("w2").holds.is_empty());
}

#[test]
fn the_schema_protects_counters_floors_findings_and_locks() {
    let files = Files::new("schema");
    let mut world = files.world();
    world.earlier_pr(
        W,
        1,
        &change("head-1", &[MIGRATION]),
        finding("lost rows", MIGRATION),
    );
    let connection = Connection::open(files.database()).unwrap();
    for forbidden in [
        "UPDATE workflows SET rounds_used = 4",
        "UPDATE workflows SET rounds_used = 0",
        "UPDATE workflows SET attempts_used = 0",
        "UPDATE pr_reviews SET reviewer_floor = 1",
        "DELETE FROM pr_reviews",
        "DELETE FROM findings",
        "INSERT INTO effects SELECT NULL, effect_id, workflow_id, 99, state, value FROM effects",
    ] {
        assert!(connection.execute(forbidden, []).is_err(), "{forbidden}");
    }
}

#[test]
fn the_schema_permits_one_open_workflow_per_pr() {
    let files = Files::new("one-owner");
    let mut world = files.world();
    for (id, number) in [(W, 1), ("w2", 2)] {
        world.start(id, policy());
        world.candidate(id, number, &change("head-1", &[ROUTINE]));
    }
    let connection = Connection::open(files.database()).unwrap();
    let take = "UPDATE pr_reviews SET active_workflow = 'w2' WHERE pull_request = '1'";
    let refused = connection.execute(take, []).unwrap_err().to_string();
    assert!(
        refused.contains("another open workflow has the PR"),
        "{refused}"
    );
    world.cancel(W);
    assert_eq!(connection.execute(take, []).unwrap(), 1);
}

#[test]
fn every_recheck_keeps_its_own_answer_row() {
    let files = Files::new("answers");
    let mut world = files.world();
    let raised = finding("class", AUTHORITY);
    world.earlier_pr("w0", 1, &change("head-0", &[AUTHORITY]), raised);
    world.start(W, policy());
    world.candidate(W, 2, &change("head-2", &[AUTHORITY]));
    let answer = || Some(Answer::DoesNotApply("other code".into()));
    world.pass(W, 10);
    world.review_passes(W, answer());
    world.pass(W, 11);
    world.review_passes(W, answer());
    let rows = |recheck: u32| {
        let sql = "SELECT count(*) FROM finding_answers WHERE workflow_id = 'w1' AND recheck = ";
        count(&files.database(), &format!("{sql}{recheck}"))
    };
    assert_eq!((rows(0), rows(1)), (1, 1));
}

#[test]
fn a_corrected_verdict_leaves_no_answer_that_it_does_not_give() {
    let files = Files::new("corrected-answers");
    let mut world = files.world();
    let raised = finding("class", AUTHORITY);
    world.earlier_pr("w0", 1, &change("head-0", &[AUTHORITY]), raised);
    world.start(W, policy());
    world.candidate(W, 2, &change("head-2", &[AUTHORITY]));
    world.pass(W, 10);
    world.run(W);
    let given = Answer::DoesNotApply("other code".into());
    let answered = world.verdict(W, "review-a", Vec::new(), Some(given));
    let silent = world.verdict(W, "review-a", Vec::new(), None);
    world.tell(W, [answered]);
    let rows = "SELECT count(*) FROM finding_answers WHERE workflow_id = 'w1'";
    assert_eq!(count(&files.database(), rows), 1);
    let confirmed = Body::Reconciled(Box::new(fact(1080, silent.clone())));
    world.tell(W, [silent, confirmed]);
    assert_eq!(count(&files.database(), rows), 0);
    let other = "SELECT count(*) FROM finding_answers";
    assert_eq!(count(&files.database(), other), 0, "w0 had no open finding");
}

#[test]
fn the_database_keeps_references_and_no_complete_output() {
    let files = Files::new("content");
    let mut world = files.world();
    world.start(W, policy());
    world.candidate(W, 1, &change("head-1", &[ROUTINE]));
    let marker = "end-of-the-complete-output";
    let mut report = failing(ROUTINE);
    report.failures[0].output = format!("{}{marker}", "x".repeat(5000));
    let failed = world.result_of(W, 10, JobStatus::Failed, report);
    world.tell(W, [failed]);
    drop(world);
    let bytes = std::fs::read(files.database()).unwrap();
    let found = bytes.windows(marker.len()).any(|w| w == marker.as_bytes());
    assert!(!found);
    let logs = "SELECT count(*) FROM evidence WHERE log = 'log-1'";
    assert_eq!(count(&files.database(), logs), 1);
}
