# Security

## Reporting a vulnerability

Report privately through GitHub: open the repository's **Security** tab and choose **Report a vulnerability**. Please do not open a public issue for anything exploitable.

You will get an acknowledgement, and a fix or a decision is published as a GitHub security advisory.

Only the latest release is supported. Fixes are not backported.

## What counts

The action runs a model with tools inside your CI. Reports are welcome for anything that lets it do more than the documentation says:

- The OpenRouter key or a GitHub token reaching the model, the log, an output, the job summary or a file the action writes.
- A file tool reading or writing outside `working-directory`.
- Text from a file, a diff, an issue or a model answer acting as a workflow command, forging a step output, or changing the job summary's structure.
- An event's title, body, comment or branch name reaching the prompt through the action itself.
- The guard, the spend cap or another limit being bypassed.
- The install script running a binary that failed its checksum, or fetching one over an insecure connection.
- A release artifact that does not match the tagged source.

A model being talked into a wrong answer by what it reads is a known limit of the technology, not a vulnerability in this project. A way for that to cause harm despite the measures in [docs/security.md](docs/security.md) is one.

Problems in Allen itself belong with [Allen](https://github.com/National-Compute/allen). If you are not sure which side a problem is on, report it here.

## What this project commits to

- No telemetry. The action contacts the API base URL you configure and downloads its own release. Beyond that it contacts crates.io if it has to build from source, GitHub through the `gh` CLI if `github-read` is on, and whatever the agent asks for if `web-fetch` is on.
- Releases are built by GitHub Actions from a tagged commit, with checksums and build provenance attestations. No binary is uploaded by hand.
- Third-party actions in this repository's workflows are pinned to a commit.
- The documentation says where the protection ends. See [docs/security.md](docs/security.md#what-the-action-does-not-do).

## Using the action safely

The [security model](docs/security.md) has the full list. The three that matter most:

1. Give the job that runs the agent read-only permissions, and do anything that needs a write token in a separate job.
2. Set a credit limit on the OpenRouter key.
3. Keep `tools: coding` for tasks and inputs you trust.
