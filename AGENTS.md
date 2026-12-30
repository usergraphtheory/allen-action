# Notes for agents working on this repository

This repository is a GitHub Action that runs the Allen agent harness with OpenRouter. [docs/architecture.md](docs/architecture.md) says where things are, and [CONTRIBUTING.md](CONTRIBUTING.md) what a change needs.

## Commands

```bash
cargo test --workspace
cargo fmt --all --check
cargo clippy --workspace --all-targets -- --deny warnings
shellcheck scripts/*.sh tests/act/*.sh tests/act/fake-gh
tests/act/run.sh    # needs Linux, Docker and act; slow
```

No test needs an API key. Do not add one that does.

## Rules that are easy to break

- Text from a model or a tool goes to the log through `console.rs` only. A `println!` elsewhere lets that text act as a workflow command.
- Text from an event payload (titles, bodies, comments, branch names) never goes into a prompt or a log.
- The API key is never placed in an environment variable or an argument, and never written to a file.
- An input exists in three places: `crates/allen-action/src/inputs.rs`, `action.yml` and the README. `tests/action_manifest.rs` checks that they agree.
- No `unsafe`. No `unwrap` or `expect` outside tests.
- Do not change version numbers, and do not edit `Cargo.lock` by hand.
- Do not copy code or text from Allen into this repository. Depend on its crates.
- Documentation states what was tested and what was not. Do not write that something works unless a test or a run showed it.
