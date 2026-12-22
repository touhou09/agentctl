use crate::router::{CommandRouter, Operation};
use crate::write_json_line;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::io::{self, BufRead, Read, Write};

const PROTOCOL_VERSION: &str = "2025-11-25";

/// What one entry point offers. It is chosen before any request is read.
pub(crate) trait Tools {
    const MAX_FRAME_BYTES: usize;

    fn definitions(&self) -> Vec<Value>;

    /// The result and whether it is an error, or `None` for a tool that is not offered.
    fn call(&self, name: &str, arguments: Value) -> Option<serde_json::Result<(Value, bool)>>;
}

impl Tools for CommandRouter {
    const MAX_FRAME_BYTES: usize = 16 * 1024;

    fn definitions(&self) -> Vec<Value> {
        self.operations().map(Operation::definition).collect()
    }

    fn call(&self, name: &str, arguments: Value) -> Option<serde_json::Result<(Value, bool)>> {
        let operation = self.find(name)?;
        Some(match self.dispatch(operation, arguments) {
            Ok(output) => serde_json::to_value(output).map(|data| (data, false)),
            Err(error) => serde_json::to_value(error).map(|data| (data, true)),
        })
    }
}

/// Run a synchronous, newline-delimited MCP session over caller-owned pipes.
pub(crate) fn serve<T: Tools>(
    mut reader: impl BufRead,
    mut writer: impl Write,
    tools: &T,
) -> io::Result<()> {
    let mut session = Session {
        tools,
        phase: Phase::AwaitInitialize,
    };
    let mut frame = Vec::new();
    loop {
        frame.clear();
        let size = (&mut reader)
            .take((T::MAX_FRAME_BYTES + 1) as u64)
            .read_until(b'\n', &mut frame)?;
        if size == 0 {
            return Ok(());
        }
        if size > T::MAX_FRAME_BYTES || frame.last() != Some(&b'\n') {
            let response = rpc_error(None, -32600, "Invalid stdio frame size or delimiter.");
            write_json_line(&mut writer, &response)?;
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid stdio frame",
            ));
        }

        let response = match serde_json::from_slice(&frame) {
            Ok(message) => session.handle(message),
            Err(_) => Some(rpc_error(None, -32700, "Parse error.")),
        };
        if let Some(response) = response {
            write_json_line(&mut writer, &response)?;
        }
    }
}

#[derive(PartialEq, Eq)]
enum Phase {
    AwaitInitialize,
    AwaitInitialized,
    Ready,
}

struct Session<'a, T> {
    tools: &'a T,
    phase: Phase,
}

#[derive(Deserialize)]
struct InitializeParams {
    #[serde(rename = "protocolVersion")]
    _protocol_version: String,
    #[serde(rename = "capabilities")]
    _capabilities: Map<String, Value>,
    #[serde(rename = "clientInfo")]
    _client_info: ClientInfo,
    #[serde(default, rename = "_meta")]
    _metadata: Map<String, Value>,
}

#[derive(Deserialize)]
struct ClientInfo {
    #[serde(rename = "name")]
    _name: String,
    #[serde(rename = "version")]
    _version: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyParams {
    #[serde(default, rename = "_meta")]
    _metadata: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallParams {
    name: String,
    #[serde(default)]
    arguments: Map<String, Value>,
    /// MCP requires a server without the task capability to ignore this and answer normally.
    #[serde(default, rename = "task")]
    _task: Map<String, Value>,
    #[serde(default, rename = "_meta")]
    _metadata: Map<String, Value>,
}

impl<T: Tools> Session<'_, T> {
    fn handle(&mut self, message: Value) -> Option<Value> {
        let Some(fields) = message.as_object() else {
            return Some(invalid_request(None));
        };
        let id = fields.get("id");
        let readable_id = id.filter(|id| id.is_string() || id.is_i64() || id.is_u64());
        let Some(method) = fields.get("method").and_then(Value::as_str) else {
            return Some(invalid_request(readable_id.cloned()));
        };
        if fields.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || (id.is_some() && readable_id.is_none())
            || fields
                .keys()
                .any(|key| !matches!(key.as_str(), "jsonrpc" | "id" | "method" | "params"))
        {
            return Some(invalid_request(readable_id.cloned()));
        }

        let params = fields.get("params").cloned().unwrap_or_else(|| json!({}));
        if let Some(id) = readable_id {
            if !params.is_object() {
                return Some(invalid_params(id.clone()));
            }
            return Some(self.request(id.clone(), method, params));
        }

        if method == "notifications/initialized"
            && self.phase == Phase::AwaitInitialized
            && params.is_object()
            && serde_json::from_value::<EmptyParams>(params).is_ok()
        {
            self.phase = Phase::Ready;
        }
        // Notifications have no response. Unknown notifications make no state changes.
        None
    }

    fn request(&mut self, id: Value, method: &str, params: Value) -> Value {
        match method {
            "ping" => {
                if serde_json::from_value::<EmptyParams>(params).is_err() {
                    return invalid_params(id);
                }
                rpc_result(id, json!({}))
            }
            "initialize" => self.initialize(id, params),
            _ if self.phase != Phase::Ready => {
                rpc_error(Some(id), -32000, "MCP session is not initialized.")
            }
            "tools/list" => {
                if serde_json::from_value::<EmptyParams>(params).is_err() {
                    return invalid_params(id);
                }
                rpc_result(id, json!({"tools": self.tools.definitions()}))
            }
            "tools/call" => call_tool(self.tools, id, params),
            _ => rpc_error(Some(id), -32601, "Method is unavailable."),
        }
    }

    fn initialize(&mut self, id: Value, params: Value) -> Value {
        if self.phase != Phase::AwaitInitialize {
            return rpc_error(Some(id), -32000, "MCP session is already initialized.");
        }
        if !params.get("clientInfo").is_some_and(Value::is_object)
            || serde_json::from_value::<InitializeParams>(params).is_err()
        {
            return invalid_params(id);
        }
        self.phase = Phase::AwaitInitialized;
        // This is the only supported revision, including when the client's offer differs.
        rpc_result(
            id,
            json!({
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "agentctl", "version": env!("CARGO_PKG_VERSION")}
            }),
        )
    }
}

fn call_tool(tools: &impl Tools, id: Value, params: Value) -> Value {
    let Ok(params) = serde_json::from_value::<CallParams>(params) else {
        return invalid_params(id);
    };
    let Some(result) = tools.call(&params.name, Value::Object(params.arguments)) else {
        return rpc_error(Some(id), -32602, "Tool is unavailable.");
    };
    let Ok((data, is_error)) = result else {
        return rpc_error(Some(id), -32603, "Unable to encode tool result.");
    };
    rpc_result(
        id,
        json!({
            "content": [{"type": "text", "text": data.to_string()}],
            "structuredContent": data,
            "isError": is_error
        }),
    )
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: Option<Value>, code: i64, message: &'static str) -> Value {
    let mut response = json!({"jsonrpc": "2.0", "error": {"code": code, "message": message}});
    if let Some(id) = id {
        response["id"] = id;
    }
    response
}

fn invalid_request(id: Option<Value>) -> Value {
    rpc_error(id, -32600, "Invalid JSON-RPC request.")
}

fn invalid_params(id: Value) -> Value {
    rpc_error(Some(id), -32602, "Invalid method parameters.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::policy::Grant;

    const SESSION: &str = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"preview_request","arguments":{"project_id":"demo-project","ticket_id":"DEMO-1","request_id":"a","kind":"review"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"no_such_tool","arguments":{}}}"#,
        "\n",
    );

    #[test]
    fn a_narrower_grant_hides_and_refuses_the_same_tools() {
        let router = CommandRouter::new(Grant::new("demo-project", &[Operation::WorkflowStatus]));
        let mut output = Vec::new();
        serve(SESSION.as_bytes(), &mut output, &router).unwrap();
        let replies: Vec<Value> = output
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice(line).unwrap())
            .collect();

        assert_eq!(replies.len(), 4);
        let tools = replies[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "get_workflow_status");
        assert_eq!(replies[2]["error"]["code"], -32602);
        // An ungranted tool must look exactly like one that does not exist.
        assert_eq!(replies[2], replies[3]);
    }
}
