# Engine, stage 1: one command takes a ticket to just before the PR

```text
agentctl run <ticket>      start or resume; stops at ready or blocked
agentctl status <ticket>   prints the record and the live state; changes nothing
```

`<ticket>` is the path of a Markdown ticket, or an ID that the engine finds as
`<tickets>/<project>/<ID>.md`. Run the command inside the Git repository of the work.

## Steps

```text
start -> implement (AI) -> check (engine) -> review (other AI, read-only) -> ready
              ^________ check fails / review CHANGES / output refused (3 fixes) ___|
```

1. **start.** Read the ticket. Refuse a `completed` or `canceled` ticket and a ticket without
   a list under an acceptance heading (`Acceptance`, `인수 조건`, `완료 조건`, `확인 방법`).
   Fix the base to `HEAD` and print it with the branch name. Refuse a base behind its existing
   upstream ref (the engine does not fetch). Add the worktree `<repo>-worktrees/<ID>`, next to
   the repository and outside `.git`, on the branch `agentctl/<id>`. Set the ticket `state` to
   `started`. Each step skips work that is done.
2. **implement.** Run `claude -p` in the worktree. It must commit, and its last message must
   hold a JSON object with evidence for each criterion (`{"A1": "...", ...}`). The engine
   refuses missing evidence, uncommitted changes, and a `HEAD` that does not descend from base.
3. **check.** Read `.agentctl.json` from the **base commit**, not the worktree. Run each
   command with `sh -c` in the worktree. Only exit codes count. Each command has a time limit.
4. **review.** Run `codex exec -s read-only`. The first line of the answer is `PASS` or
   `CHANGES`; `CHANGES` has at least one `- ` finding. Any other answer is not a pass. If
   `HEAD` or `git status` changes during the review, the review does not count.
5. **fix.** A refusal, a failed check or `CHANGES` sends the reason to the implementer. After
   3 fixes the next failure sets `blocked` and shows the last reason.
6. **ready.** Only when check and review passed on the current `HEAD`. The engine writes
   `<ID>.pr-title.txt` and `<ID>.pr-body.md` next to the record. If `HEAD` changes after ready, `status`
   says so and `run` checks and reviews again.

## Record

One JSON file per ticket: `<git common dir>/agentctl/<ID>.json`, written to a temporary file
and renamed. `<ID>.lock` stops a second `run` of the same ticket; the lock ends with the process.

| Field | Meaning |
| --- | --- |
| `ticket`, `ticket_path`, `repo`, `worktree`, `branch`, `base` | fixed at start |
| `criteria` | acceptance items as `A1..An` |
| `phase` | `start`, `implement`, `check`, `review` or `ready` |
| `blocked` | reason, or null; `run` retries a blocked phase unless the fix limit is reached |
| `fixes` | fixes used, at most 3 |
| `feedback` | the reason sent to the next implement run |
| `head` | the commit that check and review apply to |
| `evidence` | the implementer's evidence for `head` |
| `check`, `review` | `{head, passed, ...}`; valid only while `head` is `HEAD` |
| `ai_runs` | one entry per AI run: `role`, `models`, `tokens`, `seconds`, `exit`, `stopped` |

## Configuration

Engine file: `$AGENTCTL_ENGINE_CONFIG`, else `~/.config/agentctl/engine.json`. A missing file
or field takes the default.

```json
{"tickets": "~/tickets", "max_ticket_tokens": 6000000,
 "implementer": {"command": "claude", "model": "claude-opus-5-5", "max_tokens": 3000000, "max_seconds": 1800},
 "reviewer": {"command": "codex", "model": "gpt-6.3-astra", "max_tokens": 1000000, "max_seconds": 900}}
```

Repository file `.agentctl.json`, read at the base commit: `{"checks": ["cargo test"],
"check_seconds": 600}`. Without it the check step is blocked.

## Failure

- Tokens count cache reads and writes. Over a run's limit, or the ticket's remaining budget,
  or over the time limit, the engine stops the AI's process group and sets `blocked`.
- Each child runs under a small `perl` supervisor in its own process group. The supervisor
  stops the group on Ctrl+C, on `TERM`, and when the engine dies.
- A killed engine leaves the record at the last finished step. `run` starts that step again.

Not in stage 1: push, PR, CI, close, and several tickets at once.
