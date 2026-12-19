# Development workflow

Development is verification-first. Write the acceptance scenarios, then the tests, then the code.

```text
scenarios -> tests -> code -> scripts/ci.sh -> review decision -> owner Gate -> owner merge
                       ^                        |            ^
                       |                        v            |
                       +-- blocking finding -- review -- pass
                                      (only if required)
```

## Acceptance scenarios

Write the scenarios before the tests and the code. Each scenario has a stable ID and one action. Consider five kinds: happy, negative, boundary, recovery and regression. If a kind does not apply, say why in one line.

### Template

```text
ID and kind: S1, happy | negative | boundary | recovery | regression
Status:      current | planned (milestone)
Given:       the starting state and the synthetic input
When:        one action at a real entry point
Then:        the observable result: output field, error code, exit status or stored state
Assertion:   the test file and test name that compare the result
Command:     the command that runs the assertion
Evidence:    full revision, command and actual result
```

- **When** uses the entry point of the user: the CLI process, the MCP server over stdio, or the script. Use a unit test only for a rule that no entry point can reach.
- **Then** names a value that a test can compare. "Works correctly" is not a result.
- For new behavior or a fix, run the new test before the change. Record that it fails for the expected reason.
- A planned scenario has no evidence. Never report it as passed.

### Worked examples

These scenarios describe current behavior. Each test starts a real local process. E1–E4 run the built `agentctl` binary. E5 runs the real `scripts/ci.sh` with a stub `cargo`.

| ID and kind | Given | When | Then | Assertion |
| --- | --- | --- | --- | --- |
| E1, happy | The fixture project `demo-project` | The CLI reads the status once and makes one preview. Then one MCP session reads the status, makes several previews and reads the status again. | The CLI status has `source: "fixture"` and `phase: "awaiting_owner"`. The first MCP status and the same MCP preview equal the CLI results. The last MCP status still equals that status. The CLI does not read the status again. | `cli_and_stdio_use_the_same_machine_readable_fixture_contract` |
| E2, negative | An MCP session whose client claims to be the owner | The client calls the tool `approve` | JSON-RPC error `-32602` with the request ID and no `result` | `stdio_rejects_unsupported_tools_methods_and_capability_claims` |
| E3, boundary | A new MCP process | The client sends a frame of exactly 16 KiB, or one byte more | The exact limit gets a normal result and exit status zero. One byte more gets error `-32600`, the connection closes, and the exit status is nonzero. | `stdio_enforces_size_and_delimiter` |
| E4, recovery | An MCP process that received invalid JSON and a failed `initialize` | The client completes a valid handshake and reads the status | The earlier requests got errors, and `tools/list` got `-32000`. After the handshake, the status is the expected fixture. | `malformed_frames_do_not_advance_lifecycle_or_leak_arguments` |
| E5, regression | Git configuration hides untracked files, and one exists | `scripts/ci.sh` runs | The output contains `with uncommitted changes`. An earlier version did not report the file. | `tests/local_ci.rs`: `hidden_untracked_files_still_mark_the_checkout_as_dirty` |

E1–E4 are in `tests/fixture_interface.rs`. This is E3 in the template:

```text
ID and kind: E3, boundary
Status:      current
Given:       a new MCP process
When:        the client sends a frame of 16384 bytes, or of 16385 bytes
Then:        16384: result {} and exit status zero
             16385: error -32600 without an ID, end of output, nonzero exit status
Assertion:   tests/fixture_interface.rs, stdio_enforces_size_and_delimiter
Command:     cargo +stable test --locked --test fixture_interface stdio_enforces_size_and_delimiter -- --exact
Evidence:    <full head SHA>, the command above, "1 passed; 0 failed"
```

Check the number of tests in the result. A name that matches no test also exits zero, with `0 passed`.

The acceptance cases in the [M0 architecture](m0-architecture.md#acceptance-cases) are **planned** for M1. The engine does not exist, so they have no command and no evidence today. For example, case A22 in the template:

```text
ID and kind: A22, happy
Status:      planned (M1)
Given:       a routine change, every scenario covered, attempt settled, PR open
When:        the last required check passes
Then:        phase AwaitingOwner, review decision not_required, rounds_used 0, no reviewer dispatch
Assertion:   none yet
Command:     none yet
Evidence:    none yet
```

### Smoke and assertions

A smoke run shows that a process starts, reads its input and exits. An assertion compares the result with the expected value.

- The last step of `scripts/ci.sh` is a smoke run. It discards the output. The server answers a denied request with an error and still exits zero, so this step cannot detect a wrong response.
- `documented_session_is_reproducible` sends the same file and compares the responses. It is the assertion.
- A smoke run covers a scenario only if its **Then** is the exit status alone.
- A test with a stub proves the logic around the stub. It does not prove the real tool behind it.

## Checks

Use a scoped worktree branch and check local/native ownership before edits. Run the repository checks at the exact revision of the final candidate. All checks run locally. There is no hosted CI job.

```sh
scripts/ci.sh
```

It stops at the first failure and exits nonzero. It prints the revision it checked and says when the checkout has uncommitted changes. It runs these checks:

```sh
git diff --check "$(git hash-object -t tree /dev/null)"
cargo +stable fmt --all -- --check
cargo +stable clippy --all-targets --all-features --locked -- -D warnings
cargo +stable test --all-targets --all-features --locked
cargo +stable build --locked
cargo +stable run --quiet --locked -- mcp --stdio --fixture < examples/mcp-session.jsonl
```

The `stable` toolchain needs the `rustfmt` and `clippy` components. The script never installs or updates a toolchain. Run `rustup update stable` to move to a newer stable release.

### Automatic checks on push

Install the pre-push hook once per clone. It applies to every worktree of that clone.

```sh
scripts/install-hook.sh
```

The installer writes only `pre-push` in the clone's own hook directory. It changes no Git configuration. It stops without a change if another `pre-push` hook exists, if the installed copy is not executable, or if `core.hooksPath` is set. The hook is a copy, so after a change to `scripts/pre-push`, remove the installed copy and install again.

On each push, the hook makes a temporary clean clone of every pushed commit and runs that commit's own `scripts/ci.sh` there. Uncommitted changes in your checkout do not affect the result. Ref deletions run no checks. A failed check refuses the whole push.

A branch from before the adoption of `scripts/ci.sh` has no such file in its history. The hook checks such a commit with the script from `origin/main` and says so. It refuses the push if `origin/main` has no script either, so fetch first. If the history contains the script but the commit does not, the commit removed it, and the hook refuses the push. A shallow clone cannot show the difference, so the hook refuses a commit without the script there. Run `git fetch --unshallow` first.

Limits:

- The checks run code from the pushed commit with your user's permissions. Do not run `scripts/ci.sh` on, or push, an external contribution that you have not read and do not trust. Nothing runs automatically for an external pull request.
- `git push --no-verify` skips the hook, and a merge on GitHub does not run it. The hook is not server-side enforcement. After a merge, run `scripts/ci.sh` on the updated `main`.
- The checks cover only the platform of the local machine. The retired hosted job ran on Linux.
- Each run of `scripts/ci.sh` stops after 10 minutes and fails. The limit applies to each pushed commit, not to the whole push. It needs `perl`, which macOS includes. The hook applies the time limit and the ban on toolchain installation itself, so they also cover a commit whose script has neither.

To remove the hook, delete the installed copy:

```sh
rm "$(git rev-parse --git-common-dir)/hooks/pre-push"
```

To restore hosted CI, revert the commit that removed `.github/workflows/ci.yml` and enable the workflow in the GitHub Actions settings.

### Protocol smoke

Run the direct protocol smoke from the checkout after building.

```sh
target/debug/agentctl mcp --stdio --fixture < examples/mcp-session.jsonl
```

Expect initialization with protocol `2025-11-25`, a two-tool list, `workflow_status`, `request_preview` with `persisted: false`, JSON-RPC error `-32602` for an unavailable tool, and an `invalid_arguments` tool error for the extra command field. The synthetic input closes at EOF. The automated example test asserts this same sequence. See [Smoke and assertions](#smoke-and-assertions).

## Verification map

Unless a row names another file, its checks run the built `agentctl` binary as a subprocess. No check requires an external model account, live ticket system or native runtime connection.

| User-facing feature | Entry point and acceptance | Automated evidence (default: `tests/fixture_interface.rs`) |
| --- | --- | --- |
| Status query and request preview | CLI fixture commands and `tools/call`, same structured JSON, fixed synthetic scope, repeated preview deterministic, fixture state unchanged | `cli_and_stdio_use_the_same_machine_readable_fixture_contract` |
| MCP connection and discovery | `mcp --stdio --fixture`, handshake, initialized notification, ping, fixed list and annotations, no pagination, lifecycle rejection | `stdio_negotiates_lifecycle_and_advertises_only_two_read_only_tools` |
| Permission boundary | Reject execution, approval, ticket mutation, unsupported resource/task methods and claimed role | `stdio_rejects_unsupported_tools_methods_and_capability_claims` |
| Shared grant | Discovery and calls follow one grant. An ungranted tool is hidden and fails like an unknown tool. The router refuses an ungranted operation before it reads arguments. An ungranted project fails like a missing project. | `src/mcp.rs`: `a_narrower_grant_hides_and_refuses_the_same_tools`. `src/router.rs`: `an_ungranted_operation_is_refused_before_its_arguments_are_read`, `an_ungranted_project_is_indistinguishable_from_a_missing_one` |
| Task metadata | Ignore a `task` object without the tasks capability and answer normally. Reject another type. It does not make a denied tool callable. | `task_metadata_is_ignored_when_the_task_capability_is_not_declared` |
| Input boundary | Reject arbitrary path/command, extra fields, unknown IDs, invalid types/kind and malformed tool arguments with bounded errors. `kind` must be a JSON string. | `stdio_rejects_paths_commands_extra_fields_and_out_of_scope_identifiers`, `request_kind_must_be_a_json_string` |
| Protocol recovery | Invalid JSON, UTF-8, envelope and handshake, including array-shaped client information, `_meta` that is not an object, and array-shaped initialized notification parameters. Errors or ignored malformed notifications preserve the prior phase, and a valid handshake can proceed. | `malformed_frames_do_not_advance_lifecycle_or_leak_arguments`, `malformed_initialize_client_info_preserves_uninitialized_phase`, `malformed_initialize_metadata_preserves_uninitialized_phase`, `malformed_initialized_notification_preserves_await_initialized_phase` |
| Error envelope and correlation | Preserve a readable request ID for malformed envelopes/params and omit unreadable/invalid IDs. Verify normal result correlation too. | `error_envelopes_preserve_readable_ids_and_omit_unreadable_ids` |
| Inbound protocol framing limit | Frame with exactly 16 KiB accepted. Oversized or unterminated input produces one error, connection closes and exits nonzero. Retain a long valid ID when the outbound result exceeds the inbound bound. | `stdio_enforces_size_and_delimiter`, `inbound_frame_limit_preserves_long_response_correlation_ids` |
| Opt-in boundary | Incomplete MCP flags, paths and unsupported CLI verbs produce nonzero exit with structured error | `cli_requires_explicit_fixture_scope_and_rejects_untrusted_arguments` |
| Reproducible example | Send the checked-in synthetic request file to executable and verify response IDs, list, status, preview and denied calls | `documented_session_is_reproducible` |
| Local CI | `scripts/ci.sh` runs every check and fails if one fails. The hook tests the exact pushed commit, skips deletions and refuses the push on failure. The installer preserves existing hooks and configuration. These checks run the scripts with a stub `cargo` or a stub check in temporary repositories. | `tests/local_ci.rs`: all tests |

Record the exact revision, relevant commands, actual results and limitations. A fixture result proves the fixture contract. Live system acceptance requires an authorized test of the intended native identity, source data and environment. Any later change to the relevant code, tests, environment or acceptance invalidates affected evidence.

## Review decision

Local checks always run. A model review runs only when this decision requires it. Today the author applies the table by hand and records the result in the PR. The automatic decision is [planned](m0-architecture.md#review-decision-planned).

Decide once, for the **final candidate**: the implementation is finished, the PR is open, `scripts/ci.sh` passed on the clean exact head, and no known fix is pending. Do not call a reviewer for a single commit, a design or work in progress.

### Levels

The highest matching level applies.

| Level | Signals |
| --- | --- |
| Two independent reviewers | `migration`: stored data or its schema changes. `personal_data`: personal data is read, stored or sent. `public_contract`: CLI or MCP arguments, output, errors or documented limits change, or there is no evidence that they are unchanged. |
| One independent reviewer | `unclear`: the risk is unclear, or an input is missing. `boundary`: behavior changes across components or processes. `concurrency`. `recovery`. `authority`: permissions, grants, Gates or this review policy. `checks_changed`: an existing test or a CI check is changed, removed or weakened. `uncovered`: a scenario has no automated assertion, for example because the change is hard to test. |
| Review not required | No signal above, and the whole change is routine: internal implementation behind stable contracts, a simple fix, a refactor or low-risk documentation. Every scenario is objective and has a passing assertion. Evidence shows that the public contract is unchanged. The PR has no reviewer floor. |

- Only adding tests is not `checks_changed`. An edit of an existing test is, because the diff alone does not prove that the test is still as strict.
- Low-risk documentation describes existing behavior. Its assertion can be a command with a result to compare. A document that changes a policy, a contract, or a security or recovery instruction is not low-risk.
- Two reviewers must use different model families. The same family from two providers is not independent. If two families are not available, the review stays missing.

### Contract evidence

A harmless path, a ticket that declares no signal and passing new tests do not show that the contract is unchanged. One of these does:

- The diff changes only tests, or documents that do not define a contract. It changes no code, build file or script. An edited test is still `checks_changed`.
- The contract assertions of the base pass on the head without an edit, and they compare the whole value of every output, error and limit that the change can affect.

An assertion that reads only one field does not prove the rest of the output. If it is not certain what the change can affect, the evidence is missing and the signal is `public_contract`.

### Inputs

| Input | Use |
| --- | --- |
| Ticket | The declared kind of change and its signals. It can raise the level. It cannot lower it. |
| Actual diff | `git diff --name-status <base>...<head>` and the changed lines. It overrides the ticket when it shows a higher level. |
| Policy | This section, as it is in the base revision. A change cannot lower its own level. |
| Coverage | Each scenario ID with its assertion and the result on the exact head |
| Contract | The [contract evidence](#contract-evidence) for the exact base and head |
| PR history | The reviewer floor: the highest number of reviewers in any earlier round of this PR |

The same inputs give the same level. The confidence of the author is not an input. Anyone can raise the level. Nobody lowers it by judgment.

The **reviewer floor** stays with the PR, also after a repair and in later work on the same PR. A follow-up PR starts with the floor of the PR that it follows. Two equal diffs can therefore have different levels when only one PR had a review round. Name the earlier round in the record. The floor sets only the number of reviewers. Checks, verdicts and the owner decision must still be current for the new head.

### Outcomes

Record exactly one outcome for the final candidate.

| Outcome | Meaning |
| --- | --- |
| Not required | The decision and its inputs are recorded. No reviewer ran. Never report this as a passed review. |
| Passed | Every required reviewer settled with an applicable passing verdict |
| Blocked | A required reviewer has an open blocking finding |
| Exhausted | Three full rounds are used, no blocking finding is open, and no passed round applies to the current patch |
| Missing or inconclusive | A review is required and a usable verdict is missing, or there is no decision record. This is never "not required". |

Only "not required" and "passed" can go to the owner for acceptance. "Blocked" after three rounds and "exhausted" go to the owner for a disposition: a follow-up or a stop. A disposition does not authorize a merge.

Use this record in the PR:

```text
Review decision: not required
Candidate: base <full SHA>, head <full SHA>
Ticket: routine fix, no declared signal
Diff: src/router.rs (internal), tests/fixture_interface.rs (only additions)
Policy: docs/development-workflow.md at the base
Coverage: S1 -> <test name>, S2 -> <test name>, all passed in scripts/ci.sh at the head
Contract: unchanged, <contract test names> of the base pass without an edit and compare the whole affected output
PR history: no earlier review round, no reviewer floor
```

### Examples

| Change | Decision | Reason |
| --- | --- | --- |
| Rename a private function. The contract assertions of the base pass without an edit and compare the whole affected output. | Not required | Refactor with evidence of an unchanged contract |
| Correct a wrong sentence about existing behavior in the README | Not required | Low-risk documentation. A command shows the behavior. |
| Fix an internal fault and add a test that failed before. The contract evidence is the same as above. | Not required | Simple fix, every scenario covered |
| The same fix without an assertion for one scenario | One | `uncovered`. Adding the assertion first removes the signal. |
| Relax an assertion in `tests/fixture_interface.rs` | One | `checks_changed` |
| The ticket says "routine", and the diff changes `src/policy.rs`. The contract evidence is the same as above. | One | `authority`. The diff overrides the ticket. |
| Change this section | One | `authority` |
| Add a field to the output of `get_workflow_status`. The ticket declares no signal, the path is routine and new tests cover the field. | Two | `public_contract`. Tests of the new field do not make the contract unchanged. |
| Change code behind an error message that no assertion compares in full | Two | `public_contract`, because the evidence is missing |
| A repair removes the migration from a PR that had a round with two reviewers | Two | Reviewer floor. The same diff in a PR that has no earlier round and follows no such PR is decided from its other inputs. |

## Public change and review

Screen staged changes, commit message and PR text against the locally maintained internal-name denylist and manually inspect for private paths, identities, endpoints, tickets, logs and credentials. Check the public Git identity and respect applicable signing requirements. Use only generic, synthetic examples in this repository.

After opening a PR, record the local CI result for the exact head and the [review decision](#review-decision). If no review is required, the next step is the owner decision.

If a review is required, start it only for the final candidate. Give each reviewer the signals that caused the review, the scenarios and the evidence, so that the review stays focused. Have the required independent reviewers inspect the exact repository/PR, target/base SHA, head SHA, requirements, security boundary and applicable checks. Two reviewers use different model families, not only different providers, and do not see each other's findings. Record each reviewer's binding, settlement, findings, disposition and limits. Aggregate a round as passing only after all required reviewers have settled with applicable passing verdicts. Missing independent evidence is inconclusive.

Reevaluate checks, the review decision and the owner decision after a newer result of a required check, and after changes to the PR target/base, head, acceptance, required evidence or relevant policy. A revoked Gate requires an actual fresh owner decision.

- **Recheck.** When only the base, PR identity, evidence set, check results or policy moved, every required reviewer may confirm the new binding as a recheck of the same round.
- **Full round.** A changed patch, acceptance or reviewer set needs a full round if a review is required.
- **Ceiling.** Three full rounds is the maximum, not a target. After that, record the follow-up and obtain the applicable owner decision. That decision is a disposition. It does not authorize a merge, and it does not turn a blocking finding or missing evidence into a pass.

Address actionable findings and report pending items. The owner merges after the required checks and decision. "Review not required" never replaces the owner decision.
