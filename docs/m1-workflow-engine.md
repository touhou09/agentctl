# M1 workflow engine

## Status

M1 implements the [workflow](m0-architecture.md#workflow), the [review decision](m0-architecture.md#review-decision) and the [storage](m0-architecture.md#ownership-storage-and-recovery) of the M0 architecture as a Rust library.

**Everything outside the library is simulated.** The tests supply every source fact, verification report, reviewer, owner decision and effect receipt. M1 reads no Orca runtime, Kanban or GitHub data, and it starts no agent. No CLI command and no MCP tool uses the library, so the contracts of the `agentctl` binary are the same as before.

```text
Observation                      pure, no IO, no clock
(facts + merge state) ---> engine::decide ---> next value, effects, findings
        ^                     |       |                     |
        |                  rules.rs  review.rs              v
   simulated             (one table) (decision,       Store: one SQLite
   sources                            findings,       transaction per call
        ^                             follow-up)            |
        |                                                   v
        +---- receipt <---- simulated authority <---- claimed effect
```

| File | Content |
| --- | --- |
| `src/workflow/policy.rs` | The complete policy snapshot and its validation |
| `src/workflow/model.rs` | The workflow value, facts, reports, holds and effects |
| `src/workflow/rules.rs` | Every phase rule in one table. Each guard is evaluated on its own. |
| `src/workflow/review.rs` | Digests, review decision, finding reports, follow-up scope |
| `src/workflow/engine.rs` | `decide`, `claim`, `settle_effect` and `recover` as pure functions |
| `src/store.rs`, `src/migrations/` | Transactions, locks, queue order, ownership and versioned migrations |
| `src/access.rs` | What a caller may ask of the Store |

## Decisions that the design left open

| Question | Decision in M1 |
| --- | --- |
| What does one call of the engine get? | An observation: one or more facts, and the merge state that was read after them. Without a readable merge state, a fact that would void an approval stays `pending`. |
| Which rules run while a hold is open? | Rules 2, 7, 7a, 8a, 9, 10, 11, 13, 14 and 16 wait, because they use an attempt, a round or a Gate. All other rules run. |
| Does an `absent` finding change the evidence digest? | No. It has no effect on the candidate, so a new finding in an unrelated PR does not void an approval. |
| When does another open candidate learn about a changed finding? | In the transaction that changes the finding. If the candidate has a round, a Gate or an approval, it waits for a read of its merge state and then X7 applies. |
| Can a merge be accepted while a hold `conflict` is open? | No. Evidence in conflict cannot show that the approval was valid. |
| What follows an effect that the authority did not apply? | After an unknown result, the proof clears the hold and the same work is planned again. After a direct refusal, hold `prerequisite` names the effect. A ticket write always opens `ticket_write`. Neither uses another attempt. |
| Who may report a Gate decision? | Only the owner. M3 must prove that a native Gate shows who decided before an operator can report one. |
| What if another open workflow has the PR? | Rule 4 does not run. Hold `conflict` opens, and it clears when the other workflow has ended. |
| What happens to a planned effect that is no longer needed? | It gets the state `dropped` and stays in the table |
| What happens to a planned attempt if the owner changes the scope, the limits or the acceptance? | It keeps its number. If it is still inside the scope and the limits, it is planned again on the current binding. Otherwise it waits with hold `owner_direction`. |
| What follows a supplement that failed? | After the proof that nothing of it still runs, the workflow goes back to `Verifying` without a second supplement. The missing contract report then needs two reviewers. A head that the failed attempt left opens hold `foreign_change`. |
| What if the source moves the work to a PR that another open workflow has? | The Gate and the approval are void. The candidate stays on the old PR behind hold `conflict` until the other workflow has ended. |
| Does the reviewer floor belong to the evidence digest? | Only the floor of other PRs. The floor of the own PR rises only with a round that already uses it. |
| How does the engine judge a fact that arrives late? | Each approval keeps the candidate and the check results that were approved. Every fact is compared with them, in every phase. |
| How does a reviewer withdraw a finding? | The trusted entry point names the caller as the reviewer session of one native dispatch. M3 must prove this identity. |
| What is the date of a change that another PR caused? | The date of the fact that made the change, also through a third PR. If an effect is lost or a workflow restarts, the change happens now, so it never undoes an accepted delivery. |
| What if the decision of a Gate is read after the Gate became void? | The engine keeps every offered Gate with its candidate and evidence. The approval counts with its own date for a merge, and it starts nothing. |
| What if a corrected approval was still waiting for the receipt of its Gate? | It gives no approval. The owner gets a new Gate. |
| What if a source moves before a planned attempt starts? | The plan ends, and the rules judge the new candidate. Another head, PR or target branch opens hold `foreign_change`. A moved base does not. |
| When does a round with a corrected verdict pass? | Never with an open finding of the same round. Its reviewer must withdraw it. |
| Who may claim a ticket write? | The owner, or an operator with `may_write_ticket` for that workflow. For other callers the effect stays planned. |

## Invariants

These statements come from the [architecture](m0-architecture.md). They hold for every order, repetition and combination of facts, and not only for the acceptance cases. Write the test for an invariant before the code that keeps it.

| ID | Invariant | Generated test |
| --- | --- | --- |
| I1 | A merge is accepted only if an approval came before it and no fact that voids this approval has a date up to the merge. The order in which the facts arrive does not matter, also after the delivery. A fact without a provable date counts as earlier. A finding has the date of the verdict that raised it, also for the other PRs and also after a correction. If one fact is read with two dates, the less favorable one counts. An approval must be read at the latest together with the merge. A lost receipt is an event of now, so it is later than a merge that is already accepted. | `a_merge_is_judged_by_the_dates_of_the_facts_and_not_by_their_arrival`, `a_merge_is_judged_by_the_dates_of_every_workflow` |
| I2 | When a source corrects a fact, every conclusion from the old value loses its effect: the round, the Gate, the approval and the accepted delivery. A correction never creates an approval and never ends a finding. This also holds while the old value waits for a receipt, while another slot is open, and for a reviewer that was replaced. | `a_passed_gate_needs_the_current_verdict_of_every_slot_and_no_finding`, `a_verdict_counts_the_same_in_every_order_of_receipts_and_corrections` |
| I3 | A blocking finding from a verdict that counted is stored with this verdict. It does not wait for the other slots, and it stays if the round never completes. | `a_passed_gate_needs_the_current_verdict_of_every_slot_and_no_finding`, `a_verdict_counts_the_same_in_every_order_of_receipts_and_corrections` |
| I4 | Only the authenticated reviewer who raised a finding can withdraw it. Knowing the name of the reviewer is not enough. | None |
| I5 | If several jobs report for one check, the worst report counts | `the_review_level_follows_every_reported_input` |
| I6 | Every input of the review decision is part of the binding or of the evidence digest. A changed input therefore voids the Gate and the approval. | `the_review_level_follows_every_reported_input`, `competing_workflows_keep_every_stored_invariant` |
| I7 | An effect that can be claimed belongs to the current binding, and it is inside the current scope and limits. An attempt that did not start ends when its head or its reason changes. | `competing_workflows_keep_every_stored_invariant`, `a_planned_attempt_starts_only_for_the_current_head_and_its_last_result` |
| I8 | A PR has at most one workflow that has not ended, however the workflow got the PR | `competing_workflows_keep_every_stored_invariant` |
| I9 | The same key with another payload is a conflict, also for a merge. A Gate choice that the Gate does not offer is not its decision. A corrected merge replaces the false one. | `a_merge_is_judged_by_the_dates_of_every_workflow` |
| I10 | Facts that wait for the merge state are applied in the order in which their source gave them | `the_last_value_of_each_source_wins_whatever_the_merge_state_was`, `a_merge_is_judged_by_the_dates_of_the_facts_and_not_by_their_arrival` |
| I11 | A ticket write needs its own authority | None |
| I12 | A workflow starts at most one supplement, also if that attempt fails. Another head that it left opens hold `foreign_change`, whichever read found it. | `competing_workflows_keep_every_stored_invariant`, `a_planned_attempt_starts_only_for_the_current_head_and_its_last_result` |
| I13 | Each answer is stored exactly once for its workflow, round, recheck and slot. An answer that a correction removed is not stored. | `competing_workflows_keep_every_stored_invariant`, `a_verdict_counts_the_same_in_every_order_of_receipts_and_corrections` |
| I14 | The Gate contains the verdict of every slot and the digest of the review outcome | None |
| I15 | A receipt or a verdict counts only for the request that it answers | `a_passed_gate_needs_the_current_verdict_of_every_slot_and_no_finding` |
| I16 | A value without a version that changes back is a new fact, whichever read gave the value in between | `the_last_value_of_each_source_wins_whatever_the_merge_state_was`, `a_planned_attempt_starts_only_for_the_current_head_and_its_last_result` |

The tests of an invariant have its number as a prefix, for example `i01_`, and they are in `tests/workflow/invariants.rs`. The generated tests are in `tests/workflow/properties.rs`. Each of them has its own small model of the contract and compares the stored state with it.

```text
seed ---> facts in random order, repeated, corrected ---> Store ---> stored state --+
  |       receipts late or lost, restarts, 3 workflows                              |
  |                                                                                 v
  +-----> model of the contract ---------------------------> expected value ---> compare
```

- A seed always gives the same sequence. A normal run uses fixed seeds, so it is reproducible.
- A failure prints the steps and the line for `tests/workflow/seeds.txt`. Every seed in that file runs first, in every run.
- `AGENTCTL_SEED=<n>` runs one seed, and `AGENTCTL_CASES=<n>` runs more seeds than the default.

### Findings of review round 1

Round 1 had two independent reviewers. F1–F15 and P1-1 to P3-2 are their finding IDs. The tests of the first commit of that round failed on the reviewed revision before the fix. Fifteen more tests came in the same commits as their fixes, so there is no proof that they were written first. They were run afterwards on the code of the reviewed revision: 13 fail there, one does not compile there because it needs the new reviewer identity, and one passes there because the fix of that round introduced its defect.

| Finding | Defect | Tests with the prefix |
| --- | --- | --- |
| F1, P1-3 | Only the first voiding fact counted for the merge | `i01_` |
| F2, P1-2 | A corrected verdict, settlement or decision kept its old conclusion | `i02_` |
| F3 | A superseded round lost the finding of a settled slot | `i03_` |
| F4, P3-2 | Any operator could withdraw a finding with the name of its reviewer | `i04_` |
| F5 | Only the first job of the contract check counted | `i05_` |
| F6 | A new follow-up declaration or a completed diff kept the approval | `i06_` |
| F7 | A planned repair ignored a smaller scope or limit | `i07_` |
| F8, P2-4 | A source change took the PR of another open workflow | `i08_` |
| F9 | Another content of a known merge was ignored | `i09_the_same_merge`, `i09_a_second_merge` |
| F15 | A choice that the Gate does not offer blocked the real decision | `i09_a_choice` |
| F10, P2-1 | Waiting facts were applied in the order of their keys | `i10_` |
| F11 | Every operator could claim the ticket write | `i11_` |
| F12 | A failed supplement was repeated | `i12_` |
| F13, P1-1, P2-2 | Storing an answer again failed | `i13_` |
| F14 | The Gate did not contain the verdicts | `i14_` |
| P2-3 | The receipt of an old recheck took the slot of the new one | `i15_` |
| P3-1 | A worker that changed back was not seen | `i16_` |

### Findings of review round 2

N1–N9 are the findings of the first reviewer, and C1–C7 are those of the second one. Commits with tests only come before the fixes. Every test of the rows N1–C7 failed on the reviewed revision, except the ones marked as a guard or as added later. The tests that were added later came after the fixes, because injected faults showed that no test covered these cases.

| Finding | Cause | Tests |
| --- | --- | --- |
| N1 | A correction did not reach a value that waits for a receipt | `i02_a_correction_before_the_receipt_reaches_the_waiting_verdict`, `i02_a_correction_of_an_early_check_replaces_the_waiting_value`, guard `i02_a_correction_before_the_gate_receipt_gives_no_approval` |
| N2 | A finding was stored at the end of the round and not with its verdict | `i03_a_finding_corrected_while_another_slot_is_open_stays`, `i03_the_reviewer_can_still_withdraw_a_finding_of_an_open_round`, added later `i02_a_finding_from_a_correction_names_the_change_that_was_reviewed` |
| N3 | Same cause: the finding got the date of the end of the round | `i01_a_finding_counts_from_its_own_verdict_and_not_from_the_end_of_the_round`, `i01_a_verdict_that_waits_for_its_receipt_keeps_its_date` |
| N4 | All facts of one read gave one date to the other PRs | `i01_an_older_fact_in_the_same_read_does_not_move_a_later_finding`, added later `i01_each_finding_of_one_read_has_the_date_of_its_own_fact` |
| N5 | The approval of a Gate that is void was dropped | `i01_an_approval_that_is_read_late_counts_with_its_own_date` |
| N6 | The second date of a stored fact was ignored | `i01_the_least_favorable_date_counts_if_one_fact_has_two_dates`, `i01_a_second_date_of_a_verdict_also_counts_for_the_other_prs`, `i01_a_confirmed_verdict_with_an_earlier_date_counts_from_this_date`, guard `i01_an_earlier_date_moves_only_what_the_same_verdict_said` |
| N7 | A planned attempt was not judged again | `i07_a_repair_that_did_not_start_ends_with_the_head_that_it_was_for`, `i07_an_attempt_that_did_not_start_ends_with_its_reason`, guard `i12_a_supplement_that_never_started_can_be_planned_again` |
| N8, C2 | The read after the settlement was not part of the source history, and the engine stopped with a panic | `i12_a_supplement_that_left_another_head_ends_without_a_crash`, `i16_a_head_that_returns_after_a_read_after_settlement_is_a_new_fact` |
| N9 | Answers were only added to the table | `a_corrected_verdict_leaves_no_answer_that_it_does_not_give` |
| C1 | A corrected value gave the date of the correction to the other PRs | `i01_a_corrected_finding_of_another_pr_keeps_its_original_date` |
| C3 | A lost effect of another workflow had no date, so it counted as earlier than the merge | `i01_a_lost_effect_of_another_workflow_does_not_undo_a_delivery` |
| C4 | The engine forgot a replaced reviewer | `i02_a_corrected_verdict_of_a_replaced_reviewer_counts` |
| C5 | A false check behind an approval voided it only from the date of the check | `i02_a_false_check_behind_an_approval_voids_it_whatever_its_date_is`, guard `i02_a_corrected_check_after_the_merge_does_not_undo_the_delivery` |
| C6 | The decision on a false merge stayed open | `i09_a_corrected_merge_leaves_one_open_decision` |
| C7 | `scripts/ci.sh` gave the options of a single seed run to the tests | `the_entry_point_ignores_the_options_of_a_single_seed_run` in `tests/ci_environment.rs` |
| Found by the new generated tests | A round that a correction ended kept hold `review_inconclusive` | `i02_a_round_that_a_correction_ends_leaves_no_open_question` |
| Found while the fixes were checked | A change that came back through another PR was not in the value that the Store returned | `i06_a_change_that_comes_back_through_another_pr_is_stored_once`, and the test helpers compare each returned value with the stored one |

Two generated tests of round 1 were weaker than their first version. One asked the pure engine for a claim instead of the Store, and it asks the Store again now, on a copy of the database. The other one accepts an old open Gate while the merge state cannot be read. This is correct, because the new fact waits and no effect can start.

## Scenario and test map

Each test asserts the expected state or the rules that ran. `tests/workflow/traceability.rs` compares this map with the architecture. It fails if a case, rule or hold has no row, or if a named test does not exist.

A name alone proves nothing, so `traceability.rs` also runs the named tests in a second process and records what the engine did:

- The test of a rule must make this rule run.
- The test of a hold must open this hold and clear it.
- The test of a case must show each rule and each hold that the column "Expected" of the architecture requires.

Run all of them with `cargo +stable test --locked --lib --test workflow`.

### Acceptance cases

| Case | Test |
| --- | --- |
| A1 | `a01_a_check_that_passed_before_the_settlement_is_used_on_entry` |
| A2 | `a02_the_reverse_order_waits_for_the_started_run_and_gives_the_same_result` |
| A3 | `a03_polling_the_same_check_again_changes_nothing` |
| A4 | `a04_a_failed_check_leads_to_a_repair_or_a_hold_in_both_orders` |
| A5 | `a05_a_check_on_another_head_does_not_count` |
| A6 | `a06_a_check_without_a_run_is_requested_once_or_opens_a_hold` |
| A6a | `a06a_a_run_that_starts_on_its_own_drops_the_request_or_is_followed_by_a_newer_one` |
| A7 | `a07_a_failed_attempt_never_makes_the_open_pr_a_candidate` |
| A8 | `a08_a_failed_rerun_voids_the_approval_and_a_later_merge_is_not_accepted` |
| A9 | `a09_a_passed_rerun_needs_a_recheck_and_a_new_decision` |
| A10 | `a10_a_rerun_that_started_before_the_merge_prevents_the_delivery_in_both_orders` |
| A11 | `a11_a_rerun_after_the_merge_is_recorded_and_does_not_undo_the_delivery` |
| A11a | `a11a_an_unknown_order_never_helps_acceptance` |
| A11b | `a11b_without_a_merge_state_the_new_result_stays_pending` |
| A12 | `a12_an_older_attempt_that_arrives_late_changes_nothing` |
| A13 | `a13_the_first_attempt_can_be_the_only_one` |
| A14 | `a14_a_blocking_finding_without_attempts_holds_for_the_owner` |
| A15 | `a15_a_repair_outside_the_admitted_scope_is_not_dispatched` |
| A16 | `a16_one_granted_attempt_gives_exactly_one_repair` |
| A17 | `a17_a_moved_base_keeps_the_finding_and_the_hold` |
| A17a | `a17a_a_passed_rerun_does_not_remove_the_finding` |
| A18 | `a18_a_settlement_or_decision_before_the_receipt_waits_for_it` |
| A19 | `a19_a_rerun_during_the_first_round_needs_a_second_round` |
| A20 | `a20_two_jobs_of_one_run_are_two_facts` |
| A21 | `a21_a_rerun_of_one_job_keeps_the_result_of_the_other` |
| A22 | `a22_a_routine_change_with_complete_evidence_needs_no_review` |
| A23 | `a23_each_missing_or_unclear_input_needs_one_reviewer` |
| A24 | `a24_a_migration_needs_two_slots_or_holds` |
| A25 | `a25_new_evidence_or_a_moved_base_needs_a_new_decision_and_gate` |
| A26 | `a26_no_reviewer_starts_while_a_check_is_missing_running_or_failed` |
| A27 | `a27_a_reviewer_without_a_usable_verdict_is_neither_passed_nor_not_required` |
| A28 | `a28_a_repair_cannot_remove_the_reviewers_that_the_pr_needed` |
| A29 | `a29_a_restart_uses_the_stored_decision_and_repeats_no_effect` |
| A30 | `a30_a_changed_contract_needs_two_reviewers_on_a_routine_path` |
| A31 | `a31_incomplete_contract_evidence_counts_as_a_changed_contract` |
| A32 | `a32_a_later_workflow_on_the_same_pr_keeps_the_reviewer_floor` |
| A33 | `a33_two_slots_need_two_known_model_families` |
| A34 | `a34_a_finding_in_round_three_leads_to_a_disposition` |
| A35 | `a35_a_new_patch_after_three_rounds_is_exhausted` |
| A35a | `a35a_old_answers_do_not_resolve_a_finding_for_a_new_head` |
| A36 | `a36_an_incomplete_contract_report_is_supplemented_first` |
| A37 | `a37_after_the_supplement_the_report_decides_and_there_is_no_second_one` |
| A38 | `a38_no_supplement_if_it_cannot_avoid_the_two_reviewers` |
| A39 | `a39_a_proven_edit_of_a_test_adds_no_signal` |
| A39a | `a39a_a_base_run_of_another_suite_proves_nothing` |
| A40 | `a40_a_proven_independent_follow_up_is_decided_from_its_own_inputs` |
| A41 | `a41_a_follow_up_without_the_proof_keeps_the_earlier_floor` |
| A42 | `a42_a_copy_of_a_change_with_a_finding_is_blocked_under_a_new_sha` |
| A42a | `a42a_an_edited_copy_or_an_incomplete_comparison_needs_a_review_round` |
| A42b | `a42b_every_slot_must_answer_the_finding` |
| A42c | `a42c_a_new_sha_with_the_same_change_stays_blocked` |
| A42d | `a42d_an_answer_for_one_pr_never_changes_the_finding_of_another` |
| A42e | `a42e_an_accepted_fix_counts_only_where_the_base_contains_it` |
| A42f | `a42f_a_finding_that_still_blocks_a_copy_also_blocks_the_copies_of_that_copy` |
| A42g | `a42g_the_paths_of_the_fix_count_and_not_only_the_paths_of_the_finding` |
| A43 | `a43_the_repair_brief_has_short_outputs_and_a_reference_to_the_log` |
| A44 | `a44_a_repeated_class_of_finding_needs_a_prevention` |

### Rules

Rules that an acceptance case covers name that test.

| Rule | Test |
| --- | --- |
| 1 | `r01_admission_needs_a_complete_request_and_a_valid_policy` |
| 2 | `r02_the_first_attempt_waits_for_the_brief_and_the_support_roles` |
| 2a | `a13_the_first_attempt_can_be_the_only_one` |
| 3 | `r03_the_receipt_must_match_worker_checkout_model_and_effort` |
| 4 | `a01_a_check_that_passed_before_the_settlement_is_used_on_entry` |
| 5 | `r05_a_success_that_the_source_does_not_confirm_is_a_failed_attempt`, `a07_a_failed_attempt_never_makes_the_open_pr_a_candidate` |
| 6 | `a06_a_check_without_a_run_is_requested_once_or_opens_a_hold` |
| 7 | `a04_a_failed_check_leads_to_a_repair_or_a_hold_in_both_orders` |
| 7a | `a36_an_incomplete_contract_report_is_supplemented_first` |
| 8 | `a04_a_failed_check_leads_to_a_repair_or_a_hold_in_both_orders` |
| 8a | `a22_a_routine_change_with_complete_evidence_needs_no_review` |
| 9 | `a09_a_passed_rerun_needs_a_recheck_and_a_new_decision` |
| 10 | `a19_a_rerun_during_the_first_round_needs_a_second_round` |
| 11 | `a35_a_new_patch_after_three_rounds_is_exhausted` |
| 12 | `r12_one_pass_waits_for_the_other_slot` |
| 13 | `a16_one_granted_attempt_gives_exactly_one_repair` |
| 13a | `a14_a_blocking_finding_without_attempts_holds_for_the_owner` |
| 14 | `a34_a_finding_in_round_three_leads_to_a_disposition` |
| 15 | `a27_a_reviewer_without_a_usable_verdict_is_neither_passed_nor_not_required` |
| 16 | `r12_one_pass_waits_for_the_other_slot` |
| 17 | `a09_a_passed_rerun_needs_a_recheck_and_a_new_decision` |
| 18 | `r18_an_approved_artifact_is_delivered_without_a_merge` |
| 19 | `r19_a_declined_gate_returns_to_planning_and_waits_for_the_owner` |
| 20 | `a34_a_finding_in_round_three_leads_to_a_disposition` |
| 21 | `a11_a_rerun_after_the_merge_is_recorded_and_does_not_undo_the_delivery` |
| 22 | `r22_a_pr_closed_without_a_merge_waits_for_the_owner` |
| 23 | `r23_the_ticket_completes_the_workflow_whoever_moved_it` |
| 24 | `r24_a_stop_waits_for_every_live_attempt` |
| X1 | `x1_a_merge_before_the_approval_or_of_another_head_is_not_accepted`, `x1_a_merge_is_not_accepted_while_evidence_is_in_conflict`, `x1_equal_times_never_help_the_acceptance` |
| X2 | `x2_same_head_retarget_and_policy_change_void_the_approval`, `x2_a_changed_acceptance_needs_a_new_decision` |
| X3 | `x3_a_gate_revoked_before_the_merge_prevents_the_delivery` |
| X4 | `x4_a_stop_after_the_delivery_keeps_the_receipt` |
| X5 | `hold_effect_unknown_needs_the_receipt_or_the_proof_that_nothing_happened` |
| X6 | `hold_prerequisite_names_the_item_and_needs_evidence_for_exactly_it`, `an_effect_for_code_is_not_claimed_without_the_merge_state` |
| X7 | `a25_new_evidence_or_a_moved_base_needs_a_new_decision_and_gate` |

### Holds

Each test opens the hold, shows that wrong evidence does not clear it or that effects stop, and clears it.

| Hold | Test |
| --- | --- |
| `attempt_failed` | `hold_attempt_failed_needs_proof_and_a_remaining_attempt` |
| `effect_unknown` | `hold_effect_unknown_needs_the_receipt_or_the_proof_that_nothing_happened` |
| `prerequisite` | `hold_prerequisite_names_the_item_and_needs_evidence_for_exactly_it` |
| `conflict` | `hold_conflict_is_cleared_by_the_value_of_the_source` |
| `foreign_change` | `hold_foreign_change_needs_the_decision_on_exactly_that_change` |
| `review_inconclusive` | `hold_review_inconclusive_needs_an_allowed_replacement_for_the_slot` |
| `owner_direction` | `hold_owner_direction_stays_while_the_instruction_does_not_help` |
| `unaccepted_merge` | `hold_unaccepted_merge_stops_the_rules_until_the_owner_decides` |
| `ticket_write` | `hold_ticket_write_keeps_the_delivery_and_needs_the_owner_or_the_ticket` |

### Exit criteria of M1

| Criterion | Test |
| --- | --- |
| At most one phase rule matches | `at_most_one_phase_rule_matches_any_view`, over every combination of the guard inputs. `verification_and_a_settled_round_always_have_exactly_one_next_step` |
| Same inputs and history, same decision | `equal_inputs_give_an_equal_decision_and_only_the_history_can_differ` |
| The floor never falls, no round has zero slots, three rounds at most | `no_sequence_of_facts_breaks_the_limits`, `the_schema_protects_counters_floors_findings_and_locks` |
| A `Disposition` Gate never leads to `AwaitingMerge` | `a_disposition_gate_never_leads_to_a_merge_or_a_delivery`, `a34_a_finding_in_round_three_leads_to_a_disposition` |
| Duplicate and conflicting keys | `a03_polling_the_same_check_again_changes_nothing`, `hold_conflict_is_cleared_by_the_value_of_the_source`, `an_admission_is_repeated_by_key_and_refused_with_other_arguments` |
| A → B → A | `x2_a_head_that_moves_and_returns_is_three_facts` |
| Late verdicts | `a19_a_rerun_during_the_first_round_needs_a_second_round` |
| Recheck without a new round | `a09_a_passed_rerun_needs_a_recheck_and_a_new_decision` |
| At most one supplement | `a37_after_the_supplement_the_report_decides_and_there_is_no_second_one` |
| Same-head retarget and policy change | `x2_same_head_retarget_and_policy_change_void_the_approval` |
| Gate revoked before an observed merge | `x3_a_gate_revoked_before_the_merge_prevents_the_delivery` |
| Late discovery of a merge or a doubt | `a_merge_found_late_is_judged_by_the_record_as_of_the_merge`, `hold_unaccepted_merge_stops_the_rules_until_the_owner_decides` |
| Concurrent claims | `only_one_of_many_concurrent_callers_claims_an_effect`, `concurrent_facts_are_all_kept_and_a_duplicate_is_applied_once`, `conflicting_effects_of_two_workflows_run_in_queue_order` |
| A crash around each effect step | `a_crash_around_each_step_of_an_effect_never_repeats_it`, `a29_a_restart_uses_the_stored_decision_and_repeats_no_effect` |
| Delivery stored before the ticket write | `the_delivery_is_stored_before_any_ticket_write` |
| Replay | `the_stored_state_is_complete_and_a_replay_gives_the_same_value` |
| Migration and transaction rollback | `a_failed_migration_rolls_back_to_the_old_version_and_can_run_again`, `a_failure_inside_the_transaction_changes_nothing` |

## Limits

- The reports are input. M1 derives `carried`, `undecided`, `absent`, `independent` and `uncertain` from simulated diff facts. It reads no Git repository. M2 must prove that real diffs produce these facts.
- A crash is simulated: the test drops the process state between two steps and opens the same file again, or a trigger aborts a transaction. No test kills a process or cuts the power.
- The concurrency tests use threads with separate connections to one file on the local machine. They do not cover a network file system.
- The Store loads the whole PR history and all findings of one repository for each call. This is simple and correct, and it gets slower with a long history.
- The generated tests cover bounded sequences of the modelled facts. They are not a proof for every sequence.
- A corrected owner instruction is not undone by itself. The engine voids the approval and waits for a new instruction.
- An approval that is read only after its merge was judged does not change the result. The owner decides on hold `unaccepted_merge`.
- If a source gives an earlier date for a fact other than a verdict, the complete record of that PR counts from this date for the other PRs. This can ask the owner about a merge that was valid. It never accepts one that was not.
- An effect of a workflow with an open hold keeps its place in the global queue. It can delay a conflicting effect of another workflow, for example on the same ticket.
- The guards of the real authorities are not proven. They belong to M3 and M4. See [Guards](m0-architecture.md#guards-that-must-be-proven-first).
