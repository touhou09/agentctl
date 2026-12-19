//! A simulated world: one database, one clock and receipts that always match the request.

use agentctl::access::{Caller, Principal};
use agentctl::store::Store;
use agentctl::workflow::model::*;
use agentctl::workflow::policy::{Pin, ProjectPolicy, ReviewerSlot, Roles, Signal};
use agentctl::workflow::rules::{Choice, Rule};
use std::collections::{BTreeMap, BTreeSet};

pub const ROUTINE: &str = "src/status/a.rs";
pub const AUTHORITY: &str = "src/grants/a.rs";
pub const MIGRATION: &str = "migrations/2.sql";
pub const REPOSITORY: &str = "example/demo";

pub fn set<T: Ord + From<&'static str>>(values: &[&'static str]) -> BTreeSet<T> {
    values.iter().map(|value| T::from(value)).collect()
}

pub fn paths(values: &[&str]) -> BTreeSet<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

pub fn pin(provider: &str, family: Option<&str>) -> Pin {
    Pin {
        provider: provider.into(),
        family: family.map(Into::into),
        model: format!("{provider}-model"),
        effort: "high".into(),
    }
}

pub fn reviewer(slot: &str, provider: &str, family: Option<&str>) -> ReviewerSlot {
    let pin = pin(provider, family);
    ReviewerSlot {
        slot: slot.into(),
        provider: pin.provider,
        family: pin.family,
        model: pin.model,
        effort: pin.effort,
    }
}

/// One required check, `contract`, which also reports the coverage and the contract.
pub fn policy() -> ProjectPolicy {
    let signals = [
        ("src/status/**", Signal::Routine),
        ("src/other/**", Signal::Routine),
        ("tests/**", Signal::Routine),
        ("src/grants/**", Signal::Authority),
        ("migrations/**", Signal::Migration),
        ("scripts/ci.sh", Signal::ChecksChanged),
    ];
    ProjectPolicy {
        project_id: "demo-project".into(),
        roles: Roles {
            implementer: pin("maker", Some("family-1")),
            reviewers: vec![
                reviewer("review-a", "reader", Some("family-2")),
                reviewer("review-b", "critic", Some("family-3")),
            ],
            lead: None,
            research: None,
        },
        review_paths: signals
            .map(|(path, signal)| (path.to_owned(), BTreeSet::from([signal])))
            .into(),
        required_checks: set(&["contract"]),
        contract_check: Some("contract".into()),
        max_attempts: 4,
        check_timeout_minutes: 60,
        request_checks: true,
        allow_paid_api: false,
    }
}

pub fn one_attempt() -> ProjectPolicy {
    ProjectPolicy {
        max_attempts: 1,
        ..policy()
    }
}

pub fn admission(id: &str) -> Admission {
    Admission {
        workflow_id: id.into(),
        project_id: "demo-project".into(),
        repository: Some(REPOSITORY.into()),
        ticket_id: format!("DEMO-{id}"),
        disposition: Disposition::Show("Done".into()),
        runtime_id: "runtime-1".into(),
        worktree_id: format!("worktree-{id}"),
        support: BTreeSet::new(),
        repairs_authorized: true,
    }
}

pub fn brief(revision: u32) -> Brief {
    Brief {
        revision,
        acceptance: BTreeMap::from([("S1".to_owned(), "the status is complete".to_owned())]),
        signals: Some(BTreeSet::new()),
        scope: ["src/**", "tests/**", "migrations/**"]
            .map(String::from)
            .into(),
        follows: None,
    }
}

/// A change with one commit. The head names the commit and its patch.
pub fn change(head: &str, touched: &[&str]) -> Change {
    Change {
        base: "base-1".into(),
        head: head.into(),
        patch: format!("patch-{head}"),
        commits: vec![commit(head, touched)],
        paths: paths(touched),
        features: BTreeSet::new(),
        edited_suites: BTreeSet::new(),
        fixes: BTreeMap::new(),
        comparable: true,
    }
}

pub fn commit(head: &str, touched: &[&str]) -> Commit {
    Commit {
        sha: head.into(),
        patch: format!("commit-{head}"),
        paths: paths(touched),
    }
}

/// The earlier change with one more commit.
pub fn extended(earlier: &Change, head: &str, touched: &[&str]) -> Change {
    let mut next = earlier.clone();
    next.head = head.into();
    next.patch = format!("patch-{head}");
    next.commits.push(commit(head, touched));
    next.paths.extend(paths(touched));
    next
}

pub fn pr(number: u64, change: &Change) -> Candidate {
    Candidate {
        line: Line::Pr(number),
        base_ref: Some("main".into()),
        open: true,
        change: change.clone(),
    }
}

pub fn good() -> Report {
    Report {
        coverage: BTreeMap::from([(
            "S1".to_owned(),
            BTreeMap::from([("status_is_complete".to_owned(), AssertionResult::Passed)]),
        )]),
        contract: Some(Contract::Unchanged),
        ..Report::default()
    }
}

pub fn failing(repair_path: &str) -> Report {
    Report {
        failures: vec![Failure {
            scenario: "S1".into(),
            assertion: "status_is_complete".into(),
            output: "left: 1, right: 2".into(),
            command: "cargo test status_is_complete".into(),
            repair_paths: paths(&[repair_path]),
        }],
        failure_total: 1,
        log: Some("log-1".into()),
        ..good()
    }
}

pub fn finding(class: &str, path: &str) -> RaisedFinding {
    RaisedFinding {
        class: class.into(),
        paths: paths(&[path]),
        features: BTreeSet::new(),
        repair_paths: paths(&[path]),
        prevention_paths: paths(&["tests/prevention.rs"]),
    }
}

pub fn fact(at: u64, body: Body) -> Fact {
    Fact { at: Some(at), body }
}

/// Everything that "same result" compares. The order of the journal can differ.
#[derive(Debug, PartialEq)]
pub struct Result_ {
    phase: Phase,
    binding: Option<String>,
    evidence: Option<String>,
    counters: (u32, u32, u32),
    holds: Vec<Hold>,
    delivery: Option<Delivery>,
    effects: Vec<(Intent, EffectState)>,
}

pub struct World {
    pub store: Store,
    pub owner: Principal,
    pub clock: u64,
}

pub fn owner() -> Principal {
    Principal {
        name: "owner".into(),
        project_id: "demo-project".into(),
        caller: Caller::Owner,
    }
}

impl World {
    pub fn new() -> Self {
        Self::with(Store::open_in_memory().unwrap())
    }

    pub fn with(store: Store) -> Self {
        Self {
            store,
            owner: owner(),
            clock: 1000,
        }
    }

    pub fn now(&mut self) -> u64 {
        self.clock += 10;
        self.clock
    }

    // ------------------------------------------------------------------------- observations

    pub fn see(&mut self, id: &str, facts: Vec<Fact>, merge: MergeRead) -> Decision {
        let observation = Observation { facts, merge };
        let decision = self.store.observe(&self.owner, id, &observation).unwrap();
        trace(&decision.workflow, &decision.rules);
        assert_eq!(
            decision.workflow,
            self.wf(id),
            "the caller gets the stored value"
        );
        decision
    }

    /// Observes facts of now, one by one, while the PR is open.
    pub fn tell(&mut self, id: &str, bodies: impl IntoIterator<Item = Body>) -> Decision {
        let mut rules = Vec::new();
        let mut outcomes = Vec::new();
        let mut last = None;
        for body in bodies {
            let at = self.now();
            let decision = self.see(id, vec![fact(at, body)], MergeRead::Open);
            rules.extend(decision.rules.clone());
            outcomes.extend(decision.outcomes.clone());
            last = Some(decision);
        }
        Decision {
            rules,
            outcomes,
            ..last.unwrap()
        }
    }

    pub fn wf(&mut self, id: &str) -> Workflow {
        self.store.load(&self.owner, id).unwrap()
    }

    // ------------------------------------------------------------------------------ effects

    pub fn claim(&mut self, id: &str) -> Option<Effect> {
        let observation = Observation {
            facts: Vec::new(),
            merge: MergeRead::Open,
        };
        let effect = self.store.claim(&self.owner, id, &observation).unwrap();
        let w = self.wf(id);
        trace(&w, &[]);
        let stored = |effect: &Effect| w.ledger.effects.contains(effect);
        assert!(effect.as_ref().is_none_or(stored), "the claim is stored");
        effect
    }

    pub fn settle(&mut self, id: &str, sequence: u64, result: &EffectResult) -> Decision {
        let store = &mut self.store;
        let decision = store.settle(&self.owner, id, sequence, result).unwrap();
        trace(&decision.workflow, &decision.rules);
        assert_eq!(
            decision.workflow,
            self.wf(id),
            "the caller gets the stored value"
        );
        decision
    }

    /// Claims and applies every effect that is allowed now. Returns their keys.
    pub fn run(&mut self, id: &str) -> Vec<String> {
        let mut done = Vec::new();
        while let Some(effect) = self.claim(id) {
            let result = EffectResult::Applied(receipt(id, &effect));
            self.settle(id, effect.sequence, &result);
            done.push(effect.key);
        }
        done
    }

    /// The keys of the effects that wait for a claim.
    pub fn planned(&mut self, id: &str) -> Vec<String> {
        let effects = self.wf(id).ledger.effects;
        let planned = effects.iter().filter(|e| e.state == EffectState::Planned);
        planned.map(|effect| effect.key.clone()).collect()
    }

    /// The keys of all effects that were ever planned and start with the prefix.
    pub fn ever(&mut self, id: &str, prefix: &str) -> Vec<String> {
        let effects = self.wf(id).ledger.effects;
        let keys = effects.into_iter().map(|effect| effect.key);
        keys.filter(|key| key.starts_with(prefix)).collect()
    }

    pub fn result(&mut self, id: &str) -> Result_ {
        let w = self.wf(id);
        let effects = w.ledger.effects.iter();
        Result_ {
            phase: w.phase,
            binding: w.binding_digest(),
            evidence: w.evidence_digest(),
            counters: (w.attempts_used, w.rounds_used, w.supplements_used),
            holds: w.holds.iter().map(|open| open.hold.clone()).collect(),
            delivery: w.delivery.clone(),
            effects: effects
                .filter(|effect| effect.state != EffectState::Dropped)
                .map(|effect| (effect.intent.clone(), effect.state))
                .collect(),
        }
    }

    // ------------------------------------------------------------------------ the normal path

    pub fn admit(&mut self, id: &str, policy: ProjectPolicy) {
        let key = format!("key-{id}");
        let admitted = self.store.admit(&self.owner, &key, admission(id), policy);
        trace(&admitted.unwrap(), &[]);
    }

    /// Admits a request, accepts the brief and starts the first attempt.
    pub fn start_with(&mut self, id: &str, policy: ProjectPolicy, brief: Brief) {
        self.admit(id, policy);
        self.tell(id, [Body::BriefAccepted(brief)]);
        assert_eq!(self.run(id), ["attempt:1"]);
    }

    pub fn start(&mut self, id: &str, policy: ProjectPolicy) {
        self.start_with(id, policy, brief(1));
    }

    /// The runtime ID of the live attempt.
    pub fn attempt(&mut self, id: &str) -> String {
        let w = self.wf(id);
        let number = w.attempt.unwrap().number;
        let mut found = w.dispatches.into_iter();
        let role = Role::Attempt(number);
        found.find(|dispatch| dispatch.role == role).unwrap().native
    }

    pub fn succeeded(&mut self, id: &str, head: &str, fixes: &[(&str, &str)]) -> Body {
        Body::Settled {
            dispatch: self.attempt(id),
            result: Settlement::Succeeded {
                head: head.into(),
                signals: BTreeSet::new(),
                fixes: fixes
                    .iter()
                    .map(|(id, fix)| ((*id).to_owned(), (*fix).to_owned()))
                    .collect(),
            },
        }
    }

    /// The live attempt settles, and the source shows the open PR at the new head.
    pub fn candidate(&mut self, id: &str, number: u64, change: &Change) -> Decision {
        self.fixed(id, number, change, &[])
    }

    pub fn fixed(
        &mut self,
        id: &str,
        number: u64,
        change: &Change,
        fixes: &[(&str, &str)],
    ) -> Decision {
        let settled = self.succeeded(id, &change.head, fixes);
        let decision = self.tell(id, [settled, Body::Source(pr(number, change))]);
        assert!(decision.rules.contains(&Rule::R4), "{:?}", decision.rules);
        decision
    }

    pub fn subject(&mut self, id: &str) -> Subject {
        self.wf(id).candidate.unwrap().subject()
    }

    /// A result of the check `contract` for the current candidate.
    pub fn result_of(&mut self, id: &str, run: u64, status: JobStatus, report: Report) -> Body {
        let subject = self.subject(id);
        check(&subject, run, status, Some(report))
    }

    pub fn pass(&mut self, id: &str, run: u64) -> Decision {
        self.pass_with(id, run, good())
    }

    pub fn pass_with(&mut self, id: &str, run: u64, report: Report) -> Decision {
        let body = self.result_of(id, run, JobStatus::Passed, report);
        self.tell(id, [body])
    }

    pub fn fail(&mut self, id: &str, run: u64) -> Decision {
        let body = self.result_of(id, run, JobStatus::Failed, failing(ROUTINE));
        self.tell(id, [body])
    }

    /// A verdict on exactly the binding, evidence and findings of the active round.
    pub fn verdict(
        &mut self,
        id: &str,
        slot: &str,
        findings: Vec<RaisedFinding>,
        answer: Option<Answer>,
    ) -> Body {
        let active = self.wf(id).active.unwrap();
        let state = active.slots.iter().find(|state| state.slot == slot);
        Body::ReviewerSettled {
            dispatch: state.unwrap().reviewer.clone().expect("reviewer started"),
            verdict: Some(Verdict {
                binding: active.binding,
                evidence: active.evidence,
                findings,
                answers: active
                    .must_answer
                    .into_iter()
                    .filter_map(|id| Some((id, answer.clone()?)))
                    .collect(),
            }),
        }
    }

    /// Starts every reviewer of the active round and lets all of them pass.
    pub fn review_passes(&mut self, id: &str, answer: Option<Answer>) -> Decision {
        self.run(id);
        let slots = self.slots(id);
        let mut last = None;
        for slot in slots {
            let body = self.verdict(id, &slot, Vec::new(), answer.clone());
            last = Some(self.tell(id, [body]));
        }
        last.unwrap()
    }

    /// The first slot raises the finding. The others pass.
    pub fn review_blocks(&mut self, id: &str, raised: RaisedFinding) -> Decision {
        self.run(id);
        let slots = self.slots(id);
        let mut last = None;
        for (index, slot) in slots.iter().enumerate() {
            let findings = if index == 0 {
                vec![raised.clone()]
            } else {
                Vec::new()
            };
            let body = self.verdict(id, slot, findings, Some(Answer::Fixed));
            last = Some(self.tell(id, [body]));
        }
        last.unwrap()
    }

    pub fn slots(&mut self, id: &str) -> Vec<String> {
        let active = self.wf(id).active.expect("an active round");
        active.slots.into_iter().map(|state| state.slot).collect()
    }

    /// The runtime ID of the open Gate.
    pub fn gate(&mut self, id: &str) -> String {
        self.run(id);
        self.wf(id).gate.unwrap().native.expect("an open Gate")
    }

    pub fn decide(&mut self, id: &str, choice: Choice) -> Decision {
        let gate = self.gate(id);
        self.tell(id, [Body::GateDecided { gate, choice }])
    }

    pub fn instruct(&mut self, id: &str, instruction: Instruction) -> Decision {
        let name = format!("instruction-{}", self.now());
        self.tell(
            id,
            [Body::Owner {
                id: name,
                instruction,
            }],
        )
    }

    /// Stops the workflow and settles whatever is live.
    pub fn cancel(&mut self, id: &str) {
        let stop = format!("stop-{}", self.now());
        self.tell(id, [Body::Stop { id: stop }]);
        self.run(id);
        for dispatch in self.wf(id).dispatches {
            if !dispatch.settled {
                let dispatch = dispatch.native;
                let result = Settlement::Fenced;
                self.tell(id, [Body::Settled { dispatch, result }]);
            }
        }
        assert_eq!(self.wf(id).phase, Phase::Cancelled);
    }

    /// The merge of exactly the current candidate.
    pub fn merge_at(&mut self, id: &str, at: u64) -> MergeRead {
        let subject = self.subject(id);
        let Line::Pr(pull_request) = subject.line else {
            panic!("not a PR");
        };
        MergeRead::Merged(Merge {
            repository: REPOSITORY.into(),
            pull_request,
            base: subject.base,
            head: subject.head,
            commit: format!("merge-of-{pull_request}"),
            at,
        })
    }

    /// `AwaitingMerge` after one passed review round with one slot.
    pub fn reviewed_and_approved(&mut self, id: &str, policy: ProjectPolicy) {
        self.start(id, policy);
        self.candidate(id, 1, &change("head-1", &[AUTHORITY]));
        self.pass(id, 10);
        self.review_passes(id, None);
        self.decide(id, Choice::Approve);
        assert_eq!(self.wf(id).phase, Phase::AwaitingMerge);
    }

    /// An ended workflow on `number` whose only round left one open blocking finding.
    pub fn earlier_pr(&mut self, id: &str, number: u64, change: &Change, raised: RaisedFinding) {
        self.start(id, one_attempt());
        self.candidate(id, number, change);
        self.pass(id, 10);
        self.review_blocks(id, raised);
        self.cancel(id);
    }

    /// The ID of the only finding that the workflow raised.
    pub fn raised_by(&mut self, id: &str) -> String {
        let findings = self.wf(id).ledger.findings;
        let mut own = findings.into_values().filter(|f| f.workflow == id);
        own.next().expect("a finding").id
    }
}

pub fn check(subject: &Subject, run: u64, status: JobStatus, report: Option<Report>) -> Body {
    Body::Check(CheckFact {
        subject: subject.clone(),
        check: "contract".into(),
        run,
        attempt: 1,
        job: "job-1".into(),
        status,
        report,
    })
}

pub fn receipt(id: &str, effect: &Effect) -> Receipt {
    let native = format!("native-{id}-{}", effect.sequence);
    let (pin, worktree) = match &effect.intent {
        Intent::DispatchAttempt { pin, worktree, .. } => (pin, Some(worktree.clone())),
        Intent::DispatchReviewer { pin, .. } | Intent::DispatchSupport { pin, .. } => (pin, None),
        Intent::RequestGate(_) => return Receipt::GateOpened { native },
        Intent::RequestCheck { .. } => return Receipt::CheckRequested,
        Intent::Stop { .. } => return Receipt::Stopped,
        Intent::WriteTicket { .. } => return Receipt::TicketWritten,
    };
    Receipt::Dispatched {
        session: format!("session-of-{native}"),
        native,
        effective: Effective {
            provider: Some(pin.provider.clone()),
            model: Some(pin.model.clone()),
            effort: Some(pin.effort.clone()),
            worktree,
        },
    }
}

pub fn holds(workflow: &Workflow) -> Vec<Hold> {
    workflow
        .holds
        .iter()
        .map(|open| open.hold.clone())
        .collect()
}

pub fn missing(item: Prerequisite) -> Vec<Hold> {
    vec![Hold::Prerequisite(item)]
}

/// The session of one reviewer dispatch.
pub fn reviewer_session(dispatch: &str) -> Principal {
    Principal {
        name: "reviewer".into(),
        project_id: "demo-project".into(),
        caller: Caller::Reviewer {
            dispatch: dispatch.into(),
        },
    }
}

/// An assigned operator or worker without any extra authority.
pub fn operator(workflows: &[&str]) -> Principal {
    Principal {
        name: "worker".into(),
        project_id: "demo-project".into(),
        caller: Caller::Operator {
            may_admit: false,
            may_write_ticket: false,
            workflows: paths(workflows),
        },
    }
}

impl World {
    pub fn withdraw_as(&mut self, principal: &Principal, finding: &str) -> bool {
        let at = Some(self.now());
        let withdrawn = self.store.withdraw(principal, finding, "a reason", at);
        withdrawn.is_ok()
    }
}

/// A small generator, so that a seed always gives the same sequence.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    pub fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 8) % limit
    }

    pub fn one_in(&mut self, n: u64) -> bool {
        self.below(n) == 0
    }

    pub fn pick<'a, T>(&mut self, values: &'a [T]) -> &'a T {
        &values[self.below(values.len() as u64) as usize]
    }
}

/// Tells `traceability.rs` what the engine did in this test: one line per call with the test,
/// the workflow, the rules that ran and the open holds.
pub fn trace(workflow: &Workflow, rules: &[Rule]) {
    let Some(path) = std::env::var_os("AGENTCTL_TRACE") else {
        return;
    };
    let thread = std::thread::current();
    let rules: Vec<_> = rules.iter().map(|rule| format!("{rule:?}")).collect();
    let holds: Vec<_> = holds(workflow).iter().map(hold_name).collect();
    let (id, test) = (&workflow.admission.workflow_id, thread.name().unwrap());
    let line = format!("{test}\t{id}\t{}\t{}\n", rules.join(","), holds.join(","));
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    std::io::Write::write_all(&mut file, line.as_bytes()).unwrap();
}

/// The name of a hold in the architecture, for example `attempt_failed`.
fn hold_name(hold: &Hold) -> String {
    let mut name = String::new();
    for letter in format!("{hold:?}").chars() {
        if !letter.is_ascii_alphabetic() {
            break;
        }
        if letter.is_ascii_uppercase() && !name.is_empty() {
            name.push('_');
        }
        name.push(letter.to_ascii_lowercase());
    }
    name
}
