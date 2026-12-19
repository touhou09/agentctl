use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

const PROTOCOL: &str = "2025-11-25";
const MAX_FRAME_BYTES: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(5);

fn binary() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agentctl"));
    command.env_clear();
    command
}

fn cli(args: &[&str]) -> Value {
    let output = binary().args(args).stdin(Stdio::null()).output().unwrap();
    assert!(output.status.success(), "CLI failed: {:?}", output.stderr);
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).expect("CLI should return JSON")
}

fn status_args() -> Value {
    json!({"project_id": "demo-project", "workflow_id": "demo-workflow"})
}

fn preview_args() -> Value {
    json!({
        "project_id": "demo-project",
        "ticket_id": "DEMO-1",
        "request_id": "sample-request-1",
        "kind": "development"
    })
}

fn expected_status() -> Value {
    json!({
        "type": "workflow_status",
        "source": "fixture",
        "project_id": "demo-project",
        "workflow_id": "demo-workflow",
        "ticket_id": "DEMO-1",
        "phase": "awaiting_owner",
        "revision": "fixture-revision-1",
        "owner_approval_required": true,
        "execution_available": false
    })
}

fn expected_preview() -> Value {
    json!({
        "type": "request_preview",
        "source": "fixture",
        "project_id": "demo-project",
        "ticket_id": "DEMO-1",
        "request_id": "sample-request-1",
        "kind": "development",
        "disposition": "preview_only",
        "persisted": false,
        "owner_approval_required": true,
        "execution_available": false
    })
}

struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    output: Receiver<std::io::Result<String>>,
}

impl McpClient {
    fn start() -> Self {
        let mut child = binary()
            .args(["mcp", "--stdio", "--fixture"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, output) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            output,
        }
    }

    fn send_raw(&mut self, bytes: &[u8]) {
        let stdin = self.stdin.as_mut().unwrap();
        stdin.write_all(bytes).unwrap();
        stdin.flush().unwrap();
    }

    fn send(&mut self, value: Value) {
        let mut bytes = serde_json::to_vec(&value).unwrap();
        bytes.push(b'\n');
        self.send_raw(&bytes);
    }

    fn receive(&self) -> Value {
        let line = self
            .output
            .recv_timeout(TIMEOUT)
            .expect("expected a response before EOF")
            .unwrap();
        serde_json::from_str(&line).expect("stdout must contain only MCP JSON messages")
    }

    fn request(&mut self, id: Value, method: &str, params: Value) -> Value {
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        self.receive()
    }

    fn initialize(&mut self, id: Value, version: &str) -> Value {
        self.request(
            id,
            "initialize",
            json!({
                "protocolVersion": version,
                "capabilities": {},
                "clientInfo": {"name": "fixture-smoke", "version": "1"}
            }),
        )
    }

    fn initialized(&mut self) {
        self.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }

    fn ready() -> Self {
        let mut client = Self::start();
        let response = client.initialize(json!(1), PROTOCOL);
        assert_eq!(response["result"]["protocolVersion"], PROTOCOL);
        client.initialized();
        client
    }

    fn call(&mut self, id: Value, name: &str, arguments: Value) -> Value {
        self.request(
            id,
            "tools/call",
            json!({"name": name, "arguments": arguments}),
        )
    }

    fn finish(mut self, success: bool) {
        self.stdin.take();
        assert!(
            matches!(
                self.output.recv_timeout(TIMEOUT),
                Err(RecvTimeoutError::Disconnected)
            ),
            "expected EOF without unsolicited responses"
        );
        let status = self.child.wait().unwrap();
        let mut stderr = String::new();
        self.child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        assert_eq!(status.success(), success, "child stderr: {stderr}");
        if success {
            assert!(stderr.is_empty());
        }
    }
}

impl Drop for McpClient {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn rpc_error(response: &Value, id: Value, code: i64) {
    assert_eq!(response["jsonrpc"], "2.0");
    if id.is_null() {
        assert!(
            response.get("id").is_none(),
            "unreadable ID must be omitted: {response}"
        );
    } else {
        assert_eq!(response.get("id"), Some(&id));
    }
    assert_eq!(response["error"]["code"], code, "{response}");
    assert!(response["error"]["message"].is_string());
    assert!(response.get("result").is_none());
}

fn tool_data(response: &Value, id: Value, is_error: bool) -> Value {
    assert_eq!(response["jsonrpc"], "2.0");
    assert_eq!(response["id"], id);
    assert_eq!(response["result"]["isError"], is_error, "{response}");
    let result = &response["result"];
    let data = result["structuredContent"].clone();
    assert!(data.is_object());
    assert_eq!(result["content"][0]["type"], "text");
    assert_eq!(
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(),
        data
    );
    data
}

#[test]
fn cli_and_stdio_use_the_same_machine_readable_fixture_contract() {
    let status = cli(&["fixture", "status", "demo-project", "demo-workflow"]);
    assert_eq!(status, expected_status());
    let preview = cli(&[
        "fixture",
        "preview-request",
        "demo-project",
        "DEMO-1",
        "sample-request-1",
        "development",
    ]);
    assert_eq!(preview, expected_preview());

    let mut client = McpClient::ready();
    let initial = client.call(json!(2), "get_workflow_status", status_args());
    assert_eq!(tool_data(&initial, json!(2), false), status);
    for id in [json!(3), json!("again")] {
        let response = client.call(id.clone(), "preview_request", preview_args());
        assert_eq!(tool_data(&response, id, false), preview);
    }
    for (id, kind, request_id) in [
        (5, "investigation", "a".to_owned()),
        (6, "review", "a".repeat(64)),
    ] {
        let mut arguments = preview_args();
        arguments["request_id"] = json!(request_id);
        arguments["kind"] = json!(kind);
        let response = client.call(json!(id), "preview_request", arguments);
        let data = tool_data(&response, json!(id), false);
        assert_eq!(data["request_id"], request_id);
        assert_eq!(data["kind"], kind);
        assert_eq!(data["persisted"], false);
    }
    let final_status = client.call(json!(4), "get_workflow_status", status_args());
    assert_eq!(tool_data(&final_status, json!(4), false), status);
    client.finish(true);
}

#[test]
fn stdio_negotiates_lifecycle_and_advertises_only_two_read_only_tools() {
    let mut client = McpClient::start();
    let premature = client.request(json!(0), "tools/list", json!({}));
    rpc_error(&premature, json!(0), -32000);

    let initialize = client.initialize(json!(1), PROTOCOL);
    assert_eq!(initialize["id"], 1);
    assert_eq!(initialize["result"]["protocolVersion"], PROTOCOL);
    assert_eq!(initialize["result"]["serverInfo"]["name"], "agentctl");
    assert_eq!(
        initialize["result"]["capabilities"],
        json!({"tools": {"listChanged": false}})
    );
    let unready = client.request(json!(2), "tools/list", json!({}));
    rpc_error(&unready, json!(2), -32000);

    client.initialized();
    let ping = client.request(json!(3), "ping", json!({}));
    assert_eq!(ping["result"], json!({}));
    let listing = client.request(json!(4), "tools/list", json!({}));
    let tools = listing["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0]["name"], "get_workflow_status");
    assert_eq!(tools[1]["name"], "preview_request");
    assert_eq!(
        tools[0]["inputSchema"]["required"],
        json!(["project_id", "workflow_id"])
    );
    assert_eq!(
        tools[1]["inputSchema"]["required"],
        json!(["project_id", "ticket_id", "request_id", "kind"])
    );
    for tool in tools {
        assert_eq!(tool["inputSchema"]["type"], "object");
        assert_eq!(tool["inputSchema"]["additionalProperties"], false);
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        assert_eq!(tool["annotations"]["destructiveHint"], false);
        assert_eq!(tool["annotations"]["idempotentHint"], true);
        assert_eq!(tool["annotations"]["openWorldHint"], false);
    }
    assert_eq!(
        tools[1]["inputSchema"]["properties"]["kind"]["enum"],
        json!(["development", "investigation", "review"])
    );
    assert!(listing["result"].get("nextCursor").is_none());
    let cursor = client.request(json!(5), "tools/list", json!({"cursor": "unexpected"}));
    rpc_error(&cursor, json!(5), -32602);
    let repeated = client.initialize(json!(6), PROTOCOL);
    rpc_error(&repeated, json!(6), -32000);
    client.finish(true);
}

#[test]
fn stdio_rejects_unsupported_tools_methods_and_capability_claims() {
    let mut client = McpClient::start();
    let initialization = client.request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": PROTOCOL,
            "clientInfo": {"name": "claimed-owner", "version": "1"},
            "capabilities": {"experimental": {"owner": true}}
        }),
    );
    assert_eq!(initialization["result"]["protocolVersion"], PROTOCOL);
    client.initialized();
    for (offset, name) in [
        "execute",
        "approve",
        "write_ticket",
        "merge",
        "run_command",
        "cancel",
    ]
    .into_iter()
    .enumerate()
    {
        let id = json!(10 + offset);
        let response = client.call(id.clone(), name, json!({}));
        rpc_error(&response, id, -32602);
    }
    for (offset, method) in [
        "workflow/approve",
        "resources/read",
        "prompts/get",
        "tasks/cancel",
    ]
    .into_iter()
    .enumerate()
    {
        let id = json!(20 + offset);
        let response = client.request(id.clone(), method, json!({}));
        rpc_error(&response, id, -32601);
    }

    let response = client.request(
        json!(4),
        "tools/call",
        json!({"name":"preview_request", "arguments":preview_args(), "role":"owner"}),
    );
    rpc_error(&response, json!(4), -32602);
    let metadata_claim = client.request(
        json!(5),
        "tools/call",
        json!({"name": "preview_request", "arguments": preview_args(), "_meta": {"owner": true}}),
    );
    assert_eq!(
        tool_data(&metadata_claim, json!(5), false),
        expected_preview()
    );
    client.finish(true);
}

#[test]
fn stdio_rejects_paths_commands_extra_fields_and_out_of_scope_identifiers() {
    let mut client = McpClient::ready();
    for (offset, field) in [
        "path", "command", "cwd", "approve", "execute", "revision", "model",
    ]
    .into_iter()
    .enumerate()
    {
        let id = json!(10 + offset);
        let mut arguments = preview_args();
        arguments[field] = json!("untrusted-example");
        let response = client.call(id.clone(), "preview_request", arguments);
        assert_eq!(tool_data(&response, id, true)["code"], "invalid_arguments");
        assert!(!response.to_string().contains("untrusted-example"));
    }
    for (offset, (field, value, code)) in [
        ("project_id", json!("../example"), "unknown_fixture"),
        ("ticket_id", json!("unknown-ticket"), "unknown_fixture"),
        ("request_id", json!("../example"), "invalid_arguments"),
        ("request_id", json!("echo example"), "invalid_arguments"),
        ("request_id", json!("a".repeat(65)), "invalid_arguments"),
        ("request_id", json!(""), "invalid_arguments"),
        ("request_id", json!("-example"), "invalid_arguments"),
        ("request_id", json!("Example"), "invalid_arguments"),
        ("request_id", json!(null), "invalid_arguments"),
        ("kind", json!("execute"), "invalid_arguments"),
        ("kind", json!(4), "invalid_arguments"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = json!(30 + offset);
        let mut arguments = preview_args();
        arguments[field] = value;
        let response = client.call(id.clone(), "preview_request", arguments);
        assert_eq!(tool_data(&response, id, true)["code"], code);
    }
    let unknown_status = client.call(
        json!(4),
        "get_workflow_status",
        json!({
            "project_id": "demo-project", "workflow_id": "../example"
        }),
    );
    assert_eq!(
        tool_data(&unknown_status, json!(4), true)["code"],
        "unknown_fixture"
    );
    let missing = client.call(json!(5), "preview_request", json!({}));
    assert_eq!(
        tool_data(&missing, json!(5), true)["code"],
        "invalid_arguments"
    );
    let malformed = client.call(json!(6), "preview_request", json!(["command"]));
    rpc_error(&malformed, json!(6), -32602);
    let mut extra_status = status_args();
    extra_status["path"] = json!("../example");
    let response = client.call(json!(7), "get_workflow_status", extra_status);
    assert_eq!(
        tool_data(&response, json!(7), true)["code"],
        "invalid_arguments"
    );
    client.finish(true);
}

#[test]
fn task_metadata_is_ignored_when_the_task_capability_is_not_declared() {
    let mut client = McpClient::ready();
    let response = client.request(
        json!(1),
        "tools/call",
        json!({"name": "preview_request", "arguments": preview_args(), "task": {"ttl": 60000}}),
    );
    assert_eq!(tool_data(&response, json!(1), false), expected_preview());
    assert!(response["result"].get("task").is_none());

    let malformed = client.request(
        json!(2),
        "tools/call",
        json!({"name": "preview_request", "arguments": preview_args(), "task": "background"}),
    );
    rpc_error(&malformed, json!(2), -32602);
    let denied = client.request(
        json!(3),
        "tools/call",
        json!({"name": "execute", "arguments": {}, "task": {"ttl": 60000}}),
    );
    rpc_error(&denied, json!(3), -32602);
    client.finish(true);
}

#[test]
fn request_kind_must_be_a_json_string() {
    let mut client = McpClient::ready();
    for (offset, kind) in [
        json!({"review": null}),
        json!({"development": null}),
        json!({"investigation": null}),
        json!(["review"]),
        json!(null),
    ]
    .into_iter()
    .enumerate()
    {
        let id = json!(10 + offset);
        let mut arguments = preview_args();
        arguments["kind"] = kind;
        let response = client.call(id.clone(), "preview_request", arguments);
        assert_eq!(tool_data(&response, id, true)["code"], "invalid_arguments");
    }
    let valid = client.call(json!(20), "preview_request", preview_args());
    assert_eq!(tool_data(&valid, json!(20), false), expected_preview());
    client.finish(true);
}

#[test]
fn malformed_initialize_metadata_preserves_uninitialized_phase() {
    let mut client = McpClient::start();
    let initialize = |meta: Value| {
        json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": {"name": "fixture-client", "version": "1"},
            "_meta": meta
        })
    };
    for (offset, meta) in [json!([]), json!([{}]), json!(null), json!("owner")]
        .into_iter()
        .enumerate()
    {
        let id = json!(10 + offset);
        let invalid = client.request(id.clone(), "initialize", initialize(meta));
        rpc_error(&invalid, id, -32602);
        // The session must still wait for initialize, not for the notification.
        client.initialized();
        let id = json!(20 + offset);
        let unready = client.request(id.clone(), "tools/list", json!({}));
        rpc_error(&unready, id, -32000);
    }

    let valid = client.request(json!(30), "initialize", initialize(json!({"example": 1})));
    assert_eq!(valid["result"]["protocolVersion"], PROTOCOL);
    client.initialized();
    let listing = client.request(json!(31), "tools/list", json!({}));
    assert_eq!(listing["result"]["tools"].as_array().unwrap().len(), 2);
    client.finish(true);
}

#[test]
fn malformed_frames_do_not_advance_lifecycle_or_leak_arguments() {
    let mut client = McpClient::start();
    client.send_raw(b"{broken\n");
    rpc_error(&client.receive(), Value::Null, -32700);
    client.send_raw(b"\xff\n");
    rpc_error(&client.receive(), Value::Null, -32700);
    client.send(json!([{"jsonrpc":"2.0", "id":1, "method":"ping"}]));
    rpc_error(&client.receive(), Value::Null, -32600);
    client.send(json!({"jsonrpc":"2.0", "id":null, "method":"ping"}));
    rpc_error(&client.receive(), Value::Null, -32600);
    client.send(json!({"jsonrpc":"1.0", "id":1, "method":"ping"}));
    rpc_error(&client.receive(), json!(1), -32600);

    client.initialized();
    let invalid = client.request(json!(2), "initialize", json!({"protocolVersion": PROTOCOL}));
    rpc_error(&invalid, json!(2), -32602);
    let unready = client.request(json!(3), "tools/list", json!({}));
    rpc_error(&unready, json!(3), -32000);

    let negotiated = client.initialize(json!(5), "2024-11-05");
    assert_eq!(negotiated["result"]["protocolVersion"], PROTOCOL);
    client.initialized();
    client.send(json!({"jsonrpc":"2.0", "method":"tools/call", "params":{"name":"preview_request", "arguments": preview_args()}}));
    let response = client.call(json!(4), "get_workflow_status", status_args());
    assert_eq!(tool_data(&response, json!(4), false), expected_status());
    client.finish(true);
}

#[test]
fn error_envelopes_preserve_readable_ids_and_omit_unreadable_ids() {
    let mut client = McpClient::start();
    client.send(json!({"jsonrpc":"1.0", "id":"readable-id", "method":"ping"}));
    rpc_error(&client.receive(), json!("readable-id"), -32600);
    client.send(json!({"jsonrpc":"2.0", "id":10}));
    rpc_error(&client.receive(), json!(10), -32600);
    client.send(json!({"jsonrpc":"2.0", "id":"shape-error", "method":"ping", "extra":true}));
    rpc_error(&client.receive(), json!("shape-error"), -32600);

    for id in [Value::Null, json!(true), json!([1]), json!({}), json!(1.5)] {
        client.send(json!({"jsonrpc":"2.0", "id":id, "method":"ping"}));
        rpc_error(&client.receive(), Value::Null, -32600);
    }
    client.send(json!({"id":null}));
    rpc_error(&client.receive(), Value::Null, -32600);
    client.send_raw(b"{invalid-json\n");
    rpc_error(&client.receive(), Value::Null, -32700);

    let bad_params = client.request(json!("params-error"), "ping", json!([]));
    rpc_error(&bad_params, json!("params-error"), -32602);
    let ping = client.request(json!("valid-request"), "ping", json!({}));
    assert_eq!(
        ping,
        json!({"jsonrpc":"2.0", "id":"valid-request", "result":{}})
    );
    client.finish(true);
}

#[test]
fn malformed_initialize_client_info_preserves_uninitialized_phase() {
    let mut client = McpClient::start();
    let invalid = client.request(
        json!(1),
        "initialize",
        json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": ["fixture-client", "1"]
        }),
    );
    rpc_error(&invalid, json!(1), -32602);
    let unready = client.request(json!(2), "tools/list", json!({}));
    rpc_error(&unready, json!(2), -32000);

    let initialized = client.initialize(json!(3), PROTOCOL);
    assert_eq!(initialized["result"]["protocolVersion"], PROTOCOL);
    client.initialized();
    let listing = client.request(json!(4), "tools/list", json!({}));
    assert_eq!(listing["result"]["tools"].as_array().unwrap().len(), 2);
    client.finish(true);
}

#[test]
fn malformed_initialized_notification_preserves_await_initialized_phase() {
    let mut client = McpClient::start();
    let initialization = client.initialize(json!(1), PROTOCOL);
    assert_eq!(initialization["result"]["protocolVersion"], PROTOCOL);

    for (offset, params) in [
        json!([]),
        json!([{}]),
        Value::Null,
        json!("unexpected"),
        json!({"_meta": []}),
    ]
    .into_iter()
    .enumerate()
    {
        client.send(
            json!({"jsonrpc": "2.0", "method": "notifications/initialized", "params": params}),
        );
        let id = json!(10 + offset);
        let unready = client.request(id.clone(), "tools/list", json!({}));
        rpc_error(&unready, id, -32000);
    }

    client.send(json!({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {"_meta": {"example": true}}}));
    let listing = client.request(json!(20), "tools/list", json!({}));
    assert_eq!(listing["result"]["tools"].as_array().unwrap().len(), 2);
    client.finish(true);
}

#[test]
fn stdio_enforces_size_and_delimiter() {
    let mut client = McpClient::start();
    let mut exact_limit = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_vec();
    exact_limit.resize(MAX_FRAME_BYTES - 1, b' ');
    exact_limit.push(b'\n');
    client.send_raw(&exact_limit);
    let response = client.receive();
    assert_eq!(response, json!({"jsonrpc":"2.0", "id":1, "result":{}}));
    client.finish(true);

    let mut client = McpClient::start();
    client.send_raw(&vec![b'x'; MAX_FRAME_BYTES + 1]);
    rpc_error(&client.receive(), Value::Null, -32600);
    client.finish(false);

    let mut incomplete = McpClient::start();
    incomplete.send_raw(br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#);
    incomplete.stdin.take();
    rpc_error(&incomplete.receive(), Value::Null, -32600);
    incomplete.finish(false);
}

#[test]
fn inbound_frame_limit_preserves_long_response_correlation_ids() {
    let mut client = McpClient::ready();
    let id = json!("a".repeat(16_000));
    let request = json!({"jsonrpc":"2.0", "id":id, "method":"tools/list"});
    assert!(serde_json::to_vec(&request).unwrap().len() < MAX_FRAME_BYTES);
    client.send(request);
    let response = client.receive();
    assert_eq!(response["id"], id);
    assert_eq!(response["result"]["tools"].as_array().unwrap().len(), 2);
    assert!(serde_json::to_vec(&response).unwrap().len() >= MAX_FRAME_BYTES);
    client.finish(true);
}

#[test]
fn cli_requires_explicit_fixture_scope_and_rejects_untrusted_arguments() {
    for args in [
        vec!["mcp"],
        vec!["mcp", "--stdio"],
        vec!["mcp", "--stdio", "--fixture", "../example"],
        vec!["fixture", "status", "../example", "demo-workflow"],
        vec![
            "fixture",
            "preview-request",
            "demo-project",
            "DEMO-1",
            "echo example",
            "development",
        ],
        vec!["fixture", "approve", "demo-project", "demo-workflow"],
    ] {
        let output = binary().args(&args).stdin(Stdio::null()).output().unwrap();
        assert!(!output.status.success(), "accepted {args:?}");
        assert!(output.stdout.is_empty());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert!(error["code"].is_string());
        assert!(error["message"].is_string());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("../example"));
    }
}

#[test]
fn documented_session_is_reproducible() {
    let mut client = McpClient::start();
    client.send_raw(include_bytes!("../examples/mcp-session.jsonl"));
    let initialization = client.receive();
    assert_eq!(initialization["id"], 1);
    assert_eq!(initialization["result"]["protocolVersion"], PROTOCOL);
    let list = client.receive();
    assert_eq!(list["id"], 2);
    assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 2);
    assert_eq!(
        tool_data(&client.receive(), json!(3), false),
        expected_status()
    );
    assert_eq!(
        tool_data(&client.receive(), json!(4), false),
        expected_preview()
    );
    rpc_error(&client.receive(), json!(5), -32602);
    assert_eq!(
        tool_data(&client.receive(), json!(6), true)["code"],
        "invalid_arguments"
    );
    client.finish(true);
}
