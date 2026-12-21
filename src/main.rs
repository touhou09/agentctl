mod mcp;
mod policy;
mod router;
mod ticket;

use router::{CommandError, CommandRouter, ErrorCode, Operation};
use serde::Serialize;
use serde_json::{Value, json};
use std::io::{self, Write};
use std::process::ExitCode;

const USAGE: &str = "agentctl fixture status <project_id> <workflow_id>\n\
agentctl fixture preview-request <project_id> <ticket_id> <request_id> <kind>\n\
agentctl mcp --stdio --fixture\n\
agentctl ticket projects\n\
agentctl ticket list <project> [--state <state>]... [--label <label>]... [--since <time>] [--limit <1-500>]\n\
agentctl ticket get <id>... [--meta] [--comments]\n\
agentctl ticket children <id> [--limit <1-500>]\n\
agentctl ticket create <project> --title <title> --body-file <path|-> [--label <label>]... [--parent <id>] [--related <id>]\n\
agentctl ticket label <id> --add <label>...\n\
agentctl ticket comment <id> --body-file <path|->\n\
agentctl ticket move <id> <started|review|completed|canceled>\n";

fn main() -> ExitCode {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string())
        .collect::<Result<Vec<_>, _>>();
    let Ok(args) = args else {
        return usage_error();
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    match args.as_slice() {
        ["--help"] => match io::stdout().lock().write_all(USAGE.as_bytes()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => transport_error(),
        },
        ["fixture", "status", project_id, workflow_id] => run_fixture(
            Operation::WorkflowStatus,
            json!({"project_id": project_id, "workflow_id": workflow_id}),
        ),
        [
            "fixture",
            "preview-request",
            project_id,
            ticket_id,
            request_id,
            kind,
        ] => run_fixture(
            Operation::RequestPreview,
            json!({"project_id": project_id, "ticket_id": ticket_id, "request_id": request_id, "kind": kind}),
        ),
        ["mcp", "--stdio", "--fixture"] => {
            match mcp::serve(
                io::stdin().lock(),
                io::stdout().lock(),
                &CommandRouter::fixture(),
            ) {
                Ok(()) => ExitCode::SUCCESS,
                Err(_) => transport_error(),
            }
        }
        ["ticket", rest @ ..] => match ticket::run(rest, &mut io::stdin().lock()) {
            Ok(lines) => {
                let mut stdout = io::stdout().lock();
                match lines
                    .iter()
                    .try_for_each(|line| write_json_line(&mut stdout, line))
                {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(_) => transport_error(),
                }
            }
            Err(error) => {
                let _ = write_json_line(io::stderr().lock(), &error);
                ExitCode::from(2)
            }
        },
        _ => usage_error(),
    }
}

fn run_fixture(operation: Operation, arguments: Value) -> ExitCode {
    match CommandRouter::fixture().dispatch(operation, arguments) {
        Ok(result) => match write_json_line(io::stdout().lock(), &result) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => transport_error(),
        },
        Err(error) => {
            let _ = write_json_line(io::stderr().lock(), &error);
            ExitCode::from(2)
        }
    }
}

fn usage_error() -> ExitCode {
    let error = CommandError::new(
        ErrorCode::InvalidUsage,
        "Use agentctl --help for fixture commands.",
    );
    let _ = write_json_line(io::stderr().lock(), &error);
    ExitCode::from(2)
}

fn transport_error() -> ExitCode {
    let error = CommandError::new(
        ErrorCode::TransportError,
        "Unable to complete stdio communication.",
    );
    let _ = write_json_line(io::stderr().lock(), &error);
    ExitCode::FAILURE
}

fn write_json_line(mut writer: impl Write, value: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()
}
