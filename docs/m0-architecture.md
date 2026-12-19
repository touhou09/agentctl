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

An admitted workflow has a stable `WorkflowId`, a `ProjectId`, a ticket reference, an explicit `WorkflowState`, monotonic `state_version`, exact policy snapshot, and current `RevisionRef`. For code, `RevisionRef` contains the repository ID, target branch/ref, reviewed base SHA, head SHA and canonical PR ID once a PR exists. An owner Gate for code requires that PR identity. For other deliverables it identifies an immutable artifact digest. An evidence binding records the `RevisionRef`, acceptance criteria digest, required check/evidence selection and receipt digests, verification environment and policy digest. The independent review plan and its settled verdicts are bound to the same evidence. A review performed before PR creation must be reassessed against the actual PR target, base, head and criteria before a Gate can be issued.

An event envelope contains `event_id`, `workflow_id`, `source`, verified source reference, `observed_at`, optional applicable revision/evidence binding, expected state version and typed payload. The reducer accepts only events permitted by the current state, identity and evidence guards. Evidence and owner decisions carry their own source receipts. An unchanged head SHA alone cannot establish applicability after a PR retarget, base change, policy change or replacement/revocation of required evidence or decisions.

States and their transitions are specified below. `Blocked` carries a reason, the preserved prior state and required reconciliation evidence. `FollowUpRequired` retains the unresolved findings and review rounds. `ReconcilingTicket` retains a durable delivery receipt and the outstanding ticket disposition. Terminal states are `Completed` and `Cancelled`.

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
| `Verifying` | `VerificationPassed` | Applicable aggregate independent review already valid for the exact evidence binding and required reviewer set → `AwaitingOwner` | Request evidence-bound owner Gate |
| `Verifying` | `VerificationPassed` | All applicable checks cover current evidence binding, fresh review needed and fewer than three full review rounds used → `Reviewing` | Atomically reserve one round and its required independent reviewer slots |
| `Verifying` | `VerificationPassed` | Review required and three rounds exhausted → `FollowUpRequired` | Record remaining review obligation, propose follow-up and owner Gate |
| `Reviewing` | `ReviewerSettled` | Authoritative settlement and verdict match a required slot, active round and current evidence binding → `Reviewing` | Record the slot result once and assess aggregate completion |
| `Reviewing` | `ReviewRoundPassed` | All required independent slots have authoritative settlement and applicable passing verdicts, with no unresolved blocking findings → `AwaitingOwner` | Record the aggregate verdict and request evidence-bound owner Gate |
| `Reviewing` | `ReviewRoundNeedsChanges` | Required review results are settled and blocking findings require authorized scoped repair, full-review count below three → `ReadyToWork` | Record consolidated findings and repair scope |
| `Reviewing` | `ReviewRoundNeedsChanges` or `ReviewRoundInconclusive` | Three rounds used → `FollowUpRequired`. An unauthorized repair or inconclusive result below the cap → `Blocked` | Preserve findings/limits, propose follow-up if exhausted |
| `FollowUpRequired` | `FollowUpDecisionRecorded` | Owner decides the exact-revision disposition → `Blocked` pending authorized new work, or `Cancelled` if explicitly ending and all resources settled | Link approved follow-up reference if available |
| `AwaitingOwner` | `GateApproved` | Actual owner decision matches current purpose, revision/evidence binding and required aggregate review → `AwaitingMerge` for code or `ReconcilingTicket` for a fully accepted non-code deliverable | Record approval and, for non-code delivery, the accepted artifact receipt |
| `AwaitingOwner` | `GateDeclined` | Owner declined current purpose → `Blocked` | Preserve decision and any resources |
| `AwaitingMerge`, `Blocked` awaiting an approved PR merge | `MergeObserved` | GitHub confirms the exact approved PR, target/base and head, and the Gate/evidence remained valid for that merge → `ReconcilingTicket`, regardless of ticket availability | Atomically journal the PR, approved base/head, merge commit and authoritative receipt |
| Any nonterminal state | `MergeObserved` | Confirmed merge of an unexpected or unapproved PR head → `Blocked` for owner reconciliation | Retain the actual merge fact without accepting it as an approved delivery |
| `ReconcilingTicket` | `TicketUpdateRequested` | Required update explicitly authorized, current ticket revision verified → `ReconcilingTicket` | Journal one typed ticket-update intent with expected source revision |
| `ReconcilingTicket` | `TicketUpdateConfirmed` | Authoritative receipt matches the authorized effect and satisfies the admitted ticket disposition → `Completed` | Record ticket version/receipt alongside delivery receipt |
| `ReconcilingTicket` | `TicketUpdateNotRequired` | Verified scope or source evidence establishes that no ticket change is needed → `Completed` | Record the explicit determination and its authority |
| `ReconcilingTicket` | `TicketUpdateUnavailable` or uncertain ticket effect | Missing authorization/access, changed source revision or ambiguous receipt → `Blocked` | Preserve the delivery receipt and pending ticket disposition/effect ID |
| `Verifying`, `Reviewing`, `AwaitingOwner`, `AwaitingMerge` | `ReviewTargetChanged` or `EvidenceInvalidated` | Changed head, PR identity/target/base, acceptance, required evidence or relevant policy makes prior evidence inapplicable → `Verifying` after owned work and obsolete reviewers settle and authority is verified. Otherwise → `Blocked` | Mark affected check/review evidence and Gate stale, retain observations and round count |
| `AwaitingOwner`, `AwaitingMerge` | `GateDecisionRevoked` | Actual current native Gate is revoked → `AwaitingOwner` only if applicable verification/review is still valid and a new Gate request is authorized. Otherwise → `Blocked` until revalidated. | Invalidate old decision, obtain fresh applicable native owner decision before merge acceptance |
| Any nonterminal state | `PrerequisiteUnavailable` or uncertain effect | Required access, model, identity, evidence or receipt unavailable → `Blocked` | Retain prior state, reason and pending effect identity |
| `Blocked` | `RecoveryConfirmed` | Fresh source evidence proves the specific prerequisite and safe resumption → preserved state, or `Verifying` for changed pre-delivery evidence. A recorded accepted delivery resumes `ReconcilingTicket`. | Reuse the same attempt/effect identity when applicable |
| Any nonterminal state | `StopRequested` | Owner explicitly authorized cancellation for exact owned work → `Stopping` | Request native stop only if needed |
| `Stopping` | `StopConfirmed` | Native terminal/Dispatch settlement or proof no owned live work exists → `Cancelled` | Record settlement and retain external records |

Guards resolve overlapping rows in order of applicability. An applicable aggregate review may be reused before reserving a new round. Unauthorized or out-of-order events never advance the current state. Late verdicts from superseded rounds or evidence bindings are retained as history without contributing to a current Gate. `Stopping` with unknown settlement remains blocked on the stop receipt. A confirmed external merge is an authoritative fact even when its acceptance is blocked. Terminal states are immutable audit history. A new goal has a new workflow and current ownership.

### Review and owner Gate

An eligible `VerificationPassed` reserves a full review round in one transaction. A round has a unique ID/ordinal, the current evidence binding and a pinned set of required independent reviewer slots, including the criteria and assigned reviewers. Each reviewer must be independent of implementation and cover the intended repository/PR, base/head or artifact digest, requirements, changed behavior and applicable invariants. A verdict records its reviewer, slot, binding, authoritative reviewer settlement, findings and disposition. A caller cannot declare the aggregate verdict without the required receipts.

The engine aggregates only the current round after every required slot has a verified settlement or a proven unavailable/inconclusive outcome. A passing verdict from one reviewer leaves the state `Reviewing` while another required reviewer is pending. `ReviewRoundPassed` requires all slots to pass and all blocking findings to be resolved with evidence. Blocking findings produce `ReviewRoundNeedsChanges` after the required reports settle. A missing, failed or inconclusive required review without a blocking finding produces `ReviewRoundInconclusive`. Unknown reviewer liveness leaves the workflow waiting or blocked without any fabricated settlement. An unavailable slot cannot be silently dropped. A superseded round is obsolete for the current binding, but its reviewers still follow native settlement rules.

The count increases once per reserved round, irrespective of how many reviewers it contains, and remains monotonic across repairs and evidence changes. Duplicate slot receipts or repeated round events do not increment it. At most three full rounds are admitted. After the third, unresolved or newly required review work becomes a follow-up proposal and an owner decision. Blocking acceptance or missing independent evidence cannot be converted to a pass by a follow-up decision.

Each Gate binds `workflow_id`, native Gate ID, purpose, owner identity, exact `RevisionRef` including repository/PR/target/base/head for code, acceptance and required evidence digests, policy digest, the aggregate independent review digest and state version at issuance. A native Gate result must be a real owner decision for that binding. On a changed head, PR retarget or base change, relevant policy change, revoked decision or superseded required evidence, invalidate the prior Gate and reevaluate affected verification and review applicability. Require fresh valid evidence and an actual new decision before accepting delivery. A successful review or green CI does not grant approval. For code, the owner performs the merge. The workflow records the actual GitHub outcome and approved PR/base/head provenance (including squash merge cases). Unavailable provenance or a merge after a revoked/stale Gate blocks accepted delivery and ticket completion without discarding the observed merge fact.

### Delivery and ticket reconciliation

An authoritative approved merge observation or accepted non-code artifact is recorded durably before any ticket completion effect. The accepted delivery revision and its receipt remain fixed, even if the repository's default branch later advances. If the process crashes before committing a merge observation, the next authorized GitHub refresh observes the same merge and journals it once. Repeated observations of the same accepted PR/merge identity have no new transition or effect even with different observation event IDs. If the process crashes after committing it, recovery starts from the recorded delivery and pending ticket work. There is no merge effect to replay.

Use the existing Kanban source's revision and explicit ticket-write authority to schedule an update. A permission failure, changed ticket or ambiguous write receipt blocks ticket reconciliation while preserving the accepted delivery and exact source/effect references. Resume only after verifying the effect outcome and obtaining the applicable scope and current ticket precondition. Complete only with a verified ticket receipt or an authorized, verified determination that no ticket change is required. The same rule applies to non-code work. A cancelled reconciliation preserves the recorded merge/accepted artifact and reports the unresolved ticket state.

## Ownership and failure recovery

Before claiming work, read the development folder's `runtime-routing.json` where present, then the project rules and handoff. Compare the native server/runtime, project and worktree identity, branch, base and current revision with the actual checkout. Observe dirty work, active owners and workers, and applicable Gates. Claiming a new workflow requires a free or explicitly authorized exact worktree and current authenticated native terminal. A historical, fenced or settlement-only Run is ineligible for new goals.

An execution binding records `runtime_id`, execution host, project, native worktree identity, branch, base/head, Run, Task and Dispatch (when present), and the authoritative native ownership/fencing generation when supported. A private checkout locator belongs to the authorized local adapter. Each owning runtime has one configured canonical coordination database shared by its authorized `agentctl` invocations, with active bindings unique by native runtime/worktree identity across its projects. Resolve that database through the verified project/runtime route. If it cannot be used, block the claim instead of opening an alternative database for the same native worktree. A SQLite compare-and-swap serializes `agentctl` claims in that database. Native ownership remains authoritative, including native activity outside SQLite.

Before any mutation, the executor requires a valid local binding and a native guarded operation or authoritative exclusive claim that checks the exact runtime, worktree, owner/Dispatch fence, expected native generation and applicable revision at the operation's application. A separate observation followed by an unguarded native call cannot establish that precondition. If the native adapter cannot guarantee it atomically against competing owners, block the mutation and preserve the current worker. This capability must be verified before enabling native effects. A local lease expiring, a timeout or a missing observation cannot prove that a healthy worker stopped. Do not relaunch, adopt, cleanup or mutate someone else's resources based on such evidence. A fenced attempt has no authority to issue new effects. It may still produce a settlement observation.

Native adapters operate through the authenticated terminal of the owning runtime. Missing access blocks the operation. Terminal credentials and handles are never forwarded to another machine. An explicit owner-authorized routing change requires new ownership validation and policy evidence. Dirty work, existing services, secrets and permissions remain protected through recovery.

### SQLite contract and idempotency

Store only the minimum local workflow facts. Tables are a design proposal for M1.

| Table | Key / invariant |
| --- | --- |
| `workflows` | `workflow_id` primary key, `state_version` monotonic, current revision and policy digest |
| `events` | Unique `(workflow_id, source, event_id)`, accepted event, payload digest, source receipt and resulting version |
| `command_receipts` | Unique `(principal_id, project_id, command_kind, idempotency_key)`, canonical argument digest and outcome |
| `outbox` | Unique `effect_id`, enqueue order and `(workflow_id, effect_sequence)`, producing event/version, capability, conflict scope keys, dependency receipts, expected native identity/generation/revision, claimed state and settlement receipt |
| `effect_claims` | Unique active claim per conflict scope key in the canonical DB, linked to one effect, retained through in-flight/unknown state until authoritative settlement |
| `ownership_bindings` | Unique active binding per `(runtime_id, native_worktree_id)` across projects in the canonical runtime DB, exact execution identities and local/native fencing version |
| `review_rounds` | Unique `(workflow_id, round_number)` and round ID, evidence binding, required reviewer set, aggregate verdict, round count ≤ 3 |
| `review_verdicts` | Unique `(round_id, reviewer_slot_id)`, independent reviewer identity, current evidence binding, authoritative settlement and verdict/findings references |
| `gate_evidence` | Native Gate reference, purpose, revision, evidence/policy digests, owner decision and validity |
| `delivery_receipts` | Unique accepted delivery per workflow, exact PR/head/merge commit or non-code artifact digest, authoritative observation and owner decision reference |

In one SQLite transaction, insert the command/event receipt, compare the workflow state version, apply the reducer, update the state, and append any effect intents. A repeated command with the same key and canonical digest returns its stored receipt. Reusing a key with a different digest reports a conflict. Duplicate events have no additional transition or effect. A conflicting duplicate or stale version requires reconciliation. Foreign keys and unique constraints enforce these local invariants even with concurrent CLI invocations. Use versioned transactional migrations and a restricted local database location. Never store credentials, full ticket bodies, raw conversations or unrelated KB contents in the journal.

External effects have no cross-system transaction. Each receives a stable effect ID/request ID and expected authority revision. Assign mutating effects monotonic sequence numbers per workflow and a canonical database enqueue order across workflows. In a claim transaction, compare the applicable workflow state and binding version, effect capability, evidence/policy binding, and the effect's pending state. Require settled prerequisite receipts, no earlier unresolved conflicting mutation for the workflow or its native worktree/authority resource, and no active claim for each conflict scope. This includes another workflow's claim on the same ticket. Select the earliest eligible mutation in enqueue order for conflicting scopes and acquire their unique claim records in the same transaction that changes the effect to claimed/in-flight. Keep serial ordering for conflicting mutations across callers while a receipt is pending, in-flight or unknown. Independent authorized reads can still observe and reconcile. A failed precondition returns an explicit block and issues no new effect. The executor then applies the authoritative atomic guard at the actual native/source operation.

A confirmed response records the authoritative receipt. Release an effect's conflict claims transactionally only with the recorded authoritative settlement or proof it did not apply and is abandoned. An ambiguous response or a process crash after the attempt leaves the effect unknown until the adapter queries the native request or exact source outcome. Retry only a proven safe/idempotent operation with the same identity and revalidated preconditions. A native takeover between observation and application must cause the guarded operation to reject and the local binding to be reconciled. Never replay a potentially applied effect on a new Dispatch or overwrite a changed ticket. A missing or conflicting receipt keeps the conflict lock and is surfaced to the owner. Startup reconciliation reconstructs state from the committed journal and outstanding effects, then refreshes source observations. A second runtime or external editor still faces the authoritative source's atomic guard. No automatic environment failover or resource cleanup is part of recovery.

Before enabling a Kanban write adapter, verify that its configured access path can apply an expected-source-version precondition atomically with the write against other editors of the same ticket. The existing catalog describes a cooperative adapter lock and whole-file replacement, while an Obsidian board may also edit the ticket. A lock that only serializes adapter writers cannot protect against a competing board edit. If a guarded write against all relevant editors is unavailable, block automated writes and reconcile owner-authorized changes by observation. A source conflict must preserve the competing edit and require a fresh authorized scope/version before retrying. See the [reuse and migration audit](reuse-and-migration.md).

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
| M1 | Pure reducer, Policy Engine, SQLite event/state/outbox and local simulated effects | Table-driven transition/guard tests, duplicate/conflicting keys, concurrent claim and conflicting effect ordering, replay and crash before/after receipt, durable merge/accepted artifact before ticket reconciliation, ticket permission/conflict failure and recovery without repeating merge. Test same-head PR/base retarget, policy/evidence replacement and approval revocation blocking stale-Gate merge acceptance. Require all reviewer slots settled/pass before Gate, ignore superseded verdicts, count rounds once and cap at three. Test migration/rollback on isolated temporary DB. |
| M2 | Read-only native Orca identity and observation adapter | Fake receipt contract tests plus explicitly authorized read-only test of exact native host/worktree/Dispatch. Mismatched runtime, historical Run, dirty/busy checkout, unknown liveness or canonical DB mismatch block ownership. Model pin/unavailable tests. |
| M3 | Authorized native workflow effects and revision-bound Gate reconciliation | Simulated concurrent claim, ambiguous earlier effect blocking conflicting dispatch, native takeover between observation/application, absent atomic native guard, safe same-ID reconciliation and retry, no duplicate Dispatch or harm to existing owner/worker. Missing capability and stale or revoked approval rejected. Real native mutations require a separately scoped trial. |
| M4 | Obsidian Kanban/KB and GitHub observation and approved reconciliation | Isolated synthetic fixture vault and test repository, selected KB refs only, PR/base/head and evidence bound checks/review, owner merge observation and authorized ticket completion. Verify configured write path can atomically check expected source version against board edits. Simulate concurrent board edit between observation and write, missing guarded-write capability, access denial, conflict or crash after owner merge/ticket write. Preserve the competing edit and merge receipt, reconcile the same ticket effect without repeating merge. Live adoption requires evidence and owner authority. |

M0's executable verification map and commands are in [development workflow](development-workflow.md). M1 onward are backlog items only. The migration sequence and reuse decisions are in [reuse and migration](reuse-and-migration.md). Any private HTTPS experiment requires a separate scope and satisfaction of the prospective [bridge acceptance criteria](https-bridge-design.md), including product eligibility and applicable policy. It is independent of the local workflow backlog.
