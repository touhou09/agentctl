# Ticket commands

`agentctl ticket` reads and writes a folder of Markdown tickets for a local operator. One file is one ticket. The folder stays the authority: `agentctl` stores nothing about a ticket.

A command does one ticket operation in one process call, without a model. A result is JSON: one line for each ticket of a `get`, and one line for each other command. The result of a read has a [limit on its size](#result-size), and a list shows 50 rows unless the caller asks for more, so a caller does not read every ticket.

## Scope

- The owner's configuration file names the folder and allows writes. A request cannot name another folder.
- A command does not use a symbolic link in the folder. A linked project or ticket is not there for the command, and a linked lock file is refused. Only `--body-file` names a file outside the folder: the command reads that file, and it follows a link to it.
- This check and the use of a file are two steps, for a ticket and for the lock file. A program that changes the folder between them can lead a command to another file, or make it wait at a pipe without an end. The commands are for a folder that only trusted programs can write. Give write access to the folder only to programs that you trust.
- The grant stops a request and a mistake. It does not stop a process of the same OS user that sets `AGENTCTL_CONFIG` or `HOME`: that process chooses the configuration file, and it can also write the files directly. Give an agent that must not write tickets no access to the folder.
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

A project is a folder whose name starts with a letter or a digit and has only ASCII letters, digits, `-` and `_`. `create` makes a ticket only in a project whose name has at most 64 characters, so that each file name of a later write fits a file system. A project or a ticket with a longer name that exists is read. A write to such a ticket ends with `io_error` and no change when a name of the [write guard](#write-guard) is too long for the file system. A ticket is a file `<FOLDER NAME IN CAPITALS>-<n>.md` directly in it.

- A symbolic link is not a project and not a ticket.
- A name counts as it is written. `demo-1.md` is not the ticket `DEMO-1`, also on a volume that ignores case. A project is named by the exact name of its folder.
- Two folders whose names differ only in case would share IDs, so each command for that key refuses them. `children` reads every project, so it refuses them for each parent. `projects` lists both. `create` also refuses a project name that differs only in case from an existing folder.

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
- The body before `## Comments` is the description. The first line that holds only this heading starts the comments. A line inside fenced code is text, so an example of a ticket in a description stays in the description.
- Fenced code starts with a line of at least three `` ` `` or `~`, after at most three spaces or a list marker. It ends with a line of at least as many of the same mark and nothing after them, or with the list item that holds it. Fenced code without such an end runs to the end of the body, and a heading after it is not found.
- A comment is a `### <time>` heading and the text under it. `<time>` is a UTC time with seconds, in the form that the commands write. Another heading inside a comment is text, also a heading with a date alone, and so is a heading inside fenced code.
- A value is JSON in double quotes, text in single quotes, a plain word, a number, or a block list of `- ` lines. A number is digits with an optional `-`, fraction and exponent: `7`, `01.5` and `1e-7` are numbers, and `1.` and `+1` are words. This is what the commands and Obsidian write. A file with another form, for example a multi-line `|` value, stops the command with the path and the fault. The commands never guess a value.
- The format and the lock follow the Markdown adapter in the local `agent-skills` catalog, in its version of December 2026, so both tools can use one folder within the differences of the next line. The comparison with the adapter is not a part of this repository. An earlier version of that adapter has no rule for fenced code. The adapter replaces a ticket with a new file too, and it keeps only the access mode.
- Known differences from that adapter: It takes digits outside ASCII, such as full-width digits, in a number, in a list marker and in the number of a ticket file. It takes the four separator characters U+001C to U+001F at the ends of a value as white space. It reads a whole number of more than 64 bits, and a decimal number that is too large for JSON, such as `1e400`, as a number. For the commands, each of these values is text, a list marker and the name of a ticket file have ASCII digits, and the separator characters are a part of the value. The board move of the adapter can write a state with another name than the seven states, and a ticket with such a state stops a command with `invalid_ticket`. The adapter removes the indent of the first line of a description and of the body of a comment. `get` and `comment` keep it, because the indent can make that line code.

## Commands

| Command | Result |
| --- | --- |
| `ticket projects` | `{"type":"ticket_projects","projects":[...]}` |
| `ticket list <project> [--state <state>]... [--label <label>]... [--since <time>] [--limit <1-500>]` | `ticket_list` with `states` (count per state for the whole project), `matched` (tickets after the filters), `columns` and `rows` |
| `ticket children <id> [--limit <1-500>]` | `ticket_list` of the tickets whose `parent` is `<id>`, from every project |
| `ticket get <id>... [--meta] [--comments]` | One `ticket` line per ID: `meta` (the frontmatter), `comments` (the number of `### <time>` headings) and `description`. `--meta` omits the description. `--comments` adds `thread`. |
| `ticket create <project> --title <title> --body-file <path\|-> [--label <label>]... [--parent <id>] [--related <id>]` | `{"type":"ticket_created","id":"DEMO-3"}`. The ticket starts in `backlog`. A project folder that does not exist is made. |
| `ticket label <id> --add <label>...` | `ticket_labeled` with the resulting `labels` |
| `ticket comment <id> --body-file <path\|->` | `ticket_commented` |
| `ticket move <id> <started\|review\|completed\|canceled>` | `ticket_moved` with the resulting `state` and `unchanged` |

- `--body-file -` reads standard input. A body is UTF-8 text of at most 1 MiB.
- `list` and `children` show the 50 most recently created matches, oldest first. `--limit` changes the number. `matched` tells whether rows are missing. Tickets with one creation time are in the order of their numbers.
- `--since` takes a UTC time in the form `2026-01-31T00:00:00Z`, or a date in the form `2026-01-31`. It selects the tickets that were created at that time or later. A date that the calendar does not have, such as `2026-02-30`, is refused. The commands write `created_at` in the first form and compare it as text. A `created_at` in another form is therefore not in the order of the times.
- `create` takes the number after the highest number of the ticket files of the project. If another entry of the folder has that name, it tries the next numbers, at most 100.
- `label` writes the whole list of labels, so each label must be text. A label such as `1.10` without quotes is a number, and the list would get `1.1`. The command refuses such a ticket with `invalid_ticket`. It also refuses a ticket with a label without quotes that the adapter reads as another value: a number that has no exact value here or that has digits outside ASCII, or a label with one of the four separator characters at an end. With quotes, the adapter would show another label. The test is wider than the rule of the adapter for a numeric character that is not a decimal digit: a label such as `Ⅳ` without quotes is refused too. A label in quotes is the same text for both tools, and the command takes it.
- A ticket never moves back, and a closed ticket stays closed. `move` takes only its four targets. A move to the state that the ticket has, to a target behind that state, or from one closed state to the other succeeds with `unchanged: true` and writes nothing. `review` can follow `started`, and `started` does not follow `review`.
- A write changes only the lines of the fields it sets, and `updated_at`. A field that the file does not have yet goes after the last field. Every other line of the file stays as it was, in its place. A comment goes after the last line of the text, and blank lines at the end are not kept. The blank lines around the body of a comment go, and the indent of its first line stays.
- `comment` writes a `### <time>` heading and the body. `get` must count that heading as a comment, by the rule of the [folder format](#folder-format). If fenced code without an end in the ticket would hold the heading, the command refuses the ticket with `invalid_ticket`. A body of `comment` or of `create` that has fenced code without an end is refused with `invalid_usage`, because `get` would not count the next comment after it.
- A write puts a new file in place. The new file is open only to its owner until the last step. There it gets the access mode of the file that it replaces, and then the name of the ticket. A write keeps only the access mode. It does not keep an access control list, an extended attribute, a file flag or the creation time. An access control list that refused a user is therefore gone after the first write, and that user can read the ticket if the access mode allows it. Close a ticket with its access mode or with the folder, not with such a list. The access mode of a ticket does not stop a write: a command replaces a ticket that has no write access, because the folder decides who replaces a file. A system can refuse the hard link of the write guard for one file, as macOS does for a locked file. Such a ticket gets `guard_unavailable` and no write.
- `updated_at` is the time at which the write starts under the lock, not the time at which the command starts. It is the time of the clock: if the ticket holds a later time, the new time is earlier.

### Result size

| Part of a result | Limit |
| --- | --- |
| Rows of a list | 50, or `--limit`, at most 500 |
| Title in a row | 200 characters, then `…` |
| `description` | The first 64 KiB |
| `thread` | The last 64 KiB, where the newest comment is |
| `meta` | None of its own. It is the frontmatter of the file. |
| The whole result of a read | 1 MiB (1,048,576 bytes), with the line ends. A larger result is refused with `too_large`, and `get` stops at the first ticket that does not fit. One ticket with both texts at their limits is smaller, unless its frontmatter is very large. `get` cannot show a ticket whose `meta` is larger than the limit as JSON. |
| The result of a write | None. `label` prints the whole list of labels. |

A `ticket` line with a shortened text also has `cut`, the names of the shortened fields, and `file`, the path of the ticket file with the whole text. A shortened text can start or end inside a line or inside fenced code. These are limits of the output: a command reads each ticket file that it needs whole.

### Errors

A refused command prints nothing on standard output. It prints one JSON object on standard error and exits with status 2.

| `code` | Cause |
| --- | --- |
| `invalid_usage` | An argument is missing, unknown or outside its form. The message does not repeat the argument. A body that cannot be read, and a body with fenced code without an end, have messages of their own. |
| `not_configured` | No usable configuration file, or `tickets.root` is not an existing absolute folder |
| `not_permitted` | A write without `tickets.write`. The command stops before it checks its arguments. Only an argument that is not Unicode text is refused earlier, with `invalid_usage`. |
| `not_found` | No such project folder or ticket |
| `invalid_ticket` | A ticket file cannot be opened, or its text is not a ticket. The message names the file and the fault. Or `label` found labels that are not a list of text, or a label without quotes that the adapter reads as another value, or `comment` found fenced code without an end. |
| `too_large` | The result of a read is larger than 1 MiB. Ask for fewer tickets, for `--meta`, or for a smaller `--limit`. |
| `conflict` | After the command replaced the ticket, it found that the replaced file no longer held the text that it read. The write was withdrawn. If the write cannot be withdrawn, the message names each file that the command kept. It tells what the command knows about the ticket: the write is in place, the ticket holds another text, or the command could not read it. Or a project key or a project name is in use, the next 100 ticket names are in use, or the highest ticket number has no next number. |
| `busy` | Another writer held the lock of the folder for 5 seconds. Nothing was written. |
| `guard_unavailable` | A change needs three free names next to the ticket, and `create` needs one free name in the project folder. Both need a hard link and a lock that is a regular file. The cause can be a file that an earlier command left under one of the names, a folder or a ticket that the system does not let the command link, or a `.tracker.lock` that is a link, a pipe or a folder. The message names the file or the cause. No ticket was changed or made. The lock file can be new. If the command could not remove a file of its own, or the project folder that it made, the message names it. |
| `io_error` | The folder is not accessible, a new file could not be written, or the new file could not get the name of the ticket. The command did not change the ticket. If it left a file of its own, the message names the file. In the last case the message also tells whether the command could confirm that the ticket is unchanged. If it could not, the message names the `old` file, which is then a name of the file that was the ticket. |

## Write guard

Two kinds of writer can change a ticket at the same time.

| Writer | Protection |
| --- | --- |
| Another `agentctl` process, or the Markdown adapter of the catalog | An exclusive lock on `<root>/.tracker.lock`, for a change and for a new ticket. A new ticket is also linked into place, and a link never replaces a file, so a writer without the lock never gets the same number. |
| An editor such as Obsidian, which takes no lock | The steps below |

1. Take the lock. Find the ticket again, read it and compute the new text.
2. The guard uses three names in the folder of the ticket: `.<ID>.<process>.new.md.tmp`, `.<ID>.<process>.old.md.tmp` and `.<ID>.<process>.later.md.tmp`. If one of them is in use, stop with `guard_unavailable`. Write the new text into the `new` file. The access mode of the file is 600, so only its owner can open it.
3. Give the file that is in place the `old` name. This is a hard link, so both names are one file. If the folder cannot make the link, remove the `new` file and stop with `guard_unavailable`.
4. Give the `new` file the access mode of the ticket and rename it over the ticket. The rename is one step for a reader. If it fails, stop with `io_error`. The `old` name is then removed only if the ticket holds the same bytes as the `old` file. If the command cannot confirm that, the `old` name can be the last name of the file that was the ticket. It stays, and the message names it. An editor can have written into that file, so it does not always hold the text of step 1.
5. Read the `old` file. If it holds the bytes of step 1, remove it. The write is complete.
6. If it does not, an editor changed the ticket. Withdraw the write: give the new file, which is now in place, the `later` name, rename the `old` file back over the ticket, and fail with `conflict`. If the file in place cannot get the `later` name, the write cannot be withdrawn. The `old` file holds the version of the editor. The message names that file and tells whether the write is in place, the ticket holds another text, or the command could not read the ticket. If the `old` file cannot go back, both files stay, and the message names both.
7. Read the `later` file. If it still holds the new text, remove it. If it holds another text, an editor saved again after step 4, or a tool put another file in place. The file stays in the folder, and the message names it. If the file is gone, the message names no file.

An editor that writes into a file also writes into its second name. Step 5 therefore sees an edit that is written into the replaced file before that step. After step 4, the name of the ticket is a name of the new file, so a save through that name goes into the new file. Step 5 does not see such a save. It is a later edit, and the limits below tell what it does. During a withdrawal, step 7 sees a save into the new file that ends before that step. A folder that cannot make the hard link gives `guard_unavailable` and no write.

Limits:

- A writer that puts another file in place between step 3 and step 4, or between the two actions of step 6, is not seen, and its version is lost. Obsidian writes into the file. A tool that replaces the file and takes no lock has this window.
- Between step 4 and step 6, a reader sees the text of a write that is then withdrawn.
- No command removes a file that a command kept for a conflict. A kept file can be the only copy of an edit: after a withdrawal that could not end, the `old` file and the `later` file can each hold another edit. Compare each kept file with the ticket and put the text that you need into the ticket. Remove the file only then. Its name starts with a dot, so it is not a ticket. Until then, a write to that ticket by a command with the same process number gives `guard_unavailable` and names the file.
- A command that stops between step 2 and the end of step 6 leaves files: the `new` file before step 4, the `old` file from step 3 on, and the `later` file from step 6 until step 7 removes it. The ticket is whole: it holds the old text or the new text. If an editor changed the ticket in that moment, its text is in the `old` file. No later command removes one of these files. A command with the same process number names the file and writes nothing. Compare these files with the ticket before you remove them: the `new` file can hold a comment that is in no other file.
- A `create` that stops can leave `.new-<process>.md.tmp` in the project folder. A later `create` with the same process number names that file and writes nothing. A `create` that fails removes the project folder that it made, if that folder is empty. If it cannot, the message names the folder.
- If a command cannot remove a file of its own after a complete write, the file stays and the command still succeeds. This holds for the `old` file of a change and for the file of a `create`, which is then a second name of the new ticket. The result does not tell it. The next write of a command with the same process number names the file.
- An editor that keeps a ticket file open and writes into it after a command replaced the file writes into a file without a name. That text is lost. This holds for each tool that replaces a file. Obsidian opens the path again for each save. It also holds for the new file of a withdrawn write: a save into that file after step 7 is lost.
- If the volume refuses to force the new file to the disk, the write stops with `io_error` and changes nothing. If the command cannot remove the new file then, the message names it.
- An editor that empties a file and then writes it shows an empty file for a moment. A command that reads in that moment fails with `invalid_ticket` and writes nothing. Run it again.
- A new file is written to the disk before it gets the name of a ticket. The folder entry is not forced to the disk, so a power loss can undo the last write. On a filesystem that keeps a rename whole, it does not leave a ticket with a part of a text.
- If step 5 finds no edit, a save through the name of the ticket after step 4 is a later edit. The command does not see it and succeeds. An editor that still holds the old text writes that text over the new ticket, and the change of the command is gone. Read the ticket again to confirm a write that matters.
- The lock orders only the writers that take it. Do not delete or replace `.tracker.lock` while a command runs: two writers can then hold two locks, and one of two changes can be lost.

"Obsidian writes into the file" was checked in the application code of Obsidian 1.15.0 for desktop on 2026-12-21: a save calls `writeFile` on the path of the note. Check it again for another version or another editor.

An earlier version exchanged the two files with `renamex_np(RENAME_SWAP)`. In a fault-injection run without the lock, eight processes that exchanged one pair of files stopped in the macOS kernel and did not react to a kill signal. The guard therefore uses only `link` and `rename`.

## Scenarios

Each scenario has an automated assertion. T1–T9, T13–T18, T21, T23 and T25–T27 run the built binary against a throwaway folder (`tests/ticket_interface.rs`). T10–T12, T19, T20, T22, T24, T28 and T29 need an edit or a stop at a point that no entry point can reach, so they are unit tests (`src/ticket.rs`).

| ID and kind | Then | Assertion |
| --- | --- | --- |
| T1, happy | Create, label, comment, move, get, list and children give the documented JSON, and the files have the documented text. A body comes from standard input or from a file. A move that changes nothing does not write the file. | `a_ticket_goes_through_its_whole_life_in_the_documented_file_format` |
| T2, negative | Without `tickets.write`, each write gives `not_permitted` and no file changes. A write with arguments outside the documented form gets the same answer. Only an argument that is not Unicode text gives `invalid_usage`. | `writes_need_the_owner_grant_and_leave_the_store_unchanged` |
| T3, negative | An argument outside the documented form gives `invalid_usage` with one fixed message, also a date that the calendar does not have. An unknown ID or project gives `not_found` with its fixed message. A body that is missing, a folder, longer than 1 MiB or not UTF-8 is refused. A body of 1 MiB is written. | `arguments_outside_the_documented_shape_are_refused` |
| T4, negative | A missing configuration, a configuration that is not JSON and an incomplete configuration give `not_configured` | `a_missing_or_incomplete_configuration_is_refused` |
| T5, boundary | 60 tickets give 50 rows and `matched: 60`. Filters, `--since` and `--limit` select the documented rows. Two tickets with one creation time are in the order of their numbers. A title of 500 characters gives 200 characters and `…`. 51 children give 50 rows. | `a_list_is_bounded_and_filtered` |
| T6, boundary | A file in the form that Obsidian writes is read, and a write changes only the lines of its fields | `obsidian_style_frontmatter_is_read_and_every_other_line_is_kept` |
| T7, recovery | A file that is not a ticket, or that cannot be opened, gives `invalid_ticket` with its name and fault. Another ticket is still readable. `label` refuses labels that are not a list of text, and a label without quotes that the adapter reads as a number or without the separator characters at its ends. It takes the same labels in quotes. A folder that cannot be written gives `io_error`. After the correction the list works. The two cases with a closed file and a closed folder need a user without every privilege. | `an_unreadable_ticket_stops_the_command_and_names_the_file` |
| T8, recovery | Eight concurrent processes create eight different IDs, and eight concurrent comments and labels are all in the file | `concurrent_writers_lose_nothing` |
| T9, regression | The MCP server lists its two fixture tools and refuses a ticket tool. A fixture command prints nothing of a ticket. The help text names each ticket command. | `the_fixture_and_mcp_entry_points_stay_without_ticket_access` |
| T10, regression | An edit between read and write gives `conflict`, and the edit stays. This holds for an edit that is written into the file and for a file that is put in place. | `an_edit_between_read_and_write_blocks_the_write_and_is_kept` |
| T11, regression | An edit that is written into the file after step 3 gives `conflict`, and the edit stays | `an_edit_written_into_the_file_in_the_last_step_blocks_the_write_and_is_kept` |
| T12, negative | A name of the guard that is in use, and a link that the folder cannot make, give `guard_unavailable`. The ticket is unchanged, and the command leaves no file. For the second case, a folder takes the place of the ticket before step 3. | `an_unavailable_guard_blocks_the_write` |
| T13, negative | A linked folder and a linked file give `not_found` for each read and write, and `create` in a linked folder gives `conflict`. A file with the name of a ticket in another case gives `not_found`. A folder whose name starts with `_` is not a project. No file changes, inside or outside the folder. Two folders with one key are refused by each command for the key and by `children`: this part needs a volume that keeps case. | `links_and_names_in_another_case_are_outside_the_store` |
| T14, recovery | `create` skips a number whose file name is in use and ends with the next number. A link and a folder with the name of a ticket have no number. A project of 65 characters that exists is listed, and its ticket is read and moved, and `create` refuses it. The highest number that a name can hold ends with `conflict` and its own message. When the next 100 names are in use, it ends with `conflict`. The last part needs a volume that ignores case. A project name of 65 characters gives `invalid_usage` and makes no folder. A name of 64 characters works for `create` and for `move`. | `create_skips_a_name_in_use_and_ends_when_none_is_free` |
| T15, regression | A ticket with the access mode 640 has this mode after a comment and a move. On macOS, a ticket that its owner locked gets `guard_unavailable`, and the command leaves no file. | `a_write_keeps_the_access_mode_of_the_ticket` |
| T16, boundary | A description and a thread of 90 kB each give at most 64 KiB each, cut between characters, with `cut` and `file`. The thread keeps its newest comment. A short ticket has no `cut`, and its whole line is the documented JSON. | `a_long_text_is_cut_and_marked` |
| T17, boundary | A file with Windows line ends, a parent as a list of one link, decimal numbers and a subheading in a comment is read. A new comment goes into the existing comment section. `children` finds a child in another project and takes a limit. | `other_forms_of_a_shared_folder_are_read` |
| T18, regression | A comment that waits for its input while another command moves the ticket does not set an earlier `updated_at` | `a_writer_that_waits_for_its_input_does_not_set_an_earlier_time` |
| T19, regression | A save into the new file, after step 4 and before the first edit is back, stays in the folder and the message names it. The first edit is the ticket. The next write with the same process number gives `guard_unavailable` and removes nothing. | `an_edit_of_the_replaced_file_is_kept_when_the_first_edit_goes_back` |
| T20, recovery | A stop before step 4, before step 5, before step 6 and inside step 6 leaves a whole ticket and the replaced file under its second name. A later command with the same process number names that file. It removes no file of the stopped command, also not its `new` file. After the removal of these files a write works. | `a_stop_at_each_step_leaves_a_whole_ticket` |
| T21, recovery | While another process holds the lock, a move and a create end with `busy` and change nothing. A read still works. After the lock is free, the move works. | `a_held_lock_ends_a_write_with_busy` |
| T22, regression | A file under a name of the guard stays, also the `new` name alone, and so does a file under the name of `create`. Before the write, the command gives `guard_unavailable` and names the file. If the name comes into use after an edit, the write stays, and the message names the file with the edit. | `a_file_under_a_name_of_the_guard_is_never_removed` |
| T23, negative | A `.tracker.lock` that is a link, a pipe or a folder gives `guard_unavailable` for a move and a create. No file appears at the end of the link, and the command does not wait. | `a_lock_that_is_not_a_regular_file_is_refused` |
| T24, regression | Before the new file has the name of a ticket with the access mode 666, its mode is 600. After the write the ticket has the mode 666. | `the_new_file_is_private_until_it_replaces_the_ticket` |
| T25, boundary | Ten tickets of 60 kB give ten lines. Twenty give `too_large` and no output, and twenty with `--meta` give twenty lines. An output of exactly 1 MiB with its line end is printed, and one more byte gives `too_large`. Twenty tickets and an ID without a ticket give `too_large`, so `get` stops at the ticket that does not fit. | `a_result_over_the_limit_is_refused` |
| T26, boundary | A `## Comments` line and a `### <time>` line inside fenced code are text for `get` and for `comment`. The first comment gets its own heading after the example. `comment` refuses a ticket with fenced code without an end and writes nothing, also when the body ends that code and has a heading of its own, and when only a heading without a time stands between the code of a list item and the open code. A body of `comment` or `create` with fenced code without an end is refused, also after a line that holds only `#`. The first line of a description, of a thread and of the body of a comment keeps its indent, so a body that starts with indented code is written. | `a_heading_inside_fenced_code_stays_in_the_description` |
| T27, regression | A ticket that becomes a link while a move waits for the lock gives `not_found`. The file at the end of the link does not change. The test gives the command 500 ms to come to the lock. A command that needs longer gets the same answer from its first search, and the test then does not show the second search. | `a_ticket_that_becomes_a_link_during_the_wait_for_the_lock_is_not_followed` |
| T28, recovery | If the `old` file cannot go back in step 6, the command removes no file. The message names the `old` file and the `later` file, and the second save of the editor is in the `later` file. The message does not call the `later` file the file of the write. If the new file cannot get the `later` name because a folder has the place of the ticket, the message names the `old` file and does not say that the write is in place. If the `later` name is in use and the ticket cannot be read, the message says that the command could not read the ticket: this case needs a user without every privilege. If the `later` file is gone after the first edit is back, the message names no `later` file. | `a_withdrawal_that_cannot_end_removes_nothing` |
| T29, recovery | If the `new` file cannot get the name of the ticket in step 4, the command gives `io_error`. When a folder or another file has the place of the ticket, the replaced file keeps its `old` name, and the message does not tell the reader to remove it. When an editor wrote into the ticket first, the `old` file holds that edit, and the message does not call it the text that the command read. When the ticket is the same file, the `old` name goes. When the folder is closed, the message names the two files that stay and tells the reader to compare them before a removal: this case needs a user without every privilege. | `a_ticket_that_cannot_be_replaced_keeps_its_text` |

Seven more unit tests cover rules without a scenario of their own: `a_ticket_never_moves_back` (every state with every target), `a_change_that_writes_nothing_leaves_the_file_and_its_time`, `two_folders_with_one_key_are_refused`, `a_time_bound_has_the_form_that_the_commands_write`, `times_are_utc_calendar_dates`, `a_heading_inside_fenced_code_is_text` (the fence rule, line by line, and the count of comments) and `a_plain_number_has_one_of_the_documented_forms`.

No test covers these sentences of this document: a volume without hard links (`create`, `comment` and `move` were run by hand on an exFAT volume, also the removal of the new project folder), a `create` that cannot remove its file or its new project folder, a new file that cannot be written, the `new` file in the message of a link that fails, a command that cannot remove its `old` file or its `later` file at its end, a stop of the process by a signal or by a power loss (the tests stop the function at each step, and not inside step 7), a refusal to force a file to the disk, the length of the wait for the lock, a lock file that changes between the check and the open, `--body-file` through a link, a ticket without write access, the limit of the whole result for `projects`, `list` and `children`, a name that is too long for the write guard, a ticket of another user that the system does not let the command link, what a write does not keep except the access mode, and each sentence about the adapter. The author compared the fence rule and the number rule with the adapter on generated texts, and the reads and writes on a copy of a folder in use. These comparisons are not a part of this repository.
