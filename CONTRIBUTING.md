# Contributing to allen-action

Thanks for looking. Bug reports with a way to reproduce them, fixes, new examples and corrections to the docs are all welcome.

## Before you start

- For anything larger than a fix, open an issue first and say what you want to change. It saves you from writing something that does not fit.
- Security problems do not go in issues. See [SECURITY.md](SECURITY.md).
- By submitting a contribution you agree that it is licensed under the same terms as the project: MIT or Apache-2.0, at the user's option.

## Setup

You need a Rust toolchain (the minimum version is `rust-version` in `Cargo.toml`). For the container tests you also need Linux, Docker and [act](https://github.com/nektos/act).

```bash
cargo test --workspace                                    # unit and end-to-end tests
cargo fmt --all --check
cargo clippy --workspace --all-targets -- --deny warnings
shellcheck scripts/*.sh tests/act/*.sh tests/act/fake-gh
tests/act/run.sh                                          # the action in runner containers
```

No test needs an OpenRouter key or network access to OpenRouter. [docs/testing.md](docs/testing.md) describes the mock and the scenario format, and [docs/architecture.md](docs/architecture.md) says where things are.

## What a change needs

- **A test that fails without it.** Behaviour of the binary is tested end to end in `crates/allen-action/tests/`, with a scenario for the mock. Behaviour of `action.yml` or the scripts is tested by a case in `tests/act/run.sh`.
- **A new input** goes in three places: the table in `crates/allen-action/src/inputs.rs`, `action.yml` (declaration and the `INPUT_*` line of the run step) and the README. `tests/action_manifest.rs` fails until all three agree.
- **A line in `CHANGELOG.md`** under `[Unreleased]`, written for someone who uses the action.
- **No version bumps.** Versions change in release pull requests only.

## House rules

- No `unsafe`, and no `unwrap` or `expect` outside tests.
- Everything the model or a tool produced is printed through `console.rs`, which keeps it from being read as a workflow command. Do not print such text any other way.
- Text from an event (titles, bodies, comments, branch names) never goes into a prompt or a log by the action's own doing. Identifiers are validated before use.
- A new tool or a wider default needs a paragraph in [docs/security.md](docs/security.md) that says what it lets a misled agent do.
- Secrets used in tests are made up on the spot or are obviously fake. Nothing that looks like a real key is committed.
- Third-party actions in workflows and examples are pinned to a commit, with the version in a comment.
- Docs say what was tested and what was not. If something is unverified, the text says so.

## Commit messages

One plain sentence that says what the commit does, in the imperative: "Refuse plain http for the API base URL". No prefixes, no ticket numbers in the subject.

## Releases

See [docs/releasing.md](docs/releasing.md).
