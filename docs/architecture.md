# How it is built

A map of the repository for people who want to change it.

## The pieces

```text
action.yml              the action: inputs, outputs, two steps
scripts/install.sh      step 1: find, download or build the binary
scripts/run.sh          step 2: start the binary with the key on standard input
crates/allen-action     the binary: reads inputs, runs the agent, writes outputs
crates/openrouter-mock  the OpenRouter mock, as a library and a program
examples/               workflows built on the action
tests/act/              the action in runner containers
```

The action is a composite action. All logic that is more than plumbing is in Rust; the two shell scripts install the binary and hand it the key.

## What happens in a step

1. **`scripts/install.sh`** reads the version from `Cargo.toml` and computes a digest of the Rust sources (`scripts/source-digest.sh`). It looks for a binary that reports that version and that digest: in the tool cache, then in the release for that version, then by building one. `binary-path` skips all of this.
2. **`scripts/run.sh`** takes the key out of the environment and starts `allen-action run --api-key-stdin` with the key on standard input. Every hop is an `exec`, so the binary has the step's process id and receives the interrupt when the job is cancelled.
3. **`inputs.rs`** reads the `INPUT_*` variables that `action.yml` set, one per input. The table in that file is the single list of inputs: `action.yml`, the README and `allen-action inputs` are all checked against it by `tests/action_manifest.rs`.
4. **`github.rs`** reads the runner's environment and the event payload, and keeps only validated identifiers from it.
5. **`config.rs`** turns raw inputs into a `Config` or a clear error. Policy decisions live here: what `auto` means on a fork, which stop reasons succeed, what must not reach the shell.
6. **`run.rs`** builds an Allen agent from the `Config` and runs one session:
   - provider: `openrouter/<model>` over OpenRouter's chat completions API, at `openrouter-base-url`,
   - routing: a `ProviderPolicy` and a `ResidencyPolicy`,
   - tools: assembled one by one from Allen's harness, on a workspace root that confines them,
   - limits: turns, spend, tokens and wall clock, with a final tool-less turn,
   - approvals: a handler that answers Allen's guard according to `approvals`,
   - events: a callback into `track.rs`.
7. **`track.rs`** follows the session's events: it streams text and tool calls to the log through `console.rs`, counts, and writes the events file.
8. **`report.rs`** decides success, and writes the outputs, the job summary and the annotations.

The exit status is 0 on success, 1 when the run did not meet its success criteria, and 2 when the inputs were invalid.

## How Allen is used

Allen is a library, not a program. This project depends on its crates from crates.io (`allen-agent`, `allen-harness`, `allen-model`, `allen-runtime`, `allen-store`, `allen-types`) and adds no patches.

From Allen: the agent loop, the OpenRouter client and its streaming parser, retries, the tools, workspace confinement, the guard, budgets, residency verification, secret redaction and the trajectory export.

From this project: everything a GitHub Actions job needs around that. Inputs and outputs, the runner's log conventions, the key's path into the process, the policy for forks and tokens, the job summary, installation, and the mock.

A few decisions that are easy to undo by accident:

- **Retries are Allen's runtime retries**, not a retry policy wrapped around the provider. Only the runtime can recover a stream that broke after it had started.
- **The session store is in memory.** A step is one session. Nothing is resumed.
- **Tools are assembled by hand** in `run.rs`, not taken from a preset, so that each input maps to exactly the tools the README names.
- **The log is written through `console.rs` only.** It wraps untrusted text in `::stop-commands::` markers. A `println!` elsewhere would bypass that.
- **No `unsafe`.** Both crates forbid it.

## The source digest

`scripts/source-digest.sh` hashes `Cargo.toml`, `Cargo.lock` and every file under `crates/`. A build that sets `ALLEN_ACTION_SOURCE_DIGEST` to that value records it, and `allen-action version` prints it on a second line. The install script accepts a cached or downloaded binary only if that line matches the digest of the action's own files.

The point is to keep `action.yml` and the binary from drifting apart. A workflow that uses a commit between releases gets a binary built from that commit, not the last release's binary with a newer `action.yml`.

## The mock

`crates/openrouter-mock` has two halves: `scenario.rs` parses and validates scenario files and checks requests against expectations; `server.rs` serves the API and records what it saw. [testing.md](testing.md) describes how it is used.
