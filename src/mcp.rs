use crate::router::{CommandRouter, Operation};
use crate::write_json_line;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::io::{self, BufRead, Read, Write};

const PROTOCOL_VERSION: &str = "2025-11-25";
const MAX_FRAME_BYTES: usize = 16 * 1024;

/// Run a synchronous, newline-delimited MCP session over caller-owned pipes.
pub(crate) fn serve(mut reader: impl BufRead, mut writer: impl Write) -> io::Result<()> {
    let mut session = Session {
        phase: Phase::AwaitInitialize,
    };
    let mut frame = Vec::new();
    loop {
        frame.clear();
        let size = (&mut reader)
            .take((MAX_FRAME_BYTES + 1) as u64)
            .read_until(b'\n', &mut frame)?;
        if size == 0 {
            return Ok(());
        }
        if size > MAX_FRAME_BYTES || frame.last() != Some(&b'\n') {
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

struct Session {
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
    #[serde(default, rename = "_meta")]
    _metadata: Map<String, Value>,
}

impl Session {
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
                let tools: Vec<Value> = Operation::ALL
                    .into_iter()
                    .map(Operation::definition)
                    .collect();
                rpc_result(id, json!({"tools": tools}))
            }
            "tools/call" => call_tool(id, params),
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

fn call_tool(id: Value, params: Value) -> Value {
    let Ok(params) = serde_json::from_value::<CallParams>(params) else {
        return invalid_params(id);
    };
    let Some(operation) = Operation::from_name(&params.name) else {
        return rpc_error(Some(id), -32602, "Tool is unavailable.");
    };

    let (data, is_error) = match CommandRouter::dispatch(operation, Value::Object(params.arguments))
    {
        Ok(output) => (serde_json::to_value(output), false),
        Err(error) => (serde_json::to_value(error), true),
    };
    let Ok(data) = data else {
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
