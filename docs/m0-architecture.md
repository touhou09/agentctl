# M0 architecture

## Scope

`agentctl` is one Rust executable that coordinates development work. It does not replace the systems that already own that work. Orca runs agents, the Obsidian Kanban holds tickets, and GitHub holds code, reviews and CI.

M0 ships a fixture CLI, an opt-in local stdio MCP server, the typed Command Router and the first part of the shared policy contract. All data is synthetic. The Workflow Engine, SQLite storage and every adapter to a live system are designs in this document. Their status is marked **planned**.

### Authorities

`agentctl` stores references and receipts. It never becomes a second source for the facts below.

| Fact | Authority | What `agentctl` keeps (planned) |
| --- | --- | --- |
| Execution: Run, Task, Dispatch, worker settlement, worktree ownership, native Gates | The Orca runtime that owns the worktree | Native IDs and observed receipts |
| Tickets | The existing Obsidian Kanban | Ticket ID, observed version, admitted disposition |
| Curated knowledge | The existing Obsidian knowledge base | References to the notes a task needs |
| Source, PR, review threads, CI, merge | Git and GitHub | Commit SHAs, PR ID, check and merge receipts |
| Approval | The owner | The decision receipt and what it was bound to |
| Coordination: phase, deduplication, planned effects, recovery | The `agentctl` SQLite database | Everything |

## Components

```mermaid
flowchart LR
    CLI[CLI] --> Router[Command Router]
    MCP[Opt-in stdio MCP] --> Router
    HTTPS[HTTPS adapter, design only] -.-> Router
    Router <-->|Grant check| Policy[Policy Engine]
    Router --> Query[Status and preview]
    Router -.->|Native commands only| Engine[Workflow Engine]
    Engine -.-> Store[(SQLite)]
    Store -.-> Effects[Effect executor]
    Effects -.-> Sources[Orca, Kanban, GitHub]
    Sources -.->|Observed facts| Engine
```

Solid lines exist in M0. Dotted lines are planned or design only.

| Component | Contract |
| --- | --- |
| Entry points (`main.rs`, `mcp.rs`) | Decode a bounded request. Choose the `Grant` before reading any request content. Return typed JSON. |
| Command Router (`router.rs`) | Map an operation name and arguments to a typed `Command`. Check the grant, then call one handler. Handlers for status and preview have no write access. |
| Policy Engine (`policy.rs`) | Answer whether a grant permits an operation and covers a project. Refuse everything that is not listed. |
| Workflow Engine (planned) | A pure function: `decide(&Workflow, &Fact) -> Decision`. A `Decision` holds the next workflow value and a list of typed effect intents. It performs no IO. |
| Store (planned) | Commit a fact, the next workflow value and its effect intents in one transaction. |
| Effect executor and adapters (planned) | Claim one eligible effect, apply it through the authority's own guard, and record the receipt. |

There is no daemon, hook, scheduler or required telemetry. The planned `agentctl workflow sync <id>` reads the sources that matter in the current phase, applies new facts, runs eligible effects until none remain, and exits. Orca mail wakes the session that calls it.

### Policy contract

M0 implements `Grant { project, operations }`. Both entry points use the same fixture grant.

- The entry point chooses the grant. Request arguments, client names, `_meta` and claimed roles cannot change it.
- Tool discovery and enforcement read the same grant, so a tool that is not granted is neither listed nor callable.
- The router checks the operation before it decodes arguments.
- A project outside the grant returns the same error as a project that does not exist.

From M1 the grant is derived from the channel, the authenticated principal and the policy snapshot of the workflow. The contract above stays the same. Capabilities per caller are:

| Command family | External client | Native operator or assigned worker | Owner |
| --- | --- | --- | --- |
| Scoped status, stateless preview | Yes, for explicitly exposed data | Yes, in project scope | Yes |
| Admit a request, write a ticket | No | Only with that explicit authority | Yes |
| Observe or reconcile a source | No | In assigned scope, with verified native identity | Yes |
| Dispatch, retry, stop | No | Only for the owned workflow | Yes |
| Resolve a Gate, change model, budget or policy | No | No | Yes |
| Commit, push, open or update a PR | No | Only when the goal grants it, on the owned branch | Yes |
| Merge, release, deploy | No | No | The owner merges in GitHub. Release and deployment are out of scope. |

An external client can never reach the effect executor. Real intake starts when the owner admits a request through the native path. See the [MCP contract](gemini-mcp.md) and the [HTTPS bridge assessment](https-bridge-design.md).

### Project policy (planned)

Each project has one owner-controlled policy file. It lives outside the repositories that workers edit, so a branch cannot change its own rules. Admission stores a snapshot and its digest.

```json
{
  "project_id": "demo-project",
  "roles": {
    "implementer": {"provider": "example", "model": "example-model-1", "effort": "high"},
    "reviewers": [{"slot": "review-a", "provider": "example-2", "model": "example-model-2", "effort": "high"}],
    "lead": null,
    "research": null
  },
  "required_checks": ["rust"],
  "max_attempts": 4,
  "allow_paid_api": false
}
```

- Every model call names its provider, model and effort. The dispatch receipt must report the same effective values. A missing or different value opens a hold. The worker is not restarted.
- There is no downgrade, substitution or paid fallback. Only the owner changes a pin, and the new policy digest invalidates earlier evidence.
- A reviewer must be a different agent session from every implementation attempt in the workflow. The policy can also require a different provider.
- `lead` is used only when two or more owned workstreams must be ordered. `research` is used only when a material unknown blocks the brief. Both are `null` by default.

## Workflow (planned)

### Model

A workflow value has five parts.

| Part | Content |
| --- | --- |
| Phase | One value from the table below |
| Binding | The exact thing being judged (see below) |
| Evidence | Check results, the active review round and the current Gate, each tied to one binding |
| Holds | Open reasons why no new effect may start |
| Delivery | The receipt of the accepted merge or artifact, once it exists |

The **binding** is one digest over:

- For code: repository, PR, base ref, base SHA and head SHA. For other work: the digest of an immutable artifact.
- The acceptance criteria, the set of required evidence, and the policy snapshot.

A change to any field creates a new binding. Evidence, verdicts and Gates of the old binding stay in history and no longer count. This covers a retargeted PR, a moved base and a changed policy even when the head SHA is the same.

| Phase | Meaning |
| --- | --- |
| `Planning` | The request is admitted. The brief is not accepted yet. |
| `Implementing` | One implementation attempt is planned or live. |
| `Verifying` | A candidate exists. Required checks are being collected. |
| `Reviewing` | One review round is open. |
| `AwaitingOwner` | A Gate is open. Its purpose is `Accept` or `Disposition`. |
| `AwaitingMerge` | The owner approved the binding. The owner has not merged yet. |
| `Reconciling` | Delivery is recorded. The ticket does not show the admitted disposition yet. |
| `Stopping` | The owner stopped the workflow. Live attempts must settle. |
| `Completed`, `Cancelled` | Terminal. New work needs a new workflow. |

### How a fact is applied

Events are facts from an authority. A caller cannot submit a conclusion such as "review passed". The engine derives it. Each fact goes through the same steps in order, and the first match ends the process.

1. **Duplicate.** The fact key is already stored. The same digest returns the stored outcome. A different digest opens a `conflict` hold.
2. **Cross-cutting rule.** Rules X1–X6 below.
3. **Late or stale.** The fact names an attempt, round, Gate or binding that is not current. It is recorded and changes nothing.
4. **Phase rule.** The guards do not overlap, so at most one row for the current phase matches.
5. **Otherwise** the fact is recorded as not applicable and changes nothing.

A fact key comes from the source object and its version, not from the act of observing. A check uses run ID and attempt. A merge uses repository and merge commit. Polling the same merge twice is therefore one fact. An object without a native version gets the digest of its value plus the key of the previous recorded change, so a head that moves A → B → A is three facts.

### Phase rules

| # | Phase | Fact and guard | Next phase | Effect |
| --- | --- | --- | --- | --- |
| 1 | none | Owner admitted a request with scope, ticket, ticket disposition and a valid policy | `Planning` | Dispatch research or lead if the policy and the request need it |
| 2 | `Planning` | Brief accepted: acceptance and scope are recorded, pins resolve, support attempts settled | `Implementing` | Dispatch attempt |
| 3 | `Implementing` | Dispatch receipt matches worker, checkout, model and effort | `Implementing` | None |
| 4 | `Implementing` | Attempt settled, and the source confirms the candidate (for code, an open PR at the expected head) | `Verifying` | None |
| 5 | `Implementing` | Attempt failed, was fenced, or settled without a confirmed candidate | `Implementing` + hold `attempt_failed` | None |
| 6 | `Verifying` | Check result, and required checks are incomplete | `Verifying` | None |
| 7 | `Verifying` | Required checks are complete and one failed, repair is in scope and attempts remain | `Implementing` | Dispatch repair |
| 8 | `Verifying` | Same as 7, but repair is out of scope or attempts are used up | `Verifying` + hold `owner_direction` | None |
| 9 | `Verifying` | All required checks passed, the last round passed on the same patch, acceptance and reviewer slots, and no blocking finding was recorded after that | `Reviewing`, same round reopened | Dispatch a recheck to every slot |
| 10 | `Verifying` | All required checks passed, rule 9 does not apply, and fewer than three rounds are used | `Reviewing`, new round | Dispatch every required slot |
| 11 | `Verifying` | All required checks passed, rule 9 does not apply, and three rounds are used | `AwaitingOwner` (`Disposition`) | Propose follow-up, request Gate |
| 12 | `Reviewing` | Verdict from a settled reviewer, and another slot is open | `Reviewing` | None |
| 13 | `Reviewing` | Last slot settled, and any slot has a blocking finding, and fewer than three rounds are used | `Implementing` | Dispatch repair |
| 14 | `Reviewing` | Same as 13, but three rounds are used | `AwaitingOwner` (`Disposition`) | Propose follow-up, request Gate |
| 15 | `Reviewing` | Last slot settled, no blocking finding, and a slot has no usable verdict | `Reviewing` + hold `review_inconclusive` | None |
| 16 | `Reviewing` | Last slot settled, and every slot passed | `AwaitingOwner` (`Accept`) | Request Gate |
| 17 | `AwaitingOwner` | Owner approved `Accept` for code | `AwaitingMerge` | None. The owner merges. |
| 18 | `AwaitingOwner` | Owner approved `Accept` for other work | `Reconciling` | Record delivery, then plan the ticket write |
| 19 | `AwaitingOwner` | Owner declined `Accept` | `Planning` + hold `owner_direction` | None |
| 20 | `AwaitingOwner` | Owner decided `Disposition`: split into a follow-up, or stop | `Stopping` | Link the follow-up if there is one |
| 21 | `AwaitingMerge` | GitHub reports a merge of the bound PR, base and head, and the Gate was valid when it merged | `Reconciling` | Record delivery, then plan the ticket write |
| 22 | `AwaitingMerge` | The PR was closed without a merge | `AwaitingMerge` + hold `owner_direction` | None |
| 23 | `Reconciling` | The Kanban shows the admitted disposition | `Completed` | None |
| 24 | `Stopping` | Every attempt is settled or proven never started, and no effect is unknown | `Cancelled` | None |

### Cross-cutting rules

These apply in every nonterminal phase unless the row says otherwise.

| # | Fact | Result |
| --- | --- | --- |
| X1 | A merge that rule 21 does not accept | Record the merge. Open hold `unaccepted_merge`. The phase does not change. |
| X2 | The binding changed, in `Verifying`, `Reviewing`, `AwaitingOwner` or `AwaitingMerge` | Void the Gate, close the active round as superseded and go to `Verifying`. If someone else changed the head or retargeted the PR, also open hold `foreign_change`. A base that only moved forward opens no hold. |
| X3 | The current Gate was revoked, in `AwaitingOwner` or `AwaitingMerge` | Void the decision. Go to `AwaitingOwner` + hold `owner_direction`. A new owner decision is required. |
| X4 | The owner stopped the workflow | Go to `Stopping`. Request a native stop for live attempts. Keep any delivery receipt. |
| X5 | The result of an effect is unknown | Open hold `effect_unknown`. Keep its conflict locks. |
| X6 | A required model, identity, permission, policy or source is unavailable | Open hold `prerequisite`. |

Before the engine judges a merge, it reads the Gate again, because an approval or revocation may not have been observed yet. Rule 21 needs an owner decision that is earlier than the merge and was not revoked before it. A merged PR produces a merge fact only. The merge also moves the base branch, and that movement is not a binding change. The base in the receipt is the commit that the merge was applied to.

### Holds

A hold stops effects. It does not stop facts, and it does not hide the phase. Reads continue. When the last hold is cleared, the engine applies the phase rules to the stored evidence and plans the effects that the phase still needs. One effect ignores holds: a native stop that the owner requested. It still respects conflict locks.

| Hold | Cleared by |
| --- | --- |
| `attempt_failed` | Proof that the old attempt is settled, plus authority for a new attempt within `max_attempts` |
| `effect_unknown` | An authoritative receipt that the effect was applied, or proof that it was not |
| `prerequisite` | Fresh evidence from the source for that exact prerequisite |
| `conflict` | Reconciliation against the source |
| `foreign_change` | A decision by the owner of the changed branch or worktree |
| `review_inconclusive` | A replacement reviewer for the same slot, allowed by the policy or the owner. The round number does not change. |
| `owner_direction` | A new owner instruction |
| `unaccepted_merge` | An owner decision bound to the actual merge commit. It records a reconciled delivery and goes to `Reconciling`, or it opens a follow-up and goes to `Stopping`. |
| `ticket_write` | The Kanban shows the admitted disposition, or the write guard is proven and the owner authorizes a new write |

### Review rounds

- Opening a round reserves one number and all required slots in one transaction. The count rises by one per round, not per reviewer, and never falls.
- A slot result needs a settled reviewer, the active round and the current binding. Each slot counts once. Late results from superseded rounds stay in history.
- One pass is not enough. The engine waits until every required slot has settled. An unknown reviewer is neither a pass nor a failure.
- Rule 9 reopens a passed round when only the base, PR identity, evidence set or policy moved. Every slot must confirm the new binding, and the old verdicts do not count for it. A changed patch, acceptance or reviewer slot always needs a full round.
- Three full rounds is the limit. After that the engine proposes a follow-up and asks the owner. That decision cannot turn a blocking finding or missing evidence into a pass. The follow-up is a new workflow, and it can adopt the same PR.

### Owner Gate

A Gate stores its purpose, its binding, the digest of the review result and the native Gate ID. An approval counts only for that binding. Green CI and a passing review are not an approval. A preview, a client confirmation or text in a ticket is not an approval.

### Delivery before ticket

The engine stores the delivery receipt before it plans any ticket write. For code the receipt holds the PR, base, approved head, merge commit and Gate. For other work it holds the artifact digest and Gate.

- A crash before the commit is safe. The next sync observes the same merge and stores it once.
- A crash after the commit resumes in `Reconciling`. No merge effect exists, so none can be replayed.
- A failed, refused or conflicting ticket write opens hold `ticket_write`. The delivery receipt stays.
- If the admitted disposition is "no change", recording the delivery also completes the workflow.
- Rule 23 accepts the ticket state from the Kanban itself. It does not matter whether `agentctl` or the owner moved the card.

## Ownership, storage and recovery (planned)

### Ownership

Before a claim, read `runtime-routing.json` where it exists, then the project rules and handoff. Compare the native runtime, project, worktree, branch and base with the actual checkout. Look for dirty work, live workers and open Gates. A historical, fenced or settlement-only Run cannot take new goals.

Each owning runtime has one canonical database, found through the verified route and shared by all authorized invocations. If it is not reachable, the claim stops. `agentctl` never opens a second database for the same worktree. The local claim orders `agentctl` callers. Orca still decides who owns the worktree.

A timeout, an expired local lease or a missing observation does not prove that a worker stopped. `agentctl` does not relaunch, adopt or clean up another owner's resources on that basis. Missing access stops the work. It never moves to another host, account or terminal identity.

### Storage

| Table | Key and invariant |
| --- | --- |
| `workflows` | `workflow_id`. Phase, `version`, binding digest, policy digest, `rounds_used <= 3`, and the serialized workflow value |
| `facts` | Unique `(workflow_id, fact_key)`. Payload digest, source receipt, outcome, resulting version |
| `commands` | Unique `(principal, project_id, operation, idempotency_key)`. Argument digest and stored outcome |
| `effects` | `effect_id`, unique `(workflow_id, sequence)`, global queue order. Expected identity and version, state (`planned`, `in_flight`, `unknown`, `applied`, `not_applied`), receipt |
| `effect_locks` | Unique active lock per conflict scope: a worktree, a PR or a ticket |
| `ownership` | Unique active row per `(runtime_id, worktree_id)` across projects |
| `deliveries` | `workflow_id`, and unique `(repository, pull_request)` or artifact digest |

One transaction checks the workflow version, stores the fact, writes the next value and adds effects. A repeated command with the same key and arguments returns the stored outcome. The same key with other arguments is a conflict. The database stores no credentials, ticket bodies, transcripts or note content. Migrations are versioned and transactional.

### Effects

An external system and SQLite cannot commit together. Each effect therefore follows four steps.

1. **Claim.** One transaction checks that the effect still belongs to the current phase, attempt or round, and binding, that no hold blocks it, that earlier conflicting effects of the workflow are settled, and that every conflict scope is free. An unclaimed effect that no longer belongs is dropped. Conflicting effects from different workflows run in global queue order. The transaction takes the locks and sets `in_flight`.
2. **Apply** with the stable `effect_id` through a guard that the authority checks at the moment of the change. Reading first and writing later is not a guard.
3. **Record** the authoritative receipt, set `applied` or `not_applied`, and release the locks in one transaction.
4. **If the result is unknown**, keep the locks and ask the authority about the same request. Retry only with the same ID and only when the authority guarantees one outcome. Never repeat it on a new Dispatch.

After a crash, every `in_flight` effect is treated as unknown.

### Guards that must be proven first

An adapter stays read-only until a test proves its guard. The M0 review read command help and local adapter documents only. It changed nothing.

| Needed guarantee | What is known | Consequence |
| --- | --- | --- |
| Orca reports the effective model and effort of a worker | The full worker record has requested and effective values. The compact list shows the model without effort. | M2 reads the full record |
| Orca deduplicates a repeated mutation | Mutations accept a retry ID, and a read-only query reports `completed`, `pending` or `absent`. `absent` is documented as not being proof that nothing happened. | `absent` keeps the hold. It never permits a retry by itself. |
| Orca rejects a mutation after another owner took the worktree | No expected-owner or generation option is documented for worker start | Dispatch stays disabled until M3 proves an atomic guard |
| A native Gate proves that the owner decided | Gate resolution takes free text and a terminal handle. No owner authentication or revision binding is documented. | M3 needs an owner-only decision path. Agents that run as the same OS user must not be able to use it. |
| A Kanban write fails if someone edited the ticket | The audited adapter compares the state under its own lock. Obsidian does not share that lock. | Automated writes stay disabled. The owner moves the card, and rule 23 observes it. |

## Context lifecycle

A brief is built from small modules. Each module has a revision, and a worker gets only the modules for its role.

| Module | Content | Refresh when |
| --- | --- | --- |
| Goal | Outcome, acceptance, non-goals, ticket reference | The owner changes scope |
| Ownership | Project rules, runtime and worktree identity, allowed paths and actions, model pin | Every new attempt |
| Design | Decisions, open questions, evidence links | Research or a decision settles |
| Implementation | Files in scope, tests, current revision | The candidate changes |
| Review | Binding, criteria, commands, limits. Not the conclusions of the implementer or other reviewers. | Every round |
| Handoff | Done, pending, open holds, unsettled effects, native IDs | The session ends or compacts |

Keep references and short evidence, not transcripts. A live worker is not restarted to save context. A durable conclusion goes to the knowledge base only when it is relevant and authorized, and it follows the rules of that store.

## Backlog

| Phase | Scope | Exit criteria |
| --- | --- | --- |
| M0 | Design, reuse audit, typed router, grant check, fixture CLI and stdio MCP | The checks in the [development workflow](development-workflow.md) pass |
| M1 | Pure engine, full policy snapshot, SQLite, simulated effects | Each rule and hold above has a test, and a test proves that at most one phase rule matches any fact. Also: duplicate and conflicting keys, A → B → A, late verdicts, recheck without a new round, the three-round limit, same-head retarget and policy change, Gate revoked before an observed merge, concurrent claims, a crash around each effect step, delivery stored before the ticket write, migration rollback |
| M2 | Read-only Orca adapter | Contract tests on recorded synthetic receipts. An authorized read-only run proves runtime, worktree, Dispatch, model and effort. Wrong runtime, historical Run, dirty checkout, unknown liveness and missing effort all open a hold. |
| M3 | Native effects and owner Gate | The Orca guards above are proven. Tests cover takeover between read and write, an unknown earlier effect, a retry with the same ID, and a forged or stale approval. Real mutations need a separately authorized trial. |
| M4 | GitHub and Kanban reconciliation | A disposable vault and test repository prove the delivery rules, an edit in Obsidian between read and write, a refused write and a crash after each step. Without a proven Kanban guard, M4 ships observation only. |

An HTTPS bridge trial is not part of this sequence. It needs its own scope and the criteria in the [bridge assessment](https-bridge-design.md). The migration order is in [reuse and migration](reuse-and-migration.md).

## Decisions

| Decision | Reason | Rejected alternative |
| --- | --- | --- |
| Events are observed facts only | A caller could otherwise submit a verdict | Events such as "review round passed" |
| Holds are separate from the phase | Recovery does not need to restore a saved phase, and facts still apply while work is blocked | One `Blocked` state |
| One binding digest | A single comparison covers head, base, PR, criteria and policy | Separate staleness rules per field |
| A PR must exist before verification of code | Every check and review then has a PR binding | Reviewing first and reassessing after the PR opens |
| Ticket completion is observed, not assumed from a write | It works when the owner edits the card and when a write receipt is lost | Completion only from an `agentctl` write |
| The workflow value is serialized in one row | The engine checks its own rules, and SQL constraints protect identity, order and delivery | One table per evidence type |
