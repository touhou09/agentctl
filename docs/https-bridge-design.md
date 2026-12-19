# Personal HTTPS MCP bridge assessment

## Evidence and reuse decision

The existing personal Gemini web / HTTPS MCP bridge is a distinct integration surface from the local stdio proof. The evidence for this assessment is a historical operator summary. It reports confirmed HTTPS listing checks for gates, tasks and workers, argument adjustments for worker start and Gate resolution, and unavailable external Orca item writes. The bridge source, current configuration, current access rights and live behavior have not been verified for M0. No live endpoint, credentials, logs, settings or private workflow records are included here.

| Historical capability | M0 reuse decision | Future boundary, if eligible and authorized |
| --- | --- | --- |
| HTTPS MCP connection and list checks | **Reuse conceptually.** Existing connection knowledge can inform a later interoperability test. | Review source and supported protocol/auth behavior before reusing transport code. Use a dedicated approved read-only interface with a fixed typed tool schema. |
| Gate, task and worker listing | **Replace the external raw listings.** Reuse only the semantic status fields and provenance concepts. | Native observations remain Orca-owned. A remote query sees a minimal owner-released status projection with source revision, observation time and freshness. No raw identities, paths, prompts or Gate details. |
| `worker_start` argument adjustments | **Defer native functionality and remove it from the external surface.** | A future native adapter can use a separately authorized typed effect and exact runtime identity. The HTTPS adapter has no execution or dispatch capability. |
| `gate_resolve` argument adjustments | **Replace external resolution with actual native owner decisions.** | Only an authorized native Gate bound to the exact revision and evidence is actionable. A remote preview or client confirmation cannot resolve one. |
| External Orca item writes unavailable | **Defer.** This historical limitation supplies no write capability. | Native ticket and workflow mutations require their own explicit authority and reconciliation. The external interface has no mutation path. |
| Existing authentication, configuration and deployment | **Defer code/configuration reuse.** No current security or ownership evidence. | Authenticate separately, validate the minimal scopes and reassess product eligibility/policy before any connection. Keep configuration and credentials outside the public repository. |

M0 includes this design assessment only. The existing setup stays outside M0's executable dependencies. No bridge source is imported and no endpoint is probed, changed, created or deployed.

## Eligibility and policy boundary

Gemini Apps documents a private custom-app connection through the Gemini web application. Its stated eligibility includes a personal Google account, age 18 or above, U.S. location, English availability and Gemini History enabled. This is account-, product- and region-dependent. Agent is offered in countries where custom apps are not, so access to one does not imply access to the other. [Custom-app help](https://support.google.com/gemini/answer/17209137?hl=en). The personal Agent experience has a separate gradual rollout, with other documented countries including Australia, Canada and South Korea, and additional tasks/connected Workspace requirements. [Gemini Agent help](https://support.google.com/gemini/answer/19051148?hl=en).

The developer workflow also documents testing via a public HTTPS MCP endpoint and separately registering/publishing a Connected App. Registered integrations require secure Streamable HTTP, developer access and applicable platform review and policies. [Developer Mode](https://developers.google.com/connected-apps/mcp/dev-mode/usage), [Connected Apps prerequisites](https://developers.google.com/connected-apps/gpc/prerequisites), [registration documentation](https://developers.google.com/connected-apps/gpc/perform-the-steps).

Eligibility to add a private custom app establishes technical access to that connection feature. The [Connected Apps Platform policy](https://developers.google.com/connected-apps/connected-apps-policy) applies to apps covered by its registration scope and prohibits facilitating communication with autonomous agents. The private-app help separately describes data disclosure and supervision obligations. The public documentation does not establish Agent-specific access to private custom MCP tools, nor whether this particular private status projection/preview use is permitted or prohibited under applicable terms. A private connection should not be treated as a policy exception. M0 proposes only a narrow data interface with no autonomous agent proxy. Keep the remote path disabled until the exact intended private use, account eligibility and applicable policy are confirmed. Historical connection success is not new trial authority or policy evidence. A published agent bridge is outside this design.

## Conditional integration contract

```mermaid
flowchart LR
    Remote[Eligible remote MCP client] -. Design only .-> HTTPS[HTTPS adapter]
    Local[Local stdio MCP] --> Router[Command Router]
    HTTPS -. Authenticated caller context .-> Router
    Router <-->|Authorization decision| Policy[Policy Engine]
    Router --> Query[Scoped status and preview]
    Query -. Approved projection .-> Projection[(Owner-released status data)]
    Native[Authenticated native operator] --> NativePath[Native workflow path]
    NativePath -. Explicit release of status data .-> Projection
```

The future HTTPS adapter would decode the same two command families as the stdio adapter and pass them through the same typed Command Router and Policy Engine. Its read-side dependency is an explicitly released, minimized status projection, which can be synthetic. A remote call cannot contact Orca, start an agent, pass a request into a Run, update a ticket, read private notes, grant an approval or invoke native effects. Preview is a pure, non-persisting response for the human to consider. Actual admission is a separate native owner operation. There is no automated forwarding of the preview or external messages to an agent. No remote transport, policy server or projection store is implemented in M0.

### Caller identity and access control

An HTTP-based adapter would use authenticated caller context from a supported token-validation mechanism, never from JSON tool arguments. Prefer narrowly scoped user-delegated OAuth for an eligible remote client. The official developer guidance describes authorization code with PKCE, authorization discovery and supported client registration approaches. The MCP HTTP authorization specification describes protected-resource tokens and audience validation. [Google OAuth guide](https://developers.google.com/connected-apps/mcp/oauth), [MCP authorization](https://modelcontextprotocol.io/specification/2025-11-25/basic/authorization).

The adapter would use the same `Grant` contract that M0 implements in [`policy.rs`](../src/policy.rs). Only the way a grant is derived is new:

```text
validated token -> principal -> server-side allowlist -> Grant { project, [status, preview] }
router.dispatch(operation, arguments) under that grant -> typed result | bounded error
```

An ungranted tool is not listed and fails like an unknown tool. An ungranted project fails like a missing project.

The resource server validates the token's issuer, intended resource/audience, validity, scopes and revocation according to its authentication provider. It maps the authenticated principal to a server-maintained project allowlist with only `status:read` and `preview:read` capabilities. No session handle, Google token or OAuth credential goes to the native adapter. The Policy Engine rejects anything outside this mapping, even for a caller that claims to be the owner. The query handler receives only the authorized project projection. An owner releases each permitted projection explicitly and may revoke access. Transport confirmation and tool annotations are additional client UX and cannot authorize mutation.

The remote status response would retain the typed result and add explicit provenance such as `source`, `revision`, `observed_at` and a `freshness` value (`current`, `stale`, `unknown`). In the absence of an approved fresh projection it returns an explicit stale/unknown or unavailable result. Only whitelisted IDs and enumerated fields enter the preview. This limit matters in both directions. Google states that Gemini may send a custom app information from the chat and other connected sources, so the preview has no free-text field that could receive it. The status projection has no free text either, so ticket or agent text cannot act as instructions to the remote model. The RPC ID is a response correlation value. An opaque `request_id`, scoped to the principal, project and operation, correlates a preview with the caller's later human decision. Identical arguments yield the same stateless preview. It creates no command receipt, queue entry or ticket. If the owner separately admits a request through the native path, the persistent command receipt uses that authenticated native principal, project, idempotency key and canonical payload digest as described in the [architecture](m0-architecture.md).

### Failure modes

| Condition | Required outcome |
| --- | --- |
| Missing, expired, revoked or wrong-audience credential | Reject before routing. An unavailable authentication/policy source fails closed. |
| Insufficient scope, different project or unapproved projection | Deny access with a generic bounded error. Return no private data or native identity. |
| Unknown/mutating tool, extra field, arbitrary path/command or claimed role | Reject at the adapter/router and policy boundary. No fallback handler or downstream effect. |
| Stale, absent or conflicting status evidence | Return explicit freshness/unavailable result. No live native lookup or automatic data release. |
| Repeated preview or transport timeout | Retry may compute the same preview. There is no intake or execution to duplicate. The caller can inspect the result before any human admission. |
| Certificate, protocol, availability or resource-limit error | Close or reject according to the supported transport. Do not select another endpoint, credential, model or paid service automatically. |

Any later HTTP implementation requires authenticated encrypted transport, standard protocol validation, bounded request sizes/rates, replay-safe request handling and minimal diagnostics. Keep token material and rejected arguments out of logs, and keep project data out of the external projection unless explicitly released for that recipient. No public service or network listener is part of M0.

## Acceptance criteria for any later private trial

- Confirm the exact product surface, account eligibility, policy applicability, allowed data use and owner authorization. A covered prohibited agent-to-agent use cannot proceed. Do not infer authorization from historical connection success.
- In an isolated synthetic harness, demonstrate initialization and fixed tool discovery. The authenticated scoped status and preview must use the shared typed router and produce documented structured results. Compare with the local fixture contract.
- Demonstrate rejection of missing/revoked/wrong-audience credentials, cross-project access, unapproved/stale projection, malformed messages, oversized input, arbitrary path/command fields and claimed roles. A mock policy failure must close the path.
- Verify that repeated preview has no effects, and that all attempts to dispatch, send work to an agent, approve, mutate tickets, access files, merge or call arbitrary tools are denied. A recording test adapter must observe zero native calls or writes for all remote requests.
- Verify disconnect/revocation and explicit stale or unavailable responses, with no fallback to another service/account. Capture only synthetic evidence. A separately authorized product-specific HTTPS test with synthetic data would be necessary to claim current Gemini web compatibility.

All remote criteria are prospective. Current source code, exact native API compatibility, account eligibility, applicable private-use policy and end-to-end HTTPS behavior remain unverified. The M0 result is the local stdio proof and these design contracts.
