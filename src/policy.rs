use crate::router::Operation;

/// Authority that a trusted entry point gives to the router.
///
/// The entry point chooses the grant before it reads a request, so request content
/// cannot widen it. An operation or project that is not listed is refused.
#[derive(Clone, Copy)]
pub(crate) struct Grant {
    project_id: &'static str,
    operations: &'static [Operation],
}

impl Grant {
    pub(crate) const fn new(project_id: &'static str, operations: &'static [Operation]) -> Self {
        Self {
            project_id,
            operations,
        }
    }

    pub(crate) fn permits(self, operation: Operation) -> bool {
        self.operations.contains(&operation)
    }

    pub(crate) fn covers(self, project_id: &str) -> bool {
        self.project_id == project_id
    }
}
