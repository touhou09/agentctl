# agentctl

A Rust CLI for coordinating development workflows with Orca and Obsidian Kanban. The M0 milestone establishes the architecture and a small executable interface proof.

## Try the fixture interface

With a stable Rust toolchain (including Cargo):

```sh
cargo build --locked
target/debug/agentctl fixture status demo-project demo-workflow
target/debug/agentctl fixture preview-request demo-project DEMO-1 sample-request-1 development
target/debug/agentctl mcp --stdio --fixture < examples/mcp-session.jsonl
```

All three commands use synthetic data. The preview is stateless. The optional MCP server exposes two read-only tools over local stdio and ends when its input closes. It has no runtime, ticket, filesystem, model, or GitHub integration. The CLI and the MCP server share one typed router and one grant check, and both refuse anything that is not listed.

The M1 workflow engine and its SQLite store are a library in the same crate. They run only in tests with simulated sources and effects. No command uses them yet.

## Documentation

- [M0 architecture and phased backlog](docs/m0-architecture.md)
- [M1 workflow engine: status, test map and limits](docs/m1-workflow-engine.md)
- [Reuse audit and migration plan](docs/reuse-and-migration.md)
- [Gemini-facing MCP contract and compatibility](docs/gemini-mcp.md)
- [Personal HTTPS MCP bridge assessment (design only)](docs/https-bridge-design.md)
- [Development workflow: acceptance scenarios, checks, Feature Map and review decision](docs/development-workflow.md)
- [Incident extension for a running service (design only, optional)](docs/incident-extension.md)
- [한국어 사용 안내](docs/guide.ko.md)
