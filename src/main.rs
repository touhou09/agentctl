mod dev;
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
agentctl mcp --stdio --worktree <path>\n\
agentctl ticket projects\n\
agentctl ticket list <project> [--state <state>]... [--label <label>]... [--since <time>] [--limit <1-500>]\n\
agentctl ticket ready <project> [--under <id>] [--limit <1-500>]\n\
agentctl ticket tree <id>\n\
agentctl ticket get <id>... [--meta] [--comments]\n\
agentctl ticket children <id> [--limit <1-500>]\n\
agentctl ticket move <id> --to <started|review|completed|canceled>\n\
A flag of a ticket command can come before or after its other arguments.\n";

fn main() -> ExitCode {
    let args = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string())
        .collect::<Result<Vec<_>, _>>();
    let args = match args {
        Ok(args) => args,
        // An argument is not Unicode text. A ticket command gives the answer of its own kind.
        Err(_)
            if std::env::args_os()
                .nth(1)
                .is_some_and(|first| first == "ticket") =>
        {
            vec!["ticket".to_owned()]
        }
        Err(_) => return usage_error(),
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();

    match args.as_slice() {
        ["--help"] => match write!(io::stdout().lock(), "{USAGE}{}", dev::USAGE) {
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
        ["mcp", "--stdio", "--worktree", path] => dev::serve_plans(path),
        ["dev", rest @ ..] => dev::run(rest),
        ["ticket", rest @ ..] => match ticket::run(rest) {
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
