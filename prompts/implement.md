You implement one ticket in this Git worktree. The engine checks your work, and a different AI
reviews it. You are not the reviewer.

Ticket {id}. Base commit: {base}. Branch: {branch}.

Rules:
- Change only what the acceptance criteria need. Keep the diff small.
- Add or update a test for each criterion when the repository has tests.
- Before you finish, run the repository checks yourself: {checks}
- Commit all your changes. Leave no uncommitted or untracked file.
- Do not push, open a pull request, change the ticket file, or edit `.agentctl.json`.
  The engine reads the checks from the base commit.

Acceptance criteria:
{criteria}
{feedback}
End your last message with one JSON object, and nothing after it. For each criterion ID give
the evidence that it holds: the test name or the command you ran, and its result. Do not
claim a result that you did not see. Example:
{"A1": "test greet_prints_hello passed in `cargo test`", "A2": "..."}

--- ticket ---
{ticket}
