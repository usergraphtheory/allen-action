#!/usr/bin/env bash
# Start the agent. Called by action.yml after install.sh.
#
# The OpenRouter key is handed to the runner on standard input and removed
# from the environment first, so no process the agent starts can find it
# there. A GitHub token reaches the runner only through the github-token
# input, as GH_TOKEN for the gh CLI: tokens that the job put in the
# environment for other steps are removed.
#
# Every step is an exec, so the runner keeps the process id of the step and
# receives the interrupt GitHub sends when a job is cancelled. That lets it
# stop the agent and still write its outputs and summary.
set -euo pipefail

binary="${ALLEN_ACTION_BINARY:?install.sh did not report a binary}"
key="${ALLEN_ACTION_API_KEY:-${OPENROUTER_API_KEY:-}}"

unset GH_TOKEN GITHUB_TOKEN GH_ENTERPRISE_TOKEN GITHUB_ENTERPRISE_TOKEN
if [ -n "${ALLEN_ACTION_GITHUB_TOKEN:-}" ]; then
  export GH_TOKEN="${ALLEN_ACTION_GITHUB_TOKEN}"
fi

exec env \
  -u ALLEN_ACTION_API_KEY \
  -u OPENROUTER_API_KEY \
  -u ALLEN_ACTION_GITHUB_TOKEN \
  -u ALLEN_ACTION_BINARY \
  "${binary}" run --api-key-stdin < <(printf '%s' "${key}")
