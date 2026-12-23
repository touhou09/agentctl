# Engine: one command takes a ticket to the PR; a person or `auto_merge` merges; the engine closes

```text
agentctl run <ticket>      start or resume; stops at waiting for merge, done or blocked
                           (with `auto_merge`: merges a mergeable green PR, then closes)
agentctl status <ticket>   prints the record and the live state (in phase merge: the PR); changes nothing,
                           never merges;
                           a PR it cannot read gives state `unknown`, the error as the note, exit 1
agentctl retry <ticket>    after the fix limit or changed acceptance items: fixes 0, items
                           read again, phase implement; keeps the branch and commits; then runs.
                           In phase merge with an open PR and a worktree HEAD that is not `head`
                           (a person updated the PR branch or resolved a conflict): phase check
                           instead, no implementer run
```

`<ticket>` is the path of a Markdown ticket, or an ID that the engine finds as
`<tickets>/<project>/<ID>.md`. Run the command inside the Git repository of the work.

## Steps

```text
start -> implement (AI) -> check -> review (other AI) -> ready -> pr -> ci -> merge (person, or auto_merge)
              ^__ check fails / review CHANGES / output refused / CI fails (3 fixes) __|
agentctl run after the merge -> close -> done
```

By default the engine never merges. With `"auto_merge"` in `.agentctl.json` it merges in step 9,
only through `gh pr merge --match-head-commit`. It never approves, never uses `--admin`, and
never enables GitHub's auto-merge (`--auto`).

1. **start.** Read the ticket. Refuse a `completed` or `canceled` ticket and a ticket without
   a list under an acceptance heading (`Acceptance`, `인수 조건`, `완료 조건`, `확인 방법`).
   Fix the base to `HEAD` and print it with the branch name. Refuse a base branch without an
   upstream. Fetch the remote of the upstream, then refuse a base behind its upstream (the
   person's checkout never moves) or one that Git cannot compare with it (for example, the
   upstream branch was deleted), a remote without exactly one push URL
   (`git remote get-url --push --all`), and a worktree path that exists without a record. These
   refusals come before any write and any AI run.
   Add the worktree `<repo>-worktrees/<ID>`, next to the repository and outside `.git`, on the
   branch `agentctl/<id>`. Set the ticket `state` to `started`. Each step skips work that is
   done.
2. **implement.** The worktree must be ours: the same Git common dir as the repository, and
   `HEAD` on the branch. Run `claude -p` in the worktree. It must commit, and its last message
   must hold a JSON object with evidence for each criterion (`{"A1": "...", ...}`); the engine
   takes the first `{` from which an object with `A1` parses. It refuses missing evidence,
   uncommitted changes, and a `HEAD` that is not a new commit on top of base. A fix run that
   leaves `HEAD` at the recorded `head` blocks with "the fix made no commit" and the end of the
   answer, and sets phase `check`: if the failure was flaky, `run` checks that commit again.
3. **check.** Read `.agentctl.json` from the **base commit**, not the worktree. Run each
   command with `sh -c` in the worktree. Only exit codes count. Each command has a time limit.
4. **review.** Run `codex exec -s read-only` with the engine's own `CODEX_HOME`
   (`.git/agentctl/codex`), which links only to the user's login, so the reviewer follows the
   repository's `AGENTS.md` and the engine's prompt, never the user's personal one. The answer
   is `PASS` alone, or `CHANGES` and at least one finding. A finding is a list item: `-`, `*`,
   or a number with `.` or `)`. Any other answer, `PASS` with a list item included, is not a
   pass; a plain sentence after `PASS` is. If `HEAD` or `git status` changes during the review,
   the review does not count.
5. **fix.** A refusal, a failed check or `CHANGES` sends the reason to the implementer. After
   3 fixes the next failure sets `blocked` and shows the last reason.
6. **ready.** Only when check and review passed on the current `HEAD`, and the worktree is
   usable (below). The engine writes
   `<ID>.pr-title.txt` and `<ID>.pr-body.md` next to the record. If `HEAD` changes after ready, `status`
   says so and `run` checks and reviews again.
7. **pr.** Only from a live ready. One repository for everything: the one push URL of the
   upstream remote (step 1), read again here. The push goes to it, and every `gh` call names it
   (`gh repo view <url>`, `-R <url>` elsewhere). If the repository is not `PRIVATE`, block
   unless `.agentctl.json` at the base has `"public": true`: the title and evidence can hold
   private text. Push exactly `<head>:refs/heads/<branch>`, under the supervisor with
   `check_seconds`; never force, never `--no-verify`. A refused push blocks with its output.
   Find the open PR with `--head <branch> --base <base branch>` that is not from a fork
   (`isCrossRepository` false), or `gh pr create` with the draft files. Read back that the PR
   head is `head` before the engine refreshes the body of an open PR.
8. **ci.** Every `poll_seconds`, up to `ci_seconds`, one read of the PR and its checks
   (`gh pr view --json state,headRefOid,mergeable,baseRefName,statusCheckRollup`) and of the
   workflow runs of its head (`gh run list --commit --limit 100`; 100 runs are an error, "too
   many runs to judge", never a pass). A check passes with `SUCCESS`, `NEUTRAL`
   or `SKIPPED`; it is pending while its status is not `COMPLETED` or its state is `PENDING`
   or `EXPECTED`; anything else fails. A run that has not completed is a pending check, so a
   late job holds the merge. A run that completed without `success`, `neutral` or `skipped`
   is a failed check, also without a check of its own (`startup_failure`, a superseded
   `cancelled` run). All passed: phase `merge`, print the link, exit 0. A failure goes
   to the implementer as a fix, with the failed names and the tail of
   `gh run view --log-failed` (3,000 characters); then check, review and push again to the
   same PR. A PR that is not open, has another base or another head goes to phase merge, which
   judges it (step 9): no check is judged and no fix runs. A failure without a log (`gh run
   view` gives nothing, the job never started) and no checks within 120 s (unless
   `"ci": false`) block without a fix. An error of `gh run view` is tried again in the wait
   loop, 3 times for the same failure, then the run blocks with it; the implementer never gets
   a partial log. A `gh` error while it waits
   (network, 5xx) is tried again; at `ci_seconds` the run blocks with it.
9. **merge, close.** `run` and `status` read the PR as in step 8. Open at another head:
   `blocked`; bring that commit into the worktree, then `retry` (see the command list). Open
   on another base: `blocked`, with both names. Open with checks no longer green: `run` waits
   `poll_seconds` and goes back to phase `ci`, `status` says so in the note. Open: `waiting for merge`, with a note when it conflicts. Closed: `blocked`.
   **Auto-merge.** Only `run`, and only with `"auto_merge"`: a PR that is open at `head`, on the
   recorded base, with all checks passed and `mergeable` `MERGEABLE`, gets
   `gh pr merge <number> --<way> --match-head-commit <head>` (`-R <url>`, no `--delete-branch`).
   A conflict: no merge, `waiting for merge` with the note. `mergeable` `UNKNOWN` (GitHub is
   still computing it): read again every `poll_seconds`, then `blocked` at `ci_seconds`. After
   the command, the engine reads the PR again; its state decides, not the exit code. Merged at
   `head`: close, below. Still open: `blocked` with the answer of `gh`; `run` tries again. After a
   kill, `run` reads the PR again, so a merged PR is closed and never merged twice.
   Just before `gh pr merge` the engine reads the ticket again: when it cannot be read, is
   `completed` or `canceled`, or its acceptance items changed since start, no merge and
   `blocked`; set the ticket back, then `run` merges.
   A branch that requires a merge queue is not supported: `gh pr merge` only adds the PR to the
   queue, so the engine stops at `blocked`, and a `run` after the merge closes.
   Merged at another commit than `head`, or into another base branch: `blocked`, nothing
   closed. Merged at `head`: read the ticket; set its `state` to `completed`, but leave the file
   as it is (and say so on stderr) when a person canceled it or changed its acceptance items;
   new items go in a new ticket.
   Remove the worktree only when it is ours, its `HEAD` is `head` and it is clean (never
   `--force`); ignored files, such as build output, go with it. Delete the local branch with
   `git branch -D` only while its tip is `head` (a squash merge makes `branch -d` refuse; Git
   refuses while a worktree uses the branch). Phase `done`. The record and the remote branch
   stay. Each step is safe to repeat after a kill.

**Usable worktree.** Ours (step 2), clean (`git status` empty, untracked files included), and
`HEAD` a new commit on top of base. The engine checks this before and after the checks and
before the review; after the checks, `HEAD` must also be unchanged. Otherwise the run is
`blocked` with the reason, and the engine cleans or resets nothing. Checks that leave build
output not in `.gitignore` block with the file names. A clean new commit on top, for example a
person's fix, goes through check and review again.

**Resume.** `run` reads the ticket again. It refuses a ticket path that is not the record's,
stops at a `completed` or `canceled` ticket (and never sets it back to `started`), and blocks
when the acceptance items changed since start; `retry` is the way on.

## Record

One JSON file per ticket: `<git common dir>/agentctl/<ID>.json`, written to a new temporary
file (never an existing one) and renamed. The ticket is written the same way and keeps its
permissions. `<ID>.lock`
stops a second `run` of the same ticket. Each supervisor holds a copy of the lock as its stdin,
so a killed engine keeps the lock until its AI is stopped; the AI gets `/dev/null` as stdin.

| Field | Meaning |
| --- | --- |
| `ticket`, `ticket_path`, `repo`, `worktree`, `branch`, `base` | fixed at start |
| `criteria` | acceptance items as `A1..An` |
| `phase` | `start`, `implement`, `check`, `review`, `ready`, `pr`, `ci`, `merge` or `done` |
| `blocked` | reason, or null; `run` retries a blocked phase unless the fix limit is reached |
| `fixes` | fixes used, at most 3 |
| `feedback` | the reason sent to the next implement run |
| `head` | the commit that check and review apply to |
| `evidence` | the implementer's evidence for `head` |
| `check`, `review` | `{head, passed, ...}`; valid only while `head` is `HEAD` |
| `remote`, `base_branch` | the upstream of the base branch at start |
| `pr`, `ci` | `{number, url}`; `{head, passed, checks}` of the last poll, each check `{name, verdict, link}` |
| `ai_runs` | one entry per AI run: `role`, `models`, `tokens` (null if unknown), `seconds`, `done`, `exit`, `stopped` (null; an older engine wrote its token or time limit here) |

## Configuration

Engine file: `$AGENTCTL_ENGINE_CONFIG`, else `~/.config/agentctl/engine.json`. A missing file
or field takes the default. Other fields have no effect. This includes `max_ticket_tokens`,
and `max_tokens` and `max_seconds` of `implementer` and `reviewer`, which older versions read.

```json
{"tickets": "~/tickets", "gh": "gh", "ci_seconds": 3600, "poll_seconds": 15,
 "implementer": {"command": "claude", "model": "claude-opus-5-5"},
 "reviewer": {"command": "codex", "model": "gpt-6.3-astra"}}
```

Repository file `.agentctl.json`, read at the base commit: `{"checks": ["cargo test"],
"check_seconds": 600, "public": false, "ci": true}`. Without it the check step is blocked.
`"auto_merge": "squash"`, `"merge"` or `"rebase"` lets `run` merge (step 9); without it a person
merges. Another value, or `"auto_merge"` with `"ci": false` (no passed CI to merge on), is an
error before any write and any AI run.

## Failure

- An AI answer counts only when the exit code is 0 and the CLI's normal end event arrived
  (claude: `result` with `is_error` false; codex: `turn.completed`). Otherwise, for example
  on an auth error or a usage limit, the run is `blocked` with the start of the error, no fix
  is used, and `run` tries the same phase again.
- An AI run has no token limit and no time limit. The record keeps the tokens and the seconds
  of each run, but they never stop a run. Tokens count cache reads and writes. Without a codex
  session file the tokens are unknown (null). A run that an older engine blocked at a token or
  time limit goes on with `run` or `retry`.
- Each child runs under a small `perl` supervisor in its own process group. A `CHLD` handler
  wakes the supervisor when the child ends, so a short call such as `gh` does not wait for the
  next poll (0.2 s). The supervisor
  stops the group on Ctrl+C, on `TERM`, and when the engine dies. A stop first collects the
  live descendants by parent PID (`ps`), so it also stops those in other process groups.
  Limit: after a normal end, an orphan that made its own session has no parent link left, and
  the engine cannot find it. The engine does not wait for such an orphan: when the supervisor
  ends, the engine reads the output up to its end or a quiet tick, for at most 1 s more, even
  if the orphan keeps writing to its stdout. A time limit applies only while the command runs.
- `gh` runs under the same supervisor with a time limit of 120 s. Its error text goes into the
  reason. A `gh` error is an error, never an empty answer.
- A killed engine leaves the record at the last finished step. `run` starts that step again.

Not done: several tickets at once.
