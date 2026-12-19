//! What a caller may ask of the Store. Everything that is not listed is refused.

use crate::workflow::model::{Body, Fact};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Caller {
    /// An external client, for example an MCP client. It never reaches the Store.
    External,
    /// A native operator or worker with its assigned workflows.
    Operator {
        may_admit: bool,
        workflows: BTreeSet<String>,
    },
    Owner,
}

/// The trusted entry point creates this value. Request content cannot change it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    pub name: String,
    pub project_id: String,
    pub caller: Caller,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Admit,
    /// Read the state, or observe and reconcile a source.
    Observe,
    /// Claim, settle or recover an effect, or stop the workflow.
    Effects,
    /// Resolve a Gate or a merge, or change the acceptance, budget, model or policy.
    Decide,
}

impl Principal {
    /// `workflow` is `None` only for a new request.
    pub fn may(&self, capability: Capability, project_id: &str, workflow: Option<&str>) -> bool {
        if self.project_id != project_id {
            return false;
        }
        match (&self.caller, capability) {
            (Caller::Owner, _) => true,
            (Caller::Operator { may_admit, .. }, Capability::Admit) => *may_admit,
            (Caller::Operator { workflows, .. }, Capability::Observe | Capability::Effects) => {
                workflow.is_some_and(|id| workflows.contains(id))
            }
            (Caller::Operator { .. }, Capability::Decide) | (Caller::External, _) => false,
        }
    }
}

/// M3 has to prove that a native Gate shows who decided. Until then only the owner reports one.
pub fn capability_for(fact: &Fact) -> Capability {
    match &fact.body {
        Body::Owner { .. }
        | Body::GateDecided { .. }
        | Body::GateRevoked { .. }
        | Body::ForeignChangeAccepted { .. } => Capability::Decide,
        Body::Stop { .. } => Capability::Effects,
        Body::Reconciled(inner) => capability_for(inner),
        _ => Capability::Observe,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_caller_has_only_the_listed_capabilities_in_its_own_project() {
        use Capability::{Admit, Decide, Effects, Observe};
        let principal = |caller| Principal {
            name: "caller".into(),
            project_id: "demo-project".into(),
            caller,
        };
        let operator = |may_admit| {
            principal(Caller::Operator {
                may_admit,
                workflows: BTreeSet::from(["w1".to_owned()]),
            })
        };
        let allowed = |principal: &Principal, workflow| {
            [Admit, Observe, Effects, Decide]
                .map(|capability| principal.may(capability, "demo-project", workflow))
        };
        let own = Some("w1");
        assert_eq!(allowed(&principal(Caller::External), own), [false; 4]);
        assert_eq!(allowed(&operator(false), own), [false, true, true, false]);
        assert_eq!(allowed(&operator(true), None), [true, false, false, false]);
        assert_eq!(allowed(&operator(false), Some("w2")), [false; 4]);
        assert_eq!(allowed(&principal(Caller::Owner), own), [true; 4]);
        for capability in [Admit, Observe, Effects, Decide] {
            assert!(!principal(Caller::Owner).may(capability, "other-project", own));
        }
    }
}
