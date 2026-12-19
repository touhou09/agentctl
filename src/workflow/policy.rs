//! The owner-controlled project policy. Admission stores a complete snapshot and its digest.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A reason to review a change. The order has no meaning; see [`Signal::slots`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    Routine,
    Unclear,
    Boundary,
    Concurrency,
    Recovery,
    Authority,
    ChecksChanged,
    Uncovered,
    Migration,
    PersonalData,
    PublicContract,
}

impl Signal {
    /// How many independent reviewers the signal needs.
    pub fn slots(self) -> u8 {
        match self {
            Self::Routine => 0,
            Self::Migration | Self::PersonalData | Self::PublicContract => 2,
            _ => 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub provider: String,
    /// Assigned by the owner. The engine never takes it from a reviewer.
    #[serde(default)]
    pub family: Option<String>,
    pub model: String,
    pub effort: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewerSlot {
    pub slot: String,
    pub provider: String,
    #[serde(default)]
    pub family: Option<String>,
    pub model: String,
    pub effort: String,
}

impl ReviewerSlot {
    pub fn pin(&self) -> Pin {
        Pin {
            provider: self.provider.clone(),
            family: self.family.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Roles {
    pub implementer: Pin,
    #[serde(default)]
    pub reviewers: Vec<ReviewerSlot>,
    #[serde(default)]
    pub lead: Option<Pin>,
    #[serde(default)]
    pub research: Option<Pin>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectPolicy {
    pub project_id: String,
    pub roles: Roles,
    pub review_paths: BTreeMap<String, BTreeSet<Signal>>,
    pub required_checks: BTreeSet<String>,
    #[serde(default)]
    pub contract_check: Option<String>,
    pub max_attempts: u32,
    pub check_timeout_minutes: u64,
    /// Whether the engine may request a required check that has no run.
    #[serde(default)]
    pub request_checks: bool,
    #[serde(default)]
    pub allow_paid_api: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidPolicy(pub String);

impl ProjectPolicy {
    /// Decodes a policy file. An unknown field, signal or pattern form is refused.
    pub fn parse(json: &str) -> Result<Self, InvalidPolicy> {
        let policy: Self =
            serde_json::from_str(json).map_err(|error| InvalidPolicy(error.to_string()))?;
        policy.validate()?;
        Ok(policy)
    }

    pub fn validate(&self) -> Result<(), InvalidPolicy> {
        let refuse = |why: String| Err(InvalidPolicy(why));
        if self.project_id.is_empty() {
            return refuse("project_id is empty".into());
        }
        let reviewers: Vec<Pin> = self.roles.reviewers.iter().map(ReviewerSlot::pin).collect();
        let pins = [Some(&self.roles.implementer)]
            .into_iter()
            .chain([self.roles.lead.as_ref(), self.roles.research.as_ref()])
            .flatten()
            .chain(&reviewers);
        for pin in pins {
            if pin.provider.is_empty() || pin.model.is_empty() || pin.effort.is_empty() {
                return refuse("a model pin needs a provider, a model and an effort".into());
            }
        }
        let slots: BTreeSet<_> = self.roles.reviewers.iter().map(|r| &r.slot).collect();
        if slots.len() != self.roles.reviewers.len() || slots.iter().any(|slot| slot.is_empty()) {
            return refuse("reviewer slots need unique names".into());
        }
        if let Some(pattern) = self.review_paths.keys().find(|p| !valid_pattern(p)) {
            return refuse(format!("unsupported path pattern: {pattern}"));
        }
        if self.review_paths.values().any(BTreeSet::is_empty) {
            return refuse("a review path needs at least one signal".into());
        }
        if self.required_checks.is_empty() || self.required_checks.contains("") {
            return refuse("at least one named check is required".into());
        }
        if let Some(check) = &self.contract_check
            && !self.required_checks.contains(check)
        {
            return refuse("contract_check must be a required check".into());
        }
        if self.max_attempts == 0 || self.check_timeout_minutes == 0 {
            return refuse("max_attempts and check_timeout_minutes must be positive".into());
        }
        Ok(())
    }

    /// The signals of every pattern that matches. No match means that the risk is unclear.
    pub fn signals_for(&self, path: &str) -> BTreeSet<Signal> {
        let found: BTreeSet<Signal> = self
            .review_paths
            .iter()
            .filter(|(pattern, _)| matches_pattern(pattern, path))
            .flat_map(|(_, signals)| signals.iter().copied())
            .collect();
        if found.is_empty() {
            BTreeSet::from([Signal::Unclear])
        } else {
            found
        }
    }
}

/// Patterns are an exact path or a directory followed by `/**`. Nothing else is needed yet.
pub fn valid_pattern(pattern: &str) -> bool {
    let path = pattern.strip_suffix("/**").unwrap_or(pattern);
    !path.contains(['*', '?', '[', '\\'])
        && path.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

pub fn matches_pattern(pattern: &str, path: &str) -> bool {
    match pattern.strip_suffix("/**") {
        Some(directory) => path
            .strip_prefix(directory)
            .is_some_and(|rest| rest.len() > 1 && rest.starts_with('/')),
        None => pattern == path,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The policy example in `docs/m0-architecture.md`.
    fn documented() -> String {
        let text = include_str!("../../docs/m0-architecture.md");
        let start = text.find("```json\n").unwrap() + "```json\n".len();
        text[start..start + text[start..].find("```").unwrap()].to_owned()
    }

    #[test]
    fn the_documented_policy_is_a_complete_valid_snapshot() {
        let policy = ProjectPolicy::parse(&documented()).unwrap();
        assert_eq!(policy.roles.implementer.effort, "high");
        assert_eq!(policy.roles.reviewers.len(), 2);
        assert_eq!(policy.contract_check.as_deref(), Some("contract"));
        assert_eq!(policy.max_attempts, 4);
        assert!(!policy.allow_paid_api);
        let again = serde_json::to_string(&policy).unwrap();
        assert_eq!(ProjectPolicy::parse(&again).unwrap(), policy);
    }

    #[test]
    fn a_policy_with_an_unknown_or_missing_value_is_refused() {
        let cases = [
            (r#""allow_paid_api": false"#, r#""fallback_model": "x""#),
            (r#""effort": "high"}"#, r#""effort": ""}"#),
            (r#""max_attempts": 4"#, r#""max_attempts": 0"#),
            (
                r#""contract_check": "contract""#,
                r#""contract_check": "x""#,
            ),
            (r#"["authority"]"#, r#"["harmless"]"#),
            (r#"["authority"]"#, "[]"),
            (r#""src/grants/**""#, r#""src/*/grants""#),
            (r#""src/grants/**""#, r#""src/../grants/**""#),
            (r#""slot": "review-b""#, r#""slot": "review-a""#),
            (r#"["rust", "contract"]"#, "[]"),
        ];
        for (from, to) in cases {
            let json = documented();
            assert!(json.contains(from), "{from}");
            assert!(
                ProjectPolicy::parse(&json.replacen(from, to, 1)).is_err(),
                "{to} was accepted"
            );
        }
    }

    #[test]
    fn a_path_gets_the_signals_of_every_matching_pattern_or_is_unclear() {
        let mut policy = ProjectPolicy::parse(&documented()).unwrap();
        policy
            .review_paths
            .insert("src/**".into(), BTreeSet::from([Signal::Boundary]));
        let signals = |path: &str| policy.signals_for(path).into_iter().collect::<Vec<_>>();
        assert_eq!(
            signals("src/status/a.rs"),
            [Signal::Routine, Signal::Boundary]
        );
        assert_eq!(signals("scripts/ci.sh"), [Signal::ChecksChanged]);
        assert_eq!(signals("scripts/ci.sh.bak"), [Signal::Unclear]);
        assert_eq!(signals("migrationsx/1.sql"), [Signal::Unclear]);
        assert_eq!(signals("tests/"), [Signal::Unclear]);
    }
}
