# Gemini-facing MCP contract

## Product surface and terms

M0 implements a client-neutral local stdio server for request previews and status queries with synthetic data. Product documentation and applicable policy determine the eligible integration surface.

| Surface | Official documentation | M0 coverage |
| --- | --- | --- |
| Gemini CLI | Its [MCP guide](https://geminicli.com/docs/tools/mcp-server/) documents subprocess-based stdio servers, tool filters and confirmation settings. Google also documents the transition from [Gemini CLI](https://geminicli.com/) to [Antigravity CLI](https://antigravity.google/blog/introducing-google-antigravity-cli/). | Local protocol candidate for a client with access that supports the negotiated MCP revision. The actual Gemini CLI client and account have not been exercised. |
| Google Antigravity | The [MCP guide](https://antigravity.google/docs/mcp/) documents local stdio MCP configuration for its developer products, including the CLI and IDE. The [migration guide](https://antigravity.google/docs/cli/gcli-migration/) describes porting settings from Gemini CLI. | Separate documented local client candidate. No Antigravity client execution, migration or account test was performed. |
| Gemini Apps / Agent | The [Gemini Agent help](https://support.google.com/gemini/answer/19051148) describes the personal assistant in Gemini Apps. The [custom-app help](https://support.google.com/gemini/answer/17209137?hl=en) documents connecting via an MCP server URL, subject to account and region eligibility. [Developer Mode](https://developers.google.com/connected-apps/mcp/dev-mode/usage) requires a public HTTPS endpoint for that connection. | The M0 stdio server is unsupported on this surface. See the design-only [HTTPS bridge assessment](https-bridge-design.md) for the distinct private custom-app path and its policy limits. |

The following official terms informed the boundary.

- Gemini CLI's [terms and privacy notice](https://geminicli.com/docs/resources/tos-privacy/) distinguishes the open-source client from the terms of each underlying Google service. It explicitly prohibits third-party direct access to the CLI's underlying services using its OAuth credentials. This design uses the documented tool interface and contains no model client, Google credentials or token forwarding. Authentication methods and data handling differ under the [Gemini API terms](https://ai.google.dev/gemini-api/terms) and [Gemini Code Assist notices](https://developers.google.com/gemini-code-assist/resources/privacy-notices). No API fallback is implemented.
- [Antigravity additional terms](https://antigravity.google/terms/) incorporate the [Google Terms of Service](https://policies.google.com/terms) and [Privacy Policy](https://policies.google.com/privacy). The operator is responsible for agent actions and authorization. Interactions may be stored and used by Google. Use only synthetic information for any separately authorized client trial.
- Gemini Apps' [custom-app help](https://support.google.com/gemini/answer/17209137?hl=en) and [Privacy Hub](https://support.google.com/gemini/answer/13594961?hl=en) describe data sharing and user supervision. The [Connected Apps Platform policies](https://developers.google.com/connected-apps/connected-apps-policy) expressly prohibit covered apps from facilitating communication with autonomous AI agents. The documented private connection mechanism is distinct from registration of a published Connected App. M0 claims no approval for an agent bridge and exposes no native agent-control operation.

## Executable interface

Build once and launch the binary with the explicit fixture opt-in.

```sh
cargo build --locked
target/debug/agentctl mcp --stdio --fixture < examples/mcp-session.jsonl
```

The [example session](../examples/mcp-session.jsonl) is a set of synthetic requests. It produces six JSON-RPC responses (initialization, tool list, status, preview, unavailable tool and invalid preview arguments). The initialized notification produces no response. The process exits at EOF. The last two requests deliberately demonstrate denied operations. There is no Google sign-in or model invocation in this demonstration.

### Protocol subset

The implemented revision is `2025-11-25`. During `initialize`, the server advertises that supported revision even when a client offers another. A client that cannot support it should disconnect. A subsequent `notifications/initialized` enables `tools/list` and `tools/call`. `ping` is available during negotiation. The server advertises only the tools capability and a fixed two-tool list without pagination. It returns a structured JSON result and a text block containing the same serialized JSON for compatibility. [MCP lifecycle](https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle), [stdio transport](https://modelcontextprotocol.io/specification/2025-11-25/basic/transports), [tool results and errors](https://modelcontextprotocol.io/specification/2025-11-25/server/tools).

Each UTF-8 JSON-RPC message is one newline-delimited frame of at most 16 KiB including its delimiter. Malformed JSON returns a parse error. Invalid top-level requests, unsupported methods, invalid parameters and unavailable tools return JSON-RPC errors with a correlation ID where applicable. An oversized or unterminated final frame closes the connection with an error and nonzero exit. Notifications receive no response. Only a valid initialized notification after initialization can advance the handshake.

The router accepts two typed operations.

| MCP tool | Required arguments | Result |
| --- | --- | --- |
| `get_workflow_status` | `project_id: "demo-project"`, `workflow_id: "demo-workflow"` | Clearly labeled `workflow_status` fixture, phase, synthetic revision and owner-approval requirement |
| `preview_request` | `project_id: "demo-project"`, `ticket_id: "DEMO-1"`, `request_id` (1–64 lowercase ASCII letters/digits, with hyphen/underscore allowed after the first character), `kind` (`development`, `investigation`, `review`) | `request_preview` fixture with correlation ID, `disposition: "preview_only"`, `persisted: false`, `owner_approval_required: true`, `execution_available: false` |

Both tools are read-only and deterministic. The request ID is an opaque correlation value in a stateless preview. Actual native admission of a request would need a separate owner decision. Repeating an identical preview yields the same output and cannot start a workflow. The CLI commands in the [README](../README.md) use the same typed router and return the same JSON objects.

Argument schemas forbid additional fields. The server enforces the schemas and exact fixture scope, even if a client transforms tool schemas or ignores annotations. No arbitrary path, command, free-text brief, model, user role or approval field is accepted. Client identity claims and extensible protocol metadata do not grant capabilities. Unknown tools and methods are rejected. Router validation errors use `isError: true` with a structured `code` and `message`. Error messages do not copy rejected argument values. Transport errors use the standard error codes or the documented session-state error `-32000`.

There are no tools for execution, agent messaging, approval, mutation, file access, resource reading, prompts, tasks, sampling or elicitation. No outbound requests, process spawning, live status queries or configuration reads occur in the binary. The local user starting the process controls access to its pipes. M0 has no network or multi-user authentication surface.

### Optional client configuration examples

The following are illustrative configuration fragments for a separately authorized, eligible local client. Replace the generic executable path with the built binary in an isolated test workspace. Keep the tool allowlist and client confirmations enabled. No configuration file is installed or edited by the M0 binary or tests. The direct invocation above is sufficient for M0 verification and does not require a model account.

For a Gemini CLI project configuration, the documented `mcpServers` fields are `command`, `args`, `trust` and `includeTools`. A trusted project may be required by the client before it connects. The server's own restrictions apply regardless of client trust. [Gemini CLI MCP guide](https://geminicli.com/docs/tools/mcp-server/) and [trusted folders](https://geminicli.com/docs/cli/trusted-folders/).

```json
{
  "mcpServers": {
    "agentctl-fixture": {
      "command": "/absolute/path/to/agentctl",
      "args": ["mcp", "--stdio", "--fixture"],
      "trust": false,
      "includeTools": ["get_workflow_status", "preview_request"]
    }
  }
}
```

For an Antigravity workspace configuration, the MCP guide documents `command`, `args` and `enabledTools` in its `mcp_config.json` structure. [Antigravity MCP guide](https://antigravity.google/docs/mcp/).

```json
{
  "mcpServers": {
    "agentctl-fixture": {
      "command": "/absolute/path/to/agentctl",
      "args": ["mcp", "--stdio", "--fixture"],
      "enabledTools": ["get_workflow_status", "preview_request"]
    }
  }
}
```

Actual client/model use depends on the account, available model, quota, terms and client version. The project policy permits no automatic paid call or model substitution. A local configuration example does not demonstrate real product compatibility.

## Verification coverage

The executable tests launch the built binary with credential-free subprocess environments and use real JSON-RPC messages over pipes. They cover response flushing before EOF, initialization and negotiation, tool discovery/schema, CLI parity, repeating previews, denied tools/methods/arguments, malformed frames, frame limits and opt-in invocation. The example input is exercised as a separate protocol smoke test.

The proof covers this protocol subset, synthetic data, the command boundary and local process behavior. It does not establish full MCP conformance, compatibility with a specific Gemini CLI or Antigravity version/account, Gemini Apps Agent connectivity, network auth, live Orca behavior, SQLite persistence, real ticket/KB access or GitHub workflow mutations. These features require separate scoped evidence and authority.
