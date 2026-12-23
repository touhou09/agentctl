# Development workflow

Write the acceptance scenario, then the test, then the code. Run `scripts/ci.sh` on the final
commit. The owner merges.

## Scenarios and tests

Each scenario names one action at a real entry point and one result that a test compares: an
exit code, a field of the record, a file, or a process that must be gone. A new behavior or a
fix starts with a test that fails for the expected reason.

The engine tests in `tests/engine.rs` run the built `agentctl` binary in temporary
repositories, with fake `claude`, `codex` and `gh` scripts and a local bare repository as the remote; no test reaches the network. `GIT_CEILING_DIRECTORIES` (the resolved temporary directory of the tests) keeps git inside each lab, so a test never commits to this repository. A fake proves the engine around it, not
the real tool: a change to how the engine starts or reads an AI also needs one real run on a
practice repository.

| Feature | Tests in `tests/engine.rs` |
| --- | --- |
| Start, implement, check, review, ready, PR draft | `a_ticket_goes_to_ready_with_a_record_and_a_pr_draft` |
| Refused tickets and stale bases | `unusable_tickets_and_stale_bases_are_refused` |
| Evidence for each criterion | `missing_evidence_is_refused_and_fixed` |
| Fix loop and its limit | `a_failed_check_goes_back_to_the_implementer`, `review_changes_go_back_to_the_implementer`, `three_fixes_then_blocked` |
| Results valid only for their commit | `a_new_commit_after_ready_is_checked_and_reviewed_again`, `a_change_during_review_voids_the_review` |
| Checks from the base commit | `checks_come_from_the_base_commit` |
| Resume, no orphan processes | `an_interrupted_run_leaves_no_children_and_resumes` |
| No token or time limit on an AI run: tokens and seconds are recorded, old limit keys have no effect, a run blocked at an old limit goes on | `old_limit_keys_stop_no_ai_run_and_a_run_blocked_at_a_limit_goes_on` |
| One run per ticket | `the_same_ticket_cannot_run_twice_at_once` |
| Usable worktree | `the_worktree_must_be_ours_before_the_ai_runs`, `a_dirty_worktree_is_not_ready_and_blocks_the_checks`, `checks_that_leave_files_block_and_name_them` |
| A failed AI run, unknown tokens | `a_failed_ai_run_blocks_without_using_a_fix`, `unknown_tokens_are_null` |
| Descendants in other process groups, the lock after a kill, a check over its time limit, an orphan that keeps writing to stdout | `descendants_in_another_process_group_are_stopped`, `a_killed_engine_keeps_the_lock_until_its_ai_is_stopped`, `a_check_over_its_time_limit_blocks_and_stops_its_descendants`, `an_ai_run_ends_when_its_cli_ends_even_if_an_orphan_keeps_writing_to_its_stdout` |
| Answer formats | `evidence_is_the_first_object_with_a1`, `pass_with_findings_is_invalid`, `pass_with_any_list_item_is_invalid_and_changes_count_each_item` |
| Safe writes | `writing_the_ticket_and_the_record_keeps_their_neighbours`, `writing_the_ticket_keeps_its_permissions` |
| Resume checks and `retry` | `a_resumed_run_checks_the_ticket_again`, `retry_resets_the_fixes_and_reads_the_items_again`, `retry_in_phase_merge_checks_and_reviews_a_new_head_of_the_worktree` |
| Fetch before the behind check | `a_base_behind_its_remote_after_the_fetch_is_refused`, `a_deleted_upstream_branch_is_refused` |
| PR, CI, merge and close | `a_ticket_goes_to_ready_with_a_record_and_a_pr_draft` (full path, no `merge` in the `gh` log without `auto_merge`) |
| One PR after a kill | `a_killed_run_between_push_and_create_makes_one_pr` |
| CI failure | `a_ci_failure_goes_to_the_implementer_and_the_fix_goes_to_the_same_pr`, `a_ci_failure_without_a_log_blocks_without_a_fix`, `no_checks_block_unless_ci_is_off` |
| Push and disclosure | `a_refused_push_blocks_with_the_reason`, `a_public_repository_blocks_before_the_push` |
| Merge and close guards | `a_merge_of_another_head_or_a_closed_pr_blocks`, `a_dirty_worktree_is_kept_at_close`, `the_merge_phase_reads_the_head_the_checks_and_the_base_again`, `close_keeps_a_moved_worktree_and_leaves_a_canceled_ticket`, `close_leaves_changed_items_and_a_branch_that_a_worktree_uses` |
| One repository URL, the PR of this repository and base | `one_repository_url_for_the_push_the_pr_and_ci`, `a_base_without_an_upstream_or_one_push_url_is_refused` |
| CI read: pending, late jobs, time limit, `gh` errors | `ci_waits_for_pending_checks_and_a_late_job_up_to_its_time_limit`, `a_gh_error_while_waiting_is_tried_again_until_the_time_limit`, `a_failed_run_without_a_check_holds_the_merge`, `a_gh_call_leaves_no_process`, `a_failed_run_after_the_first_20_counts_and_100_runs_are_too_many`, `a_log_error_is_tried_again_then_blocks_with_the_error`, `ci_leaves_a_pr_on_another_base_closed_or_merged_to_the_merge_phase` |
| `status` without the PR | `status_that_cannot_read_the_pr_says_unknown` |
| Auto-merge: guards, `UNKNOWN`, `status`, the PR state after the command, settings | `auto_merge_merges_only_an_open_green_mergeable_pr_at_its_head`, `a_merge_error_blocks_an_open_pr_and_closes_a_merged_one`, `an_unknown_auto_merge_or_one_without_ci_is_refused_before_any_write` |
| A fix without a commit | `a_fix_without_a_commit_blocks_and_checks_the_same_commit_again` |
| Local CI and the pre-push hook | `tests/local_ci.rs` |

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
