# Ticket commands

`agentctl ticket` reads a folder of Markdown tickets for a local operator, and `move` changes the state of one ticket. One file is one ticket. The folder stays the authority: `agentctl` stores nothing about a ticket.

A command answers one question in one process call, without a model. `get` reads the files of its tickets, and a list reads each ticket file of the projects that it searches. A result is JSON: one line for each ticket of a `get`, and one line for each other command. A result has a [limit on its size](#result-size), and a list shows at most 50 rows unless the caller sets another limit, so a caller does not read every ticket.

## Scope

- The commands other than `move` only read. They make no file, no folder and no lock file, and they change no file. `move` writes only when the configuration allows it: see [Moves](#moves). Use the tool that writes the folder today to make a ticket, or to change its labels, its text or its comments.
- The owner's configuration file names the folder. A request cannot name another folder.
- A command does not use a symbolic link in the folder. A linked project or ticket is not there for the command.
- This check and the read of a file are two steps. A program that changes the folder between them can lead a command to another file, or make it wait at a pipe without an end. The commands are for a folder that only trusted programs can write.
- The configuration does not stop a process of the same OS user that sets `AGENTCTL_CONFIG` or `HOME`: that process chooses the configuration file, and it can also read the files directly. Give an agent that must not read tickets no access to the folder.
- The commands are local operator commands. The MCP server does not list or call them, and the fixture commands do not read the folder.
- They are not effects of the [Workflow Engine](m0-architecture.md#components). The engine reads and writes no ticket.

## Configuration

`agentctl` reads the file that `AGENTCTL_CONFIG` names. A relative path in that variable starts at the working folder. Without that variable it reads `$HOME/.config/agentctl/config.json`, if `HOME` is an absolute path. The file must be a regular file: the commands do not read another kind of file, such as a pipe, and they do not wait at one. On macOS and on Linux for x86-64 and ARM64, a command checks the kind on the file that it has open. On another system it checks the path one step before the open, so a pipe that takes the place of the file between the two steps can hold the command.

```json
{"tickets": {"root": "/absolute/path/to/tickets"}}
```

| Field | Meaning |
| --- | --- |
| `tickets.root` | An existing absolute folder. Required. |
| `tickets.write` | `true` allows `move`. Optional, `false` if it is not there. Another value than `true` or `false` is an error. The reads do not use it. |

The file has one field, `tickets`, and `tickets` has the fields `root` and `write`. Another field in one of them is an error, so a wrong name does not silently change nothing. The file is a JSON object, and so is `tickets`: a list in the place of one of them is an error, and so is a field that is there twice. Keep the file outside the repositories that workers edit.

## Folder format

```text
<root>/
  demo/              project "demo"
    DEMO-1.md        ticket DEMO-1
    DEMO-2.md
    index.md         another name is not a ticket
```

A project is a folder whose name starts with a letter or a digit and has only ASCII letters, digits, `-` and `_`. A ticket is a file `<FOLDER NAME IN CAPITALS>-<n>.md` directly in it. `<n>` has ASCII digits and is a number of at most 64 bits. The ID of a ticket is the name of its file without `.md`, so an ID has no small ASCII letter. The `id` field of the frontmatter is not compared with it: `meta` shows the field as it is.

- A symbolic link is not a project and not a ticket. A hard link is a regular file, so it is a ticket.
- A name counts as it is written. `demo-1.md` is not the ticket `DEMO-1`, also on a volume that ignores case. A project is named by the exact name of its folder.
- Two folders whose names differ only in case would share IDs, so each command for that key refuses them. `children`, `ready` and `tree` read every project, so they refuse them for each parent, each project and each root. `projects` lists both.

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
- A file is UTF-8 text without a byte order mark. A line ends with a line feed, with a carriage return and a line feed, or with a carriage return alone. A result gives each of them as a line feed.
- The body before `## Comments` is the description. The first line that holds only this heading starts the comments. A line inside fenced code is text, so an example of a ticket in a description stays in the description.
- Fenced code starts with a line of at least three `` ` `` or at least three `~`. At most three spaces come before the marks, or a list marker with at most three spaces before it. A list marker is `-`, `+` or `*`, or one to nine digits with `.` or `)`, and at least one space follows it. A line of `` ` `` with another `` ` `` after its marks starts no fenced code. Fenced code ends with a line of at least as many marks of the same kind. That line has no list marker, only white space after the marks, and at most three spaces before the marks. For fenced code that starts on the line of a list marker, the limit is three spaces more than the indent of the text of that list item. The four separator characters U+001C to U+001F count as white space there. Fenced code that starts on the line of a list marker also ends with that list item. A line of marks with less indent ends the item in this way, and the same line starts new fenced code if at most three spaces come before its marks. Fenced code that starts on a later line of a list item does not: it runs to its end line. Fenced code without such an end runs to the end of the body, and a heading after it is not found. For this rule, a list item ends at the next line with less indent that is a line of marks, a `## Comments` heading in a body, or a `### <time>` heading in the comments. Other text with less indent does not end it. A Markdown renderer ends the item at that text, so it can show the lines after it in another way than `comments` counts them.
- The `## Comments` heading starts in the first column, and only spaces and tabs follow it. A comment is a `### <time>` heading and the text under it. The heading starts in the first column, with one space before the time, and only white space follows the time. `<time>` is a UTC time with seconds, in the form `2026-11-03T12:00:00Z`. Another heading inside a comment is text, also a heading with a date alone, and so is a heading inside fenced code.
- The first line of a file is `---`, with or without white space around it. The frontmatter ends at the next `---` line that starts in the first column. Between them, a line is a field, an item of a block list, or a line with only white space. A field is `<name>: <value>`. The name starts in the first column, and its first character is not `#`, `-` or `:`. The name ends at the first colon of the line, and white space or the end of the line follows that colon. An item is `- <value>`, with or without an indent, after a field whose value is a list or is empty. Each other line stops the command, for example a line that starts with `#`.
- A value is JSON in double quotes, a JSON list or object on one line, text in single quotes, a plain word, a number, `true` or `false`, or a block list of `- ` lines. An empty value, `null` and `~` are no value, and a result shows `null`. A `- ` line after a field whose value is a list or is empty adds an item to that list, also after a list in JSON form. A number is digits with an optional `-`, fraction and exponent: `7`, `01.5` and `1e-7` are numbers, and `1.` and `+1` are words. Text in single quotes has a single quote at both ends, and `''` inside it is one quote. A value with a single quote at its start only is a plain word, and the text between the quotes is not checked. A value that is only `|` or `>` is a plain word too, and a line with an indent and text after it stops the command, also an indented `---` line. A whole number of more than 64 bits and a number that is too large for a JSON number, such as `1e400`, are text with each of their characters. This is so for a plain value and for a number in a value in JSON form: `[1e400]` gives `["1e400"]`. A number in a value in JSON form follows the rule of a plain number in each other point too, but it has no zero at its start before another digit. The other parts of such a value follow JSON: the name of a field is a text in double quotes. This is what the writers of the folder and Obsidian write. A file with another form stops the command with the path and the fault: for example a multi-line `|` value, a value with a double quote at its start only, or a value in JSON form that is not JSON, such as `[NaN]`, `[007]`, `{1: 2}`, half of a surrogate pair in a text, or lists and objects inside one another to a depth of more than 125. The block list itself counts as one level. The limit for the `level` field is 124 because `tree` puts three containers around it. A line of `get` puts two objects around a value. Both results fit a JSON reader with a limit of 128.
- The format follows the Markdown adapter in the local `agent-skills` catalog, in its version of December 2026, so a caller gets the same tickets from both tools within the differences of the next line. The comparison with the adapter is not a part of this repository. An earlier version of that adapter has no rule for fenced code.
- Known differences from that adapter: It takes digits outside ASCII, such as full-width digits, in a number, in a list marker and in the number of a ticket file. It takes the four separator characters U+001C to U+001F at the ends of a value as white space. It reads a whole number of more than 64 bits, and a decimal number that is too large for JSON, such as `1e400`, as a number. For the commands, each of these numbers is text, also in a value in JSON form, a list marker and the name of a ticket file have ASCII digits, and the separator characters are a part of the value. The board move of the adapter can write a state with another name than the seven states, and a ticket with such a state stops a command with `invalid_ticket`. The adapter removes the indent of the first line of a description and of a thread. `get` keeps it, because the indent can make that line code. A `labels` value that is one word is one label for the commands, and the adapter gives each of its characters as a label. In a value in JSON form, the adapter also takes `NaN`, `Infinity`, half of a surrogate pair and a greater depth, and each of them stops a command. The adapter finds a ticket by an ID with small letters on a volume that ignores case, and the commands refuse such an ID. The adapter reads a line that starts with `::` as a field without a name, and the commands refuse that line. The adapter takes a `---` line with spaces before it as the end of the frontmatter, and it refuses a whole number of more than 4,300 digits, which is text for the commands. The adapter reads a plain `parent` in the form of a number, such as `1E-2`, as a number and refuses the ticket. For the commands it is the ID.

## Commands

| Command | Result |
| --- | --- |
| `ticket projects` | `{"type":"ticket_projects","projects":[...]}`: the names of the project folders in the order of their bytes: a digit comes before a capital, and a capital before a small letter |
| `ticket list <project> [--state <state>]... [--label <label>]... [--since <time>] [--limit <1-500>]` | `ticket_list` with `project`, `states` (the count for each state that a ticket of the project has, before the filters), `matched` (tickets after the filters and before the limit), `columns` and `rows` |
| `ticket ready <project> [--under <id>] [--limit <1-500>]` | `ticket_list` with `project`, `matched`, `blocked`, `columns` and `rows`, and with `under` if it was given: the tickets of the project that can start. `matched` counts them, and `blocked` counts the tickets that a link or a ticket above them holds. The oldest come first, and `--limit` keeps the oldest. |
| `ticket tree <id>` | `ticket_tree` with `root`, `columns`, `rows` and `outside`: the ticket `<id>` and each ticket below it at each depth, from every project, oldest first. A row has `id`, `state`, `title`, `level`, `parent`, `depends_on` and `blocked_by`. `outside` gives the state of each linked ticket that is not in the tree, or `null` if it has no file. The answer is whole: the command takes no limit, and a tree that does not fit the whole result is refused. |
| `ticket children <id> [--limit <1-500>]` | `ticket_list` with `parent`, `matched`, `columns` and `rows`: the tickets whose `parent` is `<id>`, from every project. The command does not look for the ticket `<id>`. It compares the `parent` of each ticket with `<id>`, so it also lists the tickets whose parent has no file. |
| `ticket get <id>... [--meta] [--comments]` | One `ticket` line per ID: `id`, `meta` (the frontmatter), `comments` (the number of `### <time>` headings) and `description`. `--meta` omits the description. `--comments` adds `thread`, the text under the `## Comments` heading, or `null` without that heading. |

- `list` and `children` show the 50 most recently created matches, oldest first. `--limit` changes the number. It is digits without a sign and without a zero at the start. `matched` tells whether rows are missing. Tickets with one creation time are in the order of their numbers.
- `--state` and `--label` can come more than once. A ticket matches when it has one of the states and each of the labels. A label is compared as text: a label that the file holds as a number, such as `2026` without quotes, matches no filter. A number that the commands keep as text, such as a whole number of more than 64 bits, is text for a filter too. A `labels` value that is one word is one label.
- The value of a flag does not start with `--`, so a flag is never the value of another flag, and a label with such a name cannot be selected.
- A flag can come before or after the project or the IDs.
- An ID in an argument has the form of the name of a ticket file: a key without a small ASCII letter, `-` and ASCII digits. `demo-1` is outside that form.
- The arguments are checked before the configuration and the folder are read. An argument outside its form gives `invalid_usage` also without a configuration, and also for a project or a ticket that does not exist.
- `--since` takes a UTC time in the form `2026-01-31T00:00:00Z`, or a date in the form `2026-01-31`. It selects the tickets whose `created_at` is that time or later, in a comparison of the two texts. A date that the calendar does not have, such as `2026-02-30`, is refused. The writers of the folder write `created_at` in the first form, and the commands compare it as text. A `created_at` in another form is therefore not in the order of the times.
- A ticket can start when all of these are true. Its state is `backlog` or `todo`. No ticket has it as `parent`. Its `level` is `task` or `subtask`, or it has no `level`. Each ticket in its `blocked_by` and `depends_on` is `completed`, and the same is true for each ticket above it. Each ticket above it has a file and is not `completed` or `canceled`. A ticket that fails only the last two sentences is counted in `blocked`: a link to a ticket that is canceled, missing or open, a parent without a file, a closed parent, or parents in a loop. The owner decides about such a ticket.
- `--under <id>` keeps the tickets with `<id>` above them, at each depth. `ready` does not look for the ticket `<id>`. `blocked_by` and `depends_on` are a list of links such as `"[[DEMO-1]]"`, or one link. Plain IDs such as `1E-2` stay text in either dependency field, including block list items. In inline JSON lists, quote each ID. A missing or null field gives no links. An empty text, such as `depends_on: ""`, `"[[]]"` or a list item `""`, is a link to a ticket without a file, so `ready` counts the ticket in `blocked`. An empty `parent` is no parent. Other non-text values, including non-text list items, give `invalid_ticket`. A parent, a child and a linked ticket can be in another project, so `ready` reads each ticket of every project.
- `tree` needs a file for `<id>` and gives `not_found` without it. In a row, `level` is the value of the field or `null`, `parent` is the unwrapped parent text or `null` for an empty or absent parent. A nonempty reference with no matching ticket blocks readiness. `depends_on` and `blocked_by` are lists of unwrapped references. A caller that needs the tickets of one Epic for a plan reads them with one `tree`, so it does not need the list of a whole project.
- `agentctl dev start --ticket <id>` reads one ticket as an Epic: the title, and the top-level list items under the acceptance heading of the description. It uses the same configuration and writes nothing to the folder. The unit test `the_acceptance_list_of_a_ticket_becomes_an_epic` and the scenario `a_ticket_becomes_the_epic_of_a_start` in `tests/dev_workflow.rs` cover it.
- `agentctl dev finish` reads the state of that ticket with `get --meta` and writes nothing to the folder. A ticket that `move` made `completed` reads as `completed`: `a_ticket_moved_to_completed_reads_completed_in_finish` in `tests/finish_stage.rs`.
- A `parent` is one link, `"[[DEMO-1]]"`, the ID alone, or a list of one of them. A list of two links is no parent. A plain `parent` in the form of an ID is that ID as text, also in `meta` and also when the ID has the form of a number: `parent: 1E-2` names the ticket `1E-2`, and `estimate: 1E-2` is the number 0.01. In a value in JSON form, `[1E-2]` holds the number, and an ID needs double quotes.
- `description` and `thread` come without the blank lines before them and without the white space after them. The indent of their first line stays.
- If a file has one field twice, `meta` and the rows show the later value.

### Result size

| Part of a result | Limit |
| --- | --- |
| Rows of a list | 50, or `--limit`, at most 500 |
| Title in a row | 200 characters, then `…` |
| `description` | The first 64 KiB |
| `thread` | The last 64 KiB: the end of the text, where a writer that adds a comment at the end puts the newest one |
| `meta` | None of its own. It is the frontmatter of the file. |
| The whole result | 1 MiB (1,048,576 bytes), with the line ends. A larger result is refused with `too_large`, and `get` stops at the first ticket that does not fit. One ticket with both texts at their limits is smaller, unless its frontmatter is very large. `get` cannot show a ticket whose `meta` is larger than the limit as JSON. |

A `ticket` line with a shortened text also has `cut`, the names of the shortened fields, and `file`, the path of the ticket file with the whole text. A shortened text can start or end inside a line or inside fenced code. These are limits of the output: a command reads each ticket file that it needs whole, and `list` reads each ticket of its project, and `children`, `ready` and `tree` read each ticket of every project.

### Errors

A refused command prints nothing on standard output. It prints one JSON object on standard error and exits with status 2. A command that cannot write its result, for example into a closed pipe, is another case: it prints an object with the code `transport_error` on standard error and exits with status 1, and a part of the result can be out.

| `code` | Cause |
| --- | --- |
| `invalid_usage` | An argument is missing, unknown or outside its form, or it is not Unicode text. The message does not repeat the argument. The arguments are checked first, so a command that is not one of the seven, such as `create`, `label` or `comment`, gets this answer with each configuration. |
| `not_configured` | No usable configuration file, a list in the place of an object, a field in the file other than `tickets`, a field in `tickets` other than `root` and `write`, a `write` that is not `true` or `false`, a field that is there twice, a `HOME` that is not an absolute path when `AGENTCTL_CONFIG` is not set, a configuration that is not a regular file, or `tickets.root` is not an existing absolute folder |
| `not_found` | No such project folder or ticket |
| `invalid_ticket` | A ticket file cannot be read, is not UTF-8 text, or its text is not a ticket. The message names the file and the fault. One such file stops a `list` of its project, each `children`, each `ready` and each `tree`. |
| `too_large` | The result is larger than 1 MiB. With `get`, ask for fewer tickets or for `--meta`. With a list, ask for a smaller `--limit`. `projects` has no smaller form. |
| `conflict` | Two project folders share one key |
| `io_error` | The folder or a project folder cannot be listed. For `move`: the lock file is not a regular file, or the temporary file cannot be made, written or renamed. The ticket did not change. |
| `not_permitted` | `move` without `tickets.write: true` in the configuration. No file was made or changed. |
| `invalid_transition` | `move` to a state before the state of the ticket, from `review` to `started`, or from one closed state to the other |
| `busy` | `move` did not get the lock in 5 seconds. No file was changed. |
| `changed_meanwhile` | The ticket file changed after the read under the lock. The command left it as it is. |

## Moves

`agentctl ticket move <id> --to <state>` changes the state of one ticket. It follows the `transition` command of the Markdown adapter (`tracker.py`) in the local `agent-skills` catalog, version of December 2026.

| Part | Rule |
| --- | --- |
| Target | `started`, `review`, `completed` or `canceled`, the targets of the adapter. Another state, also one of the seven, gives `invalid_usage`. |
| Order | A ticket moves only forward: `triage`, `backlog`, `todo`, then `started` or `review`, then `completed` or `canceled`. `review` can follow `started`. A move back, a move from `review` to `started`, and a move from one closed state to the other give `invalid_transition`. |
| Same state | A ticket that is in the target state already gives `changed: false`. The file does not change. |
| Grant | `tickets.write` must be `true`. Without it the command gives `not_permitted` and makes or changes no file, also no lock file. |
| Fields | `state` gets the target. `updated_at` gets the time of the move. A move to `completed` sets `completed_at`, and a move to `canceled` sets `canceled_at`, to the same time. No other field changes. |
| Result | One line: `{"changed":true,"from":"todo","id":"DEMO-1","to":"started","type":"ticket_moved"}`. The keys are in the order of their bytes. |

The steps of a move:

```text
arguments -> configuration -> grant -> find the ticket
  -> lock <root>/.tracker.lock (wait at most 5 s, else busy)
  -> find and read the ticket again under the lock, decide
  -> make <project>/.<ID>.md.<pid>.<time>.agentctl.tmp, give it the access mode, write, sync
  -> read the ticket again: same bytes? (else changed_meanwhile)
  -> rename the temporary file to the ticket -> free the lock
```

- **Lock.** The lock is the file `.tracker.lock` in the root, with an exclusive `flock`, as the adapter takes it. So a move and a write of the adapter run one after the other, and neither loses the change of the other. The command makes the lock file if it is not there, as the adapter does. It does not follow a link: a lock file that is not a regular file gives `io_error`. The command waits at most 5 seconds for the lock and then gives `busy` with no change.
- **Lines.** The command changes only the lines of the fields that it sets. Each such line becomes `<field>: "<value>"`. If a field is there twice, each of its lines changes. A field that is not there is added as one line before the `---` line that ends the frontmatter, with the line end of the line before it. Every other byte stays: the order of the fields, their form, the line ends and the body. The command reads the new text again and refuses it with `invalid_ticket` if it holds other values than the old text with the new fields.
- **Compare and replace.** Under the lock the command reads the ticket file. Before the rename it reads the file again. If its bytes are not the bytes of the first read, an editor changed it. The command then gives `changed_meanwhile`, removes its temporary file and leaves the ticket as the editor left it. The temporary file is in the folder of the ticket, so the rename does not copy, and a reader sees the old text or the new text.
- **Folder.** The command writes only in the configured root: the lock file in the root, and the temporary file and the ticket in a project folder. A project folder or a ticket that is a symbolic link is not there for the command, as for the reads. If a step fails, the command removes its temporary file, and the ticket stays as it was.

### Limits of a move

- An editor such as Obsidian does not take the lock. An editor that writes the file between the second read and the rename loses that write. The time between them is short, but it is not zero.
- An editor that read the file before the move and saves its own copy after the move puts the old state back. The command cannot see this.
- A program that puts a link in the place of a project folder between the checks and the rename can lead the write out of the root. The commands are for a folder that only trusted programs can write.
- The rename makes a new file. It has the access mode of the old file, but the owner of the process, and no extended attributes or other hard links of the old file. The adapter does the same.
- The command syncs the new file before the rename, but not the folder. After a crash of the system the folder can hold the old file.
- A process that stops between the write of the temporary file and its removal leaves the temporary file. It is not a ticket, because its name starts with `.`. No command removes it. Its name holds the pid and the time in nanoseconds, so it does not stop a later move with the same pid. It has the access mode of the ticket before it holds text.

### Differences from the adapter

| Case | `tracker.py transition` | `agentctl ticket move` |
| --- | --- | --- |
| Lines of the frontmatter | Writes each field again in JSON form, known fields first, drops a known field without a value, and writes line feeds | Changes only the lines of the fields that it sets |
| A move back or between closed states | Exit 0, `"unchanged": true` and the state that the ticket has | `invalid_transition`, exit 2 |
| Same state | Exit 0, `"unchanged": true`, no write | `changed: false`, no write |
| Wait for the lock | Without an end | At most 5 seconds, then `busy` |
| A change by an editor after the read under the lock | Not checked: the write replaces it | Checked before the rename: `changed_meanwhile` |
| Lock file that is a link | Follows it | `io_error` |
| Result and errors | JSON over several lines; an error is text with exit 1 | The JSON line above; the [errors](#errors) of the commands |

The adapter has a second command, `set-state <id> --from <state> --to <state>`, the move of the board. It takes each state, also one outside the seven, in each direction, if the ticket is still in the `--from` state. `move` has no such command.

The Markdown adapter is the only other writer that takes the lock.

## Reads while another tool writes

A read takes no lock, so it does not wait for a writer and does not block one.

- A tool that puts a new file in the place of a ticket, as the adapter does, gives a reader the old text or the new text.
- A program that writes into the file itself, as an editor can, shows a part of the text for a moment. A command that reads in that moment fails with `invalid_ticket` or gives the part. Run it again.
- A `list` reads the tickets one after the other. A ticket that a tool replaces during the command is in the result with its old values or with its new values. A ticket that goes away between the listing of the folder and its read stops the command with `invalid_ticket`.

## Scenarios

Each scenario has an automated assertion that runs the built binary against a throwaway folder with synthetic tickets (`tests/ticket_interface.rs`).

| ID and kind | Then | Assertion |
| --- | --- | --- |
| T1, happy | With both flags of `get`, each of the two lines is the documented JSON. `projects`, `list`, `children` and `get` give the documented JSON for the tickets of the folder. `--meta` omits the description, and `--comments` adds the thread, also together and for two tickets. | `seeded_tickets_are_read_in_the_documented_json` |
| T2, negative | `create`, `label`, `comment` and `move` are no commands: each gives `invalid_usage`. After each of them, after each read and after a refused read, the folder holds the same files with the same bytes. No lock file and no new folder appear. The comparison holds the state before a command and the state after it: the folder above the root and each file and folder under it, with its kind and its time of change. A file that is made and removed again shows only when the time of its folder changes. A volume that keeps that time coarsely can hide it. | `no_command_writes` |
| T3, negative | An argument outside the documented form gives `invalid_usage` with one fixed message, also a date that the calendar does not have. An argument that is not Unicode text gives `invalid_usage` with the same message. An ID with a small letter is outside the form. The answer is the same, byte for byte, without a configuration, and it is the same for a project or a ticket that does not exist. A flag in the place of the value of another flag is refused, and so is a limit with a sign or with a zero at its start. An unknown ID or project gives `not_found` with its fixed message. | `arguments_outside_the_documented_shape_are_refused` |
| T4, negative | A missing configuration, a configuration that is not JSON, an incomplete configuration, a configuration with another field in `tickets` or next to it, with a list in the place of an object, with one field twice, also `tickets` or an unknown field, or with a relative folder that exists give `not_configured`. With a configuration that has the field `write`, `move` still gives `invalid_usage`. An empty or relative `HOME` gives `not_configured`, also when the working folder holds a configuration. A pipe in the place of the configuration gives `not_configured` in less than five seconds, with status 2 and nothing on standard output, also a pipe that holds a configuration from a writer, and a device without an end. Without `AGENTCTL_CONFIG`, the file in `$HOME` is read. With both, the file that `AGENTCTL_CONFIG` names counts, also with a relative `HOME`. A relative path in `AGENTCTL_CONFIG` is read from the working folder. | `a_missing_or_incomplete_configuration_is_refused` |
| T5, boundary | 60 tickets give 50 rows and `matched: 60`. Filters, `--since` and `--limit` select the documented rows. Each label alone selects its tickets, and with two labels in a filter, only a ticket with both matches. A flag before the project gives the same result, with `matched` before the limit. `states` has a key for each state that a ticket has, and no other key. Two tickets with one creation time are in the order of their numbers. A title of 500 characters gives 200 characters and `…`. 51 children give 50 rows. | `a_list_is_bounded_and_filtered` |
| T6, boundary | A file in the form that Obsidian writes is read: plain words, single quotes, a block list, a number, `true` and `false`, an empty value, `null`, `~`, a value with a colon, an item line after a list in JSON form, white space around the first `---`, an item without an indent, and a line of white space after `|`. A plain `parent` in the form of an ID is that ID for `children` and in `meta`, alone and as an item, also the ID `1E-2`. Another field with that value is a number, and `[1E-2]` is a number and no parent. | `obsidian_style_frontmatter_is_read` |
| T7, recovery | A file that is not a ticket, or that cannot be read, gives `invalid_ticket` with its name and fault, for `get`, for `list` and for `children`. So does a file that is not UTF-8 text, or that starts with a byte order mark. Another ticket is still readable. So does a value in JSON form with a number as the name of a field, a file with an indented `---` line after `|` or `>`, before the state and after it, and a file with a line that is no field: `# note`, `# note: x`, `-k: v`, `: x`, `:: x` or `key:value`. The case of a file that cannot be opened needs an ordinary user: a user with every privilege opens the file, and the test leaves the case out. Labels that are one word, or that are not text, are read as they are. A whole number of more than 64 bits is a label that `--label` selects as text. `--label` selects a label that is one word, and it does not select a label that is a number, which `meta` shows. After the correction the `list` works. | `an_unreadable_ticket_stops_the_command_and_names_the_file` |
| T8, regression | The MCP server lists its two fixture tools and refuses three ticket tools, one that would write and two that would read. Each of the three calls gets an error with its own ID and no result. Each fixture command succeeds and prints the same bytes on standard output, and nothing on standard error, with and without the configuration of a ticket folder. The help text says where a flag can come. The help text names each ticket command. `move` is the only command that writes, and the help text names no other write command, such as `create`, `label` or `comment`. | `the_fixture_and_mcp_entry_points_stay_without_ticket_access` |
| T9, negative | A linked folder and a linked file give `not_found`, and `projects`, `list` and `children` do not show them. A file with the name of a ticket in another case gives `not_found`. A folder whose name starts with `_` is not a project, and its name is refused. A file whose number has full-width digits is not a ticket. No file changes, inside or outside the folder. Two folders with one key are refused by each command for the key and by `children`: this part needs a volume that keeps case, and it does not run on another volume. | `links_and_names_in_another_case_are_outside_the_store` |
| T10, boundary | A description and a thread of 90 kB each give at most 64 KiB each, cut between characters, with `cut` and `file`. The description is the start of the text, and the thread is its end with the newest comment: the test compares each character. A text of exactly 64 KiB is whole and has no `cut` and no `file`, and one more byte is cut and has `file`. A short ticket has no `cut`, and its whole line is the documented JSON. | `a_long_text_is_cut_and_marked` |
| T11, boundary | A file with Windows line ends, a parent as a list of one link, decimal numbers and a subheading in a comment are read. A list of two links is no parent. The texts of the result have line feeds only. A carriage return alone between two items of a block list gives two items. `children` finds a child in another project, takes a limit, gives the children of three projects in the order of their creation times, with a limit of 1 the newest of them, and lists a ticket whose parent has no file. `projects` gives five names in the order of their bytes, with a digit and a capital at the start. In a value in JSON form of a child, a whole number of more than 64 bits and `1e400` are text, a number near the limit of a decimal number stays a number, and `get`, `list` and `children` read the file. Lists inside one another to a depth of 125 are read, the test reads the line of `get` with a JSON reader whose limit is 128, and one list more gives `invalid_ticket`. | `other_forms_of_a_shared_folder_are_read`, `depth_of_block_lists_includes_the_list_itself`, `depth_of_tree_levels_includes_the_row` |
| T12, boundary | Ten tickets of 60 kB give ten lines. Twenty give `too_large` and no output, and twenty with `--meta` give twenty lines. An output of exactly 1 MiB with its line end is printed, and one more byte gives `too_large`. Twenty tickets and an ID without a ticket give `too_large`, so `get` stops at the ticket that does not fit. | `a_result_over_the_limit_is_refused` |
| T13, boundary | A `## Comments` line and a `### <time>` line inside fenced code are text for `get`: the first stays in the description, and the second is not counted. Of two `## Comments` lines outside fenced code, the first starts the comments. A line of marks after four spaces starts no fenced code. Fenced code without an end hides the comment after it. The indent of the first line of a description and of a thread stays. | `a_heading_inside_fenced_code_stays_in_the_description` |
| T14, happy and boundary | `ready` lists the leaf tickets in `backlog` or `todo` whose links, and the links of the tickets above them, are all completed. A link of the ticket or of a ticket above it to an open, canceled or missing ticket blocks, and so do a closed parent, a parent without a file and parents in a loop. A ticket with a child, also a child in another project, and a leaf with the level of a story are not counted. `--under` keeps the tickets below one ticket at each depth, also from another project. `--limit` keeps the oldest. The folder is unchanged. | `ready_lists_the_free_leaf_tickets_that_are_not_started` |
| T15, happy and boundary | `tree` gives one ticket and each ticket below it, also a child in another project, with the level, the parent and the two lists of links of each. `outside` has the state of a linked ticket of another project and of one outside the tree, and `null` for a link without a file. A link to a ticket inside the tree is not in `outside`. A leaf is a tree of one ticket. Each ticket of a loop of parents is there once. A root without a file gives `not_found`, and a limit is refused. The folder is unchanged. | `tree_gives_each_ticket_below_one_ticket_with_its_links` |
| T16, happy and negative | `move` takes a ticket forward and prints the documented line, with the old and the new state. `state` and `updated_at` change, and a move to `completed` or `canceled` sets that time too. A move back, from `review` to `started`, and between the closed states give `invalid_transition` and change no byte. A target outside the four gives `invalid_usage`, also without a configuration. (B1, B8) | `a_move_goes_forward_and_prints_one_line` |
| T17, negative | Without `tickets.write`, and with `write: false`, `move` gives `not_permitted`, and the folder is the same, with no lock file. A `write` that is not `true` or `false` gives `not_configured`. With `write: true`, each read gives the same bytes as without it. (B2) | `a_move_needs_the_write_grant` |
| T18, recovery | While another process holds the lock, `move` waits. A change that the other process makes under the lock stays, and the move is added to it. A lock that is not freed gives `busy` in less than 10 seconds, with no change. A lock that Python takes with `fcntl.flock`, as the adapter does, also makes `move` wait. If `AGENTCTL_TRACKER` names the adapter, it adds labels while `move` moves the same tickets, and no change is lost. (B3) | `a_move_waits_for_the_lock_and_keeps_the_other_change` |
| T19, boundary | In a file with Windows line ends, plain values, a block list and a `state:` line in its body, only the lines of the fields of the move change. A field that is not there is added before the end of the frontmatter with the line end of the file. A file with a carriage return alone as its line end keeps it. The access mode stays. (B5) | `a_move_changes_only_its_fields` |
| T20, boundary | A move to the state of the ticket gives `changed: false` and changes no byte and no time of change of the ticket. (B6) | `a_move_to_the_current_state_changes_nothing` |
| T21, negative and recovery | A ticket and a project folder that are links give `not_found`, and the target outside the root stays. A lock file that is a link gives `io_error`, and its target stays. In a project folder that cannot be written, `move` gives `io_error`, the ticket stays and no temporary file is there. (B7) | `a_move_follows_no_link_and_leaves_no_temporary_file` |
| T22, regression | If `AGENTCTL_TRACKER` names the file of the adapter, it and `move` make the same moves on two copies of one synthetic folder. `get --meta` and `get --comments` give the same values, except the times of the move and the documented differences. Without the adapter, the test prints that it did not compare, and it passes. (B10) | `the_adapter_and_move_give_the_same_tickets` |
| T23, recovery | A move that a limit on the file size stops in the write of its temporary file leaves the ticket and a partial copy with the access mode of the ticket, `0600`, also with the umask `022`. A temporary file with the pid of the move, which an earlier process left, does not stop the move. | `a_temporary_file_has_the_mode_of_the_ticket_and_a_left_one_does_not_stop_a_move` |

Six unit tests in `src/ticket.rs` cover rules line by line, and a seventh, `a_ticket_that_changed_before_the_rename_stays`, covers the compare of a move (B4): `the_acceptance_list_of_a_ticket_becomes_an_epic` (the Epic text of a ticket: the order of the headings, a plain item, a box, a checked box, a subheading, fenced code, an indented item and the scope), `a_project_folder_that_went_away_holds_no_ticket` (a project folder that is gone after the listing of the projects gives `not_found` for `get`), `two_folders_with_one_key_are_refused`, `a_time_bound_has_the_form_of_the_folder_format`, `a_heading_inside_fenced_code_is_text` (the fence rule with each list marker, and the count of comments with the spaces around the time) and `a_plain_number_has_one_of_the_documented_forms` (also a single quote at the start only, and a value in JSON form: its large numbers and the texts that are not JSON). Most of these rules also have a scenario that goes through a command. The unit tests alone cover, among other rules, the list markers `+` and `)`, the spaces around the time of a comment, the end line of fenced code on a later line of a list item, a line of marks that ends a list item, the spaces before the end line of fenced code in a list item, and most of the values in JSON form that are not JSON. The unit tests add cases line by line, where one process call for each case would show nothing more. `two_folders_with_one_key_are_refused` also covers the key rule for `list` and for `get` on a volume that cannot hold the two folders.

No test covers these sentences of this document: an editor write between the second read and the rename of a move, a crash during a move, a folder that changes between the check and the read, the check of the kind of the configuration on the open file and the check of the path on another system, a hard link, an `id` field that differs from the name of the file, a ticket number of more than 64 bits, a result that cannot be written, what the writers of the folder and Obsidian write, what a Markdown renderer shows, the limit of the whole result for `projects`, `list` and `children`, a folder that cannot be listed, a read of a file with one field twice, each sentence of [Reads while another tool writes](#reads-while-another-tool-writes), and each sentence about the adapter except the scenarios T18 and T22 when `AGENTCTL_TRACKER` names it. The author compared the reads, the fence rule and the number rule with the adapter on a copy of a folder in use and on generated texts. These comparisons are not a part of this repository.
