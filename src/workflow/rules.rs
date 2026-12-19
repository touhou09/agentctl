//! The phase rules as one table.
//!
//! Each guard is evaluated on its own and not as an `else` of another guard. A test lists
//! every view and proves that at most one rule matches.

use serde::{Deserialize, Serialize};

pub const MAX_ROUNDS: u32 = 3;

/// Rule numbers of `docs/m0-architecture.md`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Rule {
    R1,
    R2,
    R2a,
    R3,
    R4,
    R5,
    R6,
    R7,
    R7a,
    R8,
    R8a,
    R9,
    R10,
    R11,
    R12,
    R13,
    R13a,
    R14,
    R15,
    R16,
    R17,
    R18,
    R19,
    R20,
    R21,
    R22,
    R23,
    R24,
    X1,
    X2,
    X3,
    X4,
    X5,
    X6,
    X7,
}

impl Rule {
    /// A rule that uses an attempt, a round or a Gate waits until the last hold is cleared.
    pub fn waits_for_holds(self) -> bool {
        matches!(
            self,
            Self::R2
                | Self::R7
                | Self::R7a
                | Self::R8a
                | Self::R9
                | Self::R10
                | Self::R11
                | Self::R13
                | Self::R14
                | Self::R16
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Purpose {
    Accept,
    Disposition,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Choice {
    Approve,
    Decline,
    /// Only for a `Disposition` Gate: split the rest into the named follow-up.
    FollowUp(String),
    /// Only for a `Disposition` Gate.
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checks {
    /// A required check has no final current result.
    Open,
    Failed,
    Passed,
}

/// What the settlement and the source say about the current attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttemptView {
    Live,
    /// Succeeded, and the source was not read after that.
    Unconfirmed,
    Confirmed,
    /// Failed, fenced, or not confirmed by the source.
    Failed,
}

/// Everything that a phase rule can look at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum View {
    Admission {
        valid: bool,
    },
    Planning {
        brief: bool,
        support_settled: bool,
        attempts_remain: bool,
    },
    Implementing {
        receipt: bool,
        attempt: AttemptView,
    },
    Verifying {
        checks: Checks,
        /// An open blocking finding is `carried`.
        carried: bool,
        /// The review decision names at least one slot.
        slots: bool,
        rounds_used: u32,
        can_repair: bool,
        can_supplement: bool,
        /// An earlier round passed on the same patch, acceptance and slots, and every blocking
        /// finding is resolved for this candidate.
        recheck: bool,
    },
    Reviewing {
        settled: bool,
        open: bool,
        blocking: bool,
        unusable: bool,
        rounds_used: u32,
        can_repair: bool,
    },
    AwaitingOwner {
        purpose: Purpose,
        code: bool,
        /// A decision on the current Gate, with a current binding and evidence digest.
        choice: Option<Choice>,
    },
    AwaitingMerge {
        /// The merge matches an approval that was valid when it happened.
        merged: bool,
        closed: bool,
    },
    Reconciling {
        shown: bool,
    },
    Stopping {
        settled: bool,
        unknown_effect: bool,
    },
    Terminal,
}

/// Every phase rule whose guard is true for this view.
pub fn matching(view: &View) -> Vec<Rule> {
    let mut found = Vec::new();
    let mut rule = |rule: Rule, guard: bool| {
        if guard {
            found.push(rule);
        }
    };
    match view {
        View::Admission { valid } => rule(Rule::R1, *valid),
        View::Planning {
            brief,
            support_settled,
            attempts_remain,
        } => {
            let ready = *brief && *support_settled;
            rule(Rule::R2, ready && *attempts_remain);
            rule(Rule::R2a, ready && !attempts_remain);
        }
        View::Implementing { receipt, attempt } => {
            rule(Rule::R3, *receipt);
            rule(Rule::R4, !receipt && *attempt == AttemptView::Confirmed);
            rule(Rule::R5, !receipt && *attempt == AttemptView::Failed);
        }
        View::Verifying {
            checks,
            carried,
            slots,
            rounds_used,
            can_repair,
            can_supplement,
            recheck,
        } => {
            let checks_final = *checks != Checks::Open;
            let checks_passed = *checks == Checks::Passed;
            let rounds_left = *rounds_used < MAX_ROUNDS;
            let needs_repair =
                checks_final && (*checks == Checks::Failed || (*carried && rounds_left));
            let review_required = *slots || *carried;
            let complete = checks_passed && !needs_repair && !can_supplement;
            rule(Rule::R6, !checks_final);
            rule(Rule::R7, needs_repair && *can_repair);
            rule(Rule::R7a, checks_passed && !needs_repair && *can_supplement);
            rule(Rule::R8, needs_repair && !can_repair);
            rule(Rule::R8a, complete && !review_required);
            // A carried finding is never resolved, so it also rules out a recheck.
            let recheck = *recheck && !carried;
            rule(Rule::R9, complete && review_required && recheck);
            let new_round = complete && review_required && !recheck;
            rule(Rule::R10, new_round && rounds_left);
            rule(Rule::R11, new_round && !rounds_left);
        }
        View::Reviewing {
            settled,
            open,
            blocking,
            unusable,
            rounds_used,
            can_repair,
        } => {
            let rounds_left = *rounds_used < MAX_ROUNDS;
            let last = *settled && !open;
            rule(Rule::R12, *settled && *open);
            rule(Rule::R13, last && *blocking && rounds_left && *can_repair);
            rule(Rule::R13a, last && *blocking && rounds_left && !can_repair);
            rule(Rule::R14, last && *blocking && !rounds_left);
            rule(Rule::R15, last && !blocking && *unusable);
            rule(Rule::R16, last && !blocking && !unusable);
        }
        View::AwaitingOwner {
            purpose,
            code,
            choice,
        } => {
            let accept = *purpose == Purpose::Accept;
            let approved = accept && *choice == Some(Choice::Approve);
            rule(Rule::R17, approved && *code);
            rule(Rule::R18, approved && !code);
            rule(Rule::R19, accept && *choice == Some(Choice::Decline));
            let disposed = matches!(choice, Some(Choice::FollowUp(_) | Choice::Stop));
            rule(Rule::R20, !accept && disposed);
        }
        View::AwaitingMerge { merged, closed } => {
            rule(Rule::R21, *merged);
            rule(Rule::R22, !merged && *closed);
        }
        View::Reconciling { shown } => rule(Rule::R23, *shown),
        View::Stopping {
            settled,
            unknown_effect,
        } => rule(Rule::R24, *settled && !unknown_effect),
        View::Terminal => {}
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const BOOL: [bool; 2] = [false, true];

    /// Every view that the types allow, including combinations that cannot occur.
    fn every_view() -> Vec<View> {
        let mut views = vec![View::Terminal];
        for a in BOOL {
            views.push(View::Admission { valid: a });
            views.push(View::Reconciling { shown: a });
            for b in BOOL {
                views.push(View::AwaitingMerge {
                    merged: a,
                    closed: b,
                });
                views.push(View::Stopping {
                    settled: a,
                    unknown_effect: b,
                });
                for c in BOOL {
                    views.push(View::Planning {
                        brief: a,
                        support_settled: b,
                        attempts_remain: c,
                    });
                }
            }
            for attempt in [
                AttemptView::Live,
                AttemptView::Unconfirmed,
                AttemptView::Confirmed,
                AttemptView::Failed,
            ] {
                views.push(View::Implementing {
                    receipt: a,
                    attempt,
                });
            }
            for purpose in [Purpose::Accept, Purpose::Disposition] {
                for choice in [
                    None,
                    Some(Choice::Approve),
                    Some(Choice::Decline),
                    Some(Choice::FollowUp("next".into())),
                    Some(Choice::Stop),
                ] {
                    views.push(View::AwaitingOwner {
                        purpose,
                        code: a,
                        choice,
                    });
                }
            }
        }
        for rounds_used in 0..=MAX_ROUNDS {
            for bits in 0..32u8 {
                let bit = |n: u8| bits & (1 << n) != 0;
                for checks in [Checks::Open, Checks::Failed, Checks::Passed] {
                    views.push(View::Verifying {
                        checks,
                        carried: bit(0),
                        slots: bit(1),
                        rounds_used,
                        can_repair: bit(2),
                        can_supplement: bit(3),
                        recheck: bit(4),
                    });
                }
                views.push(View::Reviewing {
                    settled: bit(0),
                    open: bit(1),
                    blocking: bit(2),
                    unusable: bit(3),
                    rounds_used,
                    can_repair: bit(4),
                });
            }
        }
        views
    }

    #[test]
    fn at_most_one_phase_rule_matches_any_view() {
        let mut reached = BTreeSet::new();
        for view in every_view() {
            let rules = matching(&view);
            assert!(rules.len() <= 1, "{view:?} matches {rules:?}");
            reached.extend(rules);
        }
        let phase_rules = (Rule::R1 as u8..=Rule::R24 as u8).count();
        assert_eq!(reached.len(), phase_rules, "unreachable rule: {reached:?}");
    }

    #[test]
    fn verification_and_a_settled_round_always_have_exactly_one_next_step() {
        for view in every_view() {
            let decided = matches!(
                view,
                View::Verifying { .. }
                    | View::Reviewing {
                        settled: true,
                        open: false,
                        ..
                    }
            );
            if decided {
                assert_eq!(matching(&view).len(), 1, "{view:?}");
            }
        }
    }

    #[test]
    fn a_disposition_gate_never_leads_to_a_merge_or_a_delivery() {
        for view in every_view() {
            if let View::AwaitingOwner {
                purpose: Purpose::Disposition,
                ..
            } = view
            {
                assert!(
                    matching(&view).iter().all(|rule| *rule == Rule::R20),
                    "{view:?}"
                );
            }
        }
    }

    #[test]
    fn no_reviewer_starts_before_every_check_passed_and_no_round_is_the_fourth() {
        for view in every_view() {
            let rules = matching(&view);
            if let View::Verifying {
                checks,
                rounds_used,
                ..
            } = view
            {
                if rules.contains(&Rule::R9) || rules.contains(&Rule::R10) {
                    assert_eq!(checks, Checks::Passed);
                }
                if rules.contains(&Rule::R10) {
                    assert!(rounds_used < MAX_ROUNDS);
                }
            }
        }
    }
}
