# Incident extension (M6, design only)

## Scope

This optional extension starts after a service runs. It reads production signals, groups them into incidents and prepares one local ticket draft per incident. Everything in this document is **planned**. No adapter, incident command or telemetry connection exists, and the examples are synthetic.

```text
sources (read-only)
   |
   v
adapter: normalize + redact -> event facts -> incident engine -> local ticket draft
                                    |               ^                    |
                                    v               |                    v
                                 SQLite -> bounded analysis       owner decision
                                           (optional)            /               \
                                                     publish the ticket    admit development
                                                                                  |
                                                                                  v
                                                                     development workflow (M0-M4)
```

The extension does not:

- Write to a production system, or deploy, roll back, restart, scale or change a setting. Those actions are out of scope and need a separate authorization outside `agentctl`.
- Publish a ticket, start development or close an incident as recovered because of a model, a PR or a merge.
- Add a daemon, scheduler, queue, hosted service or telemetry agent. The owner or an authorized operator runs `agentctl incident sync <project>` (planned). A project without M6 loses no development function.

### Shared and separate parts

| Part | Shared with development | Separate for incidents |
| --- | --- | --- |
| Feature Map | Feature IDs, scenarios and paths | Criticality of a feature in the incident policy |
| Verification module | Scenario, assertion and evidence references | None. A production signal is never test evidence. |
| Policy module | `Grant`, refusal of everything that is not listed, snapshot and digest | Own grant and own policy file. A change of an incident threshold does not change a development binding. |
| SQLite store | Database file, transactions, migrations, fact deduplication, evidence references | Own tables and retention |
| Credentials | None | A read-only source identity that only the adapter process gets. The database stores no credential. |
| Raw data | None | Stays in the source under the retention of the source |

An implementer, a reviewer and an external MCP client never get the incident grant. The operator of the incident grant gets no development authority from it.

## Event facts

An adapter reads a source and returns only the fields below. It drops every other field before it stores anything. Message text, stack traces, user or session IDs, addresses, URLs, headers and payloads never reach the database, a draft or a model. A log line can contain text that an attacker wrote, so it is data and never an instruction.

| Field | Content |
| --- | --- |
| `kind` | `failure` or `coverage` |
| `source_id`, `event_key`, `revision` | The source, the ID of the event or of a closed time bucket, and the version of that record at the source |
| `window` | Start and end in the time of the source |
| `environment`, `service`, `version`, `feature` | Values from the allowlist of the incident policy, otherwise `unknown` |
| `signature` | A code from the policy for one kind of failure, otherwise `unmapped` |
| `count` | Failures in the window. For `coverage`: successful uses of the feature. |
| `complete` | Only for `coverage`: the source saw the whole window |
| `reference` | An opaque ID, so that a person with access can find the raw record at the source |

A `failure` says that something went wrong. A `coverage` fact says that the source was watching. Without it, silence has no meaning.

### Event deduplication

The key of an event is `(source_id, event_key, revision)`.

- The same key with the same content is a duplicate and changes nothing.
- The same key with other content is a conflict. The first content stays, and the window cannot prove a recovery.
- A higher revision replaces the count of the lower one. It does not add to it.
- Counts from two sources are not added, because both can report the same failure. The highest count of one source is used.

## Incident identity

Event deduplication answers "did I read this record before?". Incident identity answers "is this the same problem?". They use different keys.

The **correlation key** is `(project, environment, service, feature, signature)`. At most one incident per correlation key is not closed. The incident ID names one episode of that key and never changes.

- **Version** is correlated, but it is not part of the key. The incident lists every affected version. Otherwise a failure that continues after a release would look like a new problem, and the old one would look recovered because nobody uses the old version.
- **Environment** is part of the key. A success in a test environment proves nothing about production.
- **Unknown feature or signature.** `unknown` and `unmapped` match only themselves. They never match a known value by guess.
- **Unknown environment or service.** The event opens no incident. The status shows the number of such events, so that they are not hidden.

## Lifecycle

The incident engine is a pure function and is separate from the development engine. It sorts the stored facts by the time of the source and computes the state again at every sync. The time of the sync is an input that is stored. The arrival order therefore does not change the result until the incident is closed.

| Phase | Meaning |
| --- | --- |
| `Open` | The failure threshold was reached, and recovery is not proven |
| `Recovered` | Recovery evidence is complete. The recurrence window is running. |
| `Closed` | Terminal. The recurrence window ended, or the owner dismissed the incident. |

The **signal** is a separate value: `failing`, `healthy` or `unknown`. It is `unknown` when the newest expected window has no complete coverage. `unknown` is never shown as healthy. It does not open, recover or close an incident.

| # | Phase | Fact and guard | Result |
| --- | --- | --- | --- |
| I1 | none | The failures of one correlation key reach `open_count` within `open_minutes` | `Open` with a new ID. Create its ticket draft. |
| I2 | `Open` | Another failure | Update count, versions and severity |
| I3 | `Open` | Recovery evidence is complete | `Recovered`. Store the window and the versions. |
| I4 | `Recovered` | A late failure inside the recovery window | `Open`. The recovery was wrong. This is not a recurrence. |
| I5 | `Recovered` | A failure after the recovery window | `Open`, same incident, `recurrences` + 1 |
| I6 | `Recovered` | Complete coverage of `recurrence_minutes` after the recovery window, without a matching failure | `Closed` |
| I7 | `Open`, `Recovered` | The owner dismissed the incident | `Closed` |
| I8 | `Closed` | Failures newer than the boundary reach the threshold of I1 | New incident with `recurrence_of`. The closed one does not change. |
| I9 | any | A late failure older than the recovery window or the boundary | Recorded. It can change counts and versions of an incident that is not closed. The phase does not change. |

The **boundary** of a closed incident is the start of its recovery window, or the time of the dismissal. A late failure inside the recovery window therefore still counts after the closure: it can open a linked incident through I8.

### Recovery evidence

All conditions must hold for one continuous window of `recovery_minutes` after the last matching failure:

1. Coverage is complete for the same environment, service and feature, without a gap or a conflict.
2. At least `min_successes` successful uses were seen. No traffic is not a recovery.
3. Every coverage fact names the version that was serving.
4. No matching failure of any version lies in the window.

A merged PR, a completed development workflow, a closed ticket, a release note and a missing alert are not recovery evidence. The reverse is also true: `Recovered` does not complete a development workflow. The cause of a recovery stays `unproven` unless the source shows that the serving version contains the linked fix. Even then the record says "recovered on a version with the fix" and not "fixed".

### Severity

Severity comes from a table in the incident policy. Its inputs are the environment, the criticality of the feature and the failure count. The highest matching row applies. A missing input gives `unknown`, which is listed before `high`. Severity does not fall within an incident, except by a recorded owner decision. It sets the order of the list. It authorizes nothing.

### Incident policy

```json
{
  "project_id": "demo-project",
  "sources": {
    "demo-errors": {"kind": "failure", "bucket_minutes": 5},
    "demo-probe": {"kind": "coverage", "bucket_minutes": 5}
  },
  "environments": ["demo-production"],
  "services": {"demo-service": {"features": {"status-query": "critical"}}},
  "signatures": {"E_STATUS_TIMEOUT": "status_timeout"},
  "severity": [
    {"environment": "demo-production", "criticality": "critical", "min_count": 1, "severity": "high"}
  ],
  "open_count": 5, "open_minutes": 10,
  "recovery_minutes": 30, "min_successes": 20, "recurrence_minutes": 60,
  "max_facts_per_sync": 1000, "fact_retention_days": 30,
  "analyst": null, "max_analyses_per_incident": 2, "max_analyses_per_day": 5
}
```

The numbers are examples. Each project sets its own.

## Cost and analysis

Reading, deduplication, correlation, severity, recovery and the draft need no model. No event and no sync starts a model call by itself.

- Adapters read closed time buckets with counts, not one fact per raw event.
- `max_facts_per_sync` limits one run. The cursor continues at the next sync. A window that was not read completely has no complete coverage, so the limit can delay a recovery but cannot fake one.
- With `analyst: null` there is no analysis. The draft is complete without it.

An analysis is allowed only if the owner pinned an `analyst` with provider, model and effort. It runs at most once when the incident opens, and once more after a material change: a new affected version or a recurrence. The two limits in the policy apply, and there is no substitute model or paid fallback. The number is reserved before the call. After a crash the call counts as used and is not repeated.

The input is bounded: normalized facts, the Feature Map entry and the list of version changes. The output has four labeled parts.

| Part | Rule |
| --- | --- |
| Evidence | Each statement names fact IDs. A statement without one is removed. |
| Hypotheses | Each one names the facts for it and against it, and one read-only check that could refute it |
| Unknowns | Missing coverage, versions or access |
| Regression scenario | A proposed Given, When and Then |

A hypothesis is never shown as a cause. The analysis cannot change identity, phase, severity or recovery.

## Ticket draft and owner decisions

Each incident has exactly one draft, in the local database. It holds the incident ID, correlation key, versions, severity with its row, evidence references, unknowns, the labeled analysis if there is one, a proposed regression scenario, and a link to the earlier incident for I8. A sync changes the draft only for a new phase, severity, version, recurrence or analysis. Live counts stay in the incident.

| Owner decision | Effect | It does not |
| --- | --- | --- |
| Publish the ticket | Authorizes one ticket from this draft digest | Start development |
| Start development | Admits a normal request through [rule 1](m0-architecture.md#phase-rules), with the incident as a reference | Approve a result, a merge or a release |
| Dismiss | I7 with a reason | Delete facts |

Each decision is separate and binds to the incident ID and the draft digest. A changed draft needs a new decision. After publication the draft is frozen, and the status shows newer evidence next to it.

The existing guards stay in force. Until M3 proves an owner-only decision path, the owner acts in the native tools, and the extension only observes. Until M4 proves the Kanban guard, the owner creates the card from the draft. An analysis is a model dispatch, so it needs the M3 guards too.

The development workflow of an incident has the normal rules. Its brief needs a `regression` scenario that reproduces the signature with synthetic input and fails before the fix. If the incident recurs although that scenario passes, the scenario does not cover the cause. The next brief needs a new one.

## Storage and restart

| Table | Key and invariant |
| --- | --- |
| `incident_facts` | Unique `(source_id, event_key, revision)`. Normalized fields and content digest. |
| `source_cursors` | Unique `(project_id, source_id)`. Moves in the transaction that stores the facts. |
| `incidents` | `incident_id`. At most one row per correlation key that is not closed. Phase, signal, severity, recurrences, recovery window, `recurrence_of`, references to ticket and workflow. |
| `incident_analyses` | Unique `(incident_id, number)`. State, pinned model, fact IDs, output digest. |
| `ticket_drafts` | Unique `incident_id`. Content, digest, owner decision. |

One transaction stores the facts, moves the cursor, writes the incident and writes the draft. After a crash the next sync reads from the old cursor and finds duplicates or the same new facts. The result is the same incident and the same draft.

`fact_retention_days` applies to facts that belong to no incident or to a closed one. The incident keeps its counts and references. An event older than the retention limit is refused as `expired`, so a deletion cannot cause a second import. A window that lies in the future at the time of the sync is recorded as a conflict.

## Worked example

This example uses the policy above and synthetic data. The key is `(demo-project, demo-production, demo-service, status-query, status_timeout)`.

| Time | Fact or action | Result |
| --- | --- | --- |
| 10:05 | 3 failures in 10:00–10:05, version 1.4.0 | Below the threshold. No incident. |
| 10:10 | 4 failures in 10:05–10:10 | I1: `INC-1` is `Open`, severity `high`. Draft for `INC-1`. |
| 10:12 | The process restarts and reads the last bucket again | Duplicate. One incident and one draft. |
| 10:30 | The owner decides to publish the ticket. In a second decision, the owner starts development. | Ticket `DEMO-7`, one development workflow |
| 10:40 | Regression scenario: given a synthetic dependency that does not answer, when the status is requested, then the bounded error arrives within the limit | The test fails before the fix and passes after it |
| 11:00 | The owner merges the PR. The development workflow completes. | `INC-1` stays `Open`. The signal is `unknown`, because no coverage arrives. |
| 11:30 | Someone with separate authority releases 1.4.1 outside `agentctl` | No effect by itself |
| 11:45 | Complete coverage 11:30–11:45 on 1.4.1, 30 successes | `Open`. The window is shorter than 30 minutes. |
| 11:50 | No coverage for 11:45–11:50 | The window starts again |
| 12:20 | Complete coverage 11:50–12:20 on 1.4.1, 60 successes | I3: `Recovered` |
| 12:40 | A late failure for 11:40–11:45 arrives | I9: recorded. It is older than the recovery window. |
| 13:20 | Complete coverage 12:20–13:20, no failure | I6: `Closed` |

If a failure of 1.4.1 arrives for 12:50 instead, I5 opens `INC-1` again with one recurrence. The status shows it next to the frozen draft. New development needs a new owner decision and a new regression scenario.

## Acceptance cases

M6 must test at least these cases. All are planned. They follow the [scenario rules](development-workflow.md#acceptance-scenarios).

| # | Given | When | Then |
| --- | --- | --- | --- |
| IA1 | The facts of the worked example | Sync at each time in the table | Each result of the table |
| IA2 | One set of facts for an incident that is not closed | The facts arrive in any order, with a sync and a restart after each one | The same phase, recurrences, recovery window and severity. One incident and one draft. |
| IA3 | A stored event | The same key arrives with the same content, other content, or a higher revision | Duplicate. Conflict with the first content kept. Replaced count. |
| IA4 | Two sources report the same failures | Sync | The counts are not added |
| IA5 | Failures that differ only in version. Or only in environment, service, feature or signature. | Sync | One incident with two versions. Two incidents. |
| IA6 | An event without an environment or a service. Or with an unmapped signature. | Sync | No incident, and the status counts the event. A group of its own. |
| IA7 | `Open`, and the failures stop | Coverage is missing, partial or in conflict. Or it has too few successes or an unknown version. | `Open` in each case. The signal is `unknown` without complete coverage. |
| IA8 | No incident and no coverage | Sync | Signal `unknown`, never healthy |
| IA9 | `Open` with a linked workflow | The PR is merged, and the ticket is closed | `Open`. Only recovery evidence changes the phase. |
| IA10 | `Recovered` | A failure arrives from before, inside or after the recovery window | I9. I4 without a recurrence. I5 with one recurrence. No second draft. |
| IA11 | `Closed` after a recovery | Enough failures arrive from before the boundary. Or from inside the recovery window, or newer. | I9. I8 with `recurrence_of` and one new draft. |
| IA12 | A crash before or after the commit of a sync. Or during an analysis. | Sync runs again | The same incident and draft. The analysis counts as used and is not repeated. |
| IA13 | 10,000 events for one correlation key | Sync until the cursor is current | No model call per event. The limits per run, incident and day hold. |
| IA14 | `analyst: null`. Or the pinned model is unavailable. Or the analysis limit is reached. | An incident opens | A complete draft without analysis, with the reason. No other model. |
| IA15 | An analysis states a cause without a fact, or asks for a change of the phase | The output is stored | The statement is removed. The phase does not change. |
| IA16 | A draft exists | No owner decision. Or a decision for an older digest. Or only the decision to publish. | No ticket and no workflow. No effect. No workflow. |
| IA17 | Source records with synthetic personal data, a credential and an instruction in the message text | Import | None of these values is in the database, the draft, the analysis input or an error message |
| IA18 | A development worker, a reviewer or an external MCP client | It calls an incident operation | Refused before the arguments are read. The operation is not listed. |
| IA19 | Any incident state | A caller asks for a deployment, rollback or restart | No such operation exists |
| IA20 | M6 is not configured | Any development workflow runs | The same results as without this extension. No incident table is needed. |

## Entry and exit

M6 starts only after M1 and M2, for a project with a running service, and after the owner authorized read access to each named source. It does not need M5. Without M3 there is no analysis and no decision inside `agentctl`. Without M4 there is no automated ticket write.

It ends when every case above has a test on recorded synthetic events, and one separately authorized read-only trial showed that the source identity cannot write. An adapter reads production data, so its PR carries the `personal_data` signal and needs [two reviewers](development-workflow.md#levels).
