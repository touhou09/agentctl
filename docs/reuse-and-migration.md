# Reuse audit and migration

## Read-only reuse audit

The existing local `agent-skills` catalog was inspected through its skill and reference documents. The audit concerns reusable concepts and contracts. The M0 source is new Rust, with no copied scripts, private configuration, notes, prompts, operational logs or ticket data. The local catalog remains independently managed.

| Existing capability inspected | Reuse decision |
| --- | --- |
| `architect`, scoped goals and design sketches | Preserve explicit interfaces, module boundaries and acceptance before implementation. Domain contracts live in Rust and repository design docs. |
| `orchestrate`, `dispatch-card`, brief references | Preserve native execution identity, explicit assignment, dependency ordering, concise scoped briefs and owner authorization. Use Orca directly as execution authority. Introduce a lead or research only when the goal needs it. |
| Existing model selection and brief conventions | Preserve the role-specific need for model calls. The project policy must pin the actual provider/model/effort and prohibit fallback or cost escalation. |
| `handoff-ticket`, progress and session lifecycle | Preserve verified completion, explicit unresolved work and context transfer. A transfer must respect the live worker lifecycle and authoritative custody. |
| `use-tracker` and `use-notes` | Preserve adapter boundaries, existing store rules, source references and guarded edits. Use the existing Obsidian Kanban as the ticket authority and a selective knowledge base. No other tracker is required. |
| `tdd`, `create-verification-skill`, `maintain-verification-skill` | Preserve failing-before evidence, repository feature maps, real user-entry-point checks, revision/evidence matching and isolated fixtures. Implement the project-specific checks in Rust and CI. |
| `deliver-ticket` independent-review and review-loop references, `watch-prs` | Preserve exact-head independent review, CI observation, concrete finding disposition and bounded rechecks. Apply a maximum of three full reviews followed by a follow-up proposal and owner Gate. The owner merges. |
| `brief` and public-content conventions | Preserve source-derived status and explicitly label unknown observations. Screen public artifacts using a local denylist and manual inspection before publication. |
| Historical personal Gemini web / HTTPS MCP bridge summary | Reuse connection and status concepts, replace raw native listings and external Gate resolution, defer execution and writes. See the separate [HTTPS bridge assessment](https-bridge-design.md) for evidence, conditions and limits. |

The catalog's scripts, dashboards, scheduler, hooks, configuration formats and default tracker/model behavior are outside the executable dependency set. Existing integrations and data remain available through their authoritative tools. No Python runtime or mandatory telemetry is required by `agentctl`.

## Migration plan

1. **M0 baseline.** Publish the generic design and use synthetic CLI/MCP fixtures. No live store, credential, runtime setting, model or worker changes.
2. **M1 local persistence.** Introduce versioned SQLite migrations using isolated sample data. Test reducer replay, concurrent callers, uniqueness and recovery after interrupted effects. Keep the DB additive and limited to workflow coordination. A failed migration rolls back transactionally. An older DB version that cannot be safely opened blocks with a clear diagnostic.
3. **M2 observation.** With separately authorized read access, identify the exact owning runtime and checkout, project-specific access rules, stable ticket and note references and GitHub repository. Shadow existing status using read-only observations, compare source revisions and distinguish unknown/stale evidence. Do not adopt or move live workers. Record disagreements for explicit reconciliation.
4. **M3 controlled ownership.** Admit a new owner-approved scoped task with a pinned model and explicit capabilities. Verify native identity, exact worktree, clean intended base, live owners and Gates. Run the new workflow alongside the normal authoritative tools on that new task only. Validate receipts and state recovery before extending the scope.
5. **M4 ticket/KB and PR reconciliation.** Test the intended adapter against a disposable synthetic vault and test repository. Preserve original ticket identifiers, language, ownership, structure and source revisions. Obtain the applicable authority to reconcile specific fields or curate approved knowledge. Use expected-source-version guards and confirm every accepted write at its source. Existing active workflow state and raw conversation histories are not imported.

Adoption is incremental per project and new workflow. A rollback stops admitting new work and lets the native owner settle outstanding effects/attempts. Resume with the existing authoritative tools and retain the local journal as diagnostic history. Never delete, move or overwrite live vault files, sessions, worktrees or credentials to roll back the CLI. Any later data migration or cleanup requires its own scoped authority and verification.
