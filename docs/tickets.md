# Ticket commands

`agentctl ticket` reads and writes a folder of Markdown tickets for a local operator. One file is one ticket. The folder stays the authority: `agentctl` stores nothing about a ticket.

The commands replace a model-driven ticket procedure with one process call. Each result is one bounded JSON line, so a caller reads a few hundred bytes instead of every ticket.

## Scope

- The owner's configuration file names the folder and allows writes. A request cannot name another folder.
- The commands are local operator commands. The MCP server does not list or call them, and the fixture commands do not read the folder.
- They are not effects of the [Workflow Engine](m0-architecture.md#components). The engine still writes no ticket.

## Configuration

`agentctl` reads the file that `AGENTCTL_CONFIG` names. Without that variable it reads `$HOME/.config/agentctl/config.json`.

```json
{"tickets": {"root": "/absolute/path/to/tickets", "write": true}}
```

| Field | Meaning |
| --- | --- |
| `tickets.root` | An existing absolute folder. Required. |
| `tickets.write` | `true` allows `create`, `label`, `comment` and `move`. The default is `false`. |

Another field in `tickets` is an error, so a wrong name does not silently leave writes off or on. Keep the file outside the repositories that workers edit.

## Folder format

```text
<root>/
  demo/              project "demo"
    DEMO-1.md        ticket DEMO-1
    DEMO-2.md
    index.md         another name is not a ticket
```

A project is a folder whose name has letters, digits, `-` and `_`. A ticket is a file `<FOLDER NAME IN CAPITALS>-<n>.md` directly in it. Two folders whose names differ only in case would share IDs, so every command refuses them.

```markdown
---
id: "DEMO-2"
title: "Reject an expired token"
state: "started"
labels: ["auth"]
parent: "[[DEMO-1]]"
created_at: "2026-11-03T10:00:00Z"
updated_at: "2026-11-03T12:00:00Z"
---
## Done when
- [ ] an expired token gets 401

## Comments

### 2026-11-03T12:00:00Z

PR opened: example/app#12
```

- `state` is `triage`, `backlog`, `todo`, `started`, `review`, `completed` or `canceled`.
- The body before `## Comments` is the description.
- A value is JSON in double quotes, text in single quotes, a plain word, or a block list of `- ` lines. This is what the commands and Obsidian write. A file with another form, for example a multi-line `|` value, stops the command with the path and the fault. The commands never guess a value.
- The format and the lock are those of the Markdown adapter in the local `agent-skills` catalog, so both tools can use one folder.

## Commands

| Command | Result |
| --- | --- |
| `ticket projects` | `{"type":"ticket_projects","projects":[...]}` |
| `ticket list <project> [--state <state>]... [--label <label>]... [--since <time>] [--limit <1-500>]` | `ticket_list` with `states` (count per state for the whole project), `matched` (tickets after the filters), `columns` and `rows` |
| `ticket children <id>` | `ticket_list` of the tickets whose `parent` is `<id>`, from every project |
| `ticket get <id>... [--meta] [--comments]` | One `ticket` line per ID: `meta` (the frontmatter), `comments` (their number) and `description`. `--meta` omits the description. `--comments` adds `thread`. |
| `ticket create <project> --title <title> --body-file <path\|-> [--label <label>]... [--parent <id>] [--related <id>]` | `{"type":"ticket_created","id":"DEMO-3"}`. The ticket starts in `backlog`. |
| `ticket label <id> --add <label>...` | `ticket_labeled` with the resulting `labels` |
| `ticket comment <id> --body-file <path\|->` | `ticket_commented` |
| `ticket move <id> <started\|review\|completed\|canceled>` | `ticket_moved` with the resulting `state` and `unchanged` |

- `--body-file -` reads standard input. A body is UTF-8 text of at most 1 MiB.
- A list shows the 50 most recently created matches, oldest first. `--limit` changes the number. `matched` tells whether rows are missing. Tickets with one creation time are in the order of their numbers.
- A ticket never moves back, and a closed ticket stays closed. `review` can follow `started`. Such a command succeeds with `unchanged: true` and writes nothing.
- A write changes only the lines of the fields it sets, and `updated_at`. Every other line of the file stays as it was, in its place.

### Errors

A refused command prints nothing on standard output. It prints one JSON object on standard error and exits with status 2.

| `code` | Cause |
| --- | --- |
| `invalid_usage` | An argument is missing, unknown or outside its form. The message does not repeat the argument. |
| `not_configured` | No usable configuration file, or `tickets.root` is not an existing absolute folder |
| `not_permitted` | A write without `tickets.write`. The command stops before it reads its arguments. |
| `not_found` | No such project folder or ticket |
| `invalid_ticket` | A ticket file is not readable. The message names the file and the fault. |
| `conflict` | The ticket changed while it was written, or two project folders share one key. Nothing was written. |
| `guard_unavailable` | The folder cannot keep the replaced file under a second name. Nothing was written. |
| `io_error` | The folder is not accessible |

## Write guard

Two kinds of writer can change a ticket at the same time.

| Writer | Protection |
| --- | --- |
| Another `agentctl` process, or the Markdown adapter of the catalog | An exclusive lock on `<root>/.tracker.lock`. A new ticket is linked into place, and a link never replaces a file, so two writers never get the same number. |
| An editor such as Obsidian, which takes no lock | The steps below |

1. Read the ticket under the lock and compute the new text.
2. Write the new text to a new file in the same folder.
3. Give the file that is in place a second name. This is a hard link, so both names are one file.
4. Rename the new file over the ticket. This is one step for a reader.
5. Read the second name. If it holds the bytes of step 1, remove it. If it does not, an editor changed the ticket: rename it back over the ticket and fail with `conflict`.

An editor that writes into the file also writes into the second name, so step 5 sees an edit at every moment up to that step. A folder that cannot make the hard link gives `guard_unavailable` and no write.

Limits:

- A writer that puts another file in place between step 3 and step 4 is not seen, and its version is lost. Obsidian writes into the file. A tool that replaces the file and takes no lock has this window.
- An edit after step 5 is a later edit. An editor that still holds the old text can then write over the new ticket. Read the ticket again to confirm a write that matters.
- The lock orders only the writers that take it. Do not delete `.tracker.lock` while a command runs.

An earlier version exchanged the two files with `renamex_np(RENAME_SWAP)`. In a fault-injection run without the lock, eight processes that exchanged one pair of files stopped in the macOS kernel and did not react to a kill signal. The guard therefore uses only `link` and `rename`.

## Scenarios

Each scenario has an automated assertion. T1–T9 run the built binary against a throwaway folder (`tests/ticket_interface.rs`). T10–T12 need an edit at a point that no entry point can reach, so they are unit tests (`src/ticket.rs`).

| ID and kind | Then | Assertion |
| --- | --- | --- |
| T1, happy | Create, label, comment, move, get, list and children give the documented JSON, and the files have the documented text | `a_ticket_goes_through_its_whole_life_in_the_documented_file_format` |
| T2, negative | Without `tickets.write`, each write gives `not_permitted` and no file changes | `writes_need_the_owner_grant_and_leave_the_store_unchanged` |
| T3, negative | An argument outside the documented form gives `invalid_usage` without the argument in the message, and an unknown ID gives `not_found` | `arguments_outside_the_documented_shape_are_refused` |
| T4, negative | A missing, unreadable or incomplete configuration gives `not_configured` | `a_missing_or_incomplete_configuration_is_refused` |
| T5, boundary | 60 tickets give 50 rows and `matched: 60`. Filters, `--since` and `--limit` select the documented rows. | `a_list_is_bounded_and_filtered` |
| T6, boundary | A file in the form that Obsidian writes is read, and a write changes only the lines of its fields | `obsidian_style_frontmatter_is_read_and_every_other_line_is_kept` |
| T7, recovery | An unreadable file gives `invalid_ticket` with its name and fault. Another ticket is still readable. After the correction the list works. | `an_unreadable_ticket_stops_the_command_and_names_the_file` |
| T8, recovery | Eight concurrent processes create eight different IDs, and eight concurrent comments and labels are all in the file | `concurrent_writers_lose_nothing` |
| T9, regression | The MCP server lists its two fixture tools and refuses a ticket tool | `the_fixture_and_mcp_entry_points_stay_without_ticket_access` |
| T10, regression | An edit between read and write gives `conflict`, and the edit stays. This holds for an edit that is written into the file and for a file that is put in place. | `an_edit_between_read_and_write_blocks_the_write_and_is_kept` |
| T11, regression | An edit that is written into the file after step 3 gives `conflict`, and the edit stays | `an_edit_written_into_the_file_in_the_last_step_blocks_the_write_and_is_kept` |
| T12, negative | Without the second name the command gives `guard_unavailable`, and the ticket is unchanged | `an_unavailable_guard_blocks_the_write` |

Four more unit tests cover rules without a scenario of their own: `a_ticket_never_moves_back` (every state with every target), `a_change_that_writes_nothing_leaves_the_file_and_its_time`, `two_folders_with_one_key_are_refused` and `times_are_utc_calendar_dates`.
