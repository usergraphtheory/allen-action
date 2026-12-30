# allen-action

[![CI](https://github.com/usergraphtheory/allen-action/actions/workflows/ci.yml/badge.svg)](https://github.com/usergraphtheory/allen-action/actions/workflows/ci.yml)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)

A GitHub Action that runs [Allen](https://github.com/National-Compute/allen), National Compute's open-source Rust agent runtime and harness, as an AI agent in your workflows, with any LLM on [OpenRouter](https://openrouter.ai).

One step gives a model a task, a set of tools scoped to your checkout, and hard limits on turns, time and spend. The agent's answer comes back as step outputs, so the rest of the workflow decides what happens with it. The action is meant as the base for agentic workflows, and [three of them](examples/) are included: an AI code reviewer for pull requests, an issue triager, and a coding agent that opens a pull request.

```yaml
- uses: usergraphtheory/allen-action@v0
  with:
    openrouter-api-key: ${{ secrets.OPENROUTER_API_KEY }}
    model: anthropic/claude-sonnet-5.5
    prompt: Read this repository and list three things a new contributor should know.
```

This is an independent, community project. It is not made or endorsed by National Compute, who make Allen, or by OpenRouter or GitHub.

## Who it is for

- **People who use Allen** and want the harness they know running in CI, with the same tools, guard and budgets.
- **Harness engineers** who want a worked example of an agent harness wired into a CI system: how the key travels, how untrusted input is kept out of prompts, how limits are enforced, and how to test all of it against a scripted model.
- **Automation and platform engineers** who want an AI step in a workflow that is bounded, can be tested without a key, and never holds a write token.

## Contents

- [Quick start](#quick-start)
- [Try it without a key](#try-it-without-a-key)
- [What the agent can do](#what-the-agent-can-do)
- [Model and routing policy](#model-and-routing-policy)
- [Limits and stop reasons](#limits-and-stop-reasons)
- [Outputs](#outputs)
- [Inputs](#inputs)
- [Building workflows on it](#building-workflows-on-it)
- [Security](#security)
- [Versions and installation](#versions-and-installation)
- [Use it as a template](#use-it-as-a-template)
- [Testing](#testing)
- [Status](#status)
- [License](#license)

## Quick start

1. Create a key at [openrouter.ai/keys](https://openrouter.ai/keys). Give it a credit limit: it is the outer bound on what a workflow can spend.
2. Add it to your repository as the secret `OPENROUTER_API_KEY`.
3. Add a workflow:

```yaml
name: Ask the agent

on:
  workflow_dispatch:
    inputs:
      question:
        description: What do you want to know about this repository?
        required: true

permissions:
  contents: read

jobs:
  ask:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
        with:
          persist-credentials: false

      - id: agent
        uses: usergraphtheory/allen-action@v0
        with:
          openrouter-api-key: ${{ secrets.OPENROUTER_API_KEY }}
          model: anthropic/claude-sonnet-5.5
          prompt: ${{ inputs.question }}

      - run: cat "$ANSWER"
        env:
          ANSWER: ${{ steps.agent.outputs.result-file }}
```

The answer is also shown in the job summary, with the cost, the token counts and the tool calls the agent made.

`model` takes any [OpenRouter model slug](https://openrouter.ai/models). The model has to support tool calling.

## Try it without a key

With `mock-scenario` the action replays a scripted conversation instead of calling OpenRouter. Nothing is sent anywhere and nothing is spent, which makes it a cheap way to see the action work, and to test your own workflow's plumbing.

```yaml
# .github/allen/demo.yml
turns:
  - tool_calls:
      - name: read
        arguments: { path: README.md }
  - text: I read the README. It describes the project.
```

```yaml
- uses: usergraphtheory/allen-action@v0
  with:
    mock-scenario: .github/allen/demo.yml
    prompt: What is this project?
```

The tools really run, here `read` on your README, and only the model's side is scripted. The scenario format is described in [docs/testing.md](docs/testing.md#scenario-files).

## What the agent can do

By default the agent can read files in the checkout and nothing else. Everything further is switched on per step.

| Input | Tools | What they can reach |
| --- | --- | --- |
| `tools: read-only` (default) | `read`, `ls`, `find`, `grep` | Files under `working-directory` |
| `tools: coding` | the above, and `write`, `edit`, `bash` | Files under `working-directory`, and a shell on the runner |
| `tools: none` | none | Nothing: the model answers from the prompt alone |
| `git-read: true` | `git_read` | History of the checkout: status, log, show, diff, blame and similar, run without a shell |
| `github-read: true` | `github_read` | Pull requests, issues, checks and workflow runs, read through the `gh` CLI with `github-token` |
| `web-fetch: true` | `web_fetch` | Public URLs. Private, loopback and cloud metadata addresses are refused |
| `todo: true` | `todo` | A checklist the agent keeps for itself, shown in the job summary |
| `skills-dir: path` | `read_skill` | Skills (`<name>/SKILL.md`) from that directory |

A few things hold whatever is switched on:

- The file tools cannot leave `working-directory`, by path or through a symlink.
- Commands the agent runs with `bash` start with an empty environment: `PATH`, `HOME` and `TMPDIR`, plus the variables you name in `shell-env`. They do not see the job's secrets or tokens in their environment.
- Allen's guard flags destructive commands (`rm -rf`, a force push) and writes to sensitive files (`.env`, `.ssh`, git hooks). `approvals` says what happens then: `deny` refuses the action and the agent carries on, `fail` refuses it and fails the step, `allow` lets it run.
- If the working directory has an `AGENTS.md` (or `CLAUDE.md`), it is added to the system prompt, except on pull requests from forks. `project-context` controls this.
- There is no tool that writes to GitHub. The agent proposes and your workflow disposes: see [Building workflows on it](#building-workflows-on-it).

`tools: coding` gives the model a shell on the runner. Read [Security](#security) before you use it.

## Model and routing policy

OpenRouter can serve the same model from several upstream providers. These inputs say which of them may answer and how they are chosen. They are sent with every request as OpenRouter's [`provider` object](https://openrouter.ai/docs/guides/routing/provider-selection).

| Input | Sent as | Effect |
| --- | --- | --- |
| `provider-order: anthropic, amazon-bedrock` | `provider.order` | Try these providers first, in this order |
| `provider-sort: price` | `provider.sort` | Prefer the cheapest provider; also `throughput` or `latency` |
| `allow-fallbacks: false` | `provider.allow_fallbacks` | Do not fall back to other providers when the preferred ones fail |
| `zero-data-retention: true` | `provider.zdr`, `provider.data_collection: deny` | Only endpoints that do not retain or train on prompts |
| `allowed-providers: anthropic` | `provider.only` | Only these providers may answer, and every response is checked |
| `residency: us` or `eu` | `provider.data_collection: deny`, no fallbacks | The provider that answers must be on Allen's list for the region, or the run fails |

Two of these are enforced on the runner and not only requested from OpenRouter. With `residency` or `allowed-providers`, Allen checks which provider answered each request, and nothing the model wrote is used until that check has passed. An answer from any other provider ends the run with `provider_fatal_error`.

`residency` checks provider names against [a table that ships with Allen](https://github.com/National-Compute/allen/blob/main/crates/allen-types/src/residency.rs). It is a routing control, not legal advice or a guarantee about where data is processed.

`allow-fallbacks` is only sent together with one of the other routing inputs. On its own it has no effect, and the action warns about it.

Other model settings: `thinking` (reasoning effort, off by default), `temperature`, `max-output-tokens`, and `openrouter-base-url` for an OpenRouter-compatible gateway. Rate limits, transient upstream errors and dropped streams are retried up to four times per model call with backoff; `retries: false` turns that off.

## Limits and stop reasons

Every run is bounded four ways. The defaults are small on purpose.

| Input | Default | At the limit |
| --- | --- | --- |
| `max-turns` | `32` | The agent gets one more turn, without tools, to give its answer |
| `max-usd` | `1.00` | At 85% the agent is told to wrap up. At 100% the run stops |
| `max-total-tokens` | none | The run stops |
| `timeout-minutes` | `15` | At 90% the agent is told to wrap up. At 100% the run stops at its next step, and is cut off a minute later if a tool is still running |

Cost is what OpenRouter reports for each request. A request that is under way when a cap is reached is still paid for, so the total can end a little above `max-usd`. The credit limit on the key is the hard outer bound. If you point `openrouter-base-url` at a gateway that reports no cost, `max-usd` has nothing to add up: the action warns, and `max-total-tokens` is the cap to set.

Give the job a `timeout-minutes` of its own that is a few minutes longer than the action's, so that the action stops first and can still write its outputs.

The `stop-reason` output says how the run ended:

| Stop reason | Meaning | Succeeds by default |
| --- | --- | --- |
| `completed` | The agent finished | yes |
| `completed_after_final_turn` | The agent ran low on budget or time and answered without further tool use | yes |
| `max_turns` | The agent reached the turn limit and answered in its extra turn | yes |
| `hard_budget_limit` | The spend or token cap was reached, or the provider account is out of credit | no |
| `wall_clock_limit` | The time limit was reached | no |
| `provider_fatal_error` | The model provider could not be reached or refused the request | no |
| `approval_denied` | A guarded action was asked for with `approvals: fail` | no |
| `cancelled` | The job was cancelled | no |

The step succeeds when the stop reason is one of `allowed-stop-reasons` and, if you asked for JSON, the answer is valid. Otherwise it fails, and the outputs and the job summary are still written, so a later step with `if: always()` can report what happened.

## Outputs

| Output | Description |
| --- | --- |
| `result` | The agent's final answer, cut at 256 KiB |
| `result-file` | Path of a file with the full answer |
| `json` | The answer as compact JSON, when `json-output` or `json-required-keys` is set |
| `success` | `true` or `false` |
| `stop-reason` | See the table above |
| `turns`, `tool-calls` | Model turns used and tool calls made |
| `cost-usd` | Cost of the run, as a decimal such as `0.042100` |
| `input-tokens`, `output-tokens`, `cached-input-tokens` | Token counts. Cached tokens are counted apart from `input-tokens` |
| `model` | The model slug the run used |
| `session-id` | Allen's identifier for the session |
| `events-file` | JSON Lines: one record per tool call, turn and error |
| `trajectory-file` | The session as a Harbor ATIF v1.8 trajectory |
| `output-dir` | The directory that holds the three files above |
| `version` | Version of the `allen-action` binary that ran |

The files are in the runner's temporary directory and are gone when the job ends. Upload `output-dir` as an artifact to keep them. Secrets that Allen recognizes are redacted from the events and the trajectory, but both still hold everything the agent read: treat them like the job log.

## Inputs

Everything is optional except a prompt, and, without `mock-scenario`, a model and a key.

### Task

| Input | Default | Description |
| --- | --- | --- |
| `prompt` | | The task. Give this, `prompt-file`, or both |
| `prompt-file` | | A file that holds the task, for prompts too long for an input. With both, it is appended to `prompt` |
| `system-prompt` | | Replaces Allen's default system prompt preamble |
| `append-system-prompt` | | Extra instructions appended to the system prompt |
| `working-directory` | `.` | Directory the agent works in and is confined to |
| `github-context` | `true` | Append the repository, event, commit and pull request or issue number to the prompt |
| `project-context` | `auto` | Load `AGENTS.md` or `CLAUDE.md`: `true`, `false`, or `auto` (on, except for pull requests from forks) |
| `skills-dir` | | Directory of skills to offer through `read_skill` |

### Model

| Input | Default | Description |
| --- | --- | --- |
| `openrouter-api-key` | | OpenRouter API key, from a secret |
| `model` | | OpenRouter model slug |
| `openrouter-base-url` | `https://openrouter.ai/api/v1` | API base URL. Must be https unless it points at the runner |
| `provider-order` | | Providers to try, in order |
| `provider-sort` | | `price`, `throughput` or `latency` |
| `allow-fallbacks` | `true` | Allow other providers when the preferred ones fail |
| `zero-data-retention` | `false` | Only zero-data-retention endpoints |
| `residency` | `global` | `global`, `us` or `eu` |
| `allowed-providers` | | The only providers that may answer |
| `thinking` | `off` | `off`, `minimal`, `low`, `medium`, `high` or `xhigh` |
| `temperature` | | 0 to 2 |
| `max-output-tokens` | | Output token limit per model call |
| `retries` | `true` | Retry rate limits, transient errors and dropped streams |

### Tools

| Input | Default | Description |
| --- | --- | --- |
| `tools` | `read-only` | `none`, `read-only` or `coding` |
| `git-read` | `false` | Add `git_read` |
| `github-read` | `false` | Add `github_read`. Needs `github-token` |
| `github-token` | | Token for `github_read`, given to the `gh` CLI only |
| `web-fetch` | `false` | Add `web_fetch` |
| `todo` | `false` | Add `todo` |
| `shell-env` | | Names of variables to pass to `bash` commands |
| `line-numbers` | `auto` | Number the lines `read` returns: `true`, `false`, or `auto` (on for `read-only`) |
| `approvals` | `deny` | `deny`, `allow` or `fail` for guarded actions |

### Limits and output

| Input | Default | Description |
| --- | --- | --- |
| `max-turns` | `32` | Model turns allowed |
| `max-usd` | `1.00` | Spend cap in US dollars |
| `max-total-tokens` | | Token cap, input plus output |
| `timeout-minutes` | `15` | Wall-clock limit |
| `json-output` | `false` | Require the answer to be a JSON object |
| `json-required-keys` | | Top-level keys the object must have. Implies `json-output` |
| `allowed-stop-reasons` | `completed,completed_after_final_turn,max_turns` | Stop reasons that count as success |
| `summary` | `true` | Write a job summary |
| `log-tool-output` | `true` | Print tool output to the job log |

### Testing and installation

| Input | Default | Description |
| --- | --- | --- |
| `mock-scenario` | | Scenario file to replay instead of calling OpenRouter |
| `binary-path` | | An `allen-action` binary to use instead of downloading or building one |
| `release-base-url` | | Where release archives are downloaded from |
| `build-from-source` | `auto` | `auto`, `always` or `never` |

Lists take commas or line breaks. [`action.yml`](action.yml) has the full description of every input.

## Building workflows on it

The pattern in all three examples is the same: **the agent proposes, the workflow disposes**.

1. One job runs the agent with a token that can only read. Its outputs are text.
2. A second job, which never runs a model, holds the write permission and acts on that text: it posts it, or checks it against a fixed list, or applies it as a patch for a person to review.

A pull request or an issue can say anything to the agent. With this split, nothing it says can reach a write token.

| Example | Trigger | What it does |
| --- | --- | --- |
| [`code-review.yml`](examples/code-review.yml) | Pull request | Diffs the pull request, reads the changed files and posts one review comment |
| [`issue-triage.yml`](examples/issue-triage.yml) | New issue | Answers with JSON; a second job applies labels, and only labels from a fixed list |
| [`agent-task.yml`](examples/agent-task.yml) | Manual | Works on a task with the coding tools; a second job commits the change and opens a pull request |

Three habits keep such workflows safe:

- **Do not paste untrusted text into `prompt`.** Titles, bodies, comments and branch names are written by other people. Save them to a file in an earlier step and tell the agent to read the file as data, as `issue-triage.yml` does. The action's own `github-context` only adds identifiers: numbers, commit hashes and names that are validated first.
- **Pass results through the environment.** In a later step use `env: REVIEW: ${{ steps.agent.outputs.result }}` and `"$REVIEW"`. Never put `${{ ... }}` of an agent output inside a `run:` script: that is a shell injection.
- **Ask for JSON when a program reads the answer.** `json-required-keys: labels, summary` makes the step fail unless the answer is a JSON object with those keys, after one retry. Still validate the values: the model chooses them.

## Security

The short version, with the reasoning in [docs/security.md](docs/security.md):

- **Your code is sent to a model provider.** Whatever the agent reads goes to OpenRouter and to the upstream provider that serves the model. `zero-data-retention`, `residency` and `allowed-providers` narrow who that can be.
- **The key stays out of reach of the agent's tools.** It is handed to the runner process on standard input and is in no process's environment or arguments while the agent works. It is masked in logs.
- **The default tools cannot change anything.** `read-only` has no shell, no write access and no network.
- **`tools: coding` is code execution.** The model gets a shell as the runner's user. On GitHub-hosted runners that user has `sudo`, so the environment scrubbing above is hygiene, not a sandbox: treat everything the job can reach as reachable by the model. Give that job read-only permissions and no secrets it does not need, and do the privileged part in another job.
- **Text the agent reads is treated as data, but models can be talked into things.** The system prompt says so, and the action's design assumes it can fail: no write tools, permissions split across jobs, hard limits.
- **Pull requests from forks get no secrets**, so the action cannot run on them with a real model. It says so and fails. Do not switch such workflows to `pull_request_target` without reading the security notes first.
- **Use `persist-credentials: false` on `actions/checkout`** in any job that runs the agent, so the job token is not left on disk where the agent's tools could read it.
- **`web-fetch` is a way out as well as in.** An agent that has been talked into it can put what it has read into a URL.

Report vulnerabilities privately: see [SECURITY.md](SECURITY.md).

## Versions and installation

The action is a small composite action around one Rust binary.

- `@v0` follows the latest `0.x` release. `@v0.1.0` stays on one release. For the strongest pin use the full commit hash of a release.
- On first use in a job the action downloads the binary for its own version from this repository's releases and verifies its SHA-256 checksum. Later steps in the job reuse it.
- Binaries are built for Linux (x86-64 and arm64, glibc 2.35 or newer) and macOS (Apple silicon and Intel). Each carries a [build provenance attestation](docs/releasing.md#verifying-a-release).
- A binary is only used with the copy of the action it was built from. If you use a branch or a commit that no release was built from, or a platform without a binary, the action builds from source with `cargo`, which takes a few minutes. `build-from-source: never` turns that into an error, `always` skips the download.
- Windows runners are not supported.

The runner needs `bash`, `curl` and `tar`, which GitHub-hosted Linux and macOS runners have. `git-read` needs `git` and `github-read` needs the `gh` CLI.

## Use it as a template

This repository is a template. **Use this template** on GitHub gives you a copy of everything: the action, the mock, the tests, the examples and the workflows. That is a starting point for an action of your own, such as a code reviewer with your prompts and policy built in.

In the copy:

1. Run `scripts/rename.sh <owner>/<repository>`. The examples, tests and docs name the action by its repository, and this points them at yours.
2. Set `name` and `description` in `action.yml`. The GitHub Marketplace wants every action's name to be unique.
3. Change what you came to change, and keep the tests passing: `cargo test --workspace` and `tests/act/run.sh`.
4. Release as [docs/releasing.md](docs/releasing.md) describes. The binaries are built by your repository's own release workflow.

The license files stay as they are: both licenses ask you to keep the copyright notice. Add your own name beside it for your changes.

## Testing

```bash
cargo test --workspace   # unit tests, and the binary end to end against the mock
tests/act/run.sh         # the action and the examples in runner containers
```

Nothing in the test suite calls OpenRouter or GitHub. An OpenRouter mock ([`crates/openrouter-mock`](crates/openrouter-mock)) replays scripted conversations over the same streaming wire format and checks what the action sends. `tests/act/run.sh` uses [act](https://github.com/nektos/act) to run real workflows in runner containers, with the binary installed from a release archive the way a job installs it. [docs/testing.md](docs/testing.md) has the details.

## Status

This is version 0.1.0, the first release, and it is young.

- Tested: the Rust test suite, and the action, the installer and the three examples in runner containers on Linux x86-64, all against the mock.
- Not covered by the automated tests: the live OpenRouter API. The mock follows OpenRouter's documented wire format and the behaviour Allen's own client expects, but it is a mock. [`live.yml`](.github/workflows/live.yml) is a manual workflow that runs two small tasks against the real API; run it once after you set up a key.
- macOS and arm64 are built and tested by the CI workflow on GitHub-hosted runners. The simulator tests are Linux x86-64 only.

Things it does not do yet: Windows runners, a tool that writes to GitHub, running the agent in a sandbox. See the [changelog](CHANGELOG.md).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option, the same terms as Allen. Unless you say otherwise, any contribution you submit for inclusion in this project is licensed the same way, without additional terms.

Release archives include the licenses of the crates that are compiled into the binary.

The agent runtime is [Allen](https://github.com/National-Compute/allen) by National Compute. This project packages it for GitHub Actions and is responsible for its own mistakes.
