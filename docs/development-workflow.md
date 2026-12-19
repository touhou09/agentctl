# Development workflow

## Checks

Use a scoped worktree branch, check local/native ownership before edits, and write acceptance tests before implementing new behavior. Run the repository checks at the intended review revision. All checks run locally. There is no hosted CI job.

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

Expect initialization with protocol `2025-11-25`, a two-tool list, `workflow_status`, `request_preview` with `persisted: false`, JSON-RPC error `-32602` for an unavailable tool, and an `invalid_arguments` tool error for the extra command field. The synthetic input closes at EOF. The automated example test checks this same sequence.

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

## Public change and review

Screen staged changes, commit message and PR text against the locally maintained internal-name denylist and manually inspect for private paths, identities, endpoints, tickets, logs and credentials. Check the public Git identity and respect applicable signing requirements. Use only generic, synthetic examples in this repository.

Have the required independent reviewers inspect the exact repository/PR, target/base SHA, head SHA, requirements, security boundary and applicable checks. Record each reviewer's binding, settlement, findings, disposition and limits. Aggregate a round as passing only after all required reviewers have settled with applicable passing verdicts. Reevaluate checks, review applicability and owner decision after a newer result of a required check, and after changes to the PR target/base, head, acceptance, required evidence or relevant policy. A revoked Gate requires an actual fresh owner decision. When only the base, PR identity, evidence set or policy moved, every reviewer may confirm the new binding as a recheck of the same round. A changed patch, acceptance or reviewer set needs a full round. Limit full review rounds to three, then record follow-up and obtain the applicable owner decision. Missing independent evidence is inconclusive. After opening a PR, record the local CI result for the exact head, observe the reviews, address actionable findings and report pending items. The owner merges after the required checks and decision.
