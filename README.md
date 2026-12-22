# agentctl

A Rust CLI for coordinating development workflows with Orca and Obsidian Kanban. The M0 milestone establishes the architecture and a small executable interface proof. `agentctl dev` is a first local workflow for real work. The ticket commands read real local data.

## Develop one Epic locally

`agentctl dev` takes one Epic through a checked plan, failing tests, code and the project checks (`scripts/ci.sh` for a Rust crate, `scripts/check.sh app` for a Tauri app, `npm run check` and `npm test` for a Node package) in one worktree. It returns a short brief for the next action and stops for the owner. `agentctl dev derive` makes the plan from the Epic, and `agentctl dev dispatch` starts one implementer through the local Orca CLI when you ask for it. After the owner approves a revision, `agentctl dev pr open` pushes it and opens one pull request. It never merges. A conversational model can write the plan instead: you import its JSON, or a local MCP client submits it, and you confirm the exact plan in a terminal. The [plan quickstart (Korean)](docs/plan-quickstart.ko.md) has the steps, and the [schema](schemas/agentctl-plan-v1.schema.json) is versioned. The [Korean guide](docs/dev-mvp.ko.md) has the commands and the limits.

## Try the fixture interface

With a stable Rust toolchain (including Cargo):

```sh
cargo build --locked
target/debug/agentctl fixture status demo-project demo-workflow
target/debug/agentctl fixture preview-request demo-project DEMO-1 sample-request-1 development
target/debug/agentctl mcp --stdio --fixture < examples/mcp-session.jsonl
```

All three commands use synthetic data. The preview is stateless. With `--fixture`, the optional MCP server exposes two read-only tools over local stdio and ends when its input closes. It has no runtime, ticket, filesystem, model, or GitHub integration. The CLI and the MCP server share one typed router and one grant check, and both refuse anything that is not listed.

## Read local tickets

`agentctl ticket` reads a folder of Markdown tickets, one file per ticket. The owner's configuration file names the folder. Only `move` writes, and only with `"write": true` in that file.

```sh
export AGENTCTL_CONFIG=/absolute/path/to/config.json   # {"tickets": {"root": "/absolute/path/to/tickets"}}
target/debug/agentctl ticket projects
target/debug/agentctl ticket list demo --state started --state review
target/debug/agentctl ticket get DEMO-1 --comments
target/debug/agentctl ticket children DEMO-1
target/debug/agentctl ticket ready demo --under DEMO-1 --limit 1
target/debug/agentctl ticket tree DEMO-1
target/debug/agentctl ticket move DEMO-1 --to started   # needs "write": true
```

A result is JSON, one line for each ticket of a `get` and one line for each other command. A list has a limit on its rows, and a `get` has a limit on its texts. The whole result has a limit of 1 MiB. A symbolic link in the folder is not a project and not a ticket. The commands have no grant: the configuration file and the access of the OS user are their boundary. The MCP server does not expose them. See [ticket commands](docs/tickets.md).

## Documentation

- [M0 architecture and phased backlog](docs/m0-architecture.md)
- [Reuse audit and migration plan](docs/reuse-and-migration.md)
- [Gemini-facing MCP contract and compatibility](docs/gemini-mcp.md)
- [Personal HTTPS MCP bridge assessment (design only)](docs/https-bridge-design.md)
- [Development workflow: acceptance scenarios, checks, Feature Map and review decision](docs/development-workflow.md)
- [Ticket commands: configuration, folder format, result size and scenarios](docs/tickets.md)
- [Incident extension for a running service (design only, optional)](docs/incident-extension.md)
- [한국어 사용 안내](docs/guide.ko.md)
- [한국어: 로컬 개발 작업 안내](docs/dev-mvp.ko.md)
- [한국어: 대화형 LLM으로 계획 만들기](docs/plan-quickstart.ko.md), [프롬프트](docs/plan-prompt.ko.md), [예시](examples/plan-v1.ko.json)
