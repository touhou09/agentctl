//! The workflow value and the facts that change it. No type here performs IO.

use super::policy::{Pin, ProjectPolicy, Signal};
use super::rules::{Choice, Purpose, Rule};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

/// Digest of the canonical JSON form. Maps are ordered, so equal values have equal digests.
pub fn digest(value: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(value).expect("workflow values always serialize");
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}

// ---------------------------------------------------------------------------------------------
// What is judged

/// The PR, or the artifact work of one workflow. The reviewer floor belongs to it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Line {
    Pr(u64),
    Artifact(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub sha: String,
    /// Identity of the patch. It is equal for a cherry-pick or a rebase of the same commit.
    pub patch: String,
    pub paths: BTreeSet<String>,
}

/// How a candidate relates to one accepted fix. A fix without an entry is not compared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FixRead {
    Unreadable,
    Compared {
        /// The bound base contains the merged PR with the fix.
        in_base: bool,
        /// The fix left lines in that base.
        lines_left: bool,
        /// The candidate changes one of those lines.
        lines_changed: bool,
    },
}

/// The diff from the bound base to the head, as the verification module reads it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub base: String,
    /// The head SHA, or the digest of the artifact.
    pub head: String,
    /// Identity of the complete patch.
    pub patch: String,
    /// The commits of the head that the base does not contain.
    pub commits: Vec<Commit>,
    /// Changed paths, with both names of a renamed file.
    pub paths: BTreeSet<String>,
    pub features: BTreeSet<String>,
    /// Existing test suites that the diff edits or removes.
    pub edited_suites: BTreeSet<String>,
    pub fixes: BTreeMap<String, FixRead>,
    /// The diff could be read and compared completely.
    pub comparable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub line: Line,
    /// `None` for an artifact.
    pub base_ref: Option<String>,
    pub open: bool,
    pub change: Change,
}

/// The subject of a check result.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Subject {
    pub line: Line,
    pub base: String,
    pub head: String,
}

impl Candidate {
    pub fn subject(&self) -> Subject {
        Subject {
            line: self.line.clone(),
            base: self.change.base.clone(),
            head: self.change.head.clone(),
        }
    }
}

impl Subject {
    pub fn key(&self) -> String {
        match &self.line {
            Line::Pr(number) => format!("pr-{number}@{}..{}", self.base, self.head),
            Line::Artifact(_) => format!("artifact@{}", self.head),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Admission and brief

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Disposition {
    NoChange,
    /// The ticket must show this column.
    Show(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Support {
    Lead,
    Research,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Admission {
    pub workflow_id: String,
    pub project_id: String,
    /// `None` for work without code.
    pub repository: Option<String>,
    pub ticket_id: String,
    pub disposition: Disposition,
    pub runtime_id: String,
    pub worktree_id: String,
    pub support: BTreeSet<Support>,
    /// The goal permits the engine to dispatch repairs and supplements.
    pub repairs_authorized: bool,
}

impl Admission {
    /// Scope of the PR history and the findings. Work without code gets one per project.
    pub fn repository_key(&self) -> String {
        match &self.repository {
            Some(repository) => repository.clone(),
            None => format!("project:{}", self.project_id),
        }
    }
}

/// An earlier PR that this work follows, with the reason why each open risk does not apply.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Follows {
    pub line: Line,
    pub risks: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brief {
    /// The version of the brief at its source.
    pub revision: u32,
    /// Scenario ID and criterion.
    pub acceptance: BTreeMap<String, String>,
    /// `None` is a missing declaration. An empty set is an explicit "none".
    pub signals: Option<BTreeSet<Signal>>,
    /// Path patterns that the work may change.
    pub scope: Vec<String>,
    pub follows: Option<Follows>,
}

// ---------------------------------------------------------------------------------------------
// Verification reports

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssertionResult {
    Passed,
    Failed,
    /// A selected test that did not run is not a pass.
    NotRun,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Contract {
    Unchanged,
    Changed,
    Incomplete { missing: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Failure {
    pub scenario: String,
    pub assertion: String,
    pub output: String,
    pub command: String,
    /// Paths that the repair has to change.
    pub repair_paths: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// Assertions and results by scenario ID.
    pub coverage: BTreeMap<String, BTreeMap<String, AssertionResult>>,
    /// Only the report of the `contract_check` counts.
    pub contract: Option<Contract>,
    /// Suites whose base version ran on the candidate and passed.
    pub base_suites: BTreeSet<String>,
    /// Edited suites with the proof that no input or assertion became weaker.
    pub proven_edits: BTreeSet<String>,
    pub failures: Vec<Failure>,
    pub failure_total: u32,
    /// Reference to the complete log. The log itself is never part of a report.
    pub log: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobStatus {
    Started,
    Passed,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub status: JobStatus,
    pub report: Option<Report>,
}

/// The newest run and attempt of one check for one subject.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckState {
    pub run: u64,
    pub attempt: u32,
    pub jobs: BTreeMap<String, Job>,
}

impl CheckState {
    /// `None` while a job has no final result.
    pub fn passed(&self) -> Option<bool> {
        let mut jobs = self.jobs.values();
        if jobs.any(|job| job.status == JobStatus::Started) {
            return None;
        }
        Some(
            self.jobs
                .values()
                .all(|job| job.status == JobStatus::Passed),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckFact {
    pub subject: Subject,
    pub check: String,
    pub run: u64,
    pub attempt: u32,
    pub job: String,
    pub status: JobStatus,
    pub report: Option<Report>,
}

// ---------------------------------------------------------------------------------------------
// Findings and review

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum FindingReport {
    Carried,
    Undecided,
    Absent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Answer {
    Fixed,
    DoesNotApply(String),
    StillBlocking,
}

impl Answer {
    /// `fixed`, or `does not apply` with a reason.
    pub fn resolves(&self) -> bool {
        match self {
            Self::Fixed => true,
            Self::DoesNotApply(reason) => !reason.trim().is_empty(),
            Self::StillBlocking => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedFix {
    /// Patch identity of the commit that the settled attempt named.
    pub patch: String,
    pub paths: BTreeSet<String>,
}

/// The fault in a change. Only the reviewer who raised it can end it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceFinding {
    pub id: String,
    pub repository: String,
    pub workflow: String,
    pub round: u32,
    pub slot: String,
    /// The reviewer session that raised it.
    pub reviewer: String,
    pub class: String,
    pub paths: BTreeSet<String>,
    pub features: BTreeSet<String>,
    pub repair_paths: BTreeSet<String>,
    /// The class appeared in an earlier full round or PR.
    pub needs_prevention: bool,
    pub prevention_paths: BTreeSet<String>,
    /// Each change on which the finding blocks.
    pub changes: Vec<(Line, Change)>,
    pub fixes: Vec<AcceptedFix>,
    pub withdrawn: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RaisedFinding {
    pub class: String,
    pub paths: BTreeSet<String>,
    pub features: BTreeSet<String>,
    pub repair_paths: BTreeSet<String>,
    /// Paths of the test, lint or boundary that would prevent the whole class.
    pub prevention_paths: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Verdict {
    /// The binding and evidence digest that the reviewer judged.
    pub binding: String,
    pub evidence: String,
    pub findings: Vec<RaisedFinding>,
    pub answers: BTreeMap<String, Answer>,
}

/// Something unresolved in an earlier PR.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Risk {
    pub id: String,
    pub features: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FloorSource {
    pub line: Line,
    pub workflow: String,
    pub round: u32,
}

/// The history of one PR. It outlives the workflow.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRecord {
    pub floor: u8,
    pub floor_source: Option<FloorSource>,
    pub active_workflow: Option<String>,
    pub change: Option<Change>,
    pub signal_paths: BTreeSet<String>,
    /// A signal had no path, so every changed path counts.
    pub pathless_signal: bool,
    pub risks: Vec<Risk>,
    pub follow_up: Option<FollowUpReport>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowUpReport {
    pub earlier: Line,
    pub earlier_base: Option<String>,
    pub earlier_head: Option<String>,
    pub base: String,
    pub head: String,
    /// The four points of the follow-up scope, in order.
    pub points: [bool; 4],
}

impl FollowUpReport {
    pub fn independent(&self) -> bool {
        self.points.iter().all(|point| *point)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDecision {
    pub binding: String,
    pub evidence: String,
    /// Each signal with the paths that gave it. A signal without a path has an empty set.
    pub signals: BTreeMap<Signal, BTreeSet<String>>,
    pub contract: Option<Contract>,
    pub floor: u8,
    pub floor_source: Option<FloorSource>,
    pub follow_up: Option<FollowUpReport>,
    pub findings: BTreeMap<String, FindingReport>,
    /// Open risks of the earlier PR and open findings without effect on this candidate.
    pub open_risks: BTreeSet<String>,
    /// The number of reviewers. Zero is the outcome `not_required`.
    pub slots: u8,
}

// ---------------------------------------------------------------------------------------------
// Attempts, rounds, Gates and delivery

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttemptKind {
    Implement,
    Repair,
    Supplement,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckFailure {
    pub check: String,
    pub failures: Vec<Failure>,
    pub total: u32,
    pub log: Option<String>,
}

/// The only failure text and findings that a new attempt gets.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptBrief {
    pub failures: Vec<CheckFailure>,
    pub findings: Vec<String>,
    /// Finding classes that need a deterministic prevention inside the admitted scope.
    pub preventions: Vec<String>,
    pub missing_comparisons: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Settlement {
    Succeeded {
        head: String,
        /// Signals that the implementer adds. They can only raise the level.
        signals: BTreeSet<Signal>,
        /// Finding ID and the patch identity of the commit that fixes it.
        fixes: BTreeMap<String, String>,
    },
    Failed,
    Fenced,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub number: u32,
    pub kind: AttemptKind,
    pub brief: AttemptBrief,
    pub settled: Option<Settlement>,
    /// The source was read after the settlement and did not confirm the candidate.
    pub unconfirmed: bool,
    /// Proof that nothing of this attempt still runs.
    pub closed: bool,
    /// Rule 5 ran for this attempt.
    pub failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Support(Support),
    Attempt(u32),
    Reviewer { round: u32, slot: String },
}

/// A dispatch that the runtime confirmed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dispatch {
    pub native: String,
    pub role: Role,
    pub session: String,
    pub pin: Pin,
    pub settled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlotResult {
    Passed,
    Blocking,
    /// Settled without a verdict that counts.
    Unusable,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotState {
    pub slot: String,
    pub pin: Pin,
    /// How often the reviewer of this slot was replaced.
    pub replacements: u32,
    pub reviewer: Option<String>,
    /// Replaced reviewers. Their sources can still correct a verdict.
    pub former: Vec<String>,
    pub result: Option<SlotResult>,
    pub verdict: Option<Verdict>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRound {
    pub number: u32,
    pub recheck: bool,
    /// The number of this recheck. A receipt of an earlier one does not count.
    pub rechecks: u32,
    /// The candidate that the reviewers judge. A finding belongs to it, also after a move.
    pub judged: (Line, Change),
    pub binding: String,
    pub evidence: String,
    pub slots: Vec<SlotState>,
    /// Open findings that every verdict must answer.
    pub must_answer: BTreeSet<String>,
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoundOutcome {
    Passed,
    Blocked,
    Superseded,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Round {
    pub number: u32,
    /// The last completed outcome, or `Superseded` if the round never completed.
    pub outcome: Option<RoundOutcome>,
    /// How often a passed round was reopened for a recheck.
    pub rechecks: u32,
    pub patch: String,
    pub acceptance: String,
    /// Slot names and pins.
    pub slots: Vec<(String, Pin)>,
    /// The round and its rechecks with every verdict that counted, as they ended.
    pub history: Vec<ActiveRound>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewOutcome {
    Passed,
    NotRequired,
    Blocked,
    Exhausted,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gate {
    pub number: u32,
    pub purpose: Purpose,
    pub outcome: ReviewOutcome,
    pub binding: String,
    pub evidence: String,
    pub decision: ReviewDecision,
    /// Blocking findings that are not resolved for this candidate.
    pub unresolved: BTreeSet<String>,
    pub rounds_used: u32,
    /// The verdict of every slot behind the outcome. Empty if no review was required.
    pub reviews: Vec<ActiveRound>,
    /// Covers the purpose, the outcome, the decision and the verdicts.
    pub outcome_digest: String,
    pub native: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Void {
    /// The earliest date of all facts that void the approval. `None` is earlier than any merge.
    pub at: Option<u64>,
    /// The workflow version that voided the approval.
    pub version: u64,
}

/// An approved Gate, or with `at: None` an offered one whose decision is not read yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Approval {
    pub gate: String,
    pub candidate: Candidate,
    pub binding: String,
    pub evidence: String,
    /// The required results behind the approval. A fact that turns up later is judged by them.
    pub checks: BTreeMap<String, CheckState>,
    pub at: Option<u64>,
    pub void: Option<Void>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Merge {
    pub repository: String,
    pub pull_request: u64,
    /// The commit that the merge was applied to.
    pub base: String,
    pub head: String,
    pub commit: String,
    pub at: u64,
}

impl Merge {
    pub fn subject(&self) -> Subject {
        Subject {
            line: Line::Pr(self.pull_request),
            base: self.base.clone(),
            head: self.head.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Delivery {
    Merge {
        merge: Merge,
        /// The approval as of the merge. `None` if the owner reconciled the merge later.
        approval: Option<Box<Approval>>,
        reconciled_by: Option<String>,
    },
    Artifact {
        digest: String,
        gate: String,
        reconciled_by: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Phase {
    Planning,
    Implementing,
    Verifying,
    Reviewing,
    AwaitingOwner,
    AwaitingMerge,
    Reconciling,
    Stopping,
    Completed,
    Cancelled,
}

impl Phase {
    pub fn terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled)
    }
}

// ---------------------------------------------------------------------------------------------
// Holds

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Prerequisite {
    /// The merge state of the PR could not be read.
    MergeState,
    /// The effective worker, checkout, model or effort is missing or different.
    Pin {
        dispatch: String,
    },
    /// A required check has no run, and the policy does not permit a request.
    CheckRun {
        check: String,
    },
    /// A required check has no final result within the time limit.
    CheckResult {
        check: String,
    },
    /// The policy has too few slots, or the two needed model families are not known to differ.
    Reviewers,
    Support(Support),
    /// The authority refused this effect.
    Effect {
        key: String,
    },
    /// Any other source, identity or permission.
    External {
        item: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Hold {
    AttemptFailed {
        attempt: u32,
    },
    EffectUnknown {
        effect: u64,
    },
    Prerequisite(Prerequisite),
    Conflict {
        key: String,
    },
    ForeignChange {
        change: String,
    },
    ReviewInconclusive {
        round: u32,
        slot: String,
    },
    OwnerDirection,
    /// For an artifact this names its digest.
    UnacceptedMerge {
        commit: String,
    },
    TicketWrite,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenHold {
    pub hold: Hold,
    /// The workflow version that opened it.
    pub version: u64,
}

// ---------------------------------------------------------------------------------------------
// Effects

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Intent {
    DispatchSupport {
        role: Support,
        pin: Pin,
    },
    DispatchAttempt {
        number: u32,
        kind: AttemptKind,
        pin: Pin,
        worktree: String,
        brief: AttemptBrief,
    },
    RequestCheck {
        subject: Subject,
        check: String,
    },
    DispatchReviewer {
        round: u32,
        slot: String,
        pin: Pin,
        recheck: bool,
        rechecks: u32,
        binding: String,
        evidence: String,
        signals: BTreeSet<Signal>,
        must_answer: BTreeSet<String>,
        open_risks: BTreeSet<String>,
    },
    RequestGate(Box<Gate>),
    Stop {
        dispatch: String,
    },
    WriteTicket {
        ticket_id: String,
        column: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectState {
    Planned,
    InFlight,
    Unknown,
    Applied,
    NotApplied,
    /// Never claimed, and no longer part of the phase, binding or evidence.
    Dropped,
}

impl EffectState {
    pub fn unsettled(self) -> bool {
        matches!(self, Self::InFlight | Self::Unknown)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effect {
    pub sequence: u64,
    /// What the effect is for. Two effects with one key are the same work.
    pub key: String,
    /// The binding and evidence digest that it was planned on.
    pub binding: Option<String>,
    pub evidence: Option<String>,
    /// The workflow version that planned it.
    pub version: u64,
    /// Conflict scopes: a worktree, a PR or a ticket.
    pub scopes: BTreeSet<String>,
    pub intent: Intent,
    pub state: EffectState,
    pub receipt: Option<Receipt>,
}

/// What the runtime reports about a worker. A missing value is never a match.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Effective {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub worktree: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Receipt {
    Dispatched {
        native: String,
        session: String,
        effective: Effective,
    },
    CheckRequested,
    GateOpened {
        native: String,
    },
    Stopped,
    TicketWritten,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EffectResult {
    Applied(Receipt),
    /// The authority proves that nothing happened.
    NotApplied,
    Unknown,
}

// ---------------------------------------------------------------------------------------------
// Facts

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MergeChoice {
    /// Accept the merge as a reconciled delivery.
    Deliver,
    FollowUp(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Instruction {
    GrantAttempts(u32),
    GrantScope(Vec<String>),
    ChangeAcceptance(Brief),
    NewGate,
    AuthorizeTicketWrite,
    ReplaceReviewer { slot: String, pin: Pin },
    ResolveMerge { commit: String, choice: MergeChoice },
    ChangePolicy(Box<ProjectPolicy>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Body {
    BriefAccepted(Brief),
    /// A support or implementation attempt settled, or a reviewer settled without a verdict.
    Settled {
        dispatch: String,
        result: Settlement,
    },
    /// Proof that nothing of the attempt still runs.
    AttemptClosed {
        dispatch: String,
    },
    /// The current state of the PR or artifact. A merged PR produces `Merged` only.
    Source(Candidate),
    /// A read of the PR or artifact that started after the settlement.
    SourceAfterSettlement {
        dispatch: String,
        found: Option<Candidate>,
    },
    Check(CheckFact),
    /// A read that started after the candidate was known shows no run.
    NoRun {
        subject: Subject,
        check: String,
    },
    Waited {
        subject: Subject,
        check: String,
        minutes: u64,
    },
    ReviewerSettled {
        dispatch: String,
        verdict: Option<Verdict>,
    },
    /// Another pinned reviewer of the policy takes the slot.
    ReplaceReviewer {
        slot: String,
        pin: Pin,
    },
    /// The full worker record was read again.
    DispatchRead {
        dispatch: String,
        effective: Effective,
    },
    GateDecided {
        gate: String,
        choice: Choice,
    },
    GateRevoked {
        gate: String,
    },
    Merged(Merge),
    Ticket {
        ticket_id: String,
        version: u64,
        column: String,
    },
    Unavailable {
        item: String,
    },
    Available {
        item: Prerequisite,
    },
    /// The source states which value of a conflicting fact is true.
    Reconciled(Box<Fact>),
    /// The owner of the changed branch accepts the change.
    ForeignChangeAccepted {
        change: String,
    },
    /// A source finding or the history of another PR changed the decision for this candidate.
    FindingsChanged {
        revision: String,
    },
    Stop {
        id: String,
    },
    Owner {
        id: String,
        instruction: Instruction,
    },
}

/// One observed fact of an authority. A conclusion such as "review passed" has no form here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fact {
    /// Time at the source. For a check this is the start of the attempt. `None` is unknown.
    pub at: Option<u64>,
    pub body: Body,
}

/// The merge state, read after the facts of the same observation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MergeRead {
    /// Not read, or not readable. A fact that would void an approval then stays pending.
    Unknown,
    Open,
    Merged(Merge),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Observation {
    pub facts: Vec<Fact>,
    pub merge: MergeRead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Applied,
    /// Names something that the workflow does not know yet, or waits for the merge state.
    Pending,
    Late,
    NotApplicable,
    /// The key is stored with another digest.
    Conflict,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recorded {
    pub digest: String,
    /// The least favorable date of all readings.
    pub at: Option<u64>,
    pub outcome: Outcome,
    pub version: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub key: String,
    pub fact: Fact,
    /// The fact waits for the merge state and not for an unknown object.
    pub needs_merge_state: bool,
    /// Earlier values of a verdict that its source corrected. Their findings stay.
    pub earlier: Vec<Verdict>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TicketState {
    pub version: u64,
    pub column: String,
}

/// The records that have their own tables. The Store loads them with the workflow value.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ledger {
    pub facts: BTreeMap<String, Recorded>,
    pub effects: Vec<Effect>,
    /// Every PR of the repository.
    pub lines: BTreeMap<Line, LineRecord>,
    /// Every source finding of the repository.
    pub findings: BTreeMap<String, SourceFinding>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Workflow {
    pub admission: Admission,
    pub policy: ProjectPolicy,
    pub version: u64,
    pub phase: Phase,
    pub brief: Option<Brief>,
    pub granted_scope: Vec<String>,
    pub granted_attempts: u32,
    pub attempts_used: u32,
    pub rounds_used: u32,
    pub supplements_used: u32,
    pub attempt: Option<Attempt>,
    /// The attempt before the current one. It counts again if the current one never starts.
    pub previous_attempt: Option<Attempt>,
    /// Signals that settled attempts added.
    pub added_signals: BTreeSet<Signal>,
    pub dispatches: Vec<Dispatch>,
    pub observed: Option<Candidate>,
    /// Digest and key of the last change of an object without a native version.
    pub chains: BTreeMap<String, (String, String)>,
    pub candidate: Option<Candidate>,
    pub past_subjects: BTreeSet<Subject>,
    /// Check results by subject key and check name.
    pub checks: BTreeMap<String, BTreeMap<String, CheckState>>,
    pub no_run: BTreeSet<String>,
    pub pending: Vec<Pending>,
    /// Finding ID and the patch that a settled attempt named as its fix.
    pub claimed_fixes: BTreeMap<String, String>,
    /// Finding ID and the head for which a completed round resolved it.
    pub resolved: BTreeMap<String, String>,
    pub review: Option<ReviewDecision>,
    pub rounds: Vec<Round>,
    pub active: Option<ActiveRound>,
    pub gate: Option<Gate>,
    pub gates_used: u32,
    pub past_gates: BTreeSet<String>,
    /// Every Gate that the owner can still have approved, with the facts that voided it.
    pub offers: Vec<Approval>,
    pub approvals: Vec<Approval>,
    pub merge: Option<Merge>,
    pub delivery: Option<Delivery>,
    pub ticket: Option<TicketState>,
    pub follow_ups: Vec<String>,
    pub holds: Vec<OpenHold>,
    #[serde(skip)]
    pub ledger: Ledger,
}

/// The result of applying one observation.
#[derive(Clone, Debug)]
pub struct Decision {
    pub workflow: Workflow,
    /// Key and outcome of each fact, in the order in which it was applied.
    pub outcomes: Vec<(String, Outcome)>,
    /// The rules that ran, in order.
    pub rules: Vec<Rule>,
    /// Changes of the history that other workflows read, with their dates.
    pub moves: Vec<Move>,
}

/// One change of the findings or PRs of the repository.
#[derive(Clone, Debug)]
pub struct Move {
    pub at: Option<u64>,
    /// `agentctl` caused it now, without a fact. It is later than every accepted merge.
    pub now: bool,
    pub before: Ledger,
    pub after: Ledger,
}
