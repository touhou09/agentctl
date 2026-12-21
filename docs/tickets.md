# Ticket commands

`agentctl ticket` reads a folder of Markdown tickets for a local operator. One file is one ticket. The folder stays the authority: `agentctl` stores nothing about a ticket.

A command does one ticket read in one process call, without a model. A result is JSON: one line for each ticket of a `get`, and one line for each other command. A result has a [limit on its size](#result-size), and a list shows 50 rows unless the caller asks for more, so a caller does not read every ticket.

## Scope

- The commands only read. They make no file, no folder and no lock file, and they change no file. Use the tool that writes the folder today to make or change a ticket.
- The owner's configuration file names the folder. A request cannot name another folder.
- A command does not use a symbolic link in the folder. A linked project or ticket is not there for the command.
- This check and the read of a file are two steps. A program that changes the folder between them can lead a command to another file, or make it wait at a pipe without an end. The commands are for a folder that only trusted programs can write.
- The configuration does not stop a process of the same OS user that sets `AGENTCTL_CONFIG` or `HOME`: that process chooses the configuration file, and it can also read the files directly. Give an agent that must not read tickets no access to the folder.
- The commands are local operator commands. The MCP server does not list or call them, and the fixture commands do not read the folder.
- They are not effects of the [Workflow Engine](m0-architecture.md#components). The engine reads and writes no ticket.

## Configuration

`agentctl` reads the file that `AGENTCTL_CONFIG` names. Without that variable it reads `$HOME/.config/agentctl/config.json`.

```json
{"tickets": {"root": "/absolute/path/to/tickets"}}
```

| Field | Meaning |
| --- | --- |
| `tickets.root` | An existing absolute folder. Required. |

Another field in `tickets` is an error, so a wrong name does not silently change nothing. Keep the file outside the repositories that workers edit.

## Folder format

```text
<root>/
  demo/              project "demo"
    DEMO-1.md        ticket DEMO-1
    DEMO-2.md
    index.md         another name is not a ticket
```

A project is a folder whose name starts with a letter or a digit and has only ASCII letters, digits, `-` and `_`. A ticket is a file `<FOLDER NAME IN CAPITALS>-<n>.md` directly in it.

- A symbolic link is not a project and not a ticket.
- A name counts as it is written. `demo-1.md` is not the ticket `DEMO-1`, also on a volume that ignores case. A project is named by the exact name of its folder.
- Two folders whose names differ only in case would share IDs, so each command for that key refuses them. `children` reads every project, so it refuses them for each parent. `projects` lists both.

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
- A file is UTF-8 text. A line ends with a line feed, with a carriage return and a line feed, or with a carriage return alone. A result gives each of them as a line feed.
- The body before `## Comments` is the description. The first line that holds only this heading starts the comments. A line inside fenced code is text, so an example of a ticket in a description stays in the description.
- Fenced code starts with a line of at least three `` ` `` or `~`, after at most three spaces or a list marker. It ends with a line of at least as many of the same mark and nothing after them, or with the list item that holds it. Fenced code without such an end runs to the end of the body, and a heading after it is not found. For this rule, a list item ends at the next line with less indent that is a line of marks, a `## Comments` heading in a body, or a `### <time>` heading in the comments. Other text with less indent does not end it. A Markdown renderer ends the item at that text, so it can show the lines after it in another way than `comments` counts them.
- A comment is a `### <time>` heading and the text under it. `<time>` is a UTC time with seconds, in the form `2026-11-03T12:00:00Z`. Another heading inside a comment is text, also a heading with a date alone, and so is a heading inside fenced code.
- A value is JSON in double quotes, text in single quotes, a plain word, a number, or a block list of `- ` lines. A number is digits with an optional `-`, fraction and exponent: `7`, `01.5` and `1e-7` are numbers, and `1.` and `+1` are words. This is what the writers of the folder and Obsidian write. A file with another form, for example a multi-line `|` value, stops the command with the path and the fault. The commands never guess a value.
- The format follows the Markdown adapter in the local `agent-skills` catalog, in its version of December 2026, so a caller gets the same tickets from both tools within the differences of the next line. The comparison with the adapter is not a part of this repository. An earlier version of that adapter has no rule for fenced code.
- Known differences from that adapter: It takes digits outside ASCII, such as full-width digits, in a number, in a list marker and in the number of a ticket file. It takes the four separator characters U+001C to U+001F at the ends of a value as white space. It reads a whole number of more than 64 bits, and a decimal number that is too large for JSON, such as `1e400`, as a number. For the commands, each of these values is text, a list marker and the name of a ticket file have ASCII digits, and the separator characters are a part of the value. The board move of the adapter can write a state with another name than the seven states, and a ticket with such a state stops a command with `invalid_ticket`. The adapter removes the indent of the first line of a description and of a thread. `get` keeps it, because the indent can make that line code.

## Commands

| Command | Result |
| --- | --- |
| `ticket projects` | `{"type":"ticket_projects","projects":[...]}` |
| `ticket list <project> [--state <state>]... [--label <label>]... [--since <time>] [--limit <1-500>]` | `ticket_list` with `states` (count per state for the whole project), `matched` (tickets after the filters), `columns` and `rows` |
| `ticket children <id> [--limit <1-500>]` | `ticket_list` of the tickets whose `parent` is `<id>`, from every project |
| `ticket get <id>... [--meta] [--comments]` | One `ticket` line per ID: `meta` (the frontmatter), `comments` (the number of `### <time>` headings) and `description`. `--meta` omits the description. `--comments` adds `thread`, the text under the `## Comments` heading, or `null` without that heading. |

- `list` and `children` show the 50 most recently created matches, oldest first. `--limit` changes the number. `matched` tells whether rows are missing. Tickets with one creation time are in the order of their numbers.
- `--state` and `--label` can come more than once. A ticket matches when it has one of the states and each of the labels. A label is compared as text: a label that the file holds as a number, such as `2026` without quotes, matches no filter.
- `--since` takes a UTC time in the form `2026-01-31T00:00:00Z`, or a date in the form `2026-01-31`. It selects the tickets that were created at that time or later. A date that the calendar does not have, such as `2026-02-30`, is refused. The writers of the folder write `created_at` in the first form, and the commands compare it as text. A `created_at` in another form is therefore not in the order of the times.
- A `parent` is one link, `"[[DEMO-1]]"`, the ID alone, or a list of one of them.
- `description` and `thread` come without the blank lines before them and without the white space after them. The indent of their first line stays.
- If a file has one field twice, `meta` and the rows show the later value.

### Result size

| Part of a result | Limit |
| --- | --- |
| Rows of a list | 50, or `--limit`, at most 500 |
| Title in a row | 200 characters, then `…` |
| `description` | The first 64 KiB |
| `thread` | The last 64 KiB, where the newest comment is |
| `meta` | None of its own. It is the frontmatter of the file. |
| The whole result | 1 MiB (1,048,576 bytes), with the line ends. A larger result is refused with `too_large`, and `get` stops at the first ticket that does not fit. One ticket with both texts at their limits is smaller, unless its frontmatter is very large. `get` cannot show a ticket whose `meta` is larger than the limit as JSON. |

A `ticket` line with a shortened text also has `cut`, the names of the shortened fields, and `file`, the path of the ticket file with the whole text. A shortened text can start or end inside a line or inside fenced code. These are limits of the output: a command reads each ticket file that it needs whole, and `list` and `children` read each ticket of the projects that they search.

### Errors

A refused command prints nothing on standard output. It prints one JSON object on standard error and exits with status 2.

| `code` | Cause |
| --- | --- |
| `invalid_usage` | An argument is missing, unknown or outside its form, or it is not Unicode text. The message does not repeat the argument. A command that is not one of the four, such as a write, gets this answer before the configuration is read. |
| `not_configured` | No usable configuration file, a field in `tickets` other than `root`, or `tickets.root` is not an existing absolute folder |
| `not_found` | No such project folder or ticket |
| `invalid_ticket` | A ticket file cannot be read, is not UTF-8 text, or its text is not a ticket. The message names the file and the fault. One such file stops a `list` of its project and each `children`. |
| `too_large` | The result is larger than 1 MiB. Ask for fewer tickets, for `--meta`, or for a smaller `--limit`. |
| `conflict` | Two project folders share one key |
| `io_error` | The folder or a project folder cannot be listed |

## Reads while another tool writes

A read takes no lock, so it does not wait for a writer and does not block one.

- A tool that puts a new file in the place of a ticket, as the adapter does, gives a reader the old text or the new text.
- A program that writes into the file itself, as an editor can, shows a part of the text for a moment. A command that reads in that moment fails with `invalid_ticket` or gives the part. Run it again.
- A `list` reads the tickets one after the other. A ticket that changes during the command is in the result with its old values or with its new values. A ticket that goes away between the listing of the folder and its read stops the command with `invalid_ticket`.

## Scenarios

Each scenario has an automated assertion that runs the built binary against a throwaway folder with synthetic tickets (`tests/ticket_interface.rs`).

| ID and kind | Then | Assertion |
| --- | --- | --- |
| T1, happy | `projects`, `list`, `children` and `get` give the documented JSON for the tickets of the folder. `--meta` omits the description, and `--comments` adds the thread. | `seeded_tickets_are_read_in_the_documented_json` |
| T2, negative | `create`, `label`, `comment` and `move` are no commands: each gives `invalid_usage`. After each of them, after each read and after a refused read, the folder holds the same files with the same bytes. No lock file and no new folder appear. | `no_command_writes` |
| T3, negative | An argument outside the documented form gives `invalid_usage` with one fixed message, also a date that the calendar does not have. An argument that is not Unicode text gives `invalid_usage`. An unknown ID or project gives `not_found` with its fixed message. | `arguments_outside_the_documented_shape_are_refused` |
| T4, negative | A missing configuration, a configuration that is not JSON, an incomplete configuration and a configuration with another field in `tickets` give `not_configured`. With a configuration that has the field `write`, `move` still gives `invalid_usage`. Without `AGENTCTL_CONFIG`, the file in `$HOME` is read. | `a_missing_or_incomplete_configuration_is_refused` |
| T5, boundary | 60 tickets give 50 rows and `matched: 60`. Filters, `--since` and `--limit` select the documented rows. Two tickets with one creation time are in the order of their numbers. A title of 500 characters gives 200 characters and `…`. 51 children give 50 rows. | `a_list_is_bounded_and_filtered` |
| T6, boundary | A file in the form that Obsidian writes is read: plain words, single quotes, a block list, a number, `true`, an empty value and a value with a colon | `obsidian_style_frontmatter_is_read` |
| T7, recovery | A file that is not a ticket, or that cannot be read, gives `invalid_ticket` with its name and fault, for `get` and for `list`. Another ticket is still readable. Labels that are one word, or that are not text, are read as they are, and `--label` does not select a label that is a number. After the correction the `list` works. | `an_unreadable_ticket_stops_the_command_and_names_the_file` |
| T8, regression | The MCP server lists its two fixture tools and refuses a ticket tool. A fixture command prints nothing of a ticket. The help text names each ticket command and no command that writes. | `the_fixture_and_mcp_entry_points_stay_without_ticket_access` |
| T9, negative | A linked folder and a linked file give `not_found`, and `projects`, `list` and `children` do not show them. A file with the name of a ticket in another case gives `not_found`. A folder whose name starts with `_` is not a project, and its name is refused. A file whose number has full-width digits is not a ticket. No file changes, inside or outside the folder. Two folders with one key are refused by each command for the key and by `children`: this part needs a volume that keeps case, and it does not run on another volume. | `links_and_names_in_another_case_are_outside_the_store` |
| T10, boundary | A description and a thread of 90 kB each give at most 64 KiB each, cut between characters, with `cut` and `file`. The thread keeps its newest comment. A short ticket has no `cut`, and its whole line is the documented JSON. | `a_long_text_is_cut_and_marked` |
| T11, boundary | A file with Windows line ends, a parent as a list of one link, decimal numbers and a subheading in a comment are read. The texts of the result have line feeds only. A carriage return alone between two items of a block list gives two items. `children` finds a child in another project and takes a limit. | `other_forms_of_a_shared_folder_are_read` |
| T12, boundary | Ten tickets of 60 kB give ten lines. Twenty give `too_large` and no output, and twenty with `--meta` give twenty lines. An output of exactly 1 MiB with its line end is printed, and one more byte gives `too_large`. Twenty tickets and an ID without a ticket give `too_large`, so `get` stops at the ticket that does not fit. | `a_result_over_the_limit_is_refused` |
| T13, boundary | A `## Comments` line and a `### <time>` line inside fenced code are text for `get`: the first stays in the description, and the second is not counted. A line of marks after four spaces starts no fenced code. Fenced code without an end hides the comment after it. The indent of the first line of a description and of a thread stays. | `a_heading_inside_fenced_code_stays_in_the_description` |

Four unit tests in `src/ticket.rs` cover rules line by line: `two_folders_with_one_key_are_refused`, `a_time_bound_has_the_form_of_the_folder_format`, `a_heading_inside_fenced_code_is_text` (the fence rule and the count of comments) and `a_plain_number_has_one_of_the_documented_forms`.

No test covers these sentences of this document: a folder that changes between the check and the read, the limit of the whole result for `projects`, `list` and `children`, a folder that cannot be listed, a file with one field twice, each sentence of [Reads while another tool writes](#reads-while-another-tool-writes), and each sentence about the adapter. The author compared the reads, the fence rule and the number rule with the adapter on a copy of a folder in use and on generated texts. These comparisons are not a part of this repository.
