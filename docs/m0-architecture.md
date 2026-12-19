# M0 architecture

## Scope

`agentctl` is one Rust executable. Native CLI invocations are the ordinary human/operator entry point. An explicitly started local stdio MCP process exposes a restricted client interface. The Command Router owns command interpretation and dispatch. The Policy Engine defines authorization decisions. The Workflow Engine owns the lifecycle and decisions derived from verified events. Adapters translate between those contracts and external authorities.

M0 implements the CLI and MCP fixture commands, typed routing, validation, structured results and executable tests. The engine, persistent storage, authenticated external integrations and real workflow effects below are design contracts for subsequent milestones. There is no live workflow execution in M0.

### Authorities

| Data or operation | Authority | Planned local representation |
| --- | --- | --- |
| Execution, runtime placement, Run, Task, Dispatch, worker settlement and native Gates | Orca runtime on the owning execution host | Verified identity references and observation receipts |
| Workflow coordination, deduplication, planned effects and recovery | Local `agentctl` SQLite database | Event journal, state, command receipts, outbox |
| Ticket contents, ownership and ticket lifecycle | Existing Obsidian Kanban and its configured access path | Ticket reference, observed revision and minimal projection |
| Curated project knowledge | Existing Obsidian knowledge base | Selected note references and reviewed conclusions |
| Source revisions, pull requests, reviews and CI | Git repository and GitHub | Commit SHA, PR reference and revision-specific evidence |
| Authorization for a goal or protected action | Authenticated owner, including applicable native Gate decisions | Decision receipt with purpose, scope and revision |

An unavailable authority yields an explicit unknown or blocked observation. Cached observations carry their source, revision and observation time. A local record never substitutes for an authoritative worker settlement, ticket write, GitHub result or owner decision.

## Boundaries

```mermaid
flowchart LR
    CLI[Native CLI] --> Router[Command Router]
    MCP[Opt-in stdio MCP] --> Router
    HTTPS[HTTPS adapter design only] -.-> Router
    Router <-->|Authorization decision| Policy[Policy Engine]
    Router --> Query[Scoped queries and previews]
    Router -->|Authorized native commands only| Engine[Workflow Engine]
    Engine --> Store[(SQLite)]
    Store --> Effects[Effect executor]
    Effects --> Orca[Orca runtime]
    Effects --> Kanban[Obsidian Kanban and KB]
    Effects --> GitHub[GitHub PR and CI]
    Orca --> Events[Verified events]
    Kanban --> Events
    GitHub --> Events
    Events --> Engine
```

Only the CLI, local MCP adapter, router and fixture query/preview handler in this diagram ship in M0. Its authorization boundary is the restricted typed command set and schema. The separate Policy Engine and native workflow path are planned. The personal HTTPS bridge is assessed separately in [the design-only reuse assessment](https-bridge-design.md). A process starts through an explicit invocation, processes an event or waits for an in-scope native observation and exits or returns to its caller. The MCP subprocess ends on EOF. There is no background scheduler, daemon, production hook, deployment step, additional language runtime or required telemetry.

| Component | Contract |
| --- | --- |
| `cli`, `mcp` | Decode a bounded transport request, derive caller scope from the trusted entry point and return typed results. MCP advertises a fixed tool allowlist. |
| `router` | Decode `Command`, validate identifiers, apply the authorization decision, check the expected revision and return `CommandOutput` or a stable `CommandError`. Read and preview handlers have no write capabilities. |
| `policy` (planned) | Evaluate the trusted caller context, exact project scope, requested capability, revision and current owner-approved policy. Local and eligible remote interfaces use the same policy contract. No external client can acquire a native effect capability. |
| `workflow` (planned) | Given state and a verified event, compute the next state and typed effect intents. It performs no IO or transport parsing. |
| `store` (planned) | Atomically commit accepted events, the next state and pending effects. Enforce uniqueness and compare-and-swap state versions. |
| `effects` and authority adapters (planned) | Revalidate current native ownership, authorization and observed revision, perform one permitted operation, then record its receipt or uncertainty. |

The future engine's contract can be expressed in Rust terms as `decide(&Workflow, &VerifiedEvent) -> Result<Transition, TransitionError>`, where `Transition` contains `next_state` and a list of typed `EffectIntent` values. The router hands verified events to the engine. Each effect returns an observation through the event interface. Neither caller-controlled strings nor generated prompts select a shell command, a filesystem path, a model credential or an approval operation.

### Commands and permissions

The M0 router's typed operations are `WorkflowStatus` and `RequestPreview`. Its result identifies the fixture source, and a preview says that no request was persisted. See the [MCP contract](gemini-mcp.md) for the concrete inputs and results.

The future command families below describe the authorization surface. Entry-point identity and the owner-approved project policy determine capabilities. A JSON role, client name, model suggestion, tool confirmation or ticket text does not confer authority.

| Command family | External client (local or eligible remote, planned) | Native operator / assigned worker | Authenticated owner |
| --- | --- | --- | --- |
| Scoped status and non-persisting request preview | Allowed for explicitly exposed data | Allowed within project scope | Allowed within project scope |
| Admit request and create or change ticket | Denied | Only with explicit goal and write authority | Explicitly authorize the admission/action |
| Observe or reconcile a source | Denied through external tool surface | Within assigned scope and verified native identity | Within scope |
| Advance, dispatch, resume or stop | Denied | Only for the exact owned workflow and authorized operation | Authorize protected action or take over through native rules |
| Approve a Gate, change model/budget/policy | Denied | Denied on the owner's behalf | Decide through the applicable native mechanism |
| Commit, push or open/update PR | Denied | Only when the goal grants those actions on its owned branch | Within scope |
| Merge | Denied | Denied by the workflow contract | Merge manually after the applicable approval and checks |
| Release or deploy | Denied | Outside scope | Outside scope |

The external client surface is constrained to a status projection and a stateless preview. Any real intake starts from the owner's explicit native admission of a proposed request. Requests from the external surface have no ability to reach an effect executor, change a ticket, resolve a Gate or control an agent. A later permitted personal HTTPS connection would receive only an owner-released minimized projection and non-persisting preview through the same typed router and Policy Engine. It has no live native calls. The Google product and policy limits are recorded in [the Gemini contract](gemini-mcp.md) and [HTTPS bridge assessment](https-bridge-design.md).

## Workflow state and events (planned)

An admitted workflow has a stable `WorkflowId`, a `ProjectId`, a ticket reference, an explicit `WorkflowState`, monotonic `state_version`, exact policy snapshot, and current `RevisionRef`. A `RevisionRef` is a commit SHA for code work or an immutable artifact digest for other deliverables. An event envelope contains `event_id`, `workflow_id`, `source`, verified source reference, `observed_at`, optional applicable revision, expected state version and typed payload. The reducer accepts only events permitted by the current state, identity and revision guards.

States and their transitions are specified below. `Blocked` carries a reason, the preserved prior state and required reconciliation evidence. `FollowUpRequired` retains the unresolved findings and review attempts. Terminal states are `Completed` and `Cancelled`.

| Current state | Verified event | Condition and next state | Effect or record |
| --- | --- | --- | --- |
| None | `RequestAdmitted` | Native owner-approved scope, ticket reference and project policy are valid → `Queued` | Record request and authorization |
| `Queued` | `PlanningStarted` | Exact policy and required access verified → `Planning` | Prepare applicable brief modules |
| `Planning` | `PlanAccepted` | Required research/lead work settled, acceptance known, allowed scope recorded → `ReadyToWork` | Pin brief and model selection |
| `ReadyToWork` | `DispatchRequested` | Native ownership, expected checkout, authority and pinned model verified → `Dispatching` | Journal one native dispatch intent |
| `Dispatching` | `DispatchConfirmed` | Native receipt identifies the exact worker and checkout → `Working` | Bind execution identity |
| `Working` | `WorkerSettled` | Successful, authoritative settlement with deliverable revision → `Verifying` | Record revision and evidence needed |
| `Working` | `WorkerFailed` | Confirmed failure or fenced attempt → `Blocked` | Preserve attempt and recovery reason |
| `Verifying` | `VerificationFailed` | Scoped repair authorized, prior worker settled → `ReadyToWork`. Otherwise → `Blocked` | Record failing acceptance and repair scope |
| `Verifying` | `VerificationPassed` | Applicable independent review already valid for the exact revision and criteria → `AwaitingOwner` | Request revision-bound owner Gate |
| `Verifying` | `VerificationPassed` | All applicable checks cover current revision, fresh review needed and fewer than three full review attempts used → `Reviewing` | Reserve one unique full-review attempt |
| `Verifying` | `VerificationPassed` | Review required and three attempts exhausted → `FollowUpRequired` | Record remaining review obligation, propose follow-up and owner Gate |
| `Reviewing` | `ReviewPassed` | Independent verdict for reserved attempt and current verified revision, no blocking findings → `AwaitingOwner` | Record verdict, request revision-bound owner Gate |
| `Reviewing` | `ReviewNeedsChanges` | Scoped repair authorized and full-review count below three → `ReadyToWork` | Record findings and repair scope |
| `Reviewing` | `ReviewNeedsChanges` or `ReviewInconclusive` | Three attempts used → `FollowUpRequired`. An unauthorized repair or inconclusive result below the cap → `Blocked` | Preserve findings/limits, propose follow-up if exhausted |
| `FollowUpRequired` | `FollowUpDecisionRecorded` | Owner decides the exact-revision disposition → `Blocked` pending authorized new work, or `Cancelled` if explicitly ending and all resources settled | Link approved follow-up reference if available |
| `AwaitingOwner` | `GateApproved` | Actual owner decision matches current purpose, revision and evidence → `AwaitingMerge` for code or `Completed` for a fully accepted non-code deliverable | Record approval, await owner's merge where applicable |
| `AwaitingOwner` | `GateDeclined` | Owner declined current purpose → `Blocked` | Preserve decision and any resources |
| `AwaitingMerge` | `MergeObserved` | GitHub confirms merge of the approved PR head, required evidence still applicable and ticket updates authorized/reconciled → `Completed` | Record merge commit and final references |
| `Verifying`, `Reviewing`, `AwaitingOwner`, `AwaitingMerge` | `RevisionChanged` | Prior revision's evidence and Gate become stale → `Verifying` after owned work settles. Otherwise → `Blocked` | Invalidate applicable review/approval, preserve review count |
| Any nonterminal state | `PrerequisiteUnavailable` or uncertain effect | Required access, model, identity, evidence or receipt unavailable → `Blocked` | Retain prior state, reason and pending effect identity |
| `Blocked` | `RecoveryConfirmed` | Fresh source evidence proves the specific prerequisite and safe resumption → preserved state or `Verifying` if revision changed | Reuse the same attempt/effect identity when applicable |
| Any nonterminal state | `StopRequested` | Owner explicitly authorized cancellation for exact owned work → `Stopping` | Request native stop only if needed |
| `Stopping` | `StopConfirmed` | Native terminal/Dispatch settlement or proof no owned live work exists → `Cancelled` | Record settlement and retain external records |

Guards resolve overlapping rows in order of applicability. An applicable exact-revision review may be reused before reserving a new attempt. An unauthorized or out-of-order event never advances the state. `Stopping` with unknown settlement remains blocked on the stop receipt. A merge observed at an unapproved revision requires owner reconciliation. Terminal states are immutable audit history. A new goal has a new workflow and current ownership.

### Review and owner Gate

The first eligible `VerificationPassed` reserves the review attempt in the transaction. A full review must be independent of implementation and cover the exact head, requirements, changed behavior and applicable invariants. It records the reviewer, evidence revision, findings and disposition. An unavailable reviewer yields an inconclusive result. The count is monotonic per workflow, including across repairs. Redelivery of a review event does not reserve another attempt. At most three full review attempts are admitted. After the third, unresolved or newly required review work becomes a follow-up proposal and an owner decision. Blocking acceptance or missing independent evidence cannot be converted to a pass by a follow-up decision.

Each Gate binds `workflow_id`, native Gate ID, purpose, owner identity, exact `RevisionRef`, policy digest, applicable verification/review evidence digest and the state version at issuance. A native Gate result must be a real owner decision for that binding. On a changed head, relevant policy change, revoked decision or superseded evidence, the prior Gate is stale. A successful review or green CI does not grant approval. For code, the owner performs the merge. The workflow records the actual GitHub outcome and approved head provenance (including squash merge cases).

## Ownership and failure recovery

Before claiming work, resolve the configured runtime route and project rules and handoff. Compare the native server/runtime, project and worktree identity, branch, base and current revision with the actual checkout. Observe dirty work, active owners and workers, and applicable Gates. Claiming a new workflow requires a free or explicitly authorized exact worktree and current authenticated native terminal. A historical, fenced or settlement-only Run is ineligible for new goals.

An execution binding records `runtime_id`, execution host, project, native worktree identity, branch, base/head, Run, Task and Dispatch (when present). A private checkout locator belongs to the authorized local adapter. The database permits one active ownership binding for a worktree and uses a versioned compare-and-swap to claim it. Native identity is revalidated before an effect. A local lease expiring, a timeout or a missing observation cannot prove that a healthy worker stopped. Do not relaunch, adopt, cleanup or mutate someone else's resources based on such evidence. A fenced attempt has no authority to issue new effects. It may still produce a settlement observation.

Native adapters operate through the authenticated terminal of the owning runtime. Missing access blocks the operation. Terminal credentials and handles are never forwarded to another machine. An explicit owner-authorized routing change requires new ownership validation and policy evidence. Dirty work, existing services, secrets and permissions remain protected through recovery.

### SQLite contract and idempotency

Store only the minimum local workflow facts. Tables are a design proposal for M1.

| Table | Key / invariant |
| --- | --- |
| `workflows` | `workflow_id` primary key, `state_version` monotonic, current revision and policy digest |
| `events` | Unique `(workflow_id, source, event_id)`, accepted event, payload digest, source receipt and resulting version |
| `command_receipts` | Unique `(principal_id, project_id, command_kind, idempotency_key)`, canonical argument digest and outcome |
| `outbox` | Unique `effect_id`, producing event/version, capability and expected native identity/revision, effect state and receipt |
| `ownership_bindings` | Unique active binding per native worktree, exact execution identities and fencing version |
| `review_attempts` | Unique `(workflow_id, attempt_number)` and attempt ID, revision, verdict and findings references, count ≤ 3 |
| `gate_evidence` | Native Gate reference, purpose, revision, evidence/policy digests, owner decision and validity |

In one SQLite transaction, insert the command/event receipt, compare the workflow state version, apply the reducer, update the state, and append any effect intents. A repeated command with the same key and canonical digest returns its stored receipt. Reusing a key with a different digest reports a conflict. Duplicate events have no additional transition or effect. A conflicting duplicate or stale version requires reconciliation. Foreign keys and unique constraints enforce these invariants even with concurrent CLI invocations. Use versioned transactional migrations and a restricted local database location. Never store credentials, full ticket bodies, raw conversations or unrelated KB contents in the journal.

External effects have no cross-system transaction. Each receives a stable effect ID/request ID and expected authority revision. Pending effects are claimed transactionally. A confirmed response records the authoritative receipt. An ambiguous response or a process crash after the attempt leaves the effect unknown until the adapter queries the native request or exact source outcome. Retry only a proven safe/idempotent operation with the same identity and revalidated preconditions. Never replay a potentially applied effect on a new Dispatch or overwrite a changed ticket. A missing or conflicting receipt blocks further mutation and is surfaced to the owner. Startup reconciliation reconstructs state from the committed journal and outstanding effects, then refreshes source observations. No automatic environment failover or resource cleanup is part of recovery.

## Project policy and context lifecycle

A project policy explicitly pins the provider, exact model identifier and effort per applicable role, permitted capabilities, budget class, routing and allowed data sources. Snapshot its version/digest at admission and attach it to new work and evidence. When the exact model is unavailable, quota-limited or would require an unapproved paid route, the workflow blocks. There is no automatic downgrade, substitution, paid fallback or healthy-session restart. A new owner decision may change the policy for subsequent authorized work with explicit revalidation.

Use a lead when there is real cross-workstream coordination, dependency ordering or multiple owned contributions. A single scoped change can proceed directly. Research is conditional on material unknowns (for example, external API compatibility or a missing design prerequisite). Both use the pinned policy when needed. Do not create standing workers solely for planning, telemetry or reporting.

Context is assembled from small, revisioned modules. Each recipient gets the modules necessary for its role, plus the authority to read relevant sources.

| Brief module | Contents and lifecycle |
| --- | --- |
| Goal and acceptance | User intent, observable completion, non-goals, ticket/source references. Stable until explicit scope change. |
| Project and ownership | Project rules, native runtime/worktree binding, permitted paths/actions and model pin. Resolve at each new ownership claim. |
| Plan and research | Chosen design, decisions, unresolved dependencies and evidence links. Include research only when needed. |
| Implementation | Scoped files, acceptance tests, relevant source revisions and constraints. Refresh from changed diff. |
| Verification and review | Exact target revision, commands, environment, acceptance and independent-review brief. Preserve coverage and verdict limits. |
| Handoff | Completed and pending scope, decisions, current revision, native IDs, outstanding effects/Gates and evidence links |

Keep source references and concise evidence across context compaction. Refresh stale facts and affected evidence after changes. Avoid repeating unrelated source reads, copying large transcripts or restarting an active worker to shrink context. Curate durable conclusions for the KB only when relevant and authorized, under the existing store's rules. Ticket state and user-facing knowledge stay in their respective authoritative stores. A status view labels stale or unavailable source evidence. Optional local diagnostics contain minimal event metadata and do not transmit telemetry.

## Phased backlog and acceptance

| Phase | Scope | Exit tests |
| --- | --- | --- |
| M0 | Design, reuse audit, typed fixture router, opt-in stdio MCP and CLI | Real binary smoke tests verify schema, lifecycle, deterministic status/preview, errors, strict scope and no mutation API. Document product coverage and local example. |
| M1 | Pure reducer, Policy Engine, SQLite event/state/outbox and local simulated effects | Table-driven transition/guard tests, duplicate/conflicting keys, concurrent claim, replay and crash before/after receipt, migration and rollback on isolated temporary DB, cap and stale Gate tests. |
| M2 | Read-only native Orca identity and observation adapter | Fake receipt contract tests plus explicitly authorized read-only test of exact native host/worktree/Dispatch. Mismatched runtime, historical Run, dirty/busy checkout and unknown liveness block ownership. Model pin/unavailable tests. |
| M3 | Authorized native workflow effects and revision-bound Gate reconciliation | Simulated ambiguous effect and verified retry, missing capability and stale approval rejected, explicit owner decision and authoritative worker settlement. Real native mutations require a separately scoped trial. |
| M4 | Obsidian Kanban/KB and GitHub observation and approved reconciliation | Isolated synthetic fixture vault and test repository, conflicting ticket revision blocks write, selected KB refs only, PR checks/review at exact SHA, owner merge observation and authorized ticket completion. Live adoption requires evidence and owner authority. |

M0's executable verification map and commands are in [development workflow](development-workflow.md). M1 onward are backlog items only. The migration sequence and reuse decisions are in [reuse and migration](reuse-and-migration.md). Any private HTTPS experiment requires a separate scope and satisfaction of the prospective [bridge acceptance criteria](https-bridge-design.md), including product eligibility and applicable policy. It is independent of the local workflow backlog.
