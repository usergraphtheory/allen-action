# Testing

Nothing in the automated tests calls OpenRouter or GitHub. They run against a mock of the OpenRouter API, at three levels:

| Level | Command | What runs |
| --- | --- | --- |
| Unit tests | `cargo test --workspace --lib` | Functions and modules on their own |
| The binary, end to end | `cargo test --workspace` | The real `allen-action` binary in a simulated runner environment, against the mock |
| The action, in runner containers | `tests/act/run.sh` | `action.yml`, the install script and the example workflows, in GitHub Actions runner containers under [act](https://github.com/nektos/act) |

CI runs all three, and also runs the action on real GitHub-hosted runners. [What the tests do not cover](#what-the-tests-do-not-cover) is at the end.

## The binary, end to end

The tests in `crates/allen-action/tests/` start the compiled binary the way a runner does: with `GITHUB_*` and `RUNNER_*` variables, an event payload, a workspace, and files for `GITHUB_OUTPUT` and `GITHUB_STEP_SUMMARY`. They then read what a runner would read: the exit status, the outputs, the job summary, the workflow commands in the log, the events file and the trajectory. `tests/common/mod.rs` is that simulator.

| File | Covers |
| --- | --- |
| `agent_runs.rs` | A whole run: tools, outputs, summary, files; workspace confinement |
| `limits_and_policy.rs` | Routing policy as sent on the wire, residency, retries, turn, spend and time limits, JSON output, approvals |
| `security.rs` | The key and tokens, forged workflow commands and outputs, fork pull requests, web and GitHub tools |
| `cli_and_tools.rs` | The command line, each optional tool, logging, cancellation |
| `action_manifest.rs` | `action.yml`, the input table in the code and the README agree with each other |

## The OpenRouter mock

`crates/openrouter-mock` is a small HTTP server that speaks the part of OpenRouter's API the action uses: streamed chat completions with tool calls, usage and cost. It replays a scenario file, one scripted turn per request, and checks each request against what the scenario expects.

It is used three ways:

- **Inside the action.** With the `mock-scenario` input the action starts the mock in its own process and talks to it. Nothing leaves the runner.
- **As a library**, in the Rust tests.
- **As a program**, for the container tests or your own experiments:

  ```bash
  cargo run --package openrouter-mock -- --scenario scenario.yml --listen 127.0.0.1:8787
  ```

  Point the action at it with `openrouter-base-url: http://127.0.0.1:8787/api/v1`. With `--require-api-key-env NAME` it rejects requests whose key differs from the value of that variable, the way the real API rejects a wrong key. `--requests-log FILE` records every request (never the key). On exit, the status is 0 only if every expectation held; with `--require-all-turns` every scripted turn must also have been used.

The mock follows the wire format as OpenRouter documents it, including the parts that are easy to miss: the keep-alive comment that opens a stream, the final chunk that carries usage and cost, errors that arrive inside a stream with HTTP status 200, and streams that end early. It is still a mock: see the last section.

## Scenario files

A scenario is YAML or JSON. Unknown keys are an error, so a typo does not pass silently.

```yaml
description: Read the README, then answer.
turns:
  - expect:
      tools_include: [read]
      tools_exclude: [bash]
    tool_calls:
      - name: read
        arguments: { path: README.md }
  - expect:
      last_message_role: tool
      last_message_contains: ["# My project"]
    text: The README describes the project.
    usage: { prompt_tokens: 900, completion_tokens: 12, cost: 0.0031 }
```

Top level:

| Key | Meaning |
| --- | --- |
| `description` | A note for readers |
| `turns` | The scripted responses, used in order. Required |
| `model` | Model slug to report. Default: the one each request asks for |
| `provider` | Upstream provider to report. Default: `Mock` |
| `when_exhausted` | `error` (default): a request after the last turn fails. `repeat_last`: the last turn is replayed |

Each turn:

| Key | Meaning |
| --- | --- |
| `text` | What the model says |
| `tool_calls` | Tools the model calls: a list of `name`, `arguments` and, optionally, `id` |
| `finish_reason` | Default: `tool_calls` if the turn calls tools, else `stop` |
| `usage` | `prompt_tokens`, `completion_tokens`, `cached_tokens`, `cost` in US dollars. Estimated from the text if left out |
| `provider`, `model` | Override the scenario's values for this turn |
| `error` | Fail instead of answering: `status`, `message`, and optionally `retry_after_secs` or `mid_stream: true` |
| `expect` | Checks on the request that uses this turn, below |
| `delay_ms`, `chunk_delay_ms`, `chunk_chars` | Timing and size of the streamed chunks |
| `truncate_stream` | Close the stream before it is complete, like a dropped connection |

`expect`:

| Key | The request must |
| --- | --- |
| `model` | ask for exactly this model |
| `last_message_role` | end with a message of this role: `user` or `tool` |
| `last_message_contains` | have all these strings in its last message |
| `any_message_contains` | have each of these strings in some message |
| `no_message_contains` | have none of these strings in any message |
| `system_contains` | have all these strings in the system prompt |
| `tools_include`, `tools_exclude` | offer, or not offer, these tools |
| `body` | contain this JSON. Objects match if they are a subset; other values must be equal |
| `body_absent` | not have these top-level fields |

A request that fails an expectation is answered with an error, so the run stops there, and the failure is reported: by the step when the mock is built in, by the mock's exit status when it runs on its own.

## The action, in runner containers

`tests/act/run.sh` builds the binary, packages it as a release archive with `scripts/package.sh`, and serves that archive from the mock. Each case then creates a small repository, adds a workflow that uses the action by name (`usergraphtheory/allen-action@v0`, mapped to your working copy), and runs it with act in a runner container. So the action is installed the way a real job installs it: downloaded, checked against its checksum, and cached.

```bash
tests/act/run.sh            # every case
tests/act/run.sh routed     # one case
tests/act/run.sh --list
KEEP=1 tests/act/run.sh     # keep the work directory and all logs
```

| Case | What it shows |
| --- | --- |
| `routed` | Install from a release archive; the routing policy on the wire; every output; a second step that finds the binary in the tool cache |
| `offline` | `mock-scenario` with a binary supplied through `binary-path`: no key, no network |
| `failures` | A wrong key, a guarded action under `approvals: fail` and a missing prompt each fail the step and say why |
| `hostile` | A file and an answer made of workflow commands: the runner ignores all of them |
| `tampered` | An archive that does not match its checksum is not run |
| `code-review` | [`examples/code-review.yml`](../examples/code-review.yml): the agent diffs a pull request and the second job posts one comment |
| `issue-triage` | [`examples/issue-triage.yml`](../examples/issue-triage.yml): a hostile issue; only the label from the allowed list is applied |
| `agent-task` | [`examples/agent-task.yml`](../examples/agent-task.yml): the agent edits files and runs tests; the second job pushes a branch and opens a pull request |

The examples run as written, with two inputs added so that the action downloads from and talks to the mock. `gh` is replaced by `tests/act/fake-gh`, which records its calls, and `git push` goes to a bare repository on your machine. Jobs run as root in their containers, so that repository is made shared (`git init --shared=0666`): what a job pushes can then be removed by the user who runs the script, which in CI is not root.

You need a Linux host with Docker, git, curl, a Rust toolchain and act. CI uses act 0.2.99. The runner image is `ghcr.io/catthehacker/ubuntu:act-latest`; set `ACT_IMAGE` to use another. If you cannot pull images, `sudo tests/act/build-runner-image.sh` builds a small stand-in from the Ubuntu package archive, and `ACT_IMAGE=allen-action/act-runner:noble tests/act/run.sh` uses it. The stand-in is not that image: it has only the tools the tests use, in the versions its Ubuntu release packages. A pass with it does not replace the CI job, which uses the usual image. The `issue-triage` example once passed with the stand-in and failed in CI, where the image's jq refused a filter that the stand-in's jq accepts.

The binary is built on your machine and run in the container, so the image's C library has to be at least as new as your machine's. If it is older, the installer reports that the binary does not run there: use a newer image, or build the stand-in for your own Ubuntu release: `sudo SUITE=<codename> tests/act/build-runner-image.sh` makes `allen-action/act-runner:<codename>`.

act is close to GitHub's runner but not the same. What differs here:

- act does not enforce `permissions:`, so the split of privileges between jobs is not tested by it.
- act skips `actions/checkout` and copies your directory instead.
- act masks secret values in its own log. That the key is absent from the log therefore says little; that it is absent from what the model was sent, and from the agent's shell, is checked by the mock.
- act 0.2.99 cannot serve the artifact API that `actions/upload-artifact` v7 uses. No example needs artifacts.

## On GitHub

[`ci.yml`](../.github/workflows/ci.yml) runs on every push and pull request:

- format, lint and docs with the minimum supported Rust version,
- the test suite on Linux (x86-64 and arm64) and macOS (Apple silicon and Intel), followed by the action itself with `mock-scenario` on each of those runners,
- the action built from source by its own install script,
- `shellcheck` and `actionlint`,
- the licenses of all dependencies against `about.toml`,
- `tests/act/run.sh`.

[`live.yml`](../.github/workflows/live.yml) is started by hand. It runs two small tasks against the real OpenRouter API, capped at 20 cents together: one that reads a file with a tool, and one that asks for JSON under a routing policy.

## What the tests do not cover

- **The live API.** No automated test calls OpenRouter. The mock is written from OpenRouter's documentation and from what Allen's client expects, and it can be wrong about both. Run `live.yml` after you set up a key, and again when you change the model or upgrade Allen.
- **Real models.** A scripted model always does what the scenario says. How well a real model follows the prompts, uses the tools and respects the "untrusted content" instructions is not measured here.
- **GitHub itself**: `permissions:`, the real `gh` CLI, comments, labels and pull requests. The examples' second jobs are tested against stand-ins.
- **Windows.** Not supported.
