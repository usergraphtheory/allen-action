# Changelog

Notable changes to allen-action. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow [Semantic Versioning](https://semver.org/). While the version is below 1.0, a minor release may change inputs or defaults; the changelog says so when it does.

## [Unreleased]

## [0.1.0] - 2026-12-31

The first release.

### Added

- The action: one step that runs the [Allen](https://github.com/National-Compute/allen) agent harness (1.7.1) on a GitHub Actions runner with a model from OpenRouter, and returns the answer as step outputs.
- Routing policy inputs that map to OpenRouter's `provider` object: `provider-order`, `provider-sort`, `allow-fallbacks`, `zero-data-retention`, `allowed-providers` and `residency`. The last two are verified on the runner for every response.
- Tool presets `read-only` (the default), `coding` and `none`, and the optional tools `git_read`, `github_read`, `web_fetch`, `todo` and skills.
- Limits on turns, spend, tokens and time, with a final answer when a soft limit is reached, and `allowed-stop-reasons` to say which endings count as success.
- JSON answers that the step validates: `json-output` and `json-required-keys`.
- Outputs for the answer, the stop reason, cost and token counts, and files with the events and an ATIF v1.8 trajectory. A job summary with the same.
- Handling of the API key that keeps it out of the environment and arguments of every process, and out of reach of the agent's tools; on Linux the runner process is also closed to other processes of its user.
- Protection of the job log and the step outputs against text that imitates workflow commands.
- `mock-scenario`: replay a scripted conversation with a built-in OpenRouter mock, without a key.
- An installer that downloads the binary for the action's own version, verifies its checksum, and uses it only if it was built from the same sources as the action; otherwise it builds from source.
- Three example workflows that split privileges across two jobs: a code reviewer, an issue triager and a task runner that opens a pull request.
- `openrouter-mock`, a scripted mock of OpenRouter's streaming chat completions API, as a library and a program.
- Tests at three levels: unit tests, the binary end to end against the mock, and the action and the examples in runner containers under act.
- `scripts/rename.sh`, for repositories made from this one as a template.
- A release workflow that builds for Linux (x86-64, arm64) and macOS (Apple silicon, Intel), with checksums, build provenance attestations and the licenses of all bundled crates.

### Known limits

- No automated test calls the live OpenRouter API. The manual `Live check` workflow does.
- Windows runners are not supported.
- There is no tool that writes to GitHub, and the agent's shell is not sandboxed. See [docs/security.md](docs/security.md).

[Unreleased]: https://github.com/usergraphtheory/allen-action/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/usergraphtheory/allen-action/releases/tag/v0.1.0
