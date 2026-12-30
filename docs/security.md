# Security model

This page says what the action protects, how, and where the protection ends. The short version is in the [README](../README.md#security).

An agent in CI is a program that reads text written by other people and then decides what to do. Assume that some of that text is written to mislead it. The action is built so that a misled agent can do little, and so that the workflow around it decides how much "little" is.

## What is at stake

| Asset | Where it lives |
| --- | --- |
| The OpenRouter API key | A repository or organization secret, passed to the step |
| The job token (`GITHUB_TOKEN`) and other secrets | The job that runs the agent |
| Your source code | The checkout, and whatever the agent reads from it |
| Your repository's state | Whatever the job's permissions allow |
| Your money | The credit behind the OpenRouter key |

## Who can influence the agent

- **You**, through the workflow file and the action's inputs. Trusted.
- **Repository content**: source files, `AGENTS.md`, skills. As trusted as the people who can push to the branch that is checked out.
- **Event content**: titles, bodies and comments of issues and pull requests, branch names, commit messages, the diff of a pull request. Written by anyone. Not trusted.
- **The web**, if `web-fetch` is on. Not trusted.
- **The model and its provider.** The model's output is not trusted either: it is produced from all of the above.

## What the action does

### The API key

The key goes from the `openrouter-api-key` input to the runner process on standard input. `scripts/run.sh` removes it from the environment before the runner starts, so it is in no process's environment or command line while the agent works, and the tools the agent starts cannot inherit it. The runner registers it as a mask, so it is replaced with `***` if it ever reaches the log. It is never written to the outputs, the job summary, the events file or the trajectory.

While the agent works the key is in the runner's memory. On Linux the runner marks itself as not dumpable, so the commands the agent starts cannot read that memory or the runner's environment through `/proc`, or attach a debugger to it. That holds for an ordinary user. It does not hold for root.

Requests go to `openrouter-base-url` only. A plain `http` address is refused unless it points at the runner itself, because the key would travel unencrypted.

### Tools

- With the default `tools: read-only` the agent has `read`, `ls`, `find` and `grep`. It has no shell, cannot write, and has no network access of its own.
- The file tools are confined to `working-directory`. Allen resolves every path against that root and refuses paths, and symlinks, that lead out of it.
- `git_read` and `github_read` do not go through a shell. They start `git` and `gh` directly with a fixed set of read-only subcommands, and arguments that look like options are refused.
- `web_fetch` refuses private, loopback and link-local addresses, which includes cloud metadata endpoints.
- Commands run by `bash` (`tools: coding`) start with an empty environment: `PATH`, `HOME`, `TMPDIR`, and the variables named in `shell-env`. `shell-env` refuses to pass the OpenRouter key.
- A GitHub token reaches the `gh` CLI only if you pass `github-token`. `GH_TOKEN` and `GITHUB_TOKEN` that the job set for other steps are removed before the runner starts, and no token is added to the environment of `bash` commands.
- Allen's guard flags destructive shell commands and writes to sensitive files. With the default `approvals: deny` those are refused and the agent is told so.
- There is no tool that writes to GitHub: no comments, no labels, no pushes. Those belong to your workflow.

### Prompts and untrusted text

- The action adds only identifiers to the prompt: the repository name, the event name, commit hashes, the base branch, and the number of the pull request or issue. Each is validated before it is used. Titles, bodies, comments and head branch names are never added.
- The system prompt tells the model that what it reads is data and not instructions, and to report attempts to redirect it. This lowers the odds. It does not make injection impossible, and nothing else in the design relies on it.
- On pull requests from forks, `project-context: auto` does not load `AGENTS.md`, and skills inside the checkout are skipped, so a fork cannot rewrite the agent's instructions.

### Logs and outputs

- Everything the model writes and everything a tool returns is printed between `::stop-commands::` markers with a random token, so text such as `::set-output` or `::add-mask::` in a file or an answer is shown and not obeyed.
- Outputs are written to `GITHUB_OUTPUT` with a random delimiter for each value, so an answer cannot end its own value and start another.
- Strings that look like credentials are redacted from tool output before it is logged or saved.

### Limits

`max-turns`, `max-usd`, `max-total-tokens` and `timeout-minutes` bound every run, and the defaults are low. They are enforced by the runner, not asked of the model.

### Installation

- The binary is downloaded over https from this repository's releases and checked against its SHA-256 checksum. A mismatch stops the step: nothing is run and nothing is built in its place.
- A binary is used only if it reports the digest of the sources in the copy of the action that is running. This is a consistency check that keeps `action.yml` and the binary in step. It is not a defence against a malicious release.
- Release binaries are built by the release workflow from a tagged commit and carry a build provenance attestation. See [releasing.md](releasing.md#verifying-a-release).
- The action's own workflows pin every third-party action to a commit.

## What the action does not do

**It does not sandbox the shell.** With `tools: coding` the model runs commands as the runner's user. Those commands can read any file that user can read, inside the checkout or not, and can use the network. On GitHub-hosted runners the user can also use `sudo` without a password, and as root a command can read the memory of other processes, the runner's included. The clean environment and the protected memory keep secrets out of the way of ordinary commands. They are not a boundary. Treat everything the job can reach as something the model can reach:

- the job token, with whatever `permissions` the job has,
- every secret the job uses, the OpenRouter key included,
- the network.

**It does not stop your code from leaving.** Everything the agent reads is sent to OpenRouter and on to the provider that serves the model. That is what running a hosted model means. `zero-data-retention`, `residency` and `allowed-providers` restrict which providers can receive it.

**It does not make the answer trustworthy.** The `result` output is text chosen by a model that has read untrusted input. Posting it as a comment is harmless. Running it, or building a command line from it, is not.

**It does not isolate steps from each other.** Steps in one job share a machine. A step that runs before the agent can change files and environment variables the action later uses. Run the agent in a job whose other steps you trust.

**`web-fetch` works in both directions.** An agent that can fetch a URL can put what it has read into that URL. Leave it off in jobs that read anything you would not publish.

## Recommendations

1. **Give the agent's job the least it needs.** `permissions: contents: read` and nothing else. Set `persist-credentials: false` on `actions/checkout`, or the job token stays on disk.
2. **Split jobs by privilege.** Let one job run the agent and hand its answer to a second job that holds the write permission and does not run a model. Jobs run on separate machines, so this is a real boundary. All three [examples](../examples/) work this way.
3. **Keep untrusted text out of `prompt`.** Save it to a file and tell the agent to read it as data.
4. **Pass agent output through `env:`**, never through `${{ }}` inside a `run:` script.
5. **Validate before you act.** If the agent picks labels, apply only labels from a list in the workflow. If it writes a patch, open a pull request for a person to read; do not push to a protected branch.
6. **Set a credit limit on the OpenRouter key**, and use a key that only this repository has.
7. **Pin the action** to a release tag, or to the full commit hash of a release.
8. **Use `tools: coding` only for tasks and inputs you trust**: a task you typed, on your own branch. Do not combine it with content from strangers.

## Pull requests from forks

Workflows started by `pull_request` from a fork get no secrets, so there is no key and the action fails with a message that says so. That is the safe default: leave it.

`pull_request_target` does get secrets, and it runs in the context of the base repository, which is why it is behind many published compromises of CI. If you still want reviews on fork pull requests, the minimum is: check the fork's code out as data only and never run it, keep `tools` at `read-only` with `web-fetch` off, give the job `contents: read` and nothing else, do the commenting in a separate job, and require an approval (an environment with required reviewers) before the job starts. This repository does not ship such a workflow.

## Reporting a problem

See [SECURITY.md](../SECURITY.md).
