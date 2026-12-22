# agentctl

A Rust CLI that takes one local Markdown ticket to a pull request with green CI. A person merges,
or the engine does with `"auto_merge"`; the next `run` closes the ticket.
The engine keeps the order of the steps and their conditions. AI does only two steps: `claude`
implements, and `codex` reviews in a read-only sandbox.

```sh
cargo build --locked
cd path/to/repository
agentctl run path/to/DEMO-1.md     # start or resume; stops at waiting for merge, done or blocked
agentctl status DEMO-1             # the record and the live state
agentctl retry DEMO-1              # after the fix limit: fixes 0, acceptance items read again
```

The repository needs a `.agentctl.json` with its check commands, for example
`{"checks": ["cargo test"]}`, and `gh` signed in. The engine merges only when
`.agentctl.json` has `"auto_merge"` (see [docs/engine.md](docs/engine.md)); by default a person merges.

## Documentation

- [Engine: steps, record, configuration, failures](docs/engine.md)
- [Development workflow: tests and local CI](docs/development-workflow.md)
