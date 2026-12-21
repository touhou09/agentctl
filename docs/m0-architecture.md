# M0 architecture

## Scope

`agentctl` is one Rust executable that coordinates development work. It does not replace the systems that already own that work. Orca runs agents, the Obsidian Kanban holds tickets, and GitHub holds code, reviews and CI.

M0 ships a fixture CLI, an opt-in local stdio MCP server, the typed Command Router and the first part of the shared policy contract. Their data is synthetic. The Workflow Engine, SQLite storage and every adapter of the engine to a live system are designs in this document. Their status is marked **planned**.

M0.5 adds only design: the verification module, the comparison of a candidate with its base, the scope of a follow-up and the optional [incident extension](incident-extension.md) for a running service. It adds no command, adapter or live capability.

The local [ticket commands](tickets.md) are the first commands that read and write real data: the Markdown ticket folder of the owner. They are operator commands. They are not effects of the Workflow Engine, they store nothing in `agentctl`, and the MCP server does not expose them.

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
| Production signals (optional, M6) | The monitoring source of the service | Normalized, redacted event facts. Never the raw record. |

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
    Verify[Verification module] -.->|Check results| Engine
    Signals[Production sources, optional M6] -.->|Redacted events| Incident[Incident engine]
    Incident -.-> Store
```

Solid lines exist in M0. Dotted lines are planned or design only.

| Component | Contract |
| --- | --- |
| Entry points (`main.rs`, `mcp.rs`) | Decode a bounded request. Choose the `Grant` before reading any request content. Return typed JSON. |
| Command Router (`router.rs`) | Map an operation name and arguments to a typed `Command`. Check the grant, then call one handler. Handlers for status and preview have no write access. |
| Policy Engine (`policy.rs`) | Answer whether a grant permits an operation and covers a project. Refuse everything that is not listed. |
| Ticket commands (`ticket.rs`) | Read and write the Markdown ticket folder for a local operator. The configuration file of the owner names the folder and allows writes, and the command checks that before it checks its arguments. The grant stops a request and a mistake. It does not stop a process of the same OS user that sets the environment, so it is not the authority of an assigned worker. A write has its own [guard](tickets.md#write-guard). No other entry point reaches this module. |
| Workflow Engine (planned) | A pure function: `decide(&Workflow, &Fact) -> Decision`. A `Decision` holds the next workflow value and a list of typed effect intents. It performs no IO. |
| Store (planned) | Commit a fact, the next workflow value and its effect intents in one transaction. |
| Verification module (planned) | Read the Feature Map, compare a candidate with its base, and report results per scenario for one subject. It decides no phase. See [Verification](#verification-planned). |
| Incident engine (optional, M6) | A second pure function with its own lifecycle. It shares the Store, the Policy Engine and the Feature Map. It cannot change a development workflow. See the [incident extension](incident-extension.md). |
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
| Read a production source, sync incidents (M6) | No | Only an operator with the separate incident grant. Never an implementer or a reviewer. | Yes |
| Decide on a ticket draft, dismiss an incident (M6) | No | No | Yes |
| Commit, push, open or update a PR | No | Only when the goal grants it, on the owned branch | Yes |
| Merge, release, deploy | No | No | The owner merges in GitHub. Release and deployment are out of scope. |

An external client can never reach the effect executor. Real intake starts when the owner admits a request through the native path. See the [MCP contract](gemini-mcp.md) and the [HTTPS bridge assessment](https-bridge-design.md).

### Project policy (planned)

Each project has one owner-controlled policy file. It lives outside the repositories that workers edit, so a branch cannot change its own rules. Admission stores a snapshot and its digest.

```json
{
  "project_id": "demo-project",
  "roles": {
    "implementer": {"provider": "example", "family": "family-1", "model": "example-model-1", "effort": "high"},
    "reviewers": [
      {"slot": "review-a", "provider": "example-2", "family": "family-2", "model": "example-model-2", "effort": "high"},
      {"slot": "review-b", "provider": "example-3", "family": "family-3", "model": "example-model-3", "effort": "high"}
    ],
    "lead": null,
    "research": null
  },
  "review_paths": {
    "src/status/**": ["routine"],
    "tests/**": ["routine"],
    "src/grants/**": ["authority"],
    "migrations/**": ["migration"],
    "scripts/ci.sh": ["checks_changed"]
  },
  "required_checks": ["rust", "contract"],
  "contract_check": "contract",
  "max_attempts": 4,
  "check_timeout_minutes": 60,
  "allow_paid_api": false
}
```

- Every model call names its provider, model and effort. The dispatch receipt must report the same effective values. A missing or different value opens a hold. The worker is not restarted.
- There is no downgrade, substitution or paid fallback. Only the owner changes a pin, and the new policy digest invalidates earlier evidence.
- A reviewer must be a different agent session from every implementation attempt in the workflow. The policy can also require a different model family.
- `lead` is used only when two or more owned workstreams must be ordered. `research` is used only when a material unknown blocks the brief. Both are `null` by default.
- `reviewers` lists the available slots in order. The [review decision](#review-decision-planned) says how many of them a candidate needs. It can be none.
- `review_paths` maps changed paths to review signals. It can add a signal. It cannot remove a signal or lower the level of one. `routine` means only that the path itself adds no signal. The owner uses it only for code that cannot touch stored data, personal data, permissions, concurrency or recovery. It says nothing about the public contract.
- `family` is the model family that the owner assigned to the pinned model. The same family from two providers is still one family. The engine never takes the family from a reviewer.
- `contract_check` names the required check of the verification module. It compares the public contract with the base and judges edits of existing tests. See [Verification](#verification-planned).
- Production sources are not part of this file. The incident extension has its own [policy](incident-extension.md#incident-policy), grant and digest.

### Verification (planned)

The verification module is Rust code that the required checks call. It reports facts. The engine makes the decisions. The [development workflow](development-workflow.md#feature-map) defines the Feature Map, the evidence record and the rules that people apply by hand today.

| Report | Values | Rule |
| --- | --- | --- |
| Coverage | Result per scenario ID and assertion | A selected test that did not run is not a pass |
| Contract | `unchanged`, `changed`, `incomplete` | Runs the contract assertions of the base on the candidate and compares the complete output of both. `incomplete` names each output, error or limit that nothing compared. |
| Test edits | `none`, `not_weakened`, `uncertain` | `not_weakened` needs the [proof](development-workflow.md#edits-of-existing-tests) for every edited test, and a run of the base version of every edited suite on the candidate. The report names each edited suite and its run. A suite that did not run is `uncertain`. Everything else is `uncertain` too. |
| Open findings | `carried`, `undecided`, `absent` | One value for each source finding of the repository and this candidate. See [Open findings](#open-findings). |
| Follow-up | `independent`, `not_proven` | Compares the follow-up with the PR that it follows. See [Follow-up scope](#follow-up-scope). |
| Failures | Failed check, scenario, assertion, short output, command, number of all failures, reference to the full log | This is the only failure text that a repair brief gets |

Each report belongs to one subject, so a new head or base makes it stale. The Feature Map can select the checks that run first. It never removes a required check from the final candidate.

**Repeated findings.** Each finding has a class, for example "unbounded output". When a class appears in a second full round or a second PR, the finding needs a `prevention`: a deterministic test, a lint, or a type or module boundary that makes the fault impossible. Use the first of them that covers the whole class. The repair brief contains it if it is inside the admitted scope. Otherwise it becomes a linked follow-up. A prevention adds a check. It never closes the finding by itself.

#### Open findings

A blocking finding belongs to a change and not to a commit SHA or a PR. Two records keep the fault and its effect on one candidate apart.

| Record | Content | Ends |
| --- | --- | --- |
| **Source finding** | The fault in a change: base, head, the patch identity of the complete change and of each commit, and the paths and Feature Map entries that the finding names. Later also each accepted fix. | Only when the reviewer who raised it withdraws it with a reason. An answer, a fix, a merge, a closed PR or a deleted branch does not end it. |
| **Answer** | What one reviewer slot says about the finding for one PR and one head or artifact: `fixed`, `does not apply` with a reason, or `still blocking` | With that head or artifact. It never changes another candidate. |

For every candidate, the verification module compares each **open** finding, which is a source finding that is not withdrawn, with the diff from the bound base to the head. It covers every PR of the repository, open or closed. The first matching row applies.

| Report | Condition | Effect |
| --- | --- | --- |
| `undecided` | A settled attempt names a change as the fix for this finding, and that change is not part of the change on which it was raised | A review round decides for this candidate |
| `carried` | The head or artifact is the same, the complete change is equivalent, or an equivalent commit touches a path of the finding | The finding blocks this candidate (`needs_repair`). No new round starts. |
| `undecided` | The finding has an accepted fix, the candidate touches a path of that fix, and it is not proven that the candidate leaves every line of the fix unchanged or that the bound base does not contain the fix. Also when the record of the fix cannot be read. The path of the fix can differ from the paths of the finding. | A review round decides for this candidate |
| `absent` | This is not a PR of the source finding, and the comparison is complete: no unmerged commit in common, no equivalent change, and no path and no Feature Map entry of the finding is touched. Both names of a renamed file count. | No effect on this candidate. The finding is linked as an open risk. |
| `absent` | The bound base contains the merged PR with an accepted fix, the fix left lines in that base, and the candidate changes none of them | Same as above |
| `undecided` | Everything else, for example an edited copy, a shared path, or a record that cannot be compared | A review round decides for this candidate |

- If a finding names no path, all paths of its change count.
- If a finding is not `absent`, the PR that raised it counts as an earlier PR, and its floor applies even if the author did not declare it.
- `undecided` never reaches rule 8a. Each reviewer gets the finding and must answer it. A verdict without an answer is not usable (rule 15).
- `fixed` from every slot of a completed round also stores the named change as an accepted fix of the source finding. `still blocking` is a blocking finding for rules 13 and 14. It adds the change of this candidate to the source finding, so a copy of it is `carried` too.
- A finding is **resolved for a candidate** when it is `absent` or withdrawn, or when every slot of a completed round answered `fixed` or `does not apply` for exactly this head or artifact. Only this candidate can then go on. A copy of the original change on any later PR is `carried` again.
- A new head is a new candidate: its report is computed again, and old answers do not count. After a moved base or a CI rerun, every slot repeats its answer in the recheck (rule 9).
- The reports are part of the evidence digest. If a source finding is added, extended or withdrawn, the report of every open candidate is computed again. A changed report counts as a newer check result (X7).
- The transaction that closes a round stores the answers and the change of the source finding. A restart reads both records and gives the same report.

### Review decision (planned)

Local checks run for every candidate. A reviewer is a model call, so it runs only when the review decision requires it. The decision is a pure function of the six inputs below. No model and no caller makes it.

| Input | Content | Effect |
| --- | --- | --- |
| Ticket | The signals declared in the accepted brief, or an explicit "none". The implementer can add a signal when the attempt settles. | Raises the level. A missing declaration is `unclear`. |
| Actual diff | Changed paths and changed tests between the bound base and head | Each path gets its signals from the policy. A path that no pattern matches is `unclear`. Work without a diff is also `unclear`. A changed or removed existing test is `checks_changed`, unless the test edit report is `not_weakened`. |
| Policy | `review_paths` and `reviewers` from the stored snapshot | A branch cannot change its own rules |
| Coverage | For each scenario ID, the assertions that ran and their results, as reported by the required checks for this subject | A scenario without a passing assertion is `uncovered`. A check that reports no scenario IDs gives no coverage. |
| Contract | The contract report for this subject: `unchanged`, `changed` or `incomplete`. It compares the complete public contract of the head with the contract of the bound base: CLI and MCP arguments, output, errors and documented limits. | Only `unchanged` adds no signal. `changed` is `public_contract`. `incomplete` or no result is first supplemented through rule 7a if that is possible, and otherwise it is `public_contract`. A policy without `contract_check` is `public_contract`. |
| PR history | The reviewer floor of the PR: none, one or two slots. The report of every open blocking finding. For a follow-up, also the follow-up report and the linked open risks. | The decision never has fewer slots than the floor |

The contract comparison uses the base, so a branch cannot hide a change when it updates a stored baseline or an expected value. `changed` is a result and not a failed check, so it leads to a review and not to a repair.

The [development workflow](development-workflow.md#levels) defines each signal. The highest level applies.

| Signals | Decision | Slots |
| --- | --- | --- |
| `migration`, `personal_data`, `public_contract` | `required` | The first two slots. Their model families must differ. Different providers are not enough. |
| `unclear`, `boundary`, `concurrency`, `recovery`, `authority`, `checks_changed`, `uncovered` | `required` | The first slot |
| Only `routine`, with contract `unchanged` and no reviewer floor | `not_required` | None |

- The engine decides in `Verifying`, when the final candidate is known: the attempt settled, the source confirmed the PR or artifact, and `checks_passed` is true. A commit, a design or work in progress never starts a reviewer.
- The decision is stored with the binding, the evidence digest, the inputs and the signals. It counts only while both digests are current. When one of them changes, the engine decides again.
- **Reviewer floor.** The transaction that opens a round raises the floor of the PR to the number of slots in that round. The floor is stored per PR, outside the workflow value. It never falls, and it applies to every later workflow on that PR. A repair or a new workflow cannot remove the reviewers that the PR needed before.
- A follow-up on another PR or artifact starts with the floor of the workflow that it follows, unless its [independence](#follow-up-scope) is proven.
- The floor carries a number of reviewers and nothing else. It carries no verdict, check result or approval. Each workflow needs its own current checks, verdicts and Gate. Open blocking findings are separate from the floor. They stay open in the next workflow and on another PR, as [their report](#open-findings) says.
- The decision stores the floor and the workflow and round that set it. Two PRs with the same ticket, diff, policy, coverage and contract can therefore get different decisions, and the record shows that the history is the reason. With the same history the decision is the same.
- X6 opens hold `prerequisite` if the policy has fewer usable slots than the decision needs, if two needed slots have the same family, or if the family of one of them is missing. The level does not fall.
- `not_required` is a result of its own. It is not a verdict, and it creates no round. A round always has at least one slot, so "every slot passed" is never true for an empty round. A required review without a usable verdict stays missing (rule 15).

#### Follow-up scope

A smaller follow-up can have less risk than the PR before it. A split must not be a way around a reviewer or a finding. The floor of the earlier PR therefore applies unless the follow-up report proves all of these points from the two diffs:

1. It is another PR, and it carries neither an equivalent of the change nor an unmerged commit of the earlier PR. Every open blocking finding of the earlier PR is `absent`.
2. It changes no path that gave the earlier PR a signal. If a signal had no path, for example `unclear` or `uncovered`, every changed path of the earlier PR counts.
3. It shares no Feature Map entry with an **open risk** of the earlier PR: an open blocking finding that is not resolved for the last head of that PR, a missing or inconclusive review, or an unknown effect.
4. Every open risk is listed with its link and the reason why it does not apply here.

With `independent`, the engine decides from the follow-up's own inputs. With `not_proven`, it uses the earlier floor. The stored decision names both PRs, their base and head, and the result for each point, so the owner can repeat the comparison. The report is computed again for a new head. A floor that was stored for the follow-up never falls later.

The open risks stay linked in both cases. The review brief and the owner Gate show them. Independence does not close them, and the earlier PR keeps its floor.

## Workflow (planned)

### Model

A workflow value has six parts.

| Part | Content |
| --- | --- |
| Phase | One value from the table below |
| Binding | The exact thing being judged (see below) |
| Evidence | Check results by subject, pending facts, the review decision, open findings, the active review round and the current Gate |
| Counters | `attempts_used` and `rounds_used`. Both only rise. |
| Holds | Open reasons why no new effect may start |
| Delivery | The receipt of the accepted merge or artifact, once it exists |

The **binding** is one digest over:

- For code: repository, PR, base ref, base SHA and head SHA. For other work: the digest of an immutable artifact.
- The acceptance criteria with their scenario IDs and declared review signals, the set of required evidence, and the policy snapshot.

A change to any field creates a new binding. Evidence, verdicts and Gates of the old binding stay in history and no longer count. This covers a retargeted PR, a moved base and a changed policy even when the head SHA is the same. Open blocking findings are the exception: they follow the change, also under a new SHA, and not the binding. See [Open findings](#open-findings).

The binding says what is judged. The **evidence digest** says which check results it was judged on. It covers the newest result of every required check: check name, run ID, attempt, job ID, conclusion, reported coverage, contract result and finding reports. Each review decision, each verdict and each Gate stores both digests and counts only while both are current. A CI rerun therefore voids an approval even when the binding did not change.

A check result belongs to a **subject**: repository, PR, base SHA, head SHA and check name, or the artifact digest. The engine stores every result under its subject in every phase. The newest run and attempt for a subject is the current one, and an attempt that has started but not finished counts as "no final result". An older attempt that arrives late never replaces a newer one. A result without a provable subject does not count.

One workflow run can hold several jobs, and they share its run ID and attempt. Each job is a separate result under its own check name, so a rerun of one job does not supersede another job. If two jobs of the same run and attempt report the same required check name, the check passes only when all of them pass.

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

Events are facts from an authority. A caller cannot submit a conclusion such as "review passed" or "review not required". The engine derives it. Each fact goes through the same steps in order, and the first match ends the process.

1. **Duplicate.** The fact key is already stored. The same digest returns the stored outcome. A different digest opens a `conflict` hold.
2. **Cross-cutting rule.** Rules X1–X7 below.
3. **Early.** The fact names an attempt, candidate, round or Gate that the workflow does not know yet. It is stored as `pending`.
4. **Late.** The fact names an attempt, round, Gate or binding that was superseded. It is recorded and changes nothing.
5. **Phase rule.** The guards do not overlap, so at most one row for the current phase matches.
6. **Otherwise** the fact is recorded as not applicable and changes nothing.

Storing a fact is not the same as using it. Rules 6–16 judge the stored evidence, not the incoming fact. The engine runs rules 6–11 when the workflow enters `Verifying` and after each check result. It runs rules 12–16 after each verdict. It runs the rules of the current phase again when the last hold is cleared. In the same way, when an attempt, candidate, round or Gate becomes current, the engine applies the pending facts that name it. All of this happens in the transaction that made the change. A check that finished before the implementation settled is therefore used on entry to `Verifying`. Polling it again is a duplicate, but nothing waits for that second delivery.

A fact key comes from the source object and its version, not from the act of observing. A check uses its subject, run ID, attempt, job ID and status. "Started" and "finished" are therefore two facts, and two jobs of one run are two facts. The same job with the same status is a duplicate. A Gate uses its ID and decision state. A merge uses repository and merge commit. Polling the same merge twice is therefore one fact. An object without a native version gets the digest of its value plus the key of the previous recorded change, so a head that moves A → B → A is three facts.

### Phase rules

Six guards are used by name.

| Guard | True when |
| --- | --- |
| `checks_final` | Every required check has a final current result for the subject of the binding |
| `checks_passed` | `checks_final`, and all of those results passed |
| `needs_repair` | `checks_final`, and either a required check failed, or an open blocking finding is `carried` and fewer than three rounds are used |
| `review_required` | The current review decision names at least one slot. This is always true when the PR has a reviewer floor or an open finding is `carried` or `undecided`. |
| `can_repair` | The repair is inside the admitted scope, its dispatch is authorized, and attempts remain: `attempts_used < max_attempts + granted_attempts` |
| `can_supplement` | The contract report is missing or `incomplete`, the policy has a `contract_check`, `can_repair` is true, this workflow has made no supplement attempt and opened no round, and neither another signal nor the floor already needs two slots |

`attempts_used` counts every implementation attempt, including the first, every repair and a supplement. It rises in the transaction that plans the dispatch. With `max_attempts: 1` the first attempt is the only one, so no repair is dispatched without an owner grant.

| # | Phase | Fact and guard | Next phase | Effect |
| --- | --- | --- | --- | --- |
| 1 | none | Owner admitted a request with scope, ticket, ticket disposition and a valid policy | `Planning` | Dispatch research or lead if the policy and the request need it |
| 2 | `Planning` | Brief accepted: acceptance scenarios, review signals and scope are recorded, pins resolve, support attempts settled, and attempts remain | `Implementing` | Dispatch attempt |
| 2a | `Planning` | Same as 2, but no attempts remain | `Planning` + hold `owner_direction` | None |
| 3 | `Implementing` | Dispatch receipt matches worker, checkout, model and effort | `Implementing` | None |
| 4 | `Implementing` | Attempt settled as succeeded, and the source confirms the candidate (for code, an open PR at the expected head) | `Verifying` | None |
| 5 | `Implementing` | Attempt settled as failed or was fenced, whether or not an open PR exists. Or it settled as succeeded and the source does not confirm the candidate. | `Implementing` + hold `attempt_failed` | None |
| 6 | `Verifying` | Not `checks_final` | `Verifying` | Request each check that has no run, once per subject, if the policy allows it. Otherwise X6 applies. See "Check requests". |
| 7 | `Verifying` | `needs_repair` and `can_repair` | `Implementing` | Dispatch repair |
| 7a | `Verifying` | `checks_passed`, not `needs_repair`, and `can_supplement` | `Implementing` | Dispatch one supplement attempt. Its brief names the missing comparisons. |
| 8 | `Verifying` | `needs_repair`, and not `can_repair` | `Verifying` + hold `owner_direction` | None |
| 8a | `Verifying` | `checks_passed`, not `needs_repair`, and not `review_required` | `AwaitingOwner` (`Accept`) | Store the decision `not_required`, request Gate. No reviewer is dispatched. |
| 9 | `Verifying` | `checks_passed`, not `needs_repair`, `review_required`, every blocking finding is resolved for this candidate, and an earlier round was completed. The latest completed round passed on the same patch, acceptance and reviewer slots. | `Reviewing`, same round reopened | Dispatch a recheck to every slot |
| 10 | `Verifying` | `checks_passed`, not `needs_repair`, `review_required`, rule 9 does not apply, and fewer than three rounds are used | `Reviewing`, new round | Dispatch every slot that the decision names |
| 11 | `Verifying` | `checks_passed`, not `needs_repair`, `review_required`, rule 9 does not apply, and three rounds are used | `AwaitingOwner` (`Disposition`) | Store the review outcome: `blocked` if a blocking finding is not resolved for this candidate, otherwise `exhausted`. Propose follow-up, request Gate. |
| 12 | `Reviewing` | Verdict from a settled reviewer, and another slot is open | `Reviewing` | None |
| 13 | `Reviewing` | Last slot settled, any slot has a blocking finding, fewer than three rounds are used, and `can_repair` | `Implementing` | Dispatch repair |
| 13a | `Reviewing` | Same as 13, but not `can_repair` | `Reviewing` + hold `owner_direction` | None. The round is closed and its findings are kept. |
| 14 | `Reviewing` | Last slot settled, any slot has a blocking finding, and three rounds are used | `AwaitingOwner` (`Disposition`) | Store the review outcome `blocked`. Propose follow-up, request Gate. |
| 15 | `Reviewing` | Last slot settled, no blocking finding, and a slot has no usable verdict | `Reviewing` + hold `review_inconclusive` | None |
| 16 | `Reviewing` | Last slot settled, and every slot passed | `AwaitingOwner` (`Accept`) | Store the review outcome `passed`, request Gate |
| 17 | `AwaitingOwner` | Owner approved `Accept` for code, and the Gate matches the current binding and evidence digest | `AwaitingMerge` | None. The owner merges. |
| 18 | `AwaitingOwner` | Same as 17, for other work | `Reconciling` | Record delivery, then plan the ticket write |
| 19 | `AwaitingOwner` | Owner declined `Accept` | `Planning` + hold `owner_direction` | None |
| 20 | `AwaitingOwner` | Owner decided `Disposition`: split into a follow-up, or stop | `Stopping` | Link the follow-up if there is one |
| 21 | `AwaitingMerge` | GitHub reports a merge of the bound PR, base and head, and the Gate was valid when it merged | `Reconciling` | Record delivery, then plan the ticket write |
| 22 | `AwaitingMerge` | The PR was closed without a merge | `AwaitingMerge` + hold `owner_direction` | None |
| 23 | `Reconciling` | The Kanban shows the admitted disposition | `Completed` | None |
| 24 | `Stopping` | Every attempt is settled or proven never started, and no effect is unknown | `Cancelled` | None |

Rules 8a and 9–11 also need `can_supplement` to be false. The evidence is completed first, and only then does the engine decide about a review.

A supplement only adds comparisons that also pass on the base. Its result is a new candidate, so every required check runs again. If the report is still not complete, the signal is `public_contract`. There is no second supplement.

Only rules 9 and 10 start reviewers. The one exception is a replacement for the same slot of an open round (hold `review_inconclusive`). Rules 9 and 10 need `checks_passed`, so no round starts while a check is missing, running or failed.

Rule 9 needs an earlier passed round. If no round was completed, for example because the first one was superseded, rule 10 or 11 applies.

#### Check requests

"Has no run" is a result of a source read that started after the candidate was known. It is never assumed from a missing fact. A check that has started counts as a run, so rule 6 waits and requests nothing.

A run can still appear after a request is planned, because the source started it on its own. Sync reads the source again before it claims the request. If a run for that subject exists, the request is obsolete and is dropped. A request that is already in flight is settled by its receipt. If that leads to a second run, the second run is a newer result and the normal rules apply.

### Cross-cutting rules

These apply in every nonterminal phase unless the row says otherwise.

| # | Fact | Result |
| --- | --- | --- |
| X1 | A merge that rule 21 does not accept | Record the merge. Open hold `unaccepted_merge`. The phase does not change. See "Merge order". |
| X2 | The binding changed, in `Verifying`, `Reviewing`, `AwaitingOwner` or `AwaitingMerge` | Void the Gate, close the active round as superseded and go to `Verifying`. If someone else changed the head or retargeted the PR, also open hold `foreign_change`. A base that only moved forward opens no hold. |
| X3 | The current Gate was revoked, in `AwaitingOwner` or `AwaitingMerge` | Void the decision. Go to `AwaitingOwner` + hold `owner_direction`. A new owner decision is required. |
| X4 | The owner stopped the workflow | Go to `Stopping`. Request a native stop for live attempts. Keep any delivery receipt. |
| X5 | The result of an effect is unknown | Open hold `effect_unknown`. Keep its conflict locks. |
| X6 | A required model, reviewer slot, identity, permission, policy or source is unavailable. Or two required slots do not have two known, different model families. Or a required check has no run and may not be requested. Or `check_timeout_minutes` passed without a final result. | Open hold `prerequisite`. It names the missing item. |
| X7 | A newer attempt of a required check started or finished on the unchanged binding, in `Reviewing`, `AwaitingOwner` or `AwaitingMerge` | Store the result. Void the Gate and any approval, close the active round as superseded, and go to `Verifying`. This applies to a pass as well as a failure. |

After X7 the normal rules lead to delivery again. A failure goes to rule 7 or 8. A pass with a `carried` finding also goes to rule 7 or 8, or to rule 11 after three rounds. Any other pass goes to rule 7a if the contract report must be completed, or to rule 8a if no review is required, and then to a new Gate. If a review is required, it goes to rule 9 if an earlier round passed, where every slot confirms the new evidence, and then to a new Gate. Without an earlier passed round it goes to rule 10 or 11. The old approval never becomes valid again.

### Merge order

A merge is judged by the approval and evidence that were valid when GitHub merged the PR, not by the order in which `agentctl` saw the facts. The date of a check attempt is its start time.

1. **Read the merge state first.** Before sync applies X2, X3 or X7, and before it claims a repair, supplement, recheck, check request or Gate request for code, it reads the merge state of the PR. This read starts after the read that returned the new fact. A merge that came before a rerun is therefore visible. If the merge state cannot be read, the new fact stays `pending`, X6 opens hold `prerequisite`, and no effect starts.
2. **Split at the merge.** If the PR is merged, sync also reads the Gate and the required checks. It applies the facts dated before the merge in source order, then the merge, then the later facts. For the facts before the merge, only X2, X3, X7 and the owner decision rules 17 and 19 run. Rules 6–16 do not run, so this step plans no repair, review or Gate and uses no attempt.
3. **Judge.** Rule 21 accepts the merge if the workflow is in `AwaitingMerge` at that point, with the bound PR, base and head. Otherwise X1 applies. Accepting stores the approval, binding and evidence as of the merge in the delivery receipt.
4. **Uncertain order.** If the source cannot order a fact and the merge, the fact is placed where it does not help acceptance. A check attempt, revocation or binding change counts as earlier. An approval counts as later. The merge is then not accepted, and the owner decides.

Later facts cannot undo an accepted delivery. A rerun that starts after the merge and fails is recorded and shown in the status. It causes no X7, no repair and no change to the delivery.

While hold `unaccepted_merge` is open, X2, X3, X7 and the phase rules do not run. Facts are only recorded. The workflow moves on by the owner decision that clears the hold, or by X4.

Two late discoveries are possible when a source returns old data:

- A merge turns up after X2, X3 or X7 was applied, and the merge is older than that fact. The engine judges it by the record as of the merge. If the approval was valid then, rule 21 accepts it. Unclaimed effects from the later fact are dropped, and holds that it opened are cleared. Counters do not fall.
- A fact that would have voided the approval turns up in `Reconciling`, and it is older than the merge. The merge and the receipt stay recorded. Hold `unaccepted_merge` opens before any ticket write.

In every case the merge itself stays recorded as a fact. A merged PR produces a merge fact only. The merge also moves the base branch, and that movement is not a binding change. The base in the receipt is the commit that the merge was applied to.

### Holds

A hold stops effects. It does not stop facts, and it does not hide the phase. Only `unaccepted_merge` also stops the rules, as described above. Reads continue. When the last hold is cleared, the engine applies the phase rules to the stored evidence and plans the effects that the phase still needs. One effect ignores holds: a native stop that the owner requested. It still respects conflict locks.

| Hold | Cleared by |
| --- | --- |
| `attempt_failed` | Proof that the old attempt is settled, and `can_repair`. Without remaining attempts, only an owner grant clears it. |
| `effect_unknown` | An authoritative receipt that the effect was applied, or proof that it was not |
| `prerequisite` | Fresh evidence from the source for that exact prerequisite |
| `conflict` | Reconciliation against the source |
| `foreign_change` | A decision by the owner of the changed branch or worktree |
| `review_inconclusive` | A replacement reviewer for the same slot, allowed by the policy or the owner. Two required slots still need different model families. The round number does not change. |
| `owner_direction` | A new owner instruction: grant a named number of extra attempts or a named scope for this workflow, change the acceptance, request a new Gate with the purpose that the phase rules give, or stop. A grant is stored as an owner decision. It does not change the policy snapshot or the round limit. |
| `unaccepted_merge` | An owner decision bound to the actual merge commit. It records a reconciled delivery and goes to `Reconciling`, or it opens a follow-up and goes to `Stopping`. |
| `ticket_write` | The Kanban shows the admitted disposition, or the write guard is proven and the owner authorizes a new write |

### Review rounds

These rules apply only when the review decision is `required`.

- Opening a round reserves one number and all required slots in one transaction. The count rises by one per round, not per reviewer, and never falls.
- A slot result needs a settled reviewer, the active round and the current binding. Each slot counts once. Late results from superseded rounds stay in history.
- One pass is not enough. The engine waits until every required slot has settled. An unknown reviewer is neither a pass nor a failure.
- A source finding stays until the reviewer who raised it withdraws it. A round resolves it only for its own candidate, as [Open findings](#open-findings) says. A moved base, a CI rerun, a superseded round, a new SHA or another PR resolves nothing. After a repair that names its fix, the finding is `undecided`, and the next round decides. A repair that changes nothing for the finding leaves it `carried`.
- Rule 9 reopens a passed round when only the base, PR identity, evidence set, check results or policy moved. Every slot must confirm the new binding and evidence, and the old verdicts do not count. A changed patch, acceptance or reviewer slot always needs a full round.
- Three full rounds is the limit, not a target. After that the engine proposes a follow-up and asks the owner. That decision cannot turn a blocking finding or missing evidence into a pass. The follow-up is a new workflow, and it can adopt the same PR after this workflow has ended. The reviewer floor of the PR stays.

### Owner Gate

A Gate stores its purpose, its binding, its evidence digest, the digest of the review outcome and the native Gate ID. The engine derives exactly one review outcome, and the Gate request shows it.

| Purpose | Review outcome | Evidence in the Gate | Owner decision |
| --- | --- | --- | --- |
| `Accept` (rule 16) | `passed` | The passing verdict of every required slot | Approve (rule 17 or 18) or decline (rule 19) |
| `Accept` (rule 8a) | `not_required` | The stored decision with its inputs. No reviewer ran. | Approve (rule 17 or 18) or decline (rule 19) |
| `Disposition` (rule 14, or rule 11 with an unresolved finding) | `blocked` | The open blocking findings, the settled verdicts and the three used rounds | Follow-up or stop (rule 20) |
| `Disposition` (rule 11 without an unresolved finding) | `exhausted` | The three used rounds, and the reason why no passed round applies to this patch | Follow-up or stop (rule 20) |

A `Disposition` Gate never authorizes a merge. `blocked` and `exhausted` are never shown as `passed` or `not_required`. An approval on a `Disposition` Gate is not applicable and changes nothing, and a merge in that state is X1. After a revoked Gate, the new Gate has the same purpose and outcome while the binding and the evidence are current.

An approval counts only while that binding and that evidence are current. Green CI, a passing review and `not_required` are not an approval. A preview, a client confirmation or text in a ticket is not an approval.

### Delivery before ticket

The engine stores the delivery receipt before it plans any ticket write. For code the receipt holds the PR, base, approved head, merge commit and Gate. For other work it holds the artifact digest and Gate.

- A crash before the commit is safe. The next sync observes the same merge and stores it once.
- A crash after the commit resumes in `Reconciling`. No merge effect exists, so none can be replayed.
- A failed, refused or conflicting ticket write opens hold `ticket_write`. The delivery receipt stays.
- If the admitted disposition is "no change", recording the delivery also completes the workflow.
- Rule 23 accepts the ticket state from the Kanban itself. It does not matter whether `agentctl` or the owner moved the card.

### Acceptance cases

M1 must test at least these cases. "Same result" means an equal phase, binding, evidence, counters, holds and delivery, and the same effects that are not dropped. The journal order can differ. All cases are planned, and M1 uses simulated reports and effects. In A1–A21 the review decision is `required`, and no supplement is possible. The [development workflow](development-workflow.md#worked-examples) shows how to write a case as a scenario.

| # | Given | Order of facts | Expected |
| --- | --- | --- | --- |
| A1 | One required check, attempt live. The run for the candidate has already started at the source. | Check passed, then attempt succeeded with a confirmed PR | Rule 10: `Reviewing`, one round, one dispatch per slot. No check request. |
| A2 | Same as A1 | Attempt succeeded, then check passed | Rule 6 waits for the started run and requests nothing. Then the same result as A1. |
| A3 | State after A1 | The same check is polled again | Duplicate. No change. |
| A4 | Same as A1 | Check failed, then attempt succeeded. Also the reverse order. | Rule 7 or 8 in both orders, with the same result and no check request |
| A5 | Same as A1 | Check passed on another head, then attempt succeeded | The check does not count. Rule 6. |
| A6 | `Verifying`. A read after the candidate was known shows no run of a required check. | Request allowed. Request not allowed. No final result before the timeout. | One check request. Hold `prerequisite`. Hold `prerequisite`. |
| A6a | Request planned as in A6 | The source starts the run on its own before the claim, and it passes. Also: the run appears after the claim. | The request is dropped, then the same result as A2. After the claim, the receipt settles the request, and a second run is a newer result. |
| A7 | Attempt live, open PR at the expected head | Attempt failed. PR observed before and after the settlement. | Rule 5 in both orders. The PR is not a candidate. |
| A8 | `AwaitingMerge`, binding unchanged, PR open | A rerun of a required check fails | Merge state is read first. Approval void, `Verifying`, then rule 7 or 8. A later merge is not accepted. |
| A9 | Same as A8 | The rerun passes | Approval void. Recheck by every slot without a new round number, then a new Gate. Delivery needs the new decision. |
| A10 | Same as A8 | The rerun starts, then the PR is merged before sync runs. The rerun or the merge is seen first. | Same result in both orders: X7, then X1 in `Verifying`. The merge is recorded. No repair, delivery or ticket write. |
| A11 | Same as A8 | The PR is merged, then a rerun starts and fails. The merge or the failure is seen first. | Same result in both orders: rule 21 accepts the delivery as of the merge. The failure is recorded. No X7 and no repair. |
| A11a | Same as A8 | A rerun and a merge have no provable order. Either one is seen first. | Same result in both orders as A10. The owner decides. |
| A11b | Same as A8 | A failed rerun is seen, and the merge state cannot be read | The result is `pending`. Hold `prerequisite`. No repair. When the state is readable, A8, A10 or A11 applies. |
| A12 | Attempt 2 of a check is current | Attempt 1 arrives late | No change |
| A13 | `max_attempts: 1`, first attempt used | A required check fails. Or the owner declines the Gate and a new brief is accepted. | Rule 8. Rule 2a. Hold `owner_direction` and no dispatch in both cases. |
| A14 | Same as A13 | The last reviewer reports a blocking finding | Rule 13a. Hold `owner_direction`. No dispatch. |
| A15 | Attempts remain | A failed check or a blocking finding needs a change outside the admitted scope | Rule 8 or 13a. No dispatch. |
| A16 | State after A14 | The owner grants one attempt | Exactly one repair dispatch. `attempts_used` is 2. The next failure holds again. |
| A17 | State after A14: one round used, one open blocking finding, hold `owner_direction` | The base moves | X2, then `Verifying`. The finding and the hold stay. Old results do not count for the new base, so rule 6 or X6 applies. The hold also blocks a check request. Once the new checks are final, rule 8 applies for a pass or a failure. No new round and no Gate. |
| A17a | State after A14 | CI runs again on the unchanged base and passes | X7, then `Verifying`. Rule 6 until the rerun is final, then rule 8. The finding and the hold stay. |
| A18 | Dispatch or Gate request sent, receipt not stored yet | The settlement or owner decision is observed first | The fact is `pending` and is applied when the receipt is stored |
| A19 | First round open, no completed round | A required check is rerun and passes | X7 supersedes round 1. Rule 9 does not apply. Rule 10 opens round 2. |
| A20 | Required checks `lint` and `test` are two jobs of run 10, attempt 1 | Both pass, in any order, and each is polled twice | Two facts and two duplicates. No `conflict`. Rule 6 until both are final, then rule 10. |
| A21 | State after A20 | Only `test` runs again as attempt 2 | X7 for `test`. The result of `lint` stays current. |
| A22 | Brief declares no signal, every changed path is `routine`, every scenario is covered, the contract result is `unchanged`, the PR has no reviewer floor, attempt settled, PR confirmed | The last required check passes | Rule 8a: `AwaitingOwner` (`Accept`). Decision `not_required` is stored with its inputs. `rounds_used` is 0. No reviewer dispatch. |
| A23 | Same as A22, with one difference: no signal declaration, a path without a pattern, a changed existing test with the report `uncertain`, or a scenario without a passing assertion | The last required check passes | Rule 10 in each case, with one slot. The stored signal names the difference. |
| A24 | Same as A22, but the diff changes a `migration` path. The policy has two slots, or only one. | The last required check passes | Two slots: rule 10 dispatches both. One slot: hold `prerequisite` and no dispatch. |
| A25 | State after A22, PR open | A required check is rerun and passes. Or the base moves and the new checks pass. | X7 or X2 voids the Gate. Then rule 8a with a new decision and a new Gate. No reviewer dispatch. |
| A26 | Review required, `Verifying` | A required check is missing, running or failed | Rule 6, 7 or 8. No reviewer dispatch. |
| A27 | One review slot required, round open | The reviewer settles without a usable verdict | Rule 15: hold `review_inconclusive`. The outcome is neither passed nor `not_required`. |
| A28 | Two slots because of a `migration` path, and round 1 has a blocking finding | The repair removes the `migration` path, and the checks pass | Floor two: rule 10 opens round 2 with both slots. Rule 8a does not apply. |
| A29 | Decision stored, Gate request or reviewer dispatch `in_flight` | The process stops, and sync runs again | The stored decision is used. The effect is unknown until its receipt is read. No second Gate or reviewer. |
| A30 | Same as A22, but the diff adds a public output field under `src/status/**`. The brief still declares no signal, the path is `routine`, new tests cover the field, and the branch updates the stored baseline. | The last required check passes, and the contract result is `changed` | Signal `public_contract`. Rule 10 with both slots. Rule 8a does not apply. |
| A31 | Same as A22, but the contract report is missing or `incomplete`, and `can_supplement` is false. Or the policy has no `contract_check`. | The last required check passes | Signal `public_contract` in each case. Rule 10 with both slots. |
| A32 | An earlier workflow on the same PR opened a round with two slots and ended. A new workflow adopts the PR. Ticket, diff, policy, coverage and contract are the same as in A22. | The last required check of the new workflow passes | Floor two: rule 10 opens round 1 of the new workflow with both slots. The decision names the earlier round as the reason. Earlier checks and verdicts do not count. Only the history differs from A22. |
| A33 | Two slots required. They have different providers and the same model family. Or one family is missing. | The last required check passes | Hold `prerequisite`. No dispatch. |
| A34 | Round 3 open | The last slot settles, and one slot has a blocking finding. Then the owner approves, or the PR is merged. | Rule 14: `Disposition` with `blocked` and the open findings. The approval changes nothing. The merge is X1. No `AwaitingMerge`. |
| A35 | Rounds 1 and 2 were superseded without a finding. Round 3 passed. A rerun then failed, and the repair changed the patch. For the new head, every open finding is `absent`, or there is none. | The last required check passes | Rule 11: `Disposition` with `exhausted`, because no passed round applies to the new patch. No finding is unresolved. Approval and merge as in A34. |
| A35a | Same as A35, but a finding of another PR was `undecided`, and every slot of round 3 answered `does not apply`. For the new head it is `undecided` again. | The last required check passes | The old answers do not count. Rule 11: `Disposition` with `blocked` and that finding. Approval and merge as in A34. |
| A36 | Same as A22, but the contract report is `incomplete`, and `can_supplement` is true | The last required check passes | Rule 7a: `Implementing`, one supplement attempt, `attempts_used` + 1. No reviewer and no Gate. |
| A37 | State after A36, and the new candidate has passed all other checks | The contract report is `unchanged`, `changed` or still `incomplete` | Rule 8a. Rule 10 with both slots. Rule 10 with both slots and no second supplement. |
| A38 | Same as A36, with one difference: no attempt remains, this workflow opened a round, or the floor or another signal already needs two slots | The last required check passes | No supplement. Both slots are required. |
| A39 | Same as A22, but the diff edits an existing test in one suite. The base version of that suite ran on the candidate, and the test edit report is `not_weakened`. | The last required check passes | No `checks_changed`. Rule 8a. With `uncertain`, A23 applies. |
| A39a | Same as A39, but the base version of another suite ran, and the edited suite did not. For example, the diff edits `tests/local_ci.rs`, and only `fixture_interface` ran. | The last required check passes | `uncertain`, so `checks_changed`. Rule 10 with one slot. Rule 8a does not apply. |
| A40 | A follow-up on another PR. The earlier PR has floor two and an open finding. The finding is `absent`, and the follow-up report is `independent`. The other inputs are as in A22. | The last required check passes | Rule 8a. The decision stores the proof. The decision and the Gate link the open finding. The floor of the earlier PR stays two. |
| A41 | Same as A40, with one difference: a shared path with a signal, an unmerged commit of the earlier PR, a shared feature with an open risk, or an open risk that is not listed | The last required check passes | `not_proven`. Floor two: rule 10 with both slots. The brief contains the open risks. |
| A42 | A PR with an open blocking finding is closed. Another PR carries an equivalent change under a new SHA: cherry-picked, rebased, squashed, or only the commit with the finding. The author declares no earlier PR. | The last required check passes | `carried`. Rule 7 or 8. The floor of the earlier PR applies too. No round, no rule 8a and no Gate for acceptance. |
| A42a | Same as A42, but the copy is edited, the new PR touches a path of the finding in another way, or the record cannot be compared | The last required check passes | `undecided`. Rule 10 with the earlier floor. The brief contains the finding. |
| A42b | State after A42a, or a repair that names its fix | All slots pass. One of them does not answer the finding, or all answer `fixed`. | Without an answer: rule 15, and the finding stays open. With all answers: the finding is resolved for this candidate, and rule 16 applies. The source finding stays, with the accepted fix. |
| A42c | A repair or a rebase on the same PR gives a new SHA, and the change is still equivalent | The last required check passes | `carried`. Rule 7 or 8, never rule 10. |
| A42d | PR A has a source finding. The unrelated PR B touches the same path and is `undecided`. Every slot of B answers `does not apply`, and B goes on to its Gate. Then the process restarts. | PR C carries a cherry-pick of A. Also: B gets a new head. Also: C copies only B. | B: rule 16, and the source finding of A is unchanged. C with A: `carried`, rule 7 or 8, as if B did not exist. B with the new head: `undecided` without an answer. C with B: `undecided`, because the answer does not move with a copy. |
| A42e | A fix of A is accepted by every slot. Then A is merged, or it is not. | Another PR copies only the original change of A. Or it starts from the merged base and touches the same path. Or it reverts the fix. | `carried`. `absent`. `undecided`. |
| A42f | B is an edited copy of A, and one slot answers `still blocking` | PR D copies the change of B. Another open candidate already has an equivalent change and a Gate. | D is `carried`. The report of the other candidate changes to `carried`, so X7 voids its Gate. |
| A42g | The finding names only path x and no Feature Map entry. Its accepted fix adds a check only in path y, and A is merged. | A PR from the merged base reverts only y. Or it changes another line of y, or only x, or only an unrelated path, and the fix stays unchanged. Or a PR copies the original change of A. Or the record of the fix cannot be read. | `undecided`. `absent` in all three cases. `carried`. `undecided`, unless the change is `carried`. |
| A43 | A required check fails with 3 failures and a log of 5 MB | Rule 7 plans the repair | The brief has the failed scenarios, short output, the total of 3 and a reference to the log. All required checks run on the new candidate. |
| A44 | A finding has the same class as a finding of an earlier full round | The round closes with the finding open | The finding needs a `prevention`, in the repair brief or as a linked follow-up. A prevention does not resolve it. |

## Ownership, storage and recovery (planned)

### Ownership

Before a claim, read `runtime-routing.json` where it exists, then the project rules and handoff. Compare the native runtime, project, worktree, branch and base with the actual checkout. Look for dirty work, live workers and open Gates. A historical, fenced or settlement-only Run cannot take new goals.

Each owning runtime has one canonical database, found through the verified route and shared by all authorized invocations. If it is not reachable, the claim stops. `agentctl` never opens a second database for the same worktree. The local claim orders `agentctl` callers. Orca still decides who owns the worktree.

A timeout, an expired local lease or a missing observation does not prove that a worker stopped. `agentctl` does not relaunch, adopt or clean up another owner's resources on that basis. Missing access stops the work. It never moves to another host, account or terminal identity.

### Storage

| Table | Key and invariant |
| --- | --- |
| `workflows` | `workflow_id`. Phase, `version`, binding digest, evidence digest, policy digest, `attempts_used`, `rounds_used <= 3`, and the serialized workflow value |
| `facts` | Unique `(workflow_id, fact_key)`. Payload digest, source receipt, outcome (`applied`, `pending`, `late` or `not_applicable`), resulting version |
| `commands` | Unique `(principal, project_id, operation, idempotency_key)`. Argument digest and stored outcome |
| `effects` | `effect_id`, unique `(workflow_id, sequence)`, global queue order. Expected identity and version, state (`planned`, `in_flight`, `unknown`, `applied`, `not_applied`), receipt |
| `effect_locks` | Unique active lock per conflict scope: a worktree, a PR or a ticket |
| `ownership` | Unique active row per `(runtime_id, worktree_id)` across projects |
| `pr_reviews` | Unique `(repository, pull_request)`. Reviewer floor (0, 1 or 2) that never falls, the workflow and round that set it, the earlier PR with the follow-up report and open risks, and at most one nonterminal workflow. It outlives the workflow. |
| `findings` | Unique `finding_id`, found by repository. The source finding: PR, round, reviewer and class, each change on which it blocks, paths and Feature Map entries, accepted fixes, withdrawal. It outlives its PR. An answer for another candidate never deletes or ends it. |
| `finding_answers` | Unique `(finding_id, repository, pull_request, head SHA, round, slot)`, or the artifact digest instead of PR and head. Answer, reason, binding and evidence digest. |
| `evidence` | Unique `(project_id, subject, check, run ID, attempt, job ID)`. Reports of the verification module, scenario and assertion references, command, tool versions, log reference. No log text. |
| `deliveries` | `workflow_id`, and unique `(repository, pull_request)` or artifact digest |

One transaction checks the workflow version, stores the fact, writes the next value and adds effects. A repeated command with the same key and arguments returns the stored outcome. The same key with other arguments is a conflict. The database stores no credentials, ticket bodies, transcripts or note content. Migrations are versioned and transactional.

The database can hold several projects. M6 adds its own [tables](incident-extension.md#storage-and-restart) to it, with separate retention. Every event, cursor, incident, analysis and draft key there includes the project ID, because two projects can have sources and events with the same names. No table above depends on them.

### Effects

An external system and SQLite cannot commit together. Each effect therefore follows four steps.

1. **Claim.** One transaction checks that the effect still belongs to the current phase, attempt or round, binding and evidence digest, that no hold blocks it, that earlier conflicting effects of the workflow are settled, and that every conflict scope is free. For code, the merge state was read first (see "Merge order"). An unclaimed effect that no longer belongs is dropped. Conflicting effects from different workflows run in global queue order. The transaction takes the locks and sets `in_flight`.
2. **Apply** with the stable `effect_id` through a guard that the authority checks at the moment of the change. Reading first and writing later is not a guard.
3. **Record** the authoritative receipt, set `applied` or `not_applied`, and release the locks in one transaction.
4. **If the result is unknown**, keep the locks and ask the authority about the same request. Retry only with the same ID and only when the authority guarantees one outcome. Never repeat it on a new Dispatch.

After a crash, every `in_flight` effect is treated as unknown. The review decision is stored in the transaction that changes the phase and plans the Gate request or the reviewer dispatch. The same transaction raises the reviewer floor when it opens a round. Recovery uses the stored decision while its digests are current, so a restart cannot add or skip a reviewer.

### Guards that must be proven first

An adapter stays read-only until a test proves its guard. The M0 review read command help and local adapter documents only. It changed nothing.

| Needed guarantee | What is known | Consequence |
| --- | --- | --- |
| Orca reports the effective model and effort of a worker | The full worker record has requested and effective values. The compact list shows the model without effort. A dispatch into an existing terminal recorded neither value as launch data. | M2 reads the full record. A missing effort opens hold `prerequisite`. |
| Orca deduplicates a repeated mutation | Mutations accept a retry ID, and a read-only query reports `completed`, `pending` or `absent`. `absent` is documented as not being proof that nothing happened. | `absent` keeps the hold. It never permits a retry by itself. |
| Orca rejects a mutation after another owner took the worktree | No expected-owner or generation option is documented for worker start | Dispatch stays disabled until M3 proves an atomic guard |
| A native Gate proves that the owner decided | Gate resolution takes free text and a terminal handle. No owner authentication or revision binding is documented. | M3 needs an owner-only decision path. Agents that run as the same OS user must not be able to use it. |
| A ticket write fails if someone edited the ticket | The audited adapter compares the state under its own lock. Obsidian does not share that lock. The [ticket commands](tickets.md#write-guard) take the same lock and add a guard for an editor without the lock. Its steps, tests and limits are in that document. It is not atomic. | An operator can write with `agentctl ticket` when the configuration of the owner allows it. Effects of the engine stay disabled until M4 accepts this guard or proves a stronger one. Until then the owner or the operator moves the card, and rule 23 observes it. |

## Context lifecycle

A brief is built from small modules. Each module has a revision, and a worker gets only the modules for its role.

| Module | Content | Refresh when |
| --- | --- | --- |
| Goal | Outcome, acceptance scenarios, review signals, non-goals, ticket reference | The owner changes scope |
| Ownership | Project rules, runtime and worktree identity, allowed paths and actions, model pin | Every new attempt |
| Design | Decisions, open questions, evidence links | Research or a decision settles |
| Implementation | Files in scope, tests, current revision | The candidate changes |
| Review | Binding, the signals that required the review, scenarios and evidence, commands, limits. Not the conclusions of the implementer or other reviewers. | Every round |
| Handoff | Done, pending, open holds, unsettled effects, native IDs | The session ends or compacts |

Keep references and short evidence, not transcripts. A live worker is not restarted to save context. A durable conclusion goes to the knowledge base only when it is relevant and authorized, and it follows the rules of that store.

## Backlog

| Phase | Scope | Exit criteria |
| --- | --- | --- |
| M0 | Design, reuse audit, typed router, grant check, fixture CLI and stdio MCP | The checks in the [development workflow](development-workflow.md) pass |
| M0.5 | Design of the verification module, follow-up scope and incident extension. Documents only. | The documents are consistent with each other, every cited test exists and passes, and the traced scenarios give one result each |
| M1 | Pure engine, full policy snapshot, SQLite. Sources, reports of the verification module and effects are simulated. | Each rule, hold and acceptance case (A1–A44) above has a test, and a test proves that at most one phase rule matches. Each test names its case and asserts the expected state. A smoke run does not count. Also: the same inputs with the same PR history give the same review decision, the reviewer floor never falls, no round has zero slots, no `Disposition` Gate leads to `AwaitingMerge`, duplicate and conflicting keys, A → B → A, late verdicts, recheck without a new round, the three-round limit, at most one supplement, same-head retarget and policy change, Gate revoked before an observed merge, concurrent claims, a crash around each effect step, delivery stored before the ticket write, migration rollback |
| M2 | Read-only Orca adapter. In parallel, the verification module for this repository. | Contract tests on recorded synthetic receipts. An authorized read-only run proves runtime, worktree, Dispatch, model and effort. Wrong runtime, historical Run, dirty checkout, unknown liveness and missing effort all open a hold. The verification module reports the [Feature Map](development-workflow.md#feature-map) of this repository, finds a changed output field against the base, and gives `incomplete` or `uncertain` when a proof is missing. |
| M3 | Native effects and owner Gate | The Orca guards above are proven. Tests cover takeover between read and write, an unknown earlier effect, a retry with the same ID, and a forged or stale approval. Real mutations need a separately authorized trial. |
| M4 | GitHub and Kanban reconciliation | A disposable vault and test repository prove the delivery rules, an edit in Obsidian between read and write, a refused write and a crash after each step. Without a proven Kanban guard, the engine ships observation only in M4. |
| M5, conditional | External integrations, for example an HTTPS bridge trial | Own scope and authorization. The criteria in the [bridge assessment](https-bridge-design.md). |
| M6, optional | Read-only production sources, incident engine, local ticket drafts | The [incident cases](incident-extension.md#acceptance-cases) (IA1–IA21) have tests, and a separately authorized read-only trial passed |

The order M1, M2, M3, M4 is fixed: observation is proven before any effect, and each guard before the effect that needs it. The local ticket commands are outside this order, because they are operator commands and not effects of the engine. The [decision](#decisions) names what they do not prove. M5 and M6 are not prerequisites for another milestone. M6 needs M1 and M2. Its analysis and its ticket write also need the guards of M3 and M4. The migration order is in [reuse and migration](reuse-and-migration.md).

## Decisions

| Decision | Reason | Rejected alternative |
| --- | --- | --- |
| Events are observed facts only | A caller could otherwise submit a verdict | Events such as "review round passed" |
| A local operator can write tickets with `agentctl ticket` before M4, when the configuration of the owner allows it | The ticket procedure of the catalog runs as a model loop for each ticket operation. Its adapter, as the author read it in December 2026, takes the lock for each write, and its two moves decide on the state that they read under the lock. It has no guard for an editor that takes no lock. This repository has no check of these sentences. The commands take the same lock and add a guard for an editor that writes into the file. Not proven: a writer that replaces the file between two steps, an editor that keeps the file open, a save of an editor directly after the write, a program that changes the folder or its lock file while a command runs, and a power loss. A write keeps the access mode of a ticket. It does not keep an access control list, an extended attribute or a file flag, because the standard library has no call for them: to keep them needs a dependency or `unsafe` code, which is a decision of the owner. The [limits](tickets.md#write-guard) of the guard are part of this decision. Engine effects still wait for M4. This row is a decision of the owner: it holds only when the owner accepts the change that adds it. | Wait for M4, and leave every ticket write to the earlier adapter until then |
| Holds are separate from the phase | Recovery does not need to restore a saved phase, and facts still apply while work is blocked | One `Blocked` state |
| One binding digest, plus one evidence digest | Two comparisons cover what is judged and the results it was judged on | Separate staleness rules per field, or a binding that ignores CI reruns |
| Facts that arrive early are kept as `pending` | Sources do not guarantee an order, and deduplication hides a second delivery | Dropping a fact that the current phase cannot use |
| `not_required` is a stored outcome of its own | A skipped review and a missing review must not look the same, and an empty round would pass without a reviewer | A round with zero slots, or a synthetic pass |
| The review decision is a pure function, and `unclear` requires a review | It can be repeated and audited, and missing information never lowers the level | A model that classifies its own change, or a review of every change |
| A review is skipped only with proof that the public contract is unchanged | A path and a declaration cannot show that an output changed | Trust in a `routine` path and a declaration of "none" |
| The reviewer floor belongs to the PR | A repair or a new workflow could otherwise drop the reviewers that the PR needed | A floor per workflow |
| A follow-up is reassessed only with proven independence | A distinct small change does not need the reviewers of another risk, and a split must not avoid them | Always the old floor, or always a fresh start |
| Incomplete contract evidence is completed once before the fallback | One added comparison costs less than two reviews and stays as a test | An immediate review by two, or repeated attempts |
| A blocking finding follows the change and not the SHA | A cherry-pick or a new PR would otherwise drop the finding and keep only the number of reviewers | Findings by head SHA, or only the floor |
| A source finding and the answers for a candidate are separate records | An unrelated PR must go on, and its answer must not remove the fault for a later copy | One state per finding that any round can close |
| An edited test needs a proof that it is not weaker | A harmless edit and a hidden change look similar in a diff | Trust in the author, or a review of every edit |
| Incidents have their own engine and identity | A merge does not prove a recovery, and production data needs other permissions | Incident phases in the development workflow |
| A PR must exist before verification of code | Every check and review then has a PR binding | Reviewing first and reassessing after the PR opens |
| Ticket completion is observed, not assumed from a write | It works when the owner edits the card and when a write receipt is lost | Completion only from an `agentctl` write |
| The workflow value is serialized in one row | The engine checks its own rules, and SQL constraints protect identity, order and delivery | One table per evidence type |
