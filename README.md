# agentctl

A Rust CLI that takes one local Markdown ticket to a reviewed commit, ready for a pull request.
The engine keeps the order of the steps and their conditions. AI does only two steps: `claude`
implements, and `codex` reviews in a read-only sandbox.

```sh
cargo build --locked
cd path/to/repository
agentctl run path/to/DEMO-1.md     # start or resume; stops at ready or blocked
agentctl status DEMO-1             # the record and the live state
agentctl retry DEMO-1              # after the fix limit: fixes 0, acceptance items read again
```

The repository needs a `.agentctl.json` with its check commands, for example
`{"checks": ["cargo test"]}`. Stage 1 stops before the pull request: it does not push.

## Documentation

- [Engine: steps, record, configuration, failures](docs/engine.md)
- [Development workflow: tests and local CI](docs/development-workflow.md)
