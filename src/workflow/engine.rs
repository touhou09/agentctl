//! The transition engine. It performs no IO and reads no clock.
//!
//! [`decide`] applies one observation to a workflow value. Facts only change the stored
//! evidence. The phase rules then judge that evidence until none of them matches. At the end
//! the engine compares the effects that the phase needs with the planned ones.

use super::model::*;
use super::policy::{Pin, ProjectPolicy, valid_pattern};
use super::review::{MAX_OUTPUT, distinct_families};
use super::rules::{AttemptView, Checks, Choice, Purpose, Rule, View, matching};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Refused(pub &'static str);

/// Rule 1. The ledger holds the PR history and the findings of the repository.
pub fn admit(
    admission: Admission,
    policy: ProjectPolicy,
    ledger: Ledger,
) -> Result<Decision, Refused> {
    let identified = [
        &admission.workflow_id,
        &admission.project_id,
        &admission.ticket_id,
        &admission.runtime_id,
        &admission.worktree_id,
    ]
    .iter()
    .all(|id| !id.is_empty());
    let valid =
        identified && policy.validate().is_ok() && policy.project_id == admission.project_id;
    if matching(&View::Admission { valid }) != [Rule::R1] {
        return Err(Refused("the request or its policy is not valid"));
    }
    let workflow = Workflow {
        admission,
        policy,
        version: 0,
        phase: Phase::Planning,
        brief: None,
        granted_scope: Vec::new(),
        granted_attempts: 0,
        attempts_used: 0,
        rounds_used: 0,
        supplements_used: 0,
        attempt: None,
        previous_attempt: None,
        added_signals: BTreeSet::new(),
        dispatches: Vec::new(),
        observed: None,
        chains: BTreeMap::new(),
        candidate: None,
        past_subjects: BTreeSet::new(),
        checks: BTreeMap::new(),
        no_run: BTreeSet::new(),
        pending: Vec::new(),
        claimed_fixes: BTreeMap::new(),
        resolved: BTreeMap::new(),
        review: None,
        rounds: Vec::new(),
        active: None,
        gate: None,
        gates_used: 0,
        past_gates: BTreeSet::new(),
        offers: Vec::new(),
        approvals: Vec::new(),
        merge: None,
        delivery: None,
        ticket: None,
        follow_ups: Vec::new(),
        holds: Vec::new(),
        ledger,
    };
    let mut engine = Engine::new(&workflow, false);
    engine.rule(Rule::R1);
    engine.settle();
    let mut decision = engine.finish();
    // The admission is the first change, also when it plans no effect.
    decision.workflow.version = 1;
    Ok(decision)
}

/// Applies the facts of one observation in the order of their source.
pub fn decide(workflow: &Workflow, observation: &Observation) -> Decision {
    let known = observation.merge != MergeRead::Unknown;
    let mut engine = Engine::new(workflow, known);

    let mut waiting = Vec::new();
    if known {
        engine.clear(&Hold::Prerequisite(Prerequisite::MergeState));
        let (ready, rest) = std::mem::take(&mut engine.w.pending)
            .into_iter()
            .partition(|pending| pending.needs_merge_state);
        waiting = ready;
        engine.w.pending = rest;
    }
    let facts = waiting
        .into_iter()
        .map(|pending| (Some(pending.key), pending.fact))
        .chain(observation.facts.iter().map(|fact| (None, fact.clone())));

    match &observation.merge {
        MergeRead::Merged(merge) if !engine.recorded(merge) => {
            let (mut before, after): (Vec<_>, Vec<_>) =
                facts.partition(|(_, fact)| precedes(fact, merge.at));
            // An unknown order goes last, so that it voids every earlier approval.
            before.sort_by_key(|(_, fact)| fact.at.unwrap_or(u64::MAX));
            // Before the merge no rule may plan a repair, a review or a Gate.
            engine.quiet = true;
            before.iter().for_each(|(key, fact)| engine.take(key, fact));
            engine.quiet = false;
            let merged = Fact {
                at: Some(merge.at),
                body: Body::Merged(merge.clone()),
            };
            engine.take(&None, &merged);
            after.iter().for_each(|(key, fact)| engine.take(key, fact));
        }
        _ => {
            // All facts that waited are applied before a rule can use an incomplete state.
            let facts: Vec<_> = facts.collect();
            let last_waiting = facts.iter().rposition(|(key, _)| key.is_some());
            for (index, (key, fact)) in facts.iter().enumerate() {
                engine.quiet = last_waiting.is_some_and(|last| index < last);
                engine.take(key, fact);
            }
        }
    }
    engine.settle();
    engine.finish()
}

/// Whether a fact counts as earlier than the merge. An unknown order never helps acceptance.
fn precedes(fact: &Fact, merged_at: u64) -> bool {
    match fact.at {
        Some(at) if at != merged_at => at < merged_at,
        _ => match &fact.body {
            Body::Check(_)
            | Body::Source(_)
            | Body::SourceAfterSettlement { .. }
            | Body::GateRevoked { .. }
            | Body::FindingsChanged { .. }
            | Body::Reconciled(_) => true,
            Body::GateDecided { choice, .. } => *choice != Choice::Approve,
            Body::Owner { instruction, .. } => matches!(
                instruction,
                Instruction::ChangePolicy(_) | Instruction::ChangeAcceptance(_)
            ),
            _ => false,
        },
    }
}

/// Records the result of a claimed effect.
pub fn settle_effect(
    workflow: &Workflow,
    sequence: u64,
    result: &EffectResult,
) -> Result<Decision, Refused> {
    let Some(index) = workflow
        .ledger
        .effects
        .iter()
        .position(|effect| effect.sequence == sequence)
    else {
        return Err(Refused("the effect does not exist"));
    };
    let effect = &workflow.ledger.effects[index];
    let mut engine = Engine::new(workflow, false);
    if !effect.state.unsettled() {
        let same = match result {
            EffectResult::Applied(receipt) => effect.receipt.as_ref() == Some(receipt),
            EffectResult::NotApplied => effect.state == EffectState::NotApplied,
            EffectResult::Unknown => false,
        };
        return if same {
            Ok(engine.finish())
        } else {
            Err(Refused("the effect is not in flight"))
        };
    }
    let unknown = Hold::EffectUnknown { effect: sequence };
    match result {
        EffectResult::Unknown => {
            engine.w.ledger.effects[index].state = EffectState::Unknown;
            engine.rule(Rule::X5);
            engine.hold(unknown);
        }
        EffectResult::NotApplied => {
            let refused = effect.state == EffectState::InFlight;
            engine.w.ledger.effects[index].state = EffectState::NotApplied;
            engine.clear(&unknown);
            if matches!(effect.intent, Intent::WriteTicket { .. }) {
                engine.hold(Hold::TicketWrite);
            } else if refused {
                // A new fact must be able to clear a second refusal of the same effect.
                let item = Prerequisite::Effect {
                    key: effect.key.clone(),
                };
                let refusal = format!("refused:{sequence}");
                engine
                    .w
                    .chains
                    .insert(item_chain(&item), (refusal.clone(), refusal));
                engine.missing(item);
            }
        }
        EffectResult::Applied(receipt) => {
            if !fits(&effect.intent, receipt) {
                return Err(Refused("the receipt does not belong to this effect"));
            }
            let stored = &mut engine.w.ledger.effects[index];
            stored.state = EffectState::Applied;
            stored.receipt = Some(receipt.clone());
            engine.clear(&unknown);
            engine.receive(&effect.intent, receipt);
        }
    }
    engine.settle();
    Ok(engine.finish())
}

/// After a crash the result of every claimed effect is unknown.
pub fn recover(workflow: &Workflow) -> Decision {
    let mut engine = Engine::new(workflow, false);
    let mut lost = Vec::new();
    for effect in &mut engine.w.ledger.effects {
        if effect.state == EffectState::InFlight {
            effect.state = EffectState::Unknown;
            lost.push(effect.sequence);
        }
    }
    for effect in lost {
        engine.rule(Rule::X5);
        engine.hold(Hold::EffectUnknown { effect });
    }
    engine.finish()
}

/// The planned effects that no hold blocks, in order.
pub fn claimable(workflow: &Workflow) -> impl Iterator<Item = &Effect> {
    let held = !workflow.holds.is_empty();
    workflow.ledger.effects.iter().filter(move |effect| {
        effect.state == EffectState::Planned
            && (!held || matches!(effect.intent, Intent::Stop { .. }))
    })
}

/// Whether the merge state must be read before this effect is claimed.
pub fn needs_merge_state(workflow: &Workflow, effect: &Effect) -> bool {
    let code = workflow.admission.repository.is_some() && workflow.candidate.is_some();
    code && matches!(
        effect.intent,
        Intent::DispatchAttempt { .. }
            | Intent::DispatchReviewer { .. }
            | Intent::RequestCheck { .. }
            | Intent::RequestGate(_)
    )
}

/// Claims an effect, or opens hold `prerequisite` if the merge state is not known.
pub fn claim(workflow: &Workflow, sequence: u64, merge_known: bool) -> Decision {
    let mut engine = Engine::new(workflow, merge_known);
    let effect = claimable(workflow).find(|effect| effect.sequence == sequence);
    if let Some(effect) = effect {
        if needs_merge_state(workflow, effect) && !merge_known {
            engine.missing(Prerequisite::MergeState);
        } else {
            let claimed = engine
                .w
                .ledger
                .effects
                .iter_mut()
                .find(|effect| effect.sequence == sequence);
            if let Some(claimed) = claimed {
                claimed.state = EffectState::InFlight;
            }
        }
    }
    engine.finish()
}

fn fits(intent: &Intent, receipt: &Receipt) -> bool {
    matches!(
        (intent, receipt),
        (
            Intent::DispatchSupport { .. }
                | Intent::DispatchAttempt { .. }
                | Intent::DispatchReviewer { .. },
            Receipt::Dispatched { .. }
        ) | (Intent::RequestCheck { .. }, Receipt::CheckRequested)
            | (Intent::RequestGate(_), Receipt::GateOpened { .. })
            | (Intent::Stop { .. }, Receipt::Stopped)
            | (Intent::WriteTicket { .. }, Receipt::TicketWritten)
    )
}

fn item_chain(item: &Prerequisite) -> String {
    match item {
        Prerequisite::External { item } => format!("item:{item}"),
        other => format!("item:{}", digest(other)),
    }
}

fn merge_key(merge: &Merge) -> String {
    format!("merge:{}:{}", merge.repository, merge.commit)
}

/// Stores a result of one subject. Returns false if a newer or final result is there.
fn store_check(checks: &mut BTreeMap<String, CheckState>, fact: &CheckFact) -> bool {
    let fresh = CheckState {
        run: fact.run,
        attempt: fact.attempt,
        jobs: BTreeMap::new(),
    };
    let state = checks.entry(fact.check.clone()).or_insert(fresh.clone());
    match (state.run, state.attempt).cmp(&(fact.run, fact.attempt)) {
        std::cmp::Ordering::Greater => return false,
        std::cmp::Ordering::Less => *state = fresh,
        std::cmp::Ordering::Equal => {}
    }
    let finished = state
        .jobs
        .get(&fact.job)
        .is_some_and(|job| job.status != JobStatus::Started);
    if finished && fact.status == JobStatus::Started {
        return false;
    }
    let mut report = fact.report.clone();
    for failure in report.iter_mut().flat_map(|report| &mut report.failures) {
        failure.output = failure.output.chars().take(MAX_OUTPUT).collect();
    }
    let job = Job {
        status: fact.status,
        report,
    };
    state.jobs.insert(fact.job.clone(), job);
    true
}

/// The result of a reviewer, and its verdict if that counts for the round.
fn judged(active: &ActiveRound, verdict: Option<&Verdict>) -> (SlotResult, Option<Verdict>) {
    let digests = (&active.binding, &active.evidence);
    let Some(verdict) = verdict.filter(|v| (&v.binding, &v.evidence) == digests) else {
        return (SlotResult::Unusable, None);
    };
    let still = verdict
        .answers
        .iter()
        .any(|(id, answer)| active.must_answer.contains(id) && *answer == Answer::StillBlocking);
    let mut open = active.must_answer.iter();
    let result = if still || !verdict.findings.is_empty() {
        SlotResult::Blocking
    } else if open.all(|id| verdict.answers.get(id).is_some_and(Answer::resolves)) {
        SlotResult::Passed
    } else {
        SlotResult::Unusable
    };
    (result, Some(verdict.clone()))
}

/// `None` while the round has no outcome. An unusable verdict leaves it open. `raised` tells
/// that a finding of this round is open, also if the verdict was corrected since then.
fn round_outcome(active: &ActiveRound, raised: bool) -> Option<RoundOutcome> {
    let results: Option<Vec<_>> = active.slots.iter().map(|slot| slot.result).collect();
    let results = results?;
    if raised || results.contains(&SlotResult::Blocking) {
        Some(RoundOutcome::Blocked)
    } else if results.contains(&SlotResult::Unusable) {
        None
    } else {
        Some(RoundOutcome::Passed)
    }
}

/// The date that counts for other workflows. A corrected value was true from its own date on.
fn effective_date(fact: &Fact) -> Option<u64> {
    match &fact.body {
        Body::Reconciled(inner) => fact.at.min(inner.at),
        _ => fact.at,
    }
}

/// The prefix of the IDs of all findings of a round.
fn place(workflow: &str, active: &ActiveRound) -> String {
    format!("{workflow}/r{}.{}/", active.number, active.rechecks)
}

struct Engine {
    before: Workflow,
    w: Workflow,
    moves: Vec<Move>,
    /// The history that the last entry of `moves` left.
    seen: Ledger,
    /// The first date of the facts since the phase rules ran.
    since: Option<Option<u64>>,
    /// Keys of waiting facts whose corrected value was applied before them.
    answered: BTreeSet<String>,
    /// False values of the current verdict. See [`Pending::earlier`].
    earlier: Vec<Verdict>,
    outcomes: Vec<(String, Outcome)>,
    rules: Vec<Rule>,
    merge_known: bool,
    /// Facts are applied, but no phase rule runs.
    quiet: bool,
    /// The current fact waits for the merge state.
    waits: bool,
    /// The key of the current fact.
    key: String,
}

impl Engine {
    fn new(workflow: &Workflow, merge_known: bool) -> Self {
        let mut w = workflow.clone();
        w.version += 1;
        Self {
            before: workflow.clone(),
            w,
            moves: Vec::new(),
            seen: shared(&workflow.ledger),
            since: None,
            answered: BTreeSet::new(),
            earlier: Vec::new(),
            outcomes: Vec::new(),
            rules: Vec::new(),
            merge_known,
            quiet: false,
            waits: false,
            key: String::new(),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Small helpers

    fn rule(&mut self, rule: Rule) {
        // Waiting for a check is one step, however often the stored evidence is judged.
        let waiting = rule == Rule::R6 && self.rules.contains(&rule);
        if self.rules.last() != Some(&rule) && !waiting {
            self.rules.push(rule);
        }
    }

    fn has(&self, hold: &Hold) -> bool {
        self.w.holds.iter().any(|open| open.hold == *hold)
    }

    /// Returns true if the hold is new.
    fn hold(&mut self, hold: Hold) -> bool {
        if self.has(&hold) {
            return false;
        }
        let version = self.w.version;
        self.w.holds.push(OpenHold { hold, version });
        self.w.holds.sort_by(|a, b| a.hold.cmp(&b.hold));
        true
    }

    fn missing(&mut self, item: Prerequisite) -> bool {
        let new = self.hold(Hold::Prerequisite(item));
        if new {
            self.rule(Rule::X6);
        }
        new
    }

    /// Returns true if the hold was open.
    fn clear(&mut self, hold: &Hold) -> bool {
        self.clear_where(|open| open == hold)
    }

    fn clear_where(&mut self, matches: impl Fn(&Hold) -> bool) -> bool {
        let open = self.w.holds.len();
        self.w.holds.retain(|open| !matches(&open.hold));
        self.w.holds.len() != open
    }

    /// While a merge is not accepted, facts are only recorded.
    fn frozen(&self) -> bool {
        self.w
            .holds
            .iter()
            .any(|open| matches!(open.hold, Hold::UnacceptedMerge { .. }))
    }

    fn code(&self) -> bool {
        self.w.admission.repository.is_some()
    }

    fn judging(&self) -> bool {
        matches!(
            self.w.phase,
            Phase::Reviewing | Phase::AwaitingOwner | Phase::AwaitingMerge
        )
    }

    /// The key of the merge. A PR merges once, so another merge of it is a conflict.
    fn merge_key(&self, merge: &Merge) -> String {
        let place = |merge: &Merge| (merge.repository.clone(), merge.pull_request);
        match &self.w.merge {
            Some(known) if place(known) == place(merge) => merge_key(known),
            _ => merge_key(merge),
        }
    }

    /// Exactly this merge is stored.
    fn recorded(&self, merge: &Merge) -> bool {
        let stored = self.w.ledger.facts.get(&self.merge_key(merge));
        stored.is_some_and(|stored| stored.digest == digest(&Body::Merged(merge.clone())))
    }

    /// Remembers a change of the shared history for the other workflows.
    fn remember(&mut self, at: Option<u64>, now: bool) {
        let current = shared(&self.w.ledger);
        if current != self.seen {
            let before = std::mem::replace(&mut self.seen, current.clone());
            self.moves.push(Move {
                at,
                now,
                before,
                after: current,
            });
        }
    }

    fn is_current(&self, subject: &Subject) -> bool {
        self.w
            .candidate
            .as_ref()
            .is_some_and(|candidate| candidate.subject() == *subject)
    }

    // -----------------------------------------------------------------------------------------
    // Keys and the steps of every fact

    fn chained(&self, object: &str, value: &str) -> String {
        match self.w.chains.get(object) {
            Some((last, key)) if last == value => key.clone(),
            last => format!("{object}:{}", digest(&(value, last.map(|(_, key)| key)))),
        }
    }

    fn key(&self, fact: &Fact) -> String {
        match &fact.body {
            Body::BriefAccepted(brief) => format!("brief:{}", brief.revision),
            Body::Settled { dispatch, .. } | Body::ReviewerSettled { dispatch, .. } => {
                format!("settled:{dispatch}")
            }
            Body::AttemptClosed { dispatch } => format!("closed:{dispatch}"),
            Body::Source(_) => self.chained("source", &digest(&fact.body)),
            Body::SourceAfterSettlement { dispatch, found } => {
                format!("source-after:{dispatch}:{}", digest(found))
            }
            Body::Check(check) => {
                let state = match check.status {
                    JobStatus::Started => "started",
                    JobStatus::Passed | JobStatus::Failed => "finished",
                };
                format!(
                    "check:{}:{}:{}:{}:{}:{state}",
                    check.subject.key(),
                    check.check,
                    check.run,
                    check.attempt,
                    check.job
                )
            }
            Body::NoRun { subject, check } => format!("no-run:{}:{check}", subject.key()),
            Body::Waited {
                subject,
                check,
                minutes,
            } => format!("waited:{}:{check}:{minutes}", subject.key()),
            Body::ReplaceReviewer { slot, pin } => {
                let active = self.w.active.as_ref();
                let place = active.map(|round| {
                    let state = round.slots.iter().find(|state| state.slot == *slot);
                    (round.number, state.map(|state| state.replacements))
                });
                format!("replace:{}", digest(&(place, slot, pin)))
            }
            Body::DispatchRead {
                dispatch,
                effective,
            } => self.chained(&format!("dispatch:{dispatch}"), &digest(effective)),
            Body::GateDecided { gate, choice } => {
                let refused = format!("gate:{gate}:refused:{}", digest(choice));
                if self.refuses(gate, choice) || self.w.ledger.facts.contains_key(&refused) {
                    refused
                } else {
                    format!("gate:{gate}:decided")
                }
            }
            Body::GateRevoked { gate } => format!("gate:{gate}:revoked"),
            Body::Merged(merge) => self.merge_key(merge),
            Body::Ticket {
                ticket_id, version, ..
            } => format!("ticket:{ticket_id}:{version}"),
            Body::Unavailable { item } => {
                let item = Prerequisite::External { item: item.clone() };
                self.chained(&item_chain(&item), &digest(&fact.body))
            }
            Body::Available { item } => self.chained(&item_chain(item), &digest(&fact.body)),
            Body::Reconciled(inner) => {
                let object = format!("reconciled:{}", self.key(inner));
                self.chained(&object, &digest(&inner.body))
            }
            Body::ForeignChangeAccepted { change } => format!("foreign:{change}"),
            Body::FindingsChanged { revision } => format!("findings:{revision}"),
            Body::Stop { id } => format!("stop:{id}"),
            Body::Owner { id, .. } => format!("owner:{id}"),
        }
    }

    fn take(&mut self, pending: &Option<String>, fact: &Fact) {
        let key = pending.clone().unwrap_or_else(|| self.key(fact));
        let payload = digest(&fact.body);
        if pending.is_none()
            && let Some(stored) = self.w.ledger.facts.get(&key)
            // A choice that came before its Gate and did not fit is not the decision.
            && !(matches!(fact.body, Body::GateDecided { .. })
                && stored.digest != payload
                && stored.outcome == Outcome::NotApplicable)
        {
            let outcome = if stored.digest == payload {
                let outcome = stored.outcome;
                self.dated_again(&key, fact);
                outcome
            } else {
                if self.hold(Hold::Conflict { key: key.clone() }) {
                    // Each conflict needs its own answer, also if the value is an old one.
                    let object = format!("reconciled:{key}");
                    let value = format!("conflict:{payload}");
                    let link = self.chained(&object, &value);
                    self.w.chains.insert(object, (value, link));
                }
                Outcome::Conflict
            };
            self.outcomes.push((key, outcome));
            return;
        }
        if pending.is_some() && self.answered.contains(&key) {
            return;
        }
        let chain = match &fact.body {
            Body::Source(_) => Some(("source".to_owned(), payload.clone())),
            Body::DispatchRead {
                dispatch,
                effective,
            } => Some((format!("dispatch:{dispatch}"), digest(effective))),
            Body::Reconciled(inner) => Some((
                format!("reconciled:{}", self.key(inner)),
                digest(&inner.body),
            )),
            Body::Unavailable { item } => {
                let item = Prerequisite::External { item: item.clone() };
                Some((item_chain(&item), payload.clone()))
            }
            Body::Available { item } => Some((item_chain(item), payload.clone())),
            _ => None,
        };
        if pending.is_none()
            && let Some((object, value)) = chain
        {
            self.w.chains.insert(object, (value, key.clone()));
        }
        let outcome = self.apply_or_keep(&key, fact, Vec::new());
        let recorded = Recorded {
            digest: payload,
            at: fact.at,
            outcome,
            version: self.w.version,
        };
        self.w.ledger.facts.insert(key.clone(), recorded);
        self.outcomes.push((key, outcome));
        self.settle();
    }

    /// The same value was read with another date. The less favorable date counts: the first one
    /// for a fact that voids an approval, and the last one for an approval.
    fn dated_again(&mut self, key: &str, fact: &Fact) {
        let Some(stored) = self.w.ledger.facts.get_mut(key) else {
            return;
        };
        let approval = match &fact.body {
            Body::GateDecided {
                gate,
                choice: Choice::Approve,
            } => Some(gate),
            _ => None,
        };
        let at = match approval {
            Some(_) => stored.at.zip(fact.at).map(|(a, b)| a.max(b)),
            None => stored.at.min(fact.at),
        };
        if at == stored.at {
            return;
        }
        stored.at = at;
        if let Some(waiting) = self.w.pending.iter_mut().find(|p| p.key == key) {
            waiting.fact.at = at;
        } else if let Some(gate) = approval {
            let mut approvals = self.w.approvals.iter_mut();
            if let Some(approval) = approvals.find(|approval| approval.gate == *gate) {
                approval.at = at;
            }
            self.doubt();
        } else {
            let voided = self.voided_by(&fact.body);
            self.void_as_of(&voided, at);
            let before = self.without(&fact.body);
            self.moves.push(Move {
                at,
                now: false,
                before,
                after: self.seen.clone(),
            });
        }
    }

    /// The shared history without the part that this fact can have added to it.
    fn without(&self, body: &Body) -> Ledger {
        let own = &self.w.admission.workflow_id;
        let mut history = self.seen.clone();
        let Body::ReviewerSettled { dispatch, verdict } = body else {
            // ponytail: no other fact adds a finding, but each one can change the record of the
            // PR, so the whole record counts. Keep the change of each fact if that is too strict.
            let other = |record: &LineRecord| record.active_workflow.as_ref() != Some(own);
            history.lines.retain(|_, record| other(record));
            return history;
        };
        let mut said = BTreeSet::new();
        history.findings.retain(|id, finding| {
            let raised = finding.workflow == *own && finding.reviewer == *dispatch;
            if raised {
                said.insert(id.clone());
            }
            !raised
        });
        let line = self.w.candidate.as_ref().map(|candidate| &candidate.line);
        for (id, answer) in verdict.iter().flat_map(|verdict| &verdict.answers) {
            if *answer == Answer::StillBlocking
                && let Some(finding) = history.findings.get_mut(id)
            {
                finding.changes.retain(|(place, _)| Some(place) != line);
                said.insert(id.clone());
            }
        }
        for record in history.lines.values_mut() {
            if record.active_workflow.as_ref() == Some(own) {
                record.risks.retain(|risk| !said.contains(&risk.id));
            }
        }
        history
    }

    fn apply_or_keep(&mut self, key: &str, fact: &Fact, earlier: Vec<Verdict>) -> Outcome {
        self.waits = false;
        key.clone_into(&mut self.key);
        self.earlier = earlier;
        let outcome = self.apply_and_doubt(fact);
        let earlier = std::mem::take(&mut self.earlier);
        if outcome == Outcome::Pending {
            self.w.pending.push(Pending {
                key: key.to_owned(),
                fact: fact.clone(),
                needs_merge_state: self.waits,
                earlier,
            });
        } else {
            let at = effective_date(fact);
            if self.w.ledger.findings != self.seen.findings {
                self.remember(at, false);
            }
            self.since = Some(self.since.map_or(at, |since| since.min(at)));
        }
        outcome
    }

    /// Applies a fact, and also judges every approval by it, in every phase.
    fn apply_and_doubt(&mut self, fact: &Fact) -> Outcome {
        let voided = self.voided_by(&fact.body);
        let outcome = self.apply(fact);
        if outcome != Outcome::Pending && self.void_as_of(&voided, fact.at) {
            return Outcome::Applied;
        }
        outcome
    }

    /// The Gates whose approval does not cover this fact. The stored state can be newer than
    /// the approval, so the fact is compared with what was approved.
    fn voided_by(&self, body: &Body) -> BTreeSet<String> {
        let approved = |approval: &Approval| {
            let mut w = self.w.clone();
            w.candidate = Some(approval.candidate.clone());
            let checks = approval.checks.clone();
            w.checks.insert(approval.candidate.subject().key(), checks);
            w
        };
        let other = |approval: &Approval, w: &Workflow| {
            w.binding_digest().as_ref() != Some(&approval.binding)
                || w.evidence_digest().as_ref() != Some(&approval.evidence)
        };
        let voids = |approval: &&Approval| match body {
            Body::GateRevoked { gate } => approval.gate == *gate,
            Body::FindingsChanged { .. } => true,
            Body::Check(check) => {
                let mut checks = approval.checks.clone();
                check.subject == approval.candidate.subject()
                    && checks.contains_key(&check.check)
                    && store_check(&mut checks, check)
                    && checks != approval.checks
            }
            Body::Source(candidate) => {
                let kind = matches!(candidate.line, Line::Pr(_)) == self.code();
                let then = approved(approval);
                let mut now = then.clone();
                now.candidate = Some(candidate.clone());
                kind && (then.binding_digest(), then.evidence_digest())
                    != (now.binding_digest(), now.evidence_digest())
            }
            Body::BriefAccepted(brief)
            | Body::Owner {
                instruction: Instruction::ChangeAcceptance(brief),
                ..
            } => {
                let mut now = approved(approval);
                now.brief = Some(brief.clone());
                complete(brief) && other(approval, &now)
            }
            Body::Owner {
                instruction: Instruction::ChangePolicy(policy),
                ..
            } => {
                let mut now = approved(approval);
                now.policy = (**policy).clone();
                self.usable_policy(policy) && other(approval, &now)
            }
            _ => false,
        };
        let approvals = self.w.approvals.iter().chain(&self.w.offers).filter(voids);
        approvals.map(|approval| approval.gate.clone()).collect()
    }

    /// Voids approvals as of the date of a fact. Returns true if that reopens the delivery.
    fn void_as_of(&mut self, gates: &BTreeSet<String>, at: Option<u64>) -> bool {
        let version = self.w.version;
        for approval in self.w.approvals.iter_mut().chain(&mut self.w.offers) {
            if gates.contains(&approval.gate) {
                let void = approval.void.get_or_insert(Void { at, version });
                // `None` is the earliest date.
                void.at = void.at.min(at);
            }
        }
        self.doubt()
    }

    /// The approval behind an accepted delivery was not valid at that time.
    fn doubt(&mut self) -> bool {
        let (gate, accepted) = match &self.w.delivery {
            Some(Delivery::Merge {
                merge,
                approval: Some(approval),
                reconciled_by: None,
            }) => (&approval.gate, Some(merge.at)),
            Some(Delivery::Artifact {
                gate,
                reconciled_by: None,
                ..
            }) => (gate, None),
            _ => return false,
        };
        let approval = self.w.approvals.iter().find(|a| a.gate == *gate);
        let invalid = approval.is_some_and(|approval| {
            // An artifact is delivered by its approval.
            let accepted = accepted.or(approval.at);
            let void = approval.void.as_ref();
            void.is_some_and(|void| void.at.is_none() || accepted.is_none() || void.at <= accepted)
                || approval.at.is_none()
                || approval.at > accepted
                || self.code() && approval.at == accepted
        });
        invalid && self.w.phase == Phase::Reconciling && self.reopen()
    }

    /// Opens the decision on a delivery again. The receipt stays.
    fn reopen(&mut self) -> bool {
        let commit = match &self.w.delivery {
            // A corrected merge can be newer than the one of the delivery.
            Some(Delivery::Merge { merge, .. }) => {
                self.w.merge.as_ref().unwrap_or(merge).commit.clone()
            }
            Some(Delivery::Artifact { digest, .. }) => digest.clone(),
            None => return false,
        };
        self.hold(Hold::UnacceptedMerge { commit })
    }

    fn wait_for_merge_state(&mut self) -> Outcome {
        self.waits = true;
        self.missing(Prerequisite::MergeState);
        Outcome::Pending
    }

    // -----------------------------------------------------------------------------------------
    // Facts

    fn apply(&mut self, fact: &Fact) -> Outcome {
        if self.w.phase.terminal() {
            return Outcome::NotApplicable;
        }
        // A fact never overtakes an earlier one that waits for the merge state.
        let ordered = matches!(
            fact.body,
            Body::Source(_) | Body::Check(_) | Body::Owner { .. } | Body::Reconciled(_)
        );
        let mut pending = self.w.pending.iter();
        if ordered && !self.merge_known && pending.any(|pending| pending.needs_merge_state) {
            return self.wait_for_merge_state();
        }
        match &fact.body {
            Body::BriefAccepted(brief) => {
                let usable = self.w.phase == Phase::Planning && !self.frozen();
                if !usable || !complete(brief) {
                    return Outcome::NotApplicable;
                }
                self.w.brief = Some(brief.clone());
                Outcome::Applied
            }
            Body::Settled { dispatch, result } => self.settled(dispatch, result),
            Body::AttemptClosed { dispatch } => {
                let Some(found) = self.dispatch(dispatch) else {
                    return Outcome::Pending;
                };
                let role = self.w.dispatches[found].role.clone();
                match &mut self.w.attempt {
                    Some(attempt) if role == Role::Attempt(attempt.number) => {
                        attempt.closed = true;
                        Outcome::Applied
                    }
                    _ => Outcome::Late,
                }
            }
            Body::Source(candidate) => self.source(fact.at, candidate),
            Body::SourceAfterSettlement { dispatch, found } => {
                let Some(index) = self.dispatch(dispatch) else {
                    return Outcome::Pending;
                };
                let role = self.w.dispatches[index].role.clone();
                let current = self.w.phase == Phase::Implementing
                    && self.w.attempt.as_ref().is_some_and(|attempt| {
                        role == Role::Attempt(attempt.number) && attempt.settled.is_some()
                    });
                if !current {
                    return Outcome::Late;
                }
                if let Some(candidate) = found {
                    // This read and a plain one give values of the same object.
                    let value = digest(&Body::Source(candidate.clone()));
                    let link = self.chained("source", &value);
                    self.w.chains.insert("source".to_owned(), (value, link));
                    self.w.observed = Some(candidate.clone());
                }
                let confirmed = found.is_some() && self.confirmed();
                if let Some(attempt) = &mut self.w.attempt {
                    attempt.unconfirmed = !confirmed;
                }
                Outcome::Applied
            }
            Body::Check(check) => self.check(fact.at, check),
            Body::NoRun { subject, check } => {
                if !self.is_current(subject) {
                    return self.unknown_or_late(subject);
                }
                let wanted = self.w.phase == Phase::Verifying
                    && self.w.policy.required_checks.contains(check)
                    && self.w.current_check(check).is_none();
                if !wanted {
                    return Outcome::NotApplicable;
                }
                self.w.no_run.insert(no_run(subject, check));
                Outcome::Applied
            }
            Body::Waited {
                subject,
                check,
                minutes,
            } => {
                if !self.is_current(subject) {
                    return self.unknown_or_late(subject);
                }
                let open = self
                    .w
                    .current_check(check)
                    .and_then(CheckState::passed)
                    .is_none();
                let late = self.w.phase == Phase::Verifying
                    && self.w.policy.required_checks.contains(check)
                    && open
                    && *minutes >= self.w.policy.check_timeout_minutes;
                if !late {
                    return Outcome::NotApplicable;
                }
                self.missing(Prerequisite::CheckResult {
                    check: check.clone(),
                });
                Outcome::Applied
            }
            Body::ReviewerSettled { dispatch, verdict } => {
                let Some(index) = self.dispatch(dispatch) else {
                    return Outcome::Pending;
                };
                let found = &mut self.w.dispatches[index];
                if found.settled || !matches!(found.role, Role::Reviewer { .. }) {
                    return Outcome::Late;
                }
                found.settled = true;
                self.reviewer_settled(index, verdict.as_ref())
            }
            Body::ReplaceReviewer { slot, pin } => {
                let pinned = self
                    .w
                    .policy
                    .roles
                    .reviewers
                    .iter()
                    .any(|reviewer| reviewer.pin() == *pin);
                if pinned {
                    self.replace_reviewer(slot, pin)
                } else {
                    Outcome::NotApplicable
                }
            }
            Body::DispatchRead {
                dispatch,
                effective,
            } => {
                let Some(index) = self.dispatch(dispatch) else {
                    return Outcome::Pending;
                };
                self.verify_worker(index, effective);
                Outcome::Applied
            }
            Body::GateDecided { gate, choice } => self.gate_decided(fact.at, gate, choice),
            Body::GateRevoked { gate } => self.gate_revoked(fact.at, gate),
            Body::Merged(merge) => self.merged(merge),
            Body::Ticket {
                ticket_id,
                version,
                column,
            } => {
                if *ticket_id != self.w.admission.ticket_id {
                    return Outcome::NotApplicable;
                }
                if self
                    .w
                    .ticket
                    .as_ref()
                    .is_some_and(|ticket| ticket.version >= *version)
                {
                    return Outcome::Late;
                }
                self.w.ticket = Some(TicketState {
                    version: *version,
                    column: column.clone(),
                });
                Outcome::Applied
            }
            Body::Unavailable { item } => {
                self.missing(Prerequisite::External { item: item.clone() });
                Outcome::Applied
            }
            Body::Available { item } => {
                // The other prerequisites need their own evidence and not a general statement.
                let general = matches!(
                    item,
                    Prerequisite::External { .. } | Prerequisite::Effect { .. }
                );
                if general && self.clear(&Hold::Prerequisite(item.clone())) {
                    Outcome::Applied
                } else {
                    Outcome::NotApplicable
                }
            }
            Body::Reconciled(inner) => self.reconciled(inner),
            Body::ForeignChangeAccepted { change } => {
                let change = change.clone();
                if self.clear(&Hold::ForeignChange { change }) {
                    Outcome::Applied
                } else {
                    Outcome::NotApplicable
                }
            }
            Body::FindingsChanged { .. } => {
                if self.frozen() {
                    Outcome::NotApplicable
                } else if self.judging() {
                    if self.code() && !self.merge_known {
                        return self.wait_for_merge_state();
                    }
                    self.rule(Rule::X7);
                    self.void(fact.at);
                    Outcome::Applied
                } else {
                    Outcome::NotApplicable
                }
            }
            Body::Stop { .. } => {
                self.rule(Rule::X4);
                self.stop(fact.at);
                Outcome::Applied
            }
            Body::Owner { id, instruction } => self.instructed(fact.at, id, instruction),
        }
    }

    fn dispatch(&self, native: &str) -> Option<usize> {
        self.w
            .dispatches
            .iter()
            .position(|dispatch| dispatch.native == native)
    }

    fn unknown_or_late(&self, subject: &Subject) -> Outcome {
        if self.w.past_subjects.contains(subject) {
            Outcome::Late
        } else {
            Outcome::Pending
        }
    }

    fn settled(&mut self, native: &str, result: &Settlement) -> Outcome {
        let Some(index) = self.dispatch(native) else {
            return Outcome::Pending;
        };
        if self.w.dispatches[index].settled {
            return Outcome::Late;
        }
        self.w.dispatches[index].settled = true;
        let number = match &self.w.dispatches[index].role {
            Role::Support(_) => return Outcome::Applied,
            Role::Reviewer { .. } => return self.reviewer_settled(index, None),
            Role::Attempt(number) => *number,
        };
        let stopping = self.w.phase == Phase::Stopping;
        match &mut self.w.attempt {
            Some(attempt) if attempt.number == number && self.w.phase == Phase::Implementing => {
                attempt.settled = Some(result.clone());
                if let Settlement::Succeeded { signals, fixes, .. } = result {
                    self.w.added_signals.extend(signals);
                    self.w.claimed_fixes.extend(fixes.clone());
                }
                Outcome::Applied
            }
            _ if stopping => Outcome::Applied,
            _ => Outcome::Late,
        }
    }

    /// Applies a change of the binding (X2) or of the evidence (X7).
    fn change(&mut self, at: Option<u64>, mutate: impl FnOnce(&mut Workflow)) -> Outcome {
        if self.frozen() {
            return Outcome::NotApplicable;
        }
        let mut next = self.w.clone();
        mutate(&mut next);
        let bound = self.judging() || self.w.phase == Phase::Verifying;
        let rebound = bound && next.binding_digest() != self.w.binding_digest();
        let newer =
            self.judging() && !rebound && next.evidence_digest() != self.w.evidence_digest();
        if (rebound || newer) && self.code() && !self.merge_known {
            return self.wait_for_merge_state();
        }
        let before = std::mem::replace(&mut self.w, next);
        if rebound {
            self.rule(Rule::X2);
            let identity = |candidate: &Candidate| {
                (
                    candidate.line.clone(),
                    candidate.base_ref.clone(),
                    candidate.change.head.clone(),
                )
            };
            // No attempt is live in these phases, so another party changed the head or target.
            if before.candidate.as_ref().map(identity) != self.w.candidate.as_ref().map(identity) {
                let change = self.key.clone();
                self.hold(Hold::ForeignChange { change });
            }
            self.rebind(before.candidate.as_ref());
            self.void(at);
        } else if newer {
            self.rule(Rule::X7);
            self.void(at);
        }
        Outcome::Applied
    }

    /// Moves the old subject to history. Holds about its checks name nothing current.
    fn rebind(&mut self, before: Option<&Candidate>) {
        let current = self.w.candidate.as_ref().map(Candidate::subject);
        let old = before.map(Candidate::subject);
        if old != current {
            self.w.past_subjects.extend(old);
            if let Some(current) = current {
                self.w.past_subjects.remove(&current);
            }
            self.clear_where(|hold| {
                matches!(
                    hold,
                    Hold::Prerequisite(
                        Prerequisite::CheckRun { .. } | Prerequisite::CheckResult { .. }
                    )
                )
            });
        }
    }

    /// Voids the Gate and the approval, closes the round and returns to `Verifying`.
    fn void(&mut self, at: Option<u64>) {
        self.void_approvals(at);
        self.supersede_round();
        self.retire_gate();
        self.w.review = None;
        self.w.phase = Phase::Verifying;
    }

    /// An older approval already has its own date, and only a correction changes it.
    fn void_approvals(&mut self, at: Option<u64>) {
        let approvals = self.w.approvals.iter().chain(&self.w.offers);
        let approvals = approvals.filter(|approval| at.is_none() || approval.void.is_none());
        let gates = approvals.map(|approval| approval.gate.clone()).collect();
        self.void_as_of(&gates, at);
    }

    /// Ends the open round. A finding from a verdict that counted stays.
    fn supersede_round(&mut self) {
        if let Some(active) = self.w.active.take().filter(|active| !active.closed) {
            self.record_round(&active, None, false);
            if let Some(round) = self.round_mut(active.number) {
                round.outcome.get_or_insert(RoundOutcome::Superseded);
                let used = |slot: &SlotState| slot.result.is_some() || !slot.former.is_empty();
                if active.slots.iter().any(used) {
                    round.history.push(active);
                }
            }
        }
        self.clear_where(|hold| matches!(hold, Hold::ReviewInconclusive { .. }));
    }

    fn round_mut(&mut self, number: u32) -> Option<&mut Round> {
        self.w
            .rounds
            .iter_mut()
            .find(|round| round.number == number)
    }

    fn retire_gate(&mut self) {
        if let Some(native) = self.w.gate.take().and_then(|gate| gate.native) {
            self.w.past_gates.insert(native);
        }
    }

    fn source(&mut self, at: Option<u64>, candidate: &Candidate) -> Outcome {
        let kind = matches!(candidate.line, Line::Pr(_)) == self.code();
        if !kind {
            return Outcome::NotApplicable;
        }
        match self.w.phase {
            Phase::Planning | Phase::Implementing => {
                self.w.observed = Some(candidate.clone());
                Outcome::Applied
            }
            Phase::Verifying | Phase::Reviewing | Phase::AwaitingOwner | Phase::AwaitingMerge => {
                if let Some(key) = self.other_owner(&candidate.line) {
                    return self.move_to_owned(at, candidate, key);
                }
                self.change(at, |w| {
                    w.observed = Some(candidate.clone());
                    w.candidate = Some(candidate.clone());
                })
            }
            _ => Outcome::NotApplicable,
        }
    }

    /// The work moved to the PR of another open workflow. `verify` takes the PR when it is free.
    fn move_to_owned(&mut self, at: Option<u64>, candidate: &Candidate, key: String) -> Outcome {
        if self.frozen() {
            return Outcome::NotApplicable;
        }
        if self.judging() && self.code() && !self.merge_known {
            return self.wait_for_merge_state();
        }
        self.w.observed = Some(candidate.clone());
        self.rule(Rule::X2);
        let change = self.key.clone();
        self.hold(Hold::ForeignChange { change });
        self.hold(Hold::Conflict { key });
        self.void(at);
        Outcome::Applied
    }

    fn check(&mut self, at: Option<u64>, check: &CheckFact) -> Outcome {
        let current = self.is_current(&check.subject);
        if !current && !self.w.past_subjects.contains(&check.subject) {
            return Outcome::Pending;
        }
        let mut probe = self.w.clone();
        let checks = probe.checks.entry(check.subject.key()).or_default();
        if !store_check(checks, check) {
            return Outcome::Late;
        }
        let outcome = if !current {
            self.w = probe;
            return Outcome::Late;
        } else if self.frozen() {
            self.w = probe;
            return Outcome::NotApplicable;
        } else if self.w.phase == Phase::Reconciling {
            self.w = probe;
            Outcome::Applied
        } else {
            self.change(at, |w| *w = probe)
        };
        if outcome == Outcome::Applied {
            let check = check.check.clone();
            let finished = self
                .w
                .current_check(&check)
                .and_then(CheckState::passed)
                .is_some();
            self.clear(&Hold::Prerequisite(Prerequisite::CheckRun {
                check: check.clone(),
            }));
            if finished {
                self.clear(&Hold::Prerequisite(Prerequisite::CheckResult { check }));
            }
        }
        outcome
    }

    // -----------------------------------------------------------------------------------------
    // Review

    fn reviewer_settled(&mut self, index: usize, verdict: Option<&Verdict>) -> Outcome {
        if self.w.phase == Phase::Stopping {
            return Outcome::Applied;
        }
        let native = self.w.dispatches[index].native.clone();
        let frozen = self.frozen();
        let reviewing = self.w.phase == Phase::Reviewing;
        let Some(active) = &mut self.w.active else {
            return Outcome::Late;
        };
        let (result, verdict) = judged(active, verdict);
        let Some(slot) = active
            .slots
            .iter_mut()
            .find(|slot| slot.reviewer.as_ref() == Some(&native) && slot.result.is_none())
        else {
            return Outcome::Late;
        };
        if frozen || !reviewing {
            return Outcome::NotApplicable;
        }
        slot.result = Some(result);
        slot.verdict.clone_from(&verdict);
        let slot = slot.slot.clone();
        let active = active.clone();
        let earlier = std::mem::take(&mut self.earlier);
        let repeated = !earlier.is_empty();
        for verdict in &earlier {
            if let (_, Some(verdict)) = judged(&active, Some(verdict)) {
                self.raise(&active, &slot, &native, &verdict, true);
            }
        }
        if let Some(verdict) = verdict {
            self.raise(&active, &slot, &native, &verdict, repeated);
        }
        self.close_round();
        Outcome::Applied
    }

    /// A finding of this round is open. A corrected verdict does not end it.
    fn raised(&self, active: &ActiveRound) -> bool {
        let place = place(&self.w.admission.workflow_id, active);
        self.w.open_findings().any(|finding| {
            finding.id.starts_with(&place)
                || active.must_answer.contains(&finding.id)
                    && finding.changes.contains(&active.judged)
        })
    }

    /// Ends the open round if every slot has a verdict that counts, or if one blocks.
    fn close_round(&mut self) {
        let outcome = |active| round_outcome(active, self.raised(active));
        let Some(outcome) = self.w.active.as_ref().and_then(outcome) else {
            return;
        };
        let Some(mut active) = self.w.active.take() else {
            return;
        };
        active.closed = true;
        self.record_round(&active, Some(outcome), false);
        if let Some(round) = self.round_mut(active.number) {
            round.outcome = Some(outcome);
            round.history.push(active.clone());
        }
        self.w.active = Some(active);
        // A correction can end the round while the owner is asked to replace a reviewer.
        self.clear_where(|hold| matches!(hold, Hold::ReviewInconclusive { .. }));
    }

    /// Applies the answers of a round. Only a completed round resolves a finding. After a
    /// correction the round is judged a second time, and then it resolves nothing.
    fn record_round(
        &mut self,
        active: &ActiveRound,
        outcome: Option<RoundOutcome>,
        corrected: bool,
    ) {
        let completed = outcome.is_some();
        let change = &active.judged.1;

        for id in &active.must_answer {
            let every = |accept: fn(&Answer) -> bool| {
                active.slots.iter().all(|slot| {
                    let mut given = slot.verdict.iter();
                    given.any(|verdict| verdict.answers.get(id).is_some_and(accept))
                })
            };
            if completed && every(Answer::resolves) {
                if !corrected {
                    self.w.resolved.insert(id.clone(), change.head.clone());
                }
            } else if completed || corrected {
                self.w.resolved.remove(id);
            }
            let fixed = completed && every(|answer| *answer == Answer::Fixed);
            let claimed = self.w.claimed_fixes.get(id);
            let named = claimed.and_then(|patch| {
                let mut commits = change.commits.iter();
                commits.find(|commit| commit.patch == *patch)
            });
            if let Some(finding) = self.w.ledger.findings.get_mut(id) {
                if corrected && !fixed {
                    finding.fixes.retain(|fix| Some(&fix.patch) != claimed);
                }
                if let Some(fix) = named.filter(|_| fixed && !corrected) {
                    let fix = AcceptedFix {
                        patch: fix.patch.clone(),
                        paths: fix.paths.clone(),
                    };
                    if !finding.fixes.contains(&fix) {
                        finding.fixes.push(fix);
                    }
                }
            }
        }
    }

    /// Stores what a verdict that counted says against the change. It stays until the reviewer
    /// withdraws it, whatever happens to the verdict, the slot or the round.
    fn raise(
        &mut self,
        active: &ActiveRound,
        slot: &str,
        reviewer: &str,
        verdict: &Verdict,
        repeated_read: bool,
    ) {
        for (id, answer) in &verdict.answers {
            if *answer != Answer::StillBlocking || !active.must_answer.contains(id) {
                continue;
            }
            self.w.resolved.remove(id);
            if let Some(finding) = self.w.ledger.findings.get_mut(id)
                && !finding.changes.contains(&active.judged)
            {
                finding.changes.push(active.judged.clone());
            }
        }
        let workflow = self.w.admission.workflow_id.clone();
        let place = format!("{}{slot}/", place(&workflow, active));
        for raised in &verdict.findings {
            let findings = self.w.ledger.findings.iter();
            let stored: Vec<_> = findings.filter(|(id, _)| id.starts_with(&place)).collect();
            let content = (
                &raised.class,
                &raised.paths,
                &raised.features,
                &raised.repair_paths,
            );
            if repeated_read
                && stored.iter().any(|(_, old)| {
                    old.reviewer == reviewer
                        && (&old.class, &old.paths, &old.features, &old.repair_paths) == content
                })
            {
                continue;
            }
            let index = stored.len();
            let repeated = self.w.ledger.findings.values().any(|earlier| {
                earlier.class == raised.class
                    && (&earlier.workflow, earlier.round) != (&workflow, active.number)
            });
            let finding = SourceFinding {
                id: format!("{place}{index}"),
                repository: self.w.admission.repository_key(),
                workflow: workflow.clone(),
                round: active.number,
                slot: slot.to_owned(),
                reviewer: reviewer.to_owned(),
                class: raised.class.clone(),
                paths: raised.paths.clone(),
                features: raised.features.clone(),
                repair_paths: raised.repair_paths.clone(),
                needs_prevention: repeated,
                prevention_paths: raised.prevention_paths.clone(),
                changes: vec![active.judged.clone()],
                fixes: Vec::new(),
                withdrawn: None,
            };
            if repeated && !self.prevention_in_scope(&finding) {
                self.w.follow_ups.push(format!("prevention:{}", finding.id));
            }
            self.w.ledger.findings.insert(finding.id.clone(), finding);
        }
    }

    fn prevention_in_scope(&self, finding: &SourceFinding) -> bool {
        !finding.prevention_paths.is_empty() && self.w.in_scope(&finding.prevention_paths)
    }

    fn replace_reviewer(&mut self, name: &str, pin: &Pin) -> Outcome {
        let Some(active) = &mut self.w.active else {
            return Outcome::NotApplicable;
        };
        let hold = Hold::ReviewInconclusive {
            round: active.number,
            slot: name.to_owned(),
        };
        let mut pins: Vec<_> = active
            .slots
            .iter()
            .map(|slot| (slot.slot.clone(), slot.pin.clone()))
            .collect();
        for (slot, current) in &mut pins {
            if slot == name {
                *current = pin.clone();
            }
        }
        let open = self.w.holds.iter().any(|open| open.hold == hold);
        if !open || !distinct_families(&pins) {
            return Outcome::NotApplicable;
        }
        for slot in active.slots.iter_mut().filter(|slot| slot.slot == name) {
            slot.pin = pin.clone();
            slot.replacements += 1;
            slot.former.extend(slot.reviewer.take());
            slot.result = None;
            slot.verdict = None;
        }
        self.clear(&hold);
        Outcome::Applied
    }

    // -----------------------------------------------------------------------------------------
    // Gates, merges and owner instructions

    fn gate_decided(&mut self, at: Option<u64>, native: &str, choice: &Choice) -> Outcome {
        if self.w.past_gates.contains(native) {
            self.approved_late(at, native, choice);
            return Outcome::Late;
        }
        let Some(gate) = self.w.gate.clone() else {
            return Outcome::Pending;
        };
        if gate.native.as_deref() != Some(native) {
            return Outcome::Pending;
        }
        if self.frozen() || self.w.phase != Phase::AwaitingOwner {
            return Outcome::NotApplicable;
        }
        let current = Some(&gate.binding) == self.w.binding_digest().as_ref()
            && Some(&gate.evidence) == self.w.evidence_digest().as_ref();
        if !current {
            // The change of another PR waits for the merge state and then voids the approval.
            self.approved_late(at, native, choice);
            return Outcome::Late;
        }
        let Some(rule) = self.offered(&gate, choice) else {
            return Outcome::NotApplicable;
        };
        self.rule(rule);
        self.approved_late(at, native, choice);
        match rule {
            Rule::R17 => self.w.phase = Phase::AwaitingMerge,
            Rule::R18 => {
                if let Some(candidate) = &self.w.candidate {
                    self.w.delivery = Some(Delivery::Artifact {
                        digest: candidate.change.head.clone(),
                        gate: native.to_owned(),
                        reconciled_by: None,
                    });
                }
                self.delivered();
            }
            Rule::R19 => {
                self.retire_gate();
                self.w.review = None;
                self.w.brief = None;
                self.w.phase = Phase::Planning;
                self.hold(Hold::OwnerDirection);
            }
            _ => {
                if let Choice::FollowUp(link) = choice {
                    self.w.follow_ups.push(link.clone());
                }
                self.stop(at);
            }
        }
        Outcome::Applied
    }

    /// Moves the offer of a decided Gate to the approvals. If the Gate is already void, the
    /// approval still counts for a merge between its own date and the date of the void.
    fn approved_late(&mut self, at: Option<u64>, native: &str, choice: &Choice) {
        let mut offers = self.w.offers.iter();
        if let Some(index) = offers.position(|offer| offer.gate == native) {
            let offer = self.w.offers.remove(index);
            if *choice == Choice::Approve {
                self.w.approvals.push(Approval { at, ..offer });
            }
        }
    }

    /// Remembers the new Gate, so that facts can void it before its decision is read.
    fn offer(&mut self) {
        let (Some(gate), Some(candidate)) = (&self.w.gate, &self.w.candidate) else {
            return;
        };
        if gate.purpose != Purpose::Accept {
            return;
        }
        let checks = self.w.policy.required_checks.iter();
        let state = |check: &String| Some((check.clone(), self.w.current_check(check)?.clone()));
        self.w.offers.push(Approval {
            gate: unnamed(gate.number),
            candidate: candidate.clone(),
            binding: gate.binding.clone(),
            evidence: gate.evidence.clone(),
            checks: checks.filter_map(state).collect(),
            at: None,
            void: None,
        });
    }

    /// The rule for a choice. `None` if this Gate does not offer it.
    fn offered(&self, gate: &Gate, choice: &Choice) -> Option<Rule> {
        only(matching(&View::AwaitingOwner {
            purpose: gate.purpose,
            code: self.code(),
            choice: Some(choice.clone()),
        }))
    }

    fn refuses(&self, native: &str, choice: &Choice) -> bool {
        let mut gate = self.w.gate.iter();
        gate.any(|g| g.native.as_deref() == Some(native) && self.offered(g, choice).is_none())
    }

    fn gate_revoked(&mut self, at: Option<u64>, native: &str) -> Outcome {
        if self.w.past_gates.contains(native) {
            return Outcome::Late;
        }
        let current = self
            .w
            .gate
            .as_ref()
            .is_some_and(|gate| gate.native.as_deref() == Some(native));
        if !current {
            return Outcome::Pending;
        }
        if self.frozen() {
            return Outcome::NotApplicable;
        }
        if !matches!(self.w.phase, Phase::AwaitingOwner | Phase::AwaitingMerge) {
            return Outcome::NotApplicable;
        }
        if self.code() && !self.merge_known {
            return self.wait_for_merge_state();
        }
        self.rule(Rule::X3);
        self.renew_gate(at);
        self.hold(Hold::OwnerDirection);
        Outcome::Applied
    }

    /// Replaces the Gate by a new one with the same purpose and outcome.
    fn renew_gate(&mut self, at: Option<u64>) {
        self.void_approvals(at);
        if let Some(gate) = self.w.gate.clone() {
            self.retire_gate();
            self.w.gates_used += 1;
            self.w.gate = Some(Gate {
                number: self.w.gates_used,
                native: None,
                ..gate
            });
            self.offer();
        }
        self.w.phase = Phase::AwaitingOwner;
    }

    fn merged(&mut self, merge: &Merge) -> Outcome {
        if self.w.admission.repository.as_ref() != Some(&merge.repository) {
            return Outcome::NotApplicable;
        }
        self.w.merge = Some(merge.clone());
        // Evidence in conflict cannot show that the approval was valid.
        let conflict = self
            .w
            .holds
            .iter()
            .any(|open| matches!(open.hold, Hold::Conflict { .. }));
        let valid = self.w.approvals.iter().find(|approval| {
            let lasted = approval
                .void
                .as_ref()
                .is_none_or(|void| void.at.is_some_and(|at| at > merge.at));
            approval.candidate.subject() == merge.subject()
                && approval.at.is_some_and(|at| at < merge.at)
                && lasted
        });
        let approval = valid
            .filter(|_| !conflict && self.w.phase != Phase::Stopping && !self.frozen())
            .cloned();
        let view = View::AwaitingMerge {
            merged: approval.is_some(),
            closed: false,
        };
        let Some(rule) = only(matching(&view)) else {
            self.rule(Rule::X1);
            self.hold(Hold::UnacceptedMerge {
                commit: merge.commit.clone(),
            });
            return Outcome::Applied;
        };
        self.rule(rule);
        // The approval was voided by a fact that is later than the merge.
        if let Some(void) = approval.as_ref().and_then(|a| a.void.as_ref()) {
            let since = void.version;
            self.w.holds.retain(|open| {
                open.version < since
                    || matches!(
                        open.hold,
                        Hold::EffectUnknown { .. } | Hold::Conflict { .. }
                    )
            });
            self.supersede_round();
        }
        self.w.delivery = Some(Delivery::Merge {
            merge: merge.clone(),
            approval: approval.map(Box::new),
            reconciled_by: None,
        });
        self.delivered();
        Outcome::Applied
    }

    fn delivered(&mut self) {
        self.w.phase = match self.w.admission.disposition {
            Disposition::NoChange => Phase::Completed,
            Disposition::Show(_) => Phase::Reconciling,
        };
    }

    /// Goes to `Stopping`. Holds that wait for more work have nothing left to wait for.
    fn stop(&mut self, at: Option<u64>) {
        self.void_approvals(at);
        self.supersede_round();
        self.retire_gate();
        self.release_work_holds();
        self.clear_where(|hold| matches!(hold, Hold::UnacceptedMerge { .. }));
        self.w.phase = Phase::Stopping;
    }

    fn release_work_holds(&mut self) {
        self.clear_where(|hold| match hold {
            Hold::AttemptFailed { .. }
            | Hold::ForeignChange { .. }
            | Hold::ReviewInconclusive { .. }
            | Hold::OwnerDirection => true,
            Hold::Prerequisite(item) => !matches!(item, Prerequisite::External { .. }),
            _ => false,
        });
    }

    fn instructed(&mut self, at: Option<u64>, id: &str, instruction: &Instruction) -> Outcome {
        if let Instruction::ResolveMerge { commit, choice } = instruction {
            let hold = Hold::UnacceptedMerge {
                commit: commit.clone(),
            };
            if !self.has(&hold) {
                return Outcome::NotApplicable;
            }
            match choice {
                MergeChoice::Deliver => {
                    self.clear(&hold);
                    self.supersede_round();
                    self.release_work_holds();
                    let owner = Some(id.to_owned());
                    let approval = match self.w.delivery.take() {
                        Some(Delivery::Merge { approval, .. }) => approval,
                        Some(Delivery::Artifact { digest, gate, .. }) => {
                            self.w.delivery = Some(Delivery::Artifact {
                                digest,
                                gate,
                                reconciled_by: owner.clone(),
                            });
                            None
                        }
                        None => None,
                    };
                    if let Some(merge) = self.w.merge.clone() {
                        self.w.delivery = Some(Delivery::Merge {
                            merge,
                            approval,
                            reconciled_by: owner,
                        });
                    }
                    self.delivered();
                }
                MergeChoice::FollowUp(link) => {
                    self.w.follow_ups.push(link.clone());
                    self.stop(at);
                }
            }
            return Outcome::Applied;
        }
        if self.frozen() {
            return Outcome::NotApplicable;
        }
        match instruction {
            Instruction::GrantAttempts(0) | Instruction::ResolveMerge { .. } => {
                return Outcome::NotApplicable;
            }
            Instruction::GrantAttempts(count) => {
                self.w.granted_attempts = self.w.granted_attempts.saturating_add(*count);
            }
            Instruction::GrantScope(patterns) => {
                if patterns.is_empty() || !patterns.iter().all(|p| valid_pattern(p)) {
                    return Outcome::NotApplicable;
                }
                self.w.granted_scope.extend(patterns.iter().cloned());
            }
            Instruction::ChangeAcceptance(brief) => {
                if !complete(brief) || !self.adjustable() {
                    return Outcome::NotApplicable;
                }
                let outcome = self.change(at, |w| w.brief = Some(brief.clone()));
                if outcome != Outcome::Applied {
                    return outcome;
                }
            }
            Instruction::NewGate => {
                if !self.has(&Hold::OwnerDirection) {
                    return Outcome::NotApplicable;
                }
                if self.w.phase == Phase::AwaitingMerge {
                    self.renew_gate(at);
                }
            }
            Instruction::AuthorizeTicketWrite => {
                return if self.clear(&Hold::TicketWrite) {
                    Outcome::Applied
                } else {
                    Outcome::NotApplicable
                };
            }
            Instruction::ReplaceReviewer { slot, pin } => return self.replace_reviewer(slot, pin),
            Instruction::ChangePolicy(policy) => {
                if !self.usable_policy(policy) || !self.adjustable() {
                    return Outcome::NotApplicable;
                }
                let outcome = self.change(at, |w| w.policy = (**policy).clone());
                if outcome == Outcome::Applied {
                    // These depend on the policy. The rules open them again if they still apply.
                    self.clear_where(|hold| {
                        matches!(
                            hold,
                            Hold::Prerequisite(
                                Prerequisite::CheckRun { .. }
                                    | Prerequisite::CheckResult { .. }
                                    | Prerequisite::Reviewers
                                    | Prerequisite::Support(_)
                            )
                        )
                    });
                }
                return outcome;
            }
        }
        self.clear(&Hold::OwnerDirection);
        Outcome::Applied
    }

    fn usable_policy(&self, policy: &ProjectPolicy) -> bool {
        policy.validate().is_ok() && policy.project_id == self.w.admission.project_id
    }

    fn adjustable(&self) -> bool {
        !matches!(self.w.phase, Phase::Reconciling | Phase::Stopping)
    }

    fn reconciled(&mut self, fact: &Fact) -> Outcome {
        let key = self.key(fact);
        if !self.clear(&Hold::Conflict { key: key.clone() }) {
            return Outcome::NotApplicable;
        }
        let payload = digest(&fact.body);
        let stored = self.w.ledger.facts.remove(&key);
        if let Some(stored) = stored.filter(|stored| stored.digest == payload) {
            self.w.ledger.facts.insert(key.clone(), stored);
            self.dated_again(&key, fact);
            return Outcome::Applied;
        }
        if let Some(at) = self.corrected_while_waiting(&key, fact) {
            let recorded = Recorded {
                digest: payload,
                at,
                outcome: Outcome::Pending,
                version: self.w.version,
            };
            self.w.ledger.facts.insert(key, recorded);
            return Outcome::Applied;
        }
        let outcome = self.corrected(fact);
        if outcome == Outcome::Pending {
            // The same source read is needed again, so the conflict stays visible.
            if let Some(stored) = stored_again(&self.before, &key) {
                self.w.ledger.facts.insert(key.clone(), stored);
            }
            self.hold(Hold::Conflict { key });
            return outcome;
        }
        self.answered.insert(key.clone());
        let recorded = Recorded {
            digest: payload,
            at: fact.at,
            outcome,
            version: self.w.version,
        };
        // A merge with another commit gets its own key.
        let now = self.key(fact);
        self.w.ledger.facts.insert(now, recorded.clone());
        self.w.ledger.facts.insert(key, recorded);
        Outcome::Applied
    }

    /// The false value still waits, so nothing was concluded from it. Returns the date of the
    /// new value. `None` if the fact does not wait.
    fn corrected_while_waiting(&mut self, key: &str, fact: &Fact) -> Option<Option<u64>> {
        let mut pending = self.w.pending.iter_mut();
        let waiting = pending.find(|pending| pending.key == key)?;
        let at = waiting.fact.at.min(fact.at);
        if let Body::ReviewerSettled {
            verdict: Some(verdict),
            ..
        } = &waiting.fact.body
        {
            waiting.earlier.push(verdict.clone());
        }
        waiting.fact = Fact {
            at,
            body: match &fact.body {
                // A correction creates no approval, so the owner gets a new Gate.
                Body::GateDecided {
                    gate,
                    choice: Choice::Approve,
                } => Body::GateRevoked { gate: gate.clone() },
                body => body.clone(),
            },
        };
        Some(at)
    }

    /// Replaces a value that its source declared false. Every conclusion from the false value
    /// loses its effect from the start, so the date of the correction does not matter.
    fn corrected(&mut self, fact: &Fact) -> Outcome {
        let concludes = matches!(
            fact.body,
            Body::BriefAccepted(_)
                | Body::Settled { .. }
                | Body::ReviewerSettled { .. }
                | Body::GateDecided { .. }
                | Body::Owner { .. }
        );
        if concludes && self.judging() && self.code() && !self.merge_known && !self.frozen() {
            return self.wait_for_merge_state();
        }
        match &fact.body {
            Body::BriefAccepted(brief) => {
                let revision = self.w.brief.as_ref().map(|brief| brief.revision);
                if revision != Some(brief.revision) || !complete(brief) {
                    return self.apply_and_doubt(fact);
                }
                let voided = self.voided_by(&fact.body);
                if self.adjustable() {
                    self.change(None, |w| w.brief = Some(brief.clone()));
                }
                self.void_as_of(&voided, None);
                Outcome::Applied
            }
            Body::Settled { dispatch, result } => {
                let Some(index) = self.dispatch(dispatch) else {
                    return Outcome::Pending;
                };
                match self.w.dispatches[index].role {
                    Role::Support(_) => Outcome::Applied,
                    Role::Reviewer { .. } => self.corrected_verdict(dispatch, None),
                    Role::Attempt(number) => self.corrected_attempt(number, result),
                }
            }
            Body::ReviewerSettled { dispatch, verdict } => {
                self.corrected_verdict(dispatch, verdict.as_ref())
            }
            Body::GateDecided { gate, .. } => {
                if !self
                    .w
                    .approvals
                    .iter()
                    .any(|approval| approval.gate == *gate)
                {
                    return self.apply(fact);
                }
                self.void_as_of(&BTreeSet::from([gate.clone()]), None);
                if self.w.phase == Phase::AwaitingMerge {
                    self.gate_revoked(None, gate);
                }
                Outcome::Applied
            }
            Body::Owner { .. } => {
                // Nothing can tell what the owner wants instead, so the engine asks.
                self.void_approvals(None);
                match self.w.phase {
                    Phase::Stopping => {}
                    Phase::Reconciling => {
                        self.reopen();
                    }
                    _ if self.frozen() => {}
                    phase => {
                        if matches!(phase, Phase::AwaitingOwner | Phase::AwaitingMerge) {
                            self.rule(Rule::X3);
                            self.renew_gate(None);
                        }
                        self.hold(Hold::OwnerDirection);
                    }
                }
                Outcome::Applied
            }
            Body::Ticket {
                ticket_id,
                version,
                column,
            } => match &mut self.w.ticket {
                Some(ticket)
                    if ticket.version == *version && *ticket_id == self.w.admission.ticket_id =>
                {
                    ticket.column.clone_from(column);
                    Outcome::Applied
                }
                _ => self.apply(fact),
            },
            Body::Check(check) => {
                // An approval that used the false result was never valid. Another one is judged
                // by the date of the result.
                let used = |approval: &&Approval| {
                    approval.checks.get(&check.check).is_some_and(|state| {
                        (state.run, state.attempt) == (check.run, check.attempt)
                            && state.jobs.contains_key(&check.job)
                    })
                };
                let approvals = self.w.approvals.iter().chain(&self.w.offers).filter(used);
                let used: BTreeSet<_> = approvals.map(|approval| approval.gate.clone()).collect();
                let voided = &self.voided_by(&fact.body) & &used;
                let outcome = self.apply_and_doubt(fact);
                if outcome != Outcome::Pending {
                    self.void_as_of(&voided, None);
                }
                outcome
            }
            Body::Merged(_) => {
                // The decision on the false merge is not needed any more.
                if let Some(Merge { commit, .. }) = self.w.merge.clone() {
                    self.clear(&Hold::UnacceptedMerge { commit });
                }
                self.apply(fact)
            }
            _ => self.apply_and_doubt(fact),
        }
    }

    /// The attempt ended in another way, so its result is judged again.
    fn corrected_attempt(&mut self, number: u32, result: &Settlement) -> Outcome {
        if self.unstarted() {
            self.w.attempt = self.w.previous_attempt.take();
        }
        let current = self.w.attempt.as_ref().is_some_and(|a| a.number == number);
        if !current {
            // A later attempt replaced the result. Only the approvals before that one used it.
            let old = self.w.approvals.iter().filter(|a| a.void.is_some());
            let gates = old.map(|approval| approval.gate.clone()).collect();
            self.void_as_of(&gates, None);
            return Outcome::Late;
        }
        self.void_approvals(None);
        if self.frozen() || matches!(self.w.phase, Phase::Planning | Phase::Stopping) {
            return Outcome::Applied;
        }
        if let Some(attempt) = &mut self.w.attempt {
            let old = attempt.settled.replace(result.clone());
            attempt.failed = false;
            attempt.unconfirmed = false;
            if let Some(Settlement::Succeeded { fixes, .. }) = old {
                let claimed = &mut self.w.claimed_fixes;
                claimed.retain(|id, patch| fixes.get(id) != Some(patch));
            }
        }
        if let Settlement::Succeeded { signals, fixes, .. } = result {
            self.w.added_signals.extend(signals);
            self.w.claimed_fixes.extend(fixes.clone());
        }
        self.clear(&Hold::AttemptFailed { attempt: number });
        self.supersede_round();
        self.retire_gate();
        self.w.review = None;
        self.w.phase = Phase::Implementing;
        Outcome::Applied
    }

    /// The reviewer gave another verdict. The finding of the old one stays until its reviewer
    /// withdraws it.
    fn corrected_verdict(&mut self, native: &str, verdict: Option<&Verdict>) -> Outcome {
        let replaced = |slot: &SlotState| slot.former.iter().any(|former| former == native);
        let given = |slot: &SlotState| {
            replaced(slot) || slot.reviewer.as_deref() == Some(native) && slot.result.is_some()
        };
        if let Some(active) = self.w.active.as_mut().filter(|active| !active.closed)
            && let Some(index) = active.slots.iter().position(given)
        {
            let (result, verdict) = judged(active, verdict);
            let slot = &mut active.slots[index];
            let name = slot.slot.clone();
            let hold = (!replaced(slot)).then(|| {
                slot.result = Some(result);
                slot.verdict.clone_from(&verdict);
                Hold::ReviewInconclusive {
                    round: active.number,
                    slot: name.clone(),
                }
            });
            let active = active.clone();
            if let Some(hold) = hold {
                self.clear(&hold);
            }
            if let Some(verdict) = verdict {
                self.raise(&active, &name, native, &verdict, true);
            }
            if !self.frozen() {
                self.close_round();
            }
            return Outcome::Applied;
        }
        let evidence = self.w.evidence_digest();
        let mut corrected = None;
        for round in &mut self.w.rounds {
            let last = round.history.len().saturating_sub(1);
            for (place, active) in round.history.iter_mut().enumerate() {
                if let Some(index) = active.slots.iter().position(given) {
                    let (result, verdict) = judged(active, verdict);
                    let slot = &mut active.slots[index];
                    let name = slot.slot.clone();
                    // The verdict of a replaced reviewer only adds what it says against the change.
                    let against = replaced(slot);
                    if against && result != SlotResult::Blocking {
                        return Outcome::Applied;
                    }
                    if !against {
                        slot.result = Some(result);
                        slot.verdict.clone_from(&verdict);
                    }
                    let outcome = round_outcome(active, against).filter(|_| active.closed);
                    if active.closed && place == last {
                        round.outcome = match (round.outcome, outcome) {
                            (_, Some(RoundOutcome::Blocked)) => outcome,
                            (Some(RoundOutcome::Passed), Some(RoundOutcome::Passed)) => outcome,
                            // A correction never makes a round pass.
                            _ => Some(RoundOutcome::Superseded),
                        };
                    }
                    corrected = Some((active.clone(), outcome, name, verdict));
                }
            }
        }
        let Some((active, outcome, slot, verdict)) = corrected else {
            return Outcome::Late;
        };
        self.record_round(&active, outcome, true);
        if let Some(verdict) = verdict {
            self.raise(&active, &slot, native, &verdict, true);
        }
        self.void_approvals(None);
        let open = self.w.active.as_ref().is_some_and(|active| !active.closed);
        let unaffected = open && evidence == self.w.evidence_digest();
        if self.judging() && !self.frozen() && !unaffected {
            self.rule(Rule::X7);
            self.void(None);
        }
        Outcome::Applied
    }

    // -----------------------------------------------------------------------------------------
    // Receipts

    fn receive(&mut self, intent: &Intent, receipt: &Receipt) {
        match (intent, receipt) {
            (Intent::RequestGate(request), Receipt::GateOpened { native }) => {
                let unnamed = unnamed(request.number);
                for offer in self.w.offers.iter_mut().filter(|o| o.gate == unnamed) {
                    offer.gate.clone_from(native);
                }
                match &mut self.w.gate {
                    Some(gate) if gate.number == request.number => {
                        gate.native = Some(native.clone());
                    }
                    _ => {
                        self.w.past_gates.insert(native.clone());
                    }
                }
            }
            (
                intent,
                Receipt::Dispatched {
                    native,
                    session,
                    effective,
                },
            ) => {
                let (role, pin) = match intent {
                    Intent::DispatchSupport { role, pin } => (Role::Support(*role), pin),
                    Intent::DispatchAttempt { number, pin, .. } => (Role::Attempt(*number), pin),
                    Intent::DispatchReviewer {
                        round,
                        slot,
                        pin,
                        rechecks,
                        ..
                    } => {
                        // A receipt fills only the slot of exactly its own request.
                        if let Some(active) = &mut self.w.active
                            && (active.number, active.rechecks) == (*round, *rechecks)
                            && let Some(state) = active.slots.iter_mut().find(|state| {
                                state.slot == *slot
                                    && state.reviewer.is_none()
                                    && state.result.is_none()
                            })
                        {
                            state.reviewer = Some(native.clone());
                        }
                        let role = Role::Reviewer {
                            round: *round,
                            slot: slot.clone(),
                        };
                        (role, pin)
                    }
                    _ => return,
                };
                self.w.dispatches.push(Dispatch {
                    native: native.clone(),
                    role,
                    session: session.clone(),
                    pin: pin.clone(),
                    settled: false,
                });
                self.verify_worker(self.w.dispatches.len() - 1, effective);
            }
            _ => {}
        }
    }

    /// Rule 3, or hold `prerequisite`. The worker is not restarted.
    fn verify_worker(&mut self, index: usize, effective: &Effective) {
        let dispatch = &self.w.dispatches[index];
        let pin = &dispatch.pin;
        let model = effective.provider.as_ref() == Some(&pin.provider)
            && effective.model.as_ref() == Some(&pin.model)
            && effective.effort.as_ref() == Some(&pin.effort);
        let others = || {
            self.w
                .dispatches
                .iter()
                .filter(|o| o.native != dispatch.native)
        };
        let placed = match &dispatch.role {
            Role::Attempt(_) => effective.worktree.as_ref() == Some(&self.w.admission.worktree_id),
            Role::Support(_) => true,
            // A reviewer is a different session from every attempt and from the other slots.
            Role::Reviewer { round, slot } => others().all(|other| {
                let related = match &other.role {
                    Role::Attempt(_) => true,
                    Role::Support(_) => false,
                    Role::Reviewer { round: r, slot: s } => r == round && s != slot,
                };
                !related || other.session != dispatch.session
            }),
        };
        let attempt = matches!(dispatch.role, Role::Attempt(_));
        let item = Prerequisite::Pin {
            dispatch: dispatch.native.clone(),
        };
        if model && placed {
            let implementing = self.w.phase == Phase::Implementing && attempt;
            let view = View::Implementing {
                receipt: implementing,
                attempt: AttemptView::Live,
            };
            if let Some(rule) = only(matching(&view)) {
                self.rule(rule);
            }
            self.clear(&Hold::Prerequisite(item));
        } else {
            self.missing(item);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Phase rules

    /// Applies facts that became usable and phase rules until nothing changes.
    fn settle(&mut self) {
        while !self.quiet {
            let mut progressed = false;
            for pending in std::mem::take(&mut self.w.pending) {
                if pending.needs_merge_state {
                    self.w.pending.push(pending);
                    continue;
                }
                let Pending {
                    key, fact, earlier, ..
                } = pending;
                let outcome = self.apply_or_keep(&key, &fact, earlier);
                if outcome != Outcome::Pending {
                    if let Some(recorded) = self.w.ledger.facts.get_mut(&key) {
                        recorded.outcome = outcome;
                        recorded.version = self.w.version;
                    }
                    progressed = true;
                }
            }
            if !self.w.phase.terminal() && !self.frozen() {
                progressed |= self.step();
            }
            if !progressed {
                break;
            }
        }
        if !self.quiet {
            let since = self.since.take();
            self.publish(since);
        }
    }

    /// Updates the history of the PR, and remembers the change with the date of its facts.
    fn publish(&mut self, since: Option<Option<u64>>) {
        if !self.before.phase.terminal() {
            self.update_line();
            self.remember(since.flatten(), since.is_none());
        }
    }

    fn step(&mut self) -> bool {
        if self.drop_stale_holds() {
            return true;
        }
        match self.w.phase {
            Phase::Planning => self.plan_work(),
            Phase::Implementing => self.implement(),
            Phase::Verifying => self.verify(),
            Phase::Reviewing => self.review(),
            Phase::AwaitingMerge => {
                let closed = self.w.candidate.as_ref().is_some_and(|c| !c.open);
                let view = View::AwaitingMerge {
                    merged: false,
                    closed,
                };
                self.direct(&view)
            }
            Phase::Reconciling => {
                let shown = match (&self.w.admission.disposition, &self.w.ticket) {
                    (Disposition::Show(column), Some(ticket)) => *column == ticket.column,
                    _ => false,
                };
                let Some(rule) = only(matching(&View::Reconciling { shown })) else {
                    return false;
                };
                self.rule(rule);
                self.clear(&Hold::TicketWrite);
                self.w.phase = Phase::Completed;
                true
            }
            Phase::Stopping => {
                let view = View::Stopping {
                    settled: self.w.dispatches.iter().all(|dispatch| dispatch.settled),
                    unknown_effect: self
                        .w
                        .ledger
                        .effects
                        .iter()
                        .any(|effect| effect.state.unsettled()),
                };
                let Some(rule) = only(matching(&view)) else {
                    return false;
                };
                self.rule(rule);
                self.w.phase = Phase::Cancelled;
                true
            }
            Phase::AwaitingOwner | Phase::Completed | Phase::Cancelled => false,
        }
    }

    /// Clears holds whose exact subject no longer exists or no longer lacks anything.
    fn drop_stale_holds(&mut self) -> bool {
        let needed: BTreeSet<String> = self.needed().into_iter().map(|(key, _)| key).collect();
        let reviewers = self.w.phase != Phase::Verifying
            || self
                .w
                .decide_review()
                .is_some_and(|decision| self.w.reviewers_for(decision.slots).is_ok());
        let claimed = self.adopted_elsewhere().is_none();
        self.clear_where(|hold| match hold {
            Hold::Prerequisite(Prerequisite::Effect { key }) => !needed.contains(key),
            Hold::Prerequisite(Prerequisite::Reviewers) => reviewers,
            Hold::Conflict { key } => key.starts_with("line:") && claimed,
            _ => false,
        })
    }

    /// Opens `owner_direction` for the rules that only do that.
    fn direct(&mut self, view: &View) -> bool {
        match only(matching(view)) {
            Some(rule) => {
                self.rule(rule);
                self.hold(Hold::OwnerDirection)
            }
            None => false,
        }
    }

    /// The matching rule, unless it has to wait for an open hold.
    fn ready(&self, view: &View) -> Option<Rule> {
        only(matching(view)).filter(|rule| self.w.holds.is_empty() || !rule.waits_for_holds())
    }

    fn support_pin(&self, role: Support) -> Option<&Pin> {
        match role {
            Support::Lead => self.w.policy.roles.lead.as_ref(),
            Support::Research => self.w.policy.roles.research.as_ref(),
        }
    }

    fn support_settled(&self, role: Support) -> bool {
        self.w
            .dispatches
            .iter()
            .any(|dispatch| dispatch.role == Role::Support(role) && dispatch.settled)
    }

    fn plan_work(&mut self) -> bool {
        let wanted = self.w.admission.support.clone();
        for role in &wanted {
            if self.support_pin(*role).is_none() && self.missing(Prerequisite::Support(*role)) {
                return true;
            }
        }
        let view = View::Planning {
            brief: self.w.brief.is_some(),
            support_settled: wanted.iter().all(|role| self.support_settled(*role)),
            attempts_remain: self.w.attempts_remain(),
        };
        match self.ready(&view) {
            Some(Rule::R2) => {
                self.rule(Rule::R2);
                self.start_attempt(AttemptKind::Implement, AttemptBrief::default());
                true
            }
            Some(_) => self.direct(&view),
            None => false,
        }
    }

    fn start_attempt(&mut self, kind: AttemptKind, brief: AttemptBrief) {
        // The number of a plan that never started is free again.
        let number = self.w.last_attempt() + 1;
        self.w.attempts_used = self.w.attempts_used.max(number);
        self.w.previous_attempt = self.w.attempt.take();
        self.w.attempt = Some(Attempt {
            number,
            kind,
            brief,
            settled: None,
            unconfirmed: false,
            closed: false,
            failed: false,
        });
        self.supersede_round();
        self.w.review = None;
        self.w.phase = Phase::Implementing;
    }

    /// The source shows an open PR, or the artifact, at the head that the attempt settled with.
    fn confirmed(&self) -> bool {
        let settled = self.w.attempt.as_ref().and_then(|a| a.settled.as_ref());
        match (settled, &self.w.observed) {
            (Some(Settlement::Succeeded { head, .. }), Some(observed)) => {
                observed.open && observed.change.head == *head
            }
            _ => false,
        }
    }

    /// The PR belongs to another workflow that has not ended.
    fn adopted_elsewhere(&self) -> Option<String> {
        self.other_owner(&self.w.observed.as_ref()?.line)
    }

    fn other_owner(&self, line: &Line) -> Option<String> {
        let active = self.w.ledger.lines.get(line)?.active_workflow.as_ref()?;
        (*active != self.w.admission.workflow_id).then(|| format!("line:{line:?}:{active}"))
    }

    fn implement(&mut self) -> bool {
        let Some(attempt) = self.w.attempt.clone() else {
            return false;
        };
        if attempt.failed {
            let hold = Hold::AttemptFailed {
                attempt: attempt.number,
            };
            // The candidate stays without a second supplement, and the review level covers the
            // missing proof.
            let supplement = attempt.kind == AttemptKind::Supplement;
            let allowed = attempt.closed && (supplement || self.w.can_start_attempt());
            let cleared = allowed && self.clear(&hold);
            if supplement && !self.has(&hold) && self.w.holds.is_empty() {
                self.w.phase = Phase::Verifying;
                self.follow_source();
                return true;
            }
            if !self.has(&hold) && self.w.holds.is_empty() && self.w.can_start_attempt() {
                self.start_attempt(attempt.kind, attempt.brief);
                return true;
            }
            return cleared;
        }
        if self.unstarted() {
            let moved = self.w.candidate.is_some() && self.w.observed != self.w.candidate;
            let first = attempt.kind == AttemptKind::Implement;
            if moved && first {
                if let Some(key) = self.adopted_elsewhere() {
                    return self.hold(Hold::Conflict { key });
                }
                self.follow_source();
                return true;
            }
            let brief = self.refreshed(&attempt);
            if moved || !first && brief == AttemptBrief::default() {
                // The head or the reason of the plan is gone, so the rules decide again.
                self.w.attempt = self.w.previous_attempt.take();
                self.w.phase = Phase::Verifying;
                self.follow_source();
                return true;
            }
            if brief != attempt.brief {
                if let Some(current) = &mut self.w.attempt {
                    current.brief = brief;
                }
                return true;
            }
            if !self.permitted(&attempt) {
                return self.hold(Hold::OwnerDirection);
            }
        }
        let state = match &attempt.settled {
            None => AttemptView::Live,
            Some(Settlement::Succeeded { .. }) if self.confirmed() => AttemptView::Confirmed,
            Some(Settlement::Succeeded { .. }) if !attempt.unconfirmed => AttemptView::Unconfirmed,
            Some(_) => AttemptView::Failed,
        };
        let view = View::Implementing {
            receipt: false,
            attempt: state,
        };
        match only(matching(&view)) {
            Some(Rule::R4) => {
                if let Some(key) = self.adopted_elsewhere() {
                    return self.hold(Hold::Conflict { key });
                }
                self.rule(Rule::R4);
                self.adopt();
                self.w.phase = Phase::Verifying;
                true
            }
            Some(rule) => {
                self.rule(rule);
                if let Some(current) = &mut self.w.attempt {
                    current.failed = true;
                }
                self.hold(Hold::AttemptFailed {
                    attempt: attempt.number,
                });
                true
            }
            None => false,
        }
    }

    /// Takes a source that moved while no attempt of this workflow was running.
    fn follow_source(&mut self) {
        let identity = |c: &Candidate| (c.line.clone(), c.base_ref.clone(), c.change.head.clone());
        if self.w.observed.as_ref().map(identity) != self.w.candidate.as_ref().map(identity) {
            let last = self.w.chains.get("source");
            let change = last.map_or_else(|| self.key.clone(), |(_, key)| key.clone());
            self.hold(Hold::ForeignChange { change });
        }
        self.adopt();
    }

    /// Takes the observed PR or artifact as the candidate, unless another workflow has it.
    fn adopt(&mut self) {
        if self.w.observed.is_some() && self.adopted_elsewhere().is_none() {
            let before = std::mem::replace(&mut self.w.candidate, self.w.observed.clone());
            self.rebind(before.as_ref());
        }
    }

    /// The current attempt is only planned.
    fn unstarted(&self) -> bool {
        let mut attempt = self.w.attempt.iter();
        self.w.phase == Phase::Implementing
            && attempt.any(|attempt| attempt.settled.is_none() && !self.claimed(attempt))
    }

    fn claimed(&self, attempt: &Attempt) -> bool {
        let key = attempt_key(attempt);
        let mut effects = self.w.ledger.effects.iter();
        effects.any(|effect| {
            effect.key == key && (effect.state.unsettled() || effect.state == EffectState::Applied)
        })
    }

    /// The owner can change the limits and the scope before the attempt starts.
    fn permitted(&self, attempt: &Attempt) -> bool {
        let brief = &attempt.brief;
        let failures = brief.failures.iter().flat_map(|check| &check.failures);
        let findings = brief.findings.iter();
        let findings = findings.filter_map(|id| self.w.ledger.findings.get(id));
        let paths = failures
            .flat_map(|failure| &failure.repair_paths)
            .chain(findings.flat_map(|finding| &finding.repair_paths));
        let limit = self.w.policy.max_attempts;
        attempt.number <= limit.saturating_add(self.w.granted_attempts)
            && self.w.in_scope(&paths.cloned().collect())
    }

    /// The brief of an attempt that did not start, from the current evidence. It is empty if
    /// nothing asks for this attempt any more.
    fn refreshed(&self, attempt: &Attempt) -> AttemptBrief {
        match attempt.kind {
            AttemptKind::Implement => return attempt.brief.clone(),
            AttemptKind::Supplement if self.w.checks_view() == Checks::Passed => {
                return AttemptBrief {
                    missing_comparisons: self.w.missing_comparisons().unwrap_or_default(),
                    ..AttemptBrief::default()
                };
            }
            AttemptKind::Supplement => return AttemptBrief::default(),
            AttemptKind::Repair => {}
        }
        let reports = self.w.finding_reports();
        let named = |id: &String| attempt.brief.findings.contains(id);
        let findings = reports
            .into_iter()
            .filter(|(id, report)| match report {
                FindingReport::Absent => false,
                FindingReport::Carried => true,
                FindingReport::Undecided => named(id),
            })
            .map(|(id, _)| id);
        self.repair_brief(findings.collect())
    }

    fn repair_paths(&self, findings: &BTreeSet<String>) -> BTreeSet<String> {
        let findings = findings
            .iter()
            .filter_map(|id| self.w.ledger.findings.get(id))
            .flat_map(|finding| &finding.repair_paths);
        let failures = self.w.failures();
        let failures = failures.iter().flat_map(|check| &check.failures);
        findings
            .chain(failures.flat_map(|failure| &failure.repair_paths))
            .cloned()
            .collect()
    }

    fn can_repair(&self, findings: &BTreeSet<String>) -> bool {
        self.w.can_start_attempt() && self.w.in_scope(&self.repair_paths(findings))
    }

    fn repair_brief(&self, findings: BTreeSet<String>) -> AttemptBrief {
        let preventions = findings
            .iter()
            .filter_map(|id| self.w.ledger.findings.get(id))
            .filter(|finding| finding.needs_prevention && self.prevention_in_scope(finding))
            .map(|finding| finding.id.clone())
            .collect();
        AttemptBrief {
            failures: self.w.failures(),
            findings: findings.into_iter().collect(),
            preventions,
            missing_comparisons: Vec::new(),
        }
    }

    fn verify(&mut self) -> bool {
        let line = |candidate: &Candidate| candidate.line.clone();
        if self.w.observed.as_ref().map(line) != self.w.candidate.as_ref().map(line) {
            return match self.adopted_elsewhere() {
                Some(key) => self.hold(Hold::Conflict { key }),
                None => {
                    self.adopt();
                    true
                }
            };
        }
        let Some(decision) = self.w.decide_review() else {
            return false;
        };
        let carried: BTreeSet<String> = decision
            .findings
            .iter()
            .filter(|(_, report)| **report == FindingReport::Carried)
            .map(|(id, _)| id.clone())
            .collect();
        let view = View::Verifying {
            checks: self.w.checks_view(),
            carried: !carried.is_empty(),
            slots: decision.slots > 0,
            rounds_used: self.w.rounds_used,
            can_repair: self.can_repair(&carried),
            can_supplement: self.w.can_supplement(&decision),
            recheck: self.w.can_recheck(&decision),
        };
        let Some(rule) = self.ready(&view) else {
            return false;
        };
        if !matches!(rule, Rule::R9 | Rule::R10) {
            self.rule(rule);
        }
        match rule {
            Rule::R6 => {
                self.request_checks();
                false
            }
            Rule::R7 => {
                let brief = self.repair_brief(carried);
                self.start_attempt(AttemptKind::Repair, brief);
                true
            }
            Rule::R7a => {
                self.w.supplements_used = 1;
                let brief = AttemptBrief {
                    missing_comparisons: self.w.missing_comparisons().unwrap_or_default(),
                    ..AttemptBrief::default()
                };
                self.start_attempt(AttemptKind::Supplement, brief);
                true
            }
            Rule::R8 => self.hold(Hold::OwnerDirection),
            Rule::R8a => {
                self.open_gate(decision, Purpose::Accept, ReviewOutcome::NotRequired);
                true
            }
            Rule::R9 | Rule::R10 => {
                let recheck = rule == Rule::R9;
                match self.w.reviewers_for(decision.slots) {
                    Ok(reviewers) => {
                        self.rule(rule);
                        self.open_round(decision, reviewers, recheck);
                    }
                    Err(_) => {
                        self.w.review = Some(decision);
                        self.missing(Prerequisite::Reviewers);
                    }
                }
                true
            }
            _ => {
                let outcome = if self.w.unresolved_findings().is_empty() {
                    ReviewOutcome::Exhausted
                } else {
                    ReviewOutcome::Blocked
                };
                self.open_gate(decision, Purpose::Disposition, outcome);
                true
            }
        }
    }

    /// `needed` requests the checks without a run. Without permission each opens a hold.
    fn request_checks(&mut self) {
        if !self.w.policy.request_checks {
            for check in self.checks_without_run() {
                self.missing(Prerequisite::CheckRun { check });
            }
        }
    }

    fn checks_without_run(&self) -> Vec<String> {
        let Some(candidate) = &self.w.candidate else {
            return Vec::new();
        };
        let subject = candidate.subject();
        let required = self.w.policy.required_checks.iter();
        required
            .filter(|check| {
                self.w.no_run.contains(&no_run(&subject, check))
                    && self.w.current_check(check).is_none()
            })
            .cloned()
            .collect()
    }

    fn open_round(
        &mut self,
        decision: ReviewDecision,
        reviewers: Vec<(String, Pin)>,
        recheck: bool,
    ) {
        let Some(candidate) = &self.w.candidate else {
            return;
        };
        let judged = (candidate.line.clone(), candidate.change.clone());
        let (number, rechecks) = if recheck {
            let passed = self.w.rounds.iter_mut().rev();
            let mut passed = passed.filter(|r| r.outcome == Some(RoundOutcome::Passed));
            passed.next().map_or((0, 0), |round| {
                round.rechecks += 1;
                (round.number, round.rechecks)
            })
        } else {
            self.w.rounds_used += 1;
            let number = self.w.rounds_used;
            let round = Round {
                number,
                outcome: None,
                rechecks: 0,
                patch: candidate.change.patch.clone(),
                acceptance: self.w.acceptance_digest(),
                slots: reviewers.clone(),
                history: Vec::new(),
            };
            let slots = reviewers.len() as u8;
            let line = self.w.ledger.lines.entry(candidate.line.clone());
            let line = line.or_default();
            if slots > line.floor {
                line.floor = slots;
                line.floor_source = Some(FloorSource {
                    line: candidate.line.clone(),
                    workflow: self.w.admission.workflow_id.clone(),
                    round: number,
                });
            }
            self.w.rounds.push(round);
            (number, 0)
        };
        let undecided = decision
            .findings
            .iter()
            .filter(|(_, report)| **report == FindingReport::Undecided);
        self.w.active = Some(ActiveRound {
            number,
            recheck,
            rechecks,
            judged,
            binding: decision.binding.clone(),
            evidence: decision.evidence.clone(),
            slots: reviewers
                .into_iter()
                .map(|(slot, pin)| SlotState {
                    slot,
                    pin,
                    replacements: 0,
                    reviewer: None,
                    former: Vec::new(),
                    result: None,
                    verdict: None,
                })
                .collect(),
            must_answer: undecided.map(|(id, _)| id.clone()).collect(),
            closed: false,
        });
        self.w.review = Some(decision);
        self.w.phase = Phase::Reviewing;
    }

    fn open_gate(&mut self, decision: ReviewDecision, purpose: Purpose, outcome: ReviewOutcome) {
        let (Some(binding), Some(evidence)) = (self.w.binding_digest(), self.w.evidence_digest())
        else {
            return;
        };
        let unresolved = self.w.unresolved_findings();
        // The owner sees the last round, or every round if the question is how to go on.
        let rounds = self.w.rounds.iter().flat_map(|round| &round.history);
        let skipped = match (purpose, outcome) {
            (Purpose::Disposition, _) => 0,
            (_, ReviewOutcome::NotRequired) => usize::MAX,
            _ => rounds.clone().count().saturating_sub(1),
        };
        let reviews: Vec<_> = rounds.skip(skipped).cloned().collect();
        let outcome_digest = digest(&(purpose, outcome, &decision, &unresolved, &reviews));
        self.w.gates_used += 1;
        self.w.gate = Some(Gate {
            number: self.w.gates_used,
            purpose,
            outcome,
            binding,
            evidence,
            decision: decision.clone(),
            unresolved,
            rounds_used: self.w.rounds_used,
            reviews,
            outcome_digest,
            native: None,
        });
        self.offer();
        self.w.review = Some(decision);
        self.w.active = None;
        self.w.phase = Phase::AwaitingOwner;
    }

    fn review(&mut self) -> bool {
        let Some(active) = self.w.active.clone() else {
            return false;
        };
        let results = || active.slots.iter().map(|slot| slot.result);
        let blocking = self.w.unresolved_findings();
        let view = View::Reviewing {
            settled: results().any(|result| result.is_some()),
            open: results().any(|result| result.is_none()),
            blocking: self.raised(&active)
                || results().any(|result| result == Some(SlotResult::Blocking)),
            unusable: results().any(|result| result == Some(SlotResult::Unusable)),
            rounds_used: self.w.rounds_used,
            can_repair: self.can_repair(&blocking),
        };
        let Some(rule) = self.ready(&view) else {
            return false;
        };
        self.rule(rule);
        match rule {
            Rule::R13 => {
                let brief = self.repair_brief(blocking);
                self.start_attempt(AttemptKind::Repair, brief);
                true
            }
            Rule::R13a => self.hold(Hold::OwnerDirection),
            Rule::R15 => {
                let mut opened = false;
                for slot in &active.slots {
                    if slot.result == Some(SlotResult::Unusable) {
                        opened |= self.hold(Hold::ReviewInconclusive {
                            round: active.number,
                            slot: slot.slot.clone(),
                        });
                    }
                }
                opened
            }
            Rule::R14 | Rule::R16 => {
                let Some(decision) = self.w.review.clone() else {
                    return false;
                };
                let (purpose, outcome) = if rule == Rule::R14 {
                    (Purpose::Disposition, ReviewOutcome::Blocked)
                } else {
                    (Purpose::Accept, ReviewOutcome::Passed)
                };
                self.open_gate(decision, purpose, outcome);
                true
            }
            _ => false,
        }
    }

    // -----------------------------------------------------------------------------------------
    // Effects

    /// Every effect that the stored state still needs, with the key of the work.
    fn needed(&self) -> Vec<(String, Intent)> {
        let w = &self.w;
        if self.frozen() {
            return Vec::new();
        }
        match w.phase {
            Phase::Planning => w
                .admission
                .support
                .iter()
                .filter(|role| !self.support_settled(**role))
                .filter_map(|role| {
                    let pin = self.support_pin(*role)?.clone();
                    let intent = Intent::DispatchSupport { role: *role, pin };
                    Some((format!("support:{role:?}"), intent))
                })
                .collect(),
            Phase::Implementing => w
                .attempt
                .iter()
                .filter(|attempt| attempt.settled.is_none())
                .filter(|attempt| self.claimed(attempt) || self.permitted(attempt))
                .map(|attempt| {
                    let intent = Intent::DispatchAttempt {
                        number: attempt.number,
                        kind: attempt.kind,
                        pin: w.policy.roles.implementer.clone(),
                        worktree: w.admission.worktree_id.clone(),
                        brief: attempt.brief.clone(),
                    };
                    (attempt_key(attempt), intent)
                })
                .collect(),
            Phase::Verifying if w.policy.request_checks => {
                let Some(candidate) = &w.candidate else {
                    return Vec::new();
                };
                let subject = candidate.subject();
                self.checks_without_run()
                    .into_iter()
                    .map(|check| {
                        let key = format!("check:{}", no_run(&subject, &check));
                        let subject = subject.clone();
                        (key, Intent::RequestCheck { subject, check })
                    })
                    .collect()
            }
            Phase::Reviewing => {
                let (Some(active), Some(decision)) = (&w.active, &w.review) else {
                    return Vec::new();
                };
                active
                    .slots
                    .iter()
                    .filter(|slot| slot.result.is_none())
                    .map(|slot| {
                        let key = format!(
                            "review:{}.{}:{}:{}",
                            active.number, active.rechecks, slot.slot, slot.replacements
                        );
                        let intent = Intent::DispatchReviewer {
                            round: active.number,
                            slot: slot.slot.clone(),
                            pin: slot.pin.clone(),
                            recheck: active.recheck,
                            rechecks: active.rechecks,
                            binding: active.binding.clone(),
                            evidence: active.evidence.clone(),
                            signals: decision.signals.keys().copied().collect(),
                            must_answer: active.must_answer.clone(),
                            open_risks: decision.open_risks.clone(),
                        };
                        (key, intent)
                    })
                    .collect()
            }
            Phase::AwaitingOwner => w
                .gate
                .iter()
                .filter(|gate| gate.native.is_none())
                .map(|gate| {
                    let intent = Intent::RequestGate(Box::new(gate.clone()));
                    (format!("gate:{}", gate.number), intent)
                })
                .collect(),
            Phase::Reconciling => match &w.admission.disposition {
                Disposition::Show(column) => {
                    let intent = Intent::WriteTicket {
                        ticket_id: w.admission.ticket_id.clone(),
                        column: column.clone(),
                    };
                    vec![("ticket".to_owned(), intent)]
                }
                Disposition::NoChange => Vec::new(),
            },
            Phase::Stopping => w
                .dispatches
                .iter()
                .filter(|dispatch| !dispatch.settled)
                .map(|dispatch| {
                    let intent = Intent::Stop {
                        dispatch: dispatch.native.clone(),
                    };
                    (format!("stop:{}", dispatch.native), intent)
                })
                .collect(),
            Phase::AwaitingMerge | Phase::Verifying | Phase::Completed | Phase::Cancelled => {
                Vec::new()
            }
        }
    }

    fn scopes(&self, intent: &Intent) -> BTreeSet<String> {
        let admission = &self.w.admission;
        let worktree = format!(
            "worktree:{}:{}",
            admission.runtime_id, admission.worktree_id
        );
        let line =
            self.w.candidate.as_ref().map(|candidate| {
                format!("line:{}:{:?}", admission.repository_key(), candidate.line)
            });
        match intent {
            Intent::DispatchAttempt { .. } => line.into_iter().chain([worktree]).collect(),
            Intent::Stop { .. } => BTreeSet::from([worktree]),
            Intent::RequestCheck { .. } | Intent::RequestGate(_) => line.into_iter().collect(),
            Intent::WriteTicket { ticket_id, .. } => {
                BTreeSet::from([format!("ticket:{}:{ticket_id}", admission.project_id)])
            }
            // A reviewer and a support role only read.
            Intent::DispatchReviewer { .. } | Intent::DispatchSupport { .. } => BTreeSet::new(),
        }
    }

    /// Drops planned effects that are no longer needed, and plans the missing ones.
    fn plan(&mut self) {
        let needed = self.needed();
        let (binding, evidence) = (self.w.binding_digest(), self.w.evidence_digest());
        for effect in &mut self.w.ledger.effects {
            // The other requests contain the evidence, or do not depend on it.
            let attempt = matches!(effect.intent, Intent::DispatchAttempt { .. });
            let current = effect.binding == binding && (!attempt || effect.evidence == evidence);
            let wanted = current
                && needed
                    .iter()
                    .any(|(key, intent)| *key == effect.key && *intent == effect.intent);
            if effect.state == EffectState::Planned && !wanted {
                effect.state = EffectState::Dropped;
            }
        }
        let held = !self.w.holds.is_empty();
        for (key, intent) in needed {
            let exists = self.w.ledger.effects.iter().any(|effect| {
                effect.key == key
                    && !matches!(effect.state, EffectState::Dropped | EffectState::NotApplied)
            });
            if exists || (held && !matches!(intent, Intent::Stop { .. })) {
                continue;
            }
            let last = self.w.ledger.effects.last();
            let effect = Effect {
                sequence: last.map_or(1, |effect| effect.sequence + 1),
                key,
                binding: self.w.binding_digest(),
                evidence: self.w.evidence_digest(),
                version: self.w.version,
                scopes: self.scopes(&intent),
                intent,
                state: EffectState::Planned,
                receipt: None,
            };
            self.w.ledger.effects.push(effect);
        }
    }

    // -----------------------------------------------------------------------------------------
    // Result

    /// Updates the history of the PR, which later workflows and follow-ups read.
    fn update_line(&mut self) {
        let Some(candidate) = self.w.candidate.clone() else {
            return;
        };
        let workflow = self.w.admission.workflow_id.clone();
        for (line, record) in &mut self.w.ledger.lines {
            if *line != candidate.line && record.active_workflow.as_ref() == Some(&workflow) {
                record.active_workflow = None;
            }
        }
        let risks = self.open_risks(&candidate.change);
        let active = (!self.w.phase.terminal()).then_some(workflow);
        let record = self.w.ledger.lines.entry(candidate.line).or_default();
        record.active_workflow = active;
        record.change = Some(candidate.change);
        record.risks = risks;
        if let Some(decision) = &self.w.review {
            for (signal, paths) in &decision.signals {
                if signal.slots() > 0 {
                    record.pathless_signal |= paths.is_empty();
                    record.signal_paths.extend(paths.iter().cloned());
                }
            }
            record.follow_up.clone_from(&decision.follow_up);
        }
    }

    fn open_risks(&self, change: &Change) -> Vec<Risk> {
        let w = &self.w;
        let mut risks: Vec<Risk> = w
            .unresolved_findings()
            .iter()
            .filter_map(|id| w.ledger.findings.get(id))
            .map(|finding| Risk {
                id: finding.id.clone(),
                features: if finding.features.is_empty() {
                    change.features.clone()
                } else {
                    finding.features.clone()
                },
            })
            .collect();
        let accepted = matches!(
            w.phase,
            Phase::AwaitingMerge | Phase::Reconciling | Phase::Completed
        ) || w
            .gate
            .as_ref()
            .is_some_and(|gate| gate.purpose == Purpose::Accept);
        let reviewed = w
            .rounds
            .iter()
            .any(|round| round.outcome != Some(RoundOutcome::Passed))
            || w.review.as_ref().is_some_and(|review| review.slots > 0);
        if reviewed && !accepted {
            risks.push(Risk {
                id: format!("review:{}", w.admission.workflow_id),
                features: change.features.clone(),
            });
        }
        let unknown = w
            .ledger
            .effects
            .iter()
            .filter(|effect| effect.state == EffectState::Unknown);
        risks.extend(unknown.map(|effect| Risk {
            id: format!("effect:{}:{}", w.admission.workflow_id, effect.sequence),
            features: change.features.clone(),
        }));
        risks
    }

    fn finish(mut self) -> Decision {
        if !self.before.phase.terminal() {
            self.plan();
        }
        self.publish(None);
        // Nothing but the version differs, so a repeated observation writes nothing.
        let version = std::mem::replace(&mut self.w.version, self.before.version);
        if self.w != self.before {
            self.w.version = version;
        }
        Decision {
            workflow: self.w,
            outcomes: self.outcomes,
            rules: self.rules,
            moves: self.moves,
        }
    }
}

/// The name of a Gate whose receipt is not read yet.
fn unnamed(number: u32) -> String {
    format!("#{number}")
}

/// The part of the ledger that all workflows of a repository share.
fn shared(ledger: &Ledger) -> Ledger {
    Ledger {
        lines: ledger.lines.clone(),
        findings: ledger.findings.clone(),
        ..Ledger::default()
    }
}

fn attempt_key(attempt: &Attempt) -> String {
    format!("attempt:{}", attempt.number)
}

fn no_run(subject: &Subject, check: &str) -> String {
    format!("{}:{check}", subject.key())
}

fn stored_again(before: &Workflow, key: &str) -> Option<Recorded> {
    before.ledger.facts.get(key).cloned()
}

fn complete(brief: &Brief) -> bool {
    !brief.acceptance.is_empty()
        && !brief.scope.is_empty()
        && brief.scope.iter().all(|pattern| valid_pattern(pattern))
}

/// The table has at most one match. A test proves that for every view.
fn only(rules: Vec<Rule>) -> Option<Rule> {
    debug_assert!(rules.len() <= 1, "phase rules overlap: {rules:?}");
    rules.into_iter().next()
}
