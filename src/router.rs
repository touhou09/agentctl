use crate::policy::Grant;
use serde::de::IntoDeserializer;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Value, json};

const PROJECT_ID: &str = "demo-project";
const WORKFLOW_ID: &str = "demo-workflow";
const TICKET_ID: &str = "DEMO-1";
const REVISION: &str = "fixture-revision-1";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Operation {
    WorkflowStatus,
    RequestPreview,
}

impl Operation {
    pub(crate) const ALL: [Self; 2] = [Self::WorkflowStatus, Self::RequestPreview];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::WorkflowStatus => "get_workflow_status",
            Self::RequestPreview => "preview_request",
        }
    }

    pub(crate) fn definition(self) -> Value {
        let (description, input_schema) = match self {
            Self::WorkflowStatus => (
                "Read a synthetic workflow status snapshot. Only the demo fixture is available.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "project_id": {"type": "string", "enum": [PROJECT_ID]},
                        "workflow_id": {"type": "string", "enum": [WORKFLOW_ID]}
                    },
                    "required": ["project_id", "workflow_id"]
                }),
            ),
            Self::RequestPreview => (
                "Preview a synthetic request for owner consideration. This creates no ticket, approval, or execution.",
                json!({
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "project_id": {"type": "string", "enum": [PROJECT_ID]},
                        "ticket_id": {"type": "string", "enum": [TICKET_ID]},
                        "request_id": {
                            "type": "string", "minLength": 1, "maxLength": 64,
                            "pattern": "^[a-z0-9][a-z0-9_-]{0,63}$"
                        },
                        "kind": {"type": "string", "enum": RequestKind::ALL}
                    },
                    "required": ["project_id", "ticket_id", "request_id", "kind"]
                }),
            ),
        };
        json!({
            "name": self.name(),
            "description": description,
            "inputSchema": input_schema,
            "annotations": {
                "readOnlyHint": true,
                "destructiveHint": false,
                "idempotentHint": true,
                "openWorldHint": false
            }
        })
    }

    fn decode(self, arguments: Value) -> Result<Command, CommandError> {
        let command = match self {
            Self::WorkflowStatus => serde_json::from_value(arguments).map(Command::WorkflowStatus),
            Self::RequestPreview => serde_json::from_value(arguments).map(Command::RequestPreview),
        };
        command.map_err(|_| CommandError::invalid_arguments())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatusRequest {
    project_id: String,
    workflow_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PreviewRequest {
    project_id: String,
    ticket_id: String,
    request_id: String,
    #[serde(deserialize_with = "kind_from_string")]
    kind: RequestKind,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RequestKind {
    Development,
    Investigation,
    Review,
}

impl RequestKind {
    const ALL: [Self; 3] = [Self::Development, Self::Investigation, Self::Review];
}

/// A derived enum also accepts `{"review": null}`. The advertised schema allows a string only.
fn kind_from_string<'de, D: Deserializer<'de>>(input: D) -> Result<RequestKind, D::Error> {
    RequestKind::deserialize(String::deserialize(input)?.into_deserializer())
}

enum Command {
    WorkflowStatus(StatusRequest),
    RequestPreview(PreviewRequest),
}

impl Command {
    fn project_id(&self) -> &str {
        match self {
            Self::WorkflowStatus(request) => &request.project_id,
            Self::RequestPreview(request) => &request.project_id,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FixturePhase {
    AwaitingOwner,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum CommandOutput {
    WorkflowStatus {
        source: &'static str,
        project_id: &'static str,
        workflow_id: &'static str,
        ticket_id: &'static str,
        phase: FixturePhase,
        revision: &'static str,
        owner_approval_required: bool,
        execution_available: bool,
    },
    RequestPreview {
        source: &'static str,
        project_id: &'static str,
        ticket_id: &'static str,
        request_id: String,
        kind: RequestKind,
        disposition: &'static str,
        persisted: bool,
        owner_approval_required: bool,
        execution_available: bool,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ErrorCode {
    InvalidArguments,
    NotPermitted,
    UnknownFixture,
    InvalidUsage,
    TransportError,
}

#[derive(Serialize)]
pub(crate) struct CommandError {
    code: ErrorCode,
    message: &'static str,
}

impl CommandError {
    pub(crate) fn new(code: ErrorCode, message: &'static str) -> Self {
        Self { code, message }
    }

    fn invalid_arguments() -> Self {
        Self::new(
            ErrorCode::InvalidArguments,
            "Arguments must match the fixture command schema.",
        )
    }

    fn unknown_fixture() -> Self {
        Self::new(
            ErrorCode::UnknownFixture,
            "Only the documented synthetic fixture identifiers are available.",
        )
    }
}

/// The M0 router has only fixture commands and no mutating capability.
pub(crate) struct CommandRouter {
    grant: Grant,
}

impl CommandRouter {
    pub(crate) fn new(grant: Grant) -> Self {
        Self { grant }
    }

    /// The synthetic scope that the CLI and the stdio MCP server share in M0.
    pub(crate) fn fixture() -> Self {
        Self::new(Grant::new(PROJECT_ID, &Operation::ALL))
    }

    /// Discovery and enforcement read the same grant, so they cannot disagree.
    pub(crate) fn operations(&self) -> impl Iterator<Item = Operation> {
        let grant = self.grant;
        Operation::ALL
            .into_iter()
            .filter(move |operation| grant.permits(*operation))
    }

    pub(crate) fn find(&self, name: &str) -> Option<Operation> {
        self.operations().find(|operation| operation.name() == name)
    }

    pub(crate) fn dispatch(
        &self,
        operation: Operation,
        arguments: Value,
    ) -> Result<CommandOutput, CommandError> {
        if !self.grant.permits(operation) {
            return Err(CommandError::new(
                ErrorCode::NotPermitted,
                "This entry point does not permit the operation.",
            ));
        }
        let command = operation.decode(arguments)?;
        if !self.grant.covers(command.project_id()) {
            // The same error as a missing project: a caller cannot probe other projects.
            return Err(CommandError::unknown_fixture());
        }
        Self::route(command)
    }

    fn route(command: Command) -> Result<CommandOutput, CommandError> {
        match command {
            Command::WorkflowStatus(request) => {
                if request.project_id != PROJECT_ID || request.workflow_id != WORKFLOW_ID {
                    return Err(CommandError::unknown_fixture());
                }
                Ok(CommandOutput::WorkflowStatus {
                    source: "fixture",
                    project_id: PROJECT_ID,
                    workflow_id: WORKFLOW_ID,
                    ticket_id: TICKET_ID,
                    phase: FixturePhase::AwaitingOwner,
                    revision: REVISION,
                    owner_approval_required: true,
                    execution_available: false,
                })
            }
            Command::RequestPreview(request) => {
                if request.project_id != PROJECT_ID || request.ticket_id != TICKET_ID {
                    return Err(CommandError::unknown_fixture());
                }
                if !valid_request_id(&request.request_id) {
                    return Err(CommandError::invalid_arguments());
                }
                Ok(CommandOutput::RequestPreview {
                    source: "fixture",
                    project_id: PROJECT_ID,
                    ticket_id: TICKET_ID,
                    request_id: request.request_id,
                    kind: request.kind,
                    disposition: "preview_only",
                    persisted: false,
                    owner_approval_required: true,
                    execution_available: false,
                })
            }
        }
    }
}

fn valid_request_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=64).contains(&bytes.len())
        && bytes
            .first()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && bytes.iter().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(project_id: &str) -> Value {
        json!({"project_id": project_id, "workflow_id": WORKFLOW_ID})
    }

    fn error(router: &CommandRouter, operation: Operation, arguments: Value) -> Value {
        match router.dispatch(operation, arguments) {
            Ok(_) => panic!("command was accepted"),
            Err(error) => serde_json::to_value(error).unwrap(),
        }
    }

    #[test]
    fn an_ungranted_operation_is_refused_before_its_arguments_are_read() {
        let router = CommandRouter::new(Grant::new(PROJECT_ID, &[Operation::WorkflowStatus]));
        assert!(
            router
                .dispatch(Operation::WorkflowStatus, status(PROJECT_ID))
                .is_ok()
        );
        assert!(router.find("preview_request").is_none());
        let refused = error(&router, Operation::RequestPreview, json!({"command": "x"}));
        assert_eq!(refused["code"], "not_permitted");

        let nothing = CommandRouter::new(Grant::new(PROJECT_ID, &[]));
        assert_eq!(nothing.operations().count(), 0);
        let refused = error(&nothing, Operation::WorkflowStatus, status(PROJECT_ID));
        assert_eq!(refused["code"], "not_permitted");
    }

    #[test]
    fn an_ungranted_project_is_indistinguishable_from_a_missing_one() {
        let other = CommandRouter::new(Grant::new("other-project", &Operation::ALL));
        let exists_elsewhere = error(&other, Operation::WorkflowStatus, status(PROJECT_ID));
        let granted_but_missing = error(&other, Operation::WorkflowStatus, status("other-project"));
        assert_eq!(exists_elsewhere["code"], "unknown_fixture");
        assert_eq!(exists_elsewhere, granted_but_missing);
    }
}
