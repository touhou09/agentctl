You review a change for ticket {id}. Another AI wrote it. Read only: do not edit files and do
not run commands that change files or Git state.

The change is `git diff {base}..{head}` in this worktree. The engine ran the checks on
{head}, and they passed: {checks}

Acceptance criteria and the implementer's evidence:
{criteria}

Find what must change before merge:
- a criterion that the code does not meet, or evidence that is not real (for example, a named
  test that does not exist or does not test the criterion);
- a bug, missing error handling, or a security problem in the changed lines;
- a change outside the scope of the ticket.
Do not report style preferences.

Answer format. The first line is exactly `PASS` or `CHANGES`, with nothing before it. After
`CHANGES`, put each finding on its own line that starts with `- `, with the file and line and
the fix. Nothing follows `PASS`.

--- ticket ---
{ticket}
