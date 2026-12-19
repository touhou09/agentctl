//! The review decision, the reports of open findings and the follow-up scope.
//!
//! All functions are pure. The simulated verification module supplies diff facts, and this
//! module derives the conclusions from them.

use super::model::*;
use super::policy::{Pin, Signal};
use super::rules::Checks;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The longest failure output that a repair brief or the database keeps, in characters.
pub const MAX_OUTPUT: usize = 400;

/// Why a decision cannot dispatch its reviewers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingReviewers;

fn shares<T: Ord>(a: &BTreeSet<T>, b: &BTreeSet<T>) -> bool {
    !a.is_disjoint(b)
}

/// Reports one open finding for one candidate. The first matching row of the table applies.
pub fn finding_report(
    finding: &SourceFinding,
    candidate: &Candidate,
    claimed_fix: Option<&String>,
) -> FindingReport {
    let change = &candidate.change;
    let contains = |patch: &String| change.commits.iter().any(|commit| commit.patch == *patch);
    let raised_commits = || {
        finding
            .changes
            .iter()
            .flat_map(|(_, raised)| &raised.commits)
    };

    // A settled attempt names a change that is not part of the change with the finding.
    if claimed_fix.is_some_and(|fix| {
        contains(fix)
            && raised_commits().all(|commit| commit.patch != *fix)
            && finding
                .changes
                .iter()
                .all(|(_, raised)| raised.patch != *fix)
    }) {
        return FindingReport::Undecided;
    }

    let carried = finding.changes.iter().any(|(_, raised)| {
        let paths = if finding.paths.is_empty() {
            &raised.paths
        } else {
            &finding.paths
        };
        raised.head == change.head
            || raised.patch == change.patch
            || raised
                .commits
                .iter()
                .any(|commit| shares(&commit.paths, paths) && contains(&commit.patch))
    });
    if carried {
        return FindingReport::Carried;
    }

    let unproven_fix = finding
        .fixes
        .iter()
        .any(|fix| match change.fixes.get(&fix.patch) {
            Some(FixRead::Unreadable) => true,
            Some(FixRead::Compared {
                in_base,
                lines_changed,
                ..
            }) => shares(&fix.paths, &change.paths) && *in_base && *lines_changed,
            None => shares(&fix.paths, &change.paths),
        });
    if unproven_fix {
        return FindingReport::Undecided;
    }

    let same_line = finding
        .changes
        .iter()
        .any(|(line, _)| *line == candidate.line);
    let touched = finding.changes.iter().any(|(_, raised)| {
        let paths = if finding.paths.is_empty() {
            &raised.paths
        } else {
            &finding.paths
        };
        shares(paths, &change.paths) || shares_commit(raised, change)
    }) || shares(&finding.features, &change.features);
    if !same_line && change.comparable && !touched {
        return FindingReport::Absent;
    }

    let fixed_in_base = finding.fixes.iter().any(|fix| {
        matches!(
            change.fixes.get(&fix.patch),
            Some(FixRead::Compared {
                in_base: true,
                lines_left: true,
                lines_changed: false,
            })
        )
    });
    if change.comparable && fixed_in_base {
        return FindingReport::Absent;
    }
    FindingReport::Undecided
}

fn shares_commit(a: &Change, b: &Change) -> bool {
    a.commits.iter().any(|left| {
        b.commits
            .iter()
            .any(|right| left.sha == right.sha || left.patch == right.patch)
    })
}

/// Compares a follow-up with the PR that it follows.
pub fn follow_up_report(
    earlier: &Line,
    record: Option<&LineRecord>,
    candidate: &Candidate,
    declared: &BTreeMap<String, String>,
    earlier_findings_absent: bool,
) -> FollowUpReport {
    let change = &candidate.change;
    let before = record.and_then(|record| record.change.as_ref());
    let points = match (record, before) {
        (Some(record), Some(before)) => [
            *earlier != candidate.line
                && before.comparable
                && change.comparable
                && before.patch != change.patch
                && !shares_commit(before, change)
                && earlier_findings_absent,
            !(shares(&record.signal_paths, &change.paths)
                || record.pathless_signal && shares(&before.paths, &change.paths)),
            !record
                .risks
                .iter()
                .any(|risk| shares(&risk.features, &change.features)),
            record
                .risks
                .iter()
                .all(|risk| declared.get(&risk.id).is_some_and(|why| !why.is_empty())),
        ],
        // Without a record of the earlier PR, nothing is proven.
        _ => [false; 4],
    };
    FollowUpReport {
        earlier: earlier.clone(),
        earlier_base: before.map(|change| change.base.clone()),
        earlier_head: before.map(|change| change.head.clone()),
        base: change.base.clone(),
        head: change.head.clone(),
        points,
    }
}

impl Workflow {
    /// The PR identity, the acceptance and the policy that are judged.
    pub fn binding_digest(&self) -> Option<String> {
        let candidate = self.candidate.as_ref()?;
        Some(digest(&(
            &self.admission.repository,
            candidate.subject(),
            &candidate.base_ref,
            self.acceptance_digest(),
            &self.policy.required_checks,
            digest(&self.policy),
        )))
    }

    pub fn acceptance_digest(&self) -> String {
        digest(
            &self
                .brief
                .as_ref()
                .map(|brief| (&brief.acceptance, &brief.signals)),
        )
    }

    /// The newest result of every required check, and everything else that the review decision
    /// uses and the binding does not cover.
    ///
    /// An `absent` finding has no effect on the candidate, so it does not void an approval.
    pub fn evidence_digest(&self) -> Option<String> {
        let candidate = self.candidate.as_ref()?;
        let (judged, elsewhere) = self.judgement()?;
        let findings: BTreeMap<_, _> = judged
            .findings
            .iter()
            .filter(|(_, report)| **report != FindingReport::Absent)
            .collect();
        let checks: BTreeMap<_, _> = self
            .policy
            .required_checks
            .iter()
            .map(|check| (check, self.check(candidate, check)))
            .collect();
        // Only this workflow can raise the floor of its own PR, with a round that uses it.
        let inputs = (&judged.signals, &judged.follow_up, elsewhere);
        Some(digest(&(checks, findings, inputs)))
    }

    fn check(&self, candidate: &Candidate, check: &str) -> Option<&CheckState> {
        self.checks.get(&candidate.subject().key())?.get(check)
    }

    /// The current result of a check for the candidate.
    pub fn current_check(&self, check: &str) -> Option<&CheckState> {
        self.check(self.candidate.as_ref()?, check)
    }

    fn required_results(&self) -> impl Iterator<Item = (&String, Option<&CheckState>)> {
        self.policy
            .required_checks
            .iter()
            .map(|check| (check, self.current_check(check)))
    }

    pub fn checks_view(&self) -> Checks {
        let mut view = Checks::Passed;
        for (_, state) in self.required_results() {
            match state.and_then(CheckState::passed) {
                None => return Checks::Open,
                Some(false) => view = Checks::Failed,
                Some(true) => {}
            }
        }
        view
    }

    pub fn open_findings(&self) -> impl Iterator<Item = &SourceFinding> {
        self.ledger
            .findings
            .values()
            .filter(|finding| finding.withdrawn.is_none())
    }

    pub fn finding_reports(&self) -> BTreeMap<String, FindingReport> {
        let Some(candidate) = &self.candidate else {
            return BTreeMap::new();
        };
        self.open_findings()
            .map(|finding| {
                let claimed = self.claimed_fixes.get(&finding.id);
                let report = finding_report(finding, candidate, claimed);
                (finding.id.clone(), report)
            })
            .collect()
    }

    pub fn has_carried_finding(&self) -> bool {
        self.finding_reports()
            .values()
            .any(|report| *report == FindingReport::Carried)
    }

    /// Open findings that are neither absent nor answered for exactly this head.
    pub fn unresolved_findings(&self) -> BTreeSet<String> {
        let head = self.candidate.as_ref().map(|c| &c.change.head);
        self.finding_reports()
            .into_iter()
            .filter(|(id, report)| match report {
                FindingReport::Absent => false,
                FindingReport::Carried => true,
                FindingReport::Undecided => self.resolved.get(id) != head,
            })
            .map(|(id, _)| id)
            .collect()
    }

    fn report_of(&self, check: &str) -> impl Iterator<Item = &Report> {
        self.current_check(check)
            .into_iter()
            .flat_map(|state| state.jobs.values())
            .filter_map(|job| job.report.as_ref())
    }

    fn reports(&self) -> impl Iterator<Item = &Report> {
        self.policy
            .required_checks
            .iter()
            .flat_map(|check| self.report_of(check))
    }

    /// The contract report, only from the check that the policy names. The worst job counts.
    pub fn contract(&self) -> Option<Contract> {
        let check = self.policy.contract_check.as_ref()?;
        let reports = self.report_of(check);
        reports
            .filter_map(|report| report.contract.clone())
            .reduce(|left, right| match (left, right) {
                (Contract::Changed, _) | (_, Contract::Changed) => Contract::Changed,
                (Contract::Unchanged, other) | (other, Contract::Unchanged) => other,
                (Contract::Incomplete { mut missing }, Contract::Incomplete { missing: more }) => {
                    missing.extend(more);
                    Contract::Incomplete { missing }
                }
            })
    }

    /// The comparisons that a supplement has to add, if the contract report is not complete.
    pub fn missing_comparisons(&self) -> Option<Vec<String>> {
        match self.contract() {
            Some(Contract::Unchanged | Contract::Changed) => None,
            Some(Contract::Incomplete { missing }) => Some(missing),
            None => Some(vec!["complete contract report".into()]),
        }
    }

    fn uncovered(&self) -> bool {
        let Some(brief) = &self.brief else {
            return true;
        };
        brief.acceptance.keys().any(|scenario| {
            let mut results = self
                .reports()
                .filter_map(|report| report.coverage.get(scenario))
                .flat_map(BTreeMap::values)
                .peekable();
            results.peek().is_none() || results.any(|result| *result != AssertionResult::Passed)
        })
    }

    /// Edited suites without a base run or without a proof are uncertain.
    fn uncertain_edits(&self, change: &Change) -> BTreeSet<String> {
        change
            .edited_suites
            .iter()
            .filter(|suite| {
                !self.reports().any(|report| {
                    report.base_suites.contains(*suite) && report.proven_edits.contains(*suite)
                })
            })
            .cloned()
            .collect()
    }

    fn signals(&self, candidate: &Candidate) -> BTreeMap<Signal, BTreeSet<String>> {
        let mut signals: BTreeMap<Signal, BTreeSet<String>> = BTreeMap::new();
        let change = &candidate.change;
        match self.brief.as_ref().and_then(|brief| brief.signals.as_ref()) {
            Some(declared) => {
                for signal in declared {
                    signals.entry(*signal).or_default();
                }
            }
            None => {
                signals.entry(Signal::Unclear).or_default();
            }
        }
        for signal in &self.added_signals {
            signals.entry(*signal).or_default();
        }
        if matches!(candidate.line, Line::Artifact(_)) || change.paths.is_empty() {
            signals.entry(Signal::Unclear).or_default();
        }
        for path in &change.paths {
            for signal in self.policy.signals_for(path) {
                signals.entry(signal).or_default().insert(path.clone());
            }
        }
        for suite in self.uncertain_edits(change) {
            signals
                .entry(Signal::ChecksChanged)
                .or_default()
                .insert(suite);
        }
        if self.uncovered() {
            signals.entry(Signal::Uncovered).or_default();
        }
        if self.contract() != Some(Contract::Unchanged) {
            signals.entry(Signal::PublicContract).or_default();
        }
        signals
    }

    /// The decision from the six inputs. It stores every input that it used.
    pub fn decide_review(&self) -> Option<ReviewDecision> {
        Some(ReviewDecision {
            binding: self.binding_digest()?,
            evidence: self.evidence_digest()?,
            ..self.judgement()?.0
        })
    }

    /// The decision without its digests. The evidence digest is computed from it, so a changed
    /// input cannot leave an old decision current. The number is the floor of the other PRs.
    fn judgement(&self) -> Option<(ReviewDecision, u8)> {
        let candidate = self.candidate.as_ref()?;
        let findings = self.finding_reports();
        let signals = self.signals(candidate);

        let mut floor = 0;
        let mut floor_source = None;
        let mut elsewhere = 0;
        let mut raise = |line: &Line| {
            let Some(record) = self.ledger.lines.get(line) else {
                return;
            };
            if *line != candidate.line {
                elsewhere = record.floor.max(elsewhere);
            }
            if record.floor > floor {
                floor = record.floor;
                floor_source = record.floor_source.clone();
            }
        };
        raise(&candidate.line);
        // The PR of a finding that is not absent counts as an earlier PR without a declaration.
        for finding in self.open_findings() {
            if findings.get(&finding.id) != Some(&FindingReport::Absent) {
                finding.changes.iter().for_each(|(line, _)| raise(line));
            }
        }

        let follows = self.brief.as_ref().and_then(|brief| brief.follows.as_ref());
        let mut open_risks: BTreeSet<String> = findings
            .iter()
            .filter(|(_, report)| **report == FindingReport::Absent)
            .map(|(id, _)| id.clone())
            .collect();
        let follow_up = follows.map(|follows| {
            let record = self.ledger.lines.get(&follows.line);
            let absent = self
                .open_findings()
                .filter(|f| f.changes.iter().any(|(line, _)| *line == follows.line))
                .all(|f| findings.get(&f.id) == Some(&FindingReport::Absent));
            if let Some(record) = record {
                open_risks.extend(record.risks.iter().map(|risk| risk.id.clone()));
            }
            let report = follow_up_report(&follows.line, record, candidate, &follows.risks, absent);
            if !report.independent() {
                raise(&follows.line);
            }
            report
        });

        let level = signals.keys().map(|signal| signal.slots()).max();
        let undecided = findings
            .values()
            .any(|report| *report == FindingReport::Undecided);
        let slots = level.unwrap_or(0).max(floor).max(u8::from(undecided));
        let decision = ReviewDecision {
            binding: String::new(),
            evidence: String::new(),
            signals,
            contract: self.contract(),
            floor,
            floor_source,
            follow_up,
            findings,
            open_risks,
            slots,
        };
        Some((decision, elsewhere))
    }

    /// The first slots of the policy. Two slots need two known, different model families.
    pub fn reviewers_for(&self, slots: u8) -> Result<Vec<(String, Pin)>, MissingReviewers> {
        let chosen: Vec<_> = self
            .policy
            .roles
            .reviewers
            .iter()
            .take(usize::from(slots))
            .map(|reviewer| (reviewer.slot.clone(), reviewer.pin()))
            .collect();
        let usable = chosen.len() == usize::from(slots) && distinct_families(&chosen);
        if usable {
            Ok(chosen)
        } else {
            Err(MissingReviewers)
        }
    }

    /// Rule 9: the last completed round passed, and only the binding or the evidence moved.
    pub fn can_recheck(&self, decision: &ReviewDecision) -> bool {
        let Some(candidate) = &self.candidate else {
            return false;
        };
        let completed = self.rounds.iter().rev().find(|round| {
            matches!(
                round.outcome,
                Some(RoundOutcome::Passed | RoundOutcome::Blocked)
            )
        });
        let Some(round) = completed else {
            return false;
        };
        let names: Option<Vec<_>> = self
            .reviewers_for(decision.slots)
            .ok()
            .map(|slots| slots.into_iter().collect());
        round.outcome == Some(RoundOutcome::Passed)
            && round.patch == candidate.change.patch
            && round.acceptance == self.acceptance_digest()
            && names.as_ref() == Some(&round.slots)
            && self.unresolved_findings().is_empty()
    }

    /// Only an incomplete contract report can be supplemented, once, before any round.
    pub fn can_supplement(&self, decision: &ReviewDecision) -> bool {
        let other_signal = decision
            .signals
            .keys()
            .any(|signal| *signal != Signal::PublicContract && signal.slots() >= 2);
        self.missing_comparisons().is_some()
            && self.policy.contract_check.is_some()
            && self.can_start_attempt()
            && self.no_supplement_started()
            && self.rounds_used == 0
            && !other_signal
            && decision.floor < 2
    }

    /// A planned supplement that never started keeps its number and can be planned again.
    fn no_supplement_started(&self) -> bool {
        self.ledger.effects.iter().all(|effect| {
            // A plan that was withdrawn in this step still has the state `Planned`.
            let unused = matches!(
                effect.state,
                EffectState::Planned | EffectState::Dropped | EffectState::NotApplied
            );
            match &effect.intent {
                Intent::DispatchAttempt {
                    kind: AttemptKind::Supplement,
                    number,
                    ..
                } => unused && *number == self.last_attempt() + 1,
                _ => true,
            }
        })
    }

    /// The number of the last attempt that started or is planned. It can be lower than
    /// `attempts_used` if a plan ended before its start.
    pub fn last_attempt(&self) -> u32 {
        self.attempt.as_ref().map_or(0, |attempt| attempt.number)
    }

    pub fn attempts_remain(&self) -> bool {
        self.last_attempt()
            < self
                .policy
                .max_attempts
                .saturating_add(self.granted_attempts)
    }

    pub fn can_start_attempt(&self) -> bool {
        self.admission.repairs_authorized && self.attempts_remain()
    }

    /// Whether every path is inside the admitted or granted scope.
    pub fn in_scope(&self, paths: &BTreeSet<String>) -> bool {
        let admitted = self.brief.iter().flat_map(|brief| &brief.scope);
        let scope: Vec<_> = admitted.chain(&self.granted_scope).collect();
        paths.iter().all(|path| {
            scope
                .iter()
                .any(|pattern| super::policy::matches_pattern(pattern, path))
        })
    }

    /// The failed checks with short outputs, the number of all failures and the log reference.
    pub fn failures(&self) -> Vec<CheckFailure> {
        self.required_results()
            .filter(|(_, state)| state.and_then(CheckState::passed) == Some(false))
            .map(|(check, _)| {
                let reports: Vec<_> = self.report_of(check).collect();
                CheckFailure {
                    check: check.clone(),
                    failures: reports.iter().flat_map(|r| r.failures.clone()).collect(),
                    total: reports.iter().map(|r| r.failure_total).sum(),
                    log: reports.iter().find_map(|r| r.log.clone()),
                }
            })
            .collect()
    }
}

pub fn distinct_families(slots: &[(String, Pin)]) -> bool {
    if slots.len() < 2 {
        return true;
    }
    let families: BTreeSet<_> = slots
        .iter()
        .filter_map(|(_, pin)| pin.family.as_ref())
        .filter(|family| !family.is_empty())
        .collect();
    families.len() == slots.len()
}
