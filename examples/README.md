# Examples

Three workflows built on the action. Copy one into `.github/workflows/` of your repository, add an OpenRouter key as the secret `OPENROUTER_API_KEY`, and change the prompt to say what you want.

| Workflow | Trigger | What happens |
| --- | --- | --- |
| [`code-review.yml`](code-review.yml) | A pull request is opened or updated | The agent diffs the pull request and reads the changed files. A second job posts its review as one comment, updated on every push |
| [`issue-triage.yml`](issue-triage.yml) | An issue is opened | The agent reads the issue from a file and answers with JSON. A second job applies labels, and only labels from a list in the workflow |
| [`agent-task.yml`](agent-task.yml) | Started by hand, with a task | The agent edits files and runs commands. A second job commits the change to a new branch and opens a pull request |

## The shape they share

Each has two jobs.

The first runs the agent. Its token can only read the repository, and the only secret it gets is the OpenRouter key. What leaves it is text: a review, a JSON object, a patch.

The second never runs a model. It holds the permission to write, and it does one fixed thing with the text it was given. Where the text decides something, as with labels, the job checks it against a list first.

Jobs run on separate machines, so nothing an issue or a pull request says to the agent can reach the token that writes. That is the reason for the split, and it is worth keeping when you adapt these.

## Things to change

- **The model.** Any OpenRouter slug of a model that supports tool calling.
- **The prompt.** The examples are short on purpose. Say what your project cares about, or put standing instructions in an `AGENTS.md` at the root of the repository: it is added to the system prompt, except on pull requests from forks.
- **The limits.** `max-usd` is the most a single run may cost. Start low.
- **The routing.** Add `zero-data-retention: "true"`, `residency: eu` or `provider-order:` if your code may only go to certain providers. See the [README](../README.md#model-and-routing-policy).

## Things to keep

- `persist-credentials: false` on the checkout in the agent's job.
- `permissions:` at the top set to nothing, and granted job by job.
- Agent outputs passed to scripts through `env:`, never through `${{ }}` inside `run:`.
- Titles, bodies and comments saved to a file for the agent to read, never pasted into `prompt`.

## Trying an example without spending anything

`tests/act/run.sh code-review` (and `issue-triage`, `agent-task`) runs the example in a runner container against a scripted mock model, with a stand-in for the `gh` CLI. The scenarios are in [`tests/act/scenarios/`](../tests/act/scenarios/) and show what such a run looks like turn by turn. See [docs/testing.md](../docs/testing.md).

## Notes on each

**Code review.** Pull requests from forks are skipped, because they get no secrets. The comment is posted by `github-actions[bot]`, and `--edit-last` updates that account's latest comment on the pull request: if another workflow comments with the same account, give this one its own bot or drop `--edit-last`.

**Issue triage.** Create the labels first: `gh issue edit --add-label` fails for a label that does not exist.

**Agent task.** The repository has to allow GitHub Actions to create pull requests (Settings > Actions > General). Pull requests opened with the workflow token do not start other workflows; if your checks must run on them, open the pull request with a GitHub App token instead. The patch travels between the jobs as a job output, which holds up to 1 MB.
