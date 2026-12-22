# agentctl

A Rust CLI for coordinating development workflows with Orca and Obsidian Kanban. The M0 milestone establishes the architecture and a small executable interface proof. The ticket commands are the first that read real local data.

## Try the fixture interface

With a stable Rust toolchain (including Cargo):

```sh
cargo build --locked
target/debug/agentctl fixture status demo-project demo-workflow
target/debug/agentctl fixture preview-request demo-project DEMO-1 sample-request-1 development
target/debug/agentctl mcp --stdio --fixture < examples/mcp-session.jsonl
```

These three commands use synthetic data. The preview is stateless. The optional MCP server exposes two read-only tools over local stdio and ends when its input closes. It has no runtime, ticket, filesystem, model, or GitHub integration. The fixture commands and the MCP server share one typed router and one grant check, and both refuse anything that is not listed.

## Read local tickets

`agentctl ticket` reads a folder of Markdown tickets, one file per ticket. The owner's configuration file names the folder. The commands write nothing.

```sh
export AGENTCTL_CONFIG=/absolute/path/to/config.json   # {"tickets": {"root": "/absolute/path/to/tickets"}}
target/debug/agentctl ticket projects
target/debug/agentctl ticket list demo --state started --state review
target/debug/agentctl ticket get DEMO-1 --comments
target/debug/agentctl ticket children DEMO-1
target/debug/agentctl ticket ready demo --under DEMO-1 --limit 1
target/debug/agentctl ticket tree DEMO-1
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
