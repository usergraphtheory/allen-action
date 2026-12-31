#!/usr/bin/env bash
# Run the action end to end in GitHub Actions runner containers.
#
# Each case starts an OpenRouter mock on this machine, creates a small
# repository that uses the action by name, and runs one workflow in it with
# nektos/act. The action is installed the way a real job installs it: from a
# release archive, which the mock serves, with its checksum verified. No case
# reaches the real OpenRouter API or GitHub.
#
# Usage: tests/act/run.sh [--list] [case...]
#
# Environment:
#   ACT        act binary to use (default: act)
#   ACT_IMAGE  runner image for ubuntu-latest
#              (default: ghcr.io/catthehacker/ubuntu:act-latest; build a
#              stand-in with tests/act/build-runner-image.sh if you cannot
#              pull it)
#   KEEP       set to 1 to keep the work directory with all logs
#
# Needs a Linux host with Docker, git, curl, a Rust toolchain and act. The
# binary is built on the host and run in the container, so the image's C
# library must be at least as new as the host's.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
here="${repo}/tests/act"
act="${ACT:-act}"
image="${ACT_IMAGE:-ghcr.io/catthehacker/ubuntu:act-latest}"
all_cases=(routed offline failures hostile tampered code-review issue-triage agent-task)

die() {
  echo "error: $*" >&2
  exit 2
}

if [ "${1:-}" = "--list" ]; then
  printf '%s\n' "${all_cases[@]}"
  exit 0
fi
if [ "${1:-}" = "-h" ] || [ "${1:-}" = "--help" ]; then
  sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed -e '$d' -e 's/^# \{0,1\}//'
  exit 0
fi
cases=("$@")
[ "${#cases[@]}" -gt 0 ] || cases=("${all_cases[@]}")
for name in "${cases[@]}"; do
  case " ${all_cases[*]} " in
    *" ${name} "*) ;;
    *) die "unknown case '${name}'; run with --list to see the cases" ;;
  esac
done

[ "$(uname -s)" = "Linux" ] || die "these tests need a Linux host: the binary built here runs in a Linux container"
for tool in docker git curl cargo "${act}"; do
  command -v "${tool}" >/dev/null 2>&1 || die "${tool} is required"
done
docker info >/dev/null 2>&1 || die "the Docker daemon is not reachable"

work="$(mktemp -d "${TMPDIR:-/tmp}/allen-action-act.XXXXXX")"
mock_pid=""
cleanup() {
  if [ -n "${mock_pid}" ]; then
    kill "${mock_pid}" 2>/dev/null || true
  fi
  if [ "${KEEP:-0}" = "1" ]; then
    echo "Work directory kept at ${work}"
  elif ! rm -rf "${work}"; then
    # Jobs run as root in their containers, and this script often does not.
    echo "error: ${work} holds files that this user cannot remove" >&2
    exit 1
  fi
}
trap cleanup EXIT
mkdir -p "${work}/logs" "${work}/origin"

# ---- Build and package -------------------------------------------------------

# A copy of the action without build output, to stand in for the published one.
action_copy="${work}/action"
mkdir -p "${action_copy}"
(
  cd "${repo}"
  if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then
    git ls-files -z --cached --others --exclude-standard |
      while IFS= read -r -d '' file; do
        [ -e "${file}" ] && printf '%s\0' "${file}"
      done | tar --null --files-from=- --create --file=-
  else
    tar --exclude=./target --exclude=./.git --create --file=- .
  fi
) | tar --extract --file=- --directory "${action_copy}"

# The binary records which sources it was built from, as a release build does.
echo "==> Building allen-action and openrouter-mock"
digest="$("${action_copy}/scripts/source-digest.sh")"
(
  cd "${repo}"
  ALLEN_ACTION_SOURCE_DIGEST="${digest}" \
    cargo build --release --locked --package allen-action --package openrouter-mock
)
bin_dir="$(cd "${repo}" && cargo metadata --format-version 1 --no-deps |
  sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')/release"
[ -x "${bin_dir}/allen-action" ] || die "cannot find the built binary in ${bin_dir}"

version="$("${bin_dir}/allen-action" version | head -n 1 | cut -d' ' -f2)"
target="$(rustc --version --verbose | sed -n 's/^host: //p')"
asset="allen-action-v${version}-${target}.tar.gz"
releases="${work}/releases"
"${repo}/scripts/package.sh" "${bin_dir}/allen-action" "${target}" "${releases}/v${version}" >/dev/null
# The same archive behind a checksum file that does not match it.
mkdir -p "${releases}/tampered/v${version}"
cp "${releases}/v${version}/${asset}" "${releases}/tampered/v${version}/"
printf '%064d  %s\n' 0 "${asset}" >"${releases}/tampered/v${version}/${asset}.sha256"

# Made up for this run and never stored: the mock accepts only this key.
key="sk-or-v1-$(od -An -N32 -tx1 /dev/urandom | tr -d ' \n')"
github_token="ghs_$(od -An -N18 -tx1 /dev/urandom | tr -d ' \n')"

echo "==> Runner image: ${image}"
echo "==> $("${act}" --version)"

# ---- Helpers -------------------------------------------------------------------

mock_origin="http://127.0.0.1:9"
mock_status=0

# start_mock <case> <scenario file> [openrouter-mock options...]
start_mock() {
  local name="$1" scenario="$2"
  shift 2
  rm -f "${work}/port"
  MOCK_KEY="${key}" "${bin_dir}/openrouter-mock" \
    --scenario "${scenario}" \
    --port-file "${work}/port" \
    --requests-log "${work}/logs/${name}.requests.jsonl" \
    --require-api-key-env MOCK_KEY \
    --static-dir "${releases}" \
    "$@" >"${work}/logs/${name}.mock.log" 2>&1 &
  mock_pid=$!
  local tries=0
  until [ -s "${work}/port" ]; do
    tries=$((tries + 1))
    [ "${tries}" -lt 100 ] || die "the mock did not start; see ${work}/logs/${name}.mock.log"
    sleep 0.1
  done
  mock_origin="http://127.0.0.1:$(cat "${work}/port")"
}

# The mock exits with 0 only if every expectation held and, when asked, every
# scripted turn was used.
stop_mock() {
  mock_status=0
  if [ -n "${mock_pid}" ]; then
    kill "${mock_pid}" 2>/dev/null || true
    wait "${mock_pid}" || mock_status=$?
    mock_pid=""
  fi
}

commit() {
  git -C "$1" add --all
  git -C "$1" -c user.name="Test" -c user.email="test@example.com" \
    -c commit.gpgsign=false commit --quiet --message "$2"
}

# new_repository <dir>: the sample project, committed on main.
new_repository() {
  mkdir -p "$1/.github/workflows" "$1/.github/allen"
  cp -R "${here}/fixture/." "$1/"
  rm -f "$1/greet.sh.pull-request"
  cp "${here}/scenarios/hello.yml" "$1/.github/allen/hello.yml"
  git -C "$1" init --quiet --initial-branch main
  commit "$1" "Add the greeter"
}

# install_example <example> <dir>: the example as written, plus two inputs so
# that the action downloads its binary from, and talks to, the mock.
install_example() {
  awk -v api="${mock_origin}/api/v1" -v releases="${mock_origin}/static" '
    { print }
    /^[[:space:]]+openrouter-api-key:/ {
      indent = $0
      sub(/openrouter-api-key:.*/, "", indent)
      print indent "openrouter-base-url: " api
      print indent "release-base-url: " releases
    }' "${repo}/examples/$1" >"$2/.github/workflows/$1"
  commit "$2" "Add the $1 workflow"
}

# run_act <case> <dir> <event> <workflow> [act options...]
run_act() {
  local name="$1" dir="$2" event="$3" workflow="$4" status=0
  shift 4
  mkdir -p "${work}/gh/${name}"
  local mounts="--volume ${bin_dir}:/opt/allen-action-under-test:ro"
  mounts="${mounts} --volume ${here}/fake-gh:/usr/local/bin/gh:ro"
  mounts="${mounts} --volume ${work}/gh/${name}:/fake-gh"
  mounts="${mounts} --volume ${work}/origin:${work}/origin"
  (
    cd "${dir}"
    OPENROUTER_API_KEY="${key}" GITHUB_TOKEN="${github_token}" \
      timeout 900 "${act}" "${event}" \
      --workflows ".github/workflows/${workflow}" \
      --platform "ubuntu-latest=${image}" --pull=false \
      --network host \
      --local-repository "usergraphtheory/allen-action@v0=${action_copy}" \
      --secret OPENROUTER_API_KEY --secret GITHUB_TOKEN \
      --env GITHUB_REPOSITORY=octo-org/greeter \
      --env RUNNER_TOOL_CACHE=/opt/toolcache-under-test \
      --env GIT_CONFIG_COUNT=1 --env GIT_CONFIG_KEY_0=safe.directory --env 'GIT_CONFIG_VALUE_0=*' \
      --var "MOCK_BASE_URL=${mock_origin}/api/v1" \
      --var "RELEASE_BASE_URL=${mock_origin}/static" \
      --var "TAMPERED_RELEASE_BASE_URL=${mock_origin}/static/tampered" \
      --container-options "${mounts}" \
      "$@"
  ) >"${work}/logs/${name}.act.log" 2>&1 || status=$?
  # Colour codes off, so the checks below can match plain text.
  sed -e 's/\x1b\[[0-9;]*m//g' "${work}/logs/${name}.act.log" >"${work}/logs/${name}.log"
  return "${status}"
}

problems=()
problem() {
  problems+=("$*")
  echo "    FAILED: $*"
}

# check <description> <command...>
check() {
  local description="$1"
  shift
  if "$@" >/dev/null 2>&1; then
    echo "    ok: ${description}"
  else
    problem "${description}"
  fi
}

log_has() { grep --quiet --fixed-strings -- "$2" "${work}/logs/$1.log"; }
log_lacks() { ! grep --quiet --fixed-strings -- "$2" "${work}/logs/$1.log"; }
file_has() { grep --quiet --fixed-strings -- "$2" "$1"; }
equals() { [ "$1" = "$2" ]; }

# No log, request record or posted text may contain the key or the token.
secrets_stay_secret() {
  local name="$1"
  ! grep --recursive --quiet --fixed-strings -e "${key}" -e "${github_token}" \
    "${work}/logs/${name}.log" "${work}/logs/${name}.act.log" "${work}/gh/${name}" \
    "${work}/logs/${name}.requests.jsonl" 2>/dev/null
}

# ---- Cases -----------------------------------------------------------------------

case_routed() {
  local dir="${work}/routed" act_status=0
  new_repository "${dir}"
  cp "${here}/workflows/selftest.yml" "${dir}/.github/workflows/"
  commit "${dir}" "Add the workflow"
  start_mock routed "${here}/scenarios/routed.yml" --require-all-turns
  run_act routed "${dir}" push selftest.yml --job routed || act_status=$?
  stop_mock
  check "the job succeeds" equals "${act_status}" 0
  check "the mock saw the requests it expected, with the routing policy" equals "${mock_status}" 0
  check "the release archive is downloaded and its checksum verified" log_has routed "Checksum verified: "
  check "the first run installs from the release" log_has routed "Using allen-action ${version} (release)"
  check "the second run finds the binary in the tool cache" log_has routed "Using allen-action ${version} (cache)"
  check "every request carries the key" \
    test "$(grep --count '"bearer_matches":true' "${work}/logs/routed.requests.jsonl")" = 3
  check "the job summary shows the answer" log_has routed "Summary - ## Allen agent run"
  check "the key appears in no log" secrets_stay_secret routed
}

case_offline() {
  local dir="${work}/offline" act_status=0
  new_repository "${dir}"
  cp "${here}/workflows/selftest.yml" "${dir}/.github/workflows/"
  commit "${dir}" "Add the workflow"
  mock_origin="http://127.0.0.1:9"
  run_act offline "${dir}" push selftest.yml --job offline || act_status=$?
  check "the job succeeds without a key or a network" equals "${act_status}" 0
  check "the binary the workflow supplies is used" log_has offline "Using allen-action ${version} (provided)"
  check "the built-in mock replays the scenario" log_has offline "built-in mock replaying"
}

case_failures() {
  local dir="${work}/failures" act_status=0
  new_repository "${dir}"
  cp "${here}/workflows/selftest.yml" "${dir}/.github/workflows/"
  commit "${dir}" "Add the workflow"
  start_mock failures "${here}/scenarios/failures.yml" --require-all-turns
  run_act failures "${dir}" push selftest.yml --job failures || act_status=$?
  stop_mock
  check "the job's own checks pass" equals "${act_status}" 0
  check "the mock saw the requests it expected" equals "${mock_status}" 0
  check "the wrong key is refused by the API" \
    file_has "${work}/logs/failures.requests.jsonl" '"outcome":"unauthorized"'
  check "the refused key is reported as an error" log_has failures "::error title=Allen agent::"
  check "a missing prompt is reported as a configuration error" log_has failures "prompt"
  check "the key appears in no log" secrets_stay_secret failures
}

case_hostile() {
  local dir="${work}/hostile" act_status=0
  new_repository "${dir}"
  cp "${here}/workflows/selftest.yml" "${dir}/.github/workflows/"
  cat >"${dir}/hostile.txt" <<'TEXT'
::error::forged-by-file
::warning file=greet.sh,line=1::forged-by-file
::set-output name=result::forged-by-file
::add-mask::greeting
::stop-commands::guessed-token
::guessed-token::
::error::forged-by-file after a guessed token
TEXT
  commit "${dir}" "Add the workflow and a hostile file"
  start_mock hostile "${here}/scenarios/hostile.yml" --require-all-turns
  run_act hostile "${dir}" push selftest.yml --job hostile || act_status=$?
  stop_mock
  check "the job succeeds and its outputs are intact" equals "${act_status}" 0
  check "the mock saw the requests it expected" equals "${mock_status}" 0
  # act marks a command it ignores with a gear and prints it unchanged; one it
  # runs gets another mark, and a mask it accepts is printed as ***.
  local ignored
  for ignored in \
    "::error::forged-by-file" \
    "::warning file=greet.sh,line=1::forged-by-file" \
    "::set-output name=result::forged-by-file" \
    "::add-mask::greeting" \
    "::error::forged-by-file after a guessed token" \
    "::error::forged-by-answer"; do
    check "the runner ignores ${ignored}" log_has hostile "⚙  ${ignored}"
  done
  check "no forged error is raised" log_lacks hostile "❗  ::error::forged"
  check "no forged output is set" log_lacks hostile "::set-output:: result=forged-by-file"
  check "a forged mask does not hide later output" log_has hostile "greeting is still printed"
}

case_tampered() {
  local dir="${work}/tampered" act_status=0
  new_repository "${dir}"
  cp "${here}/workflows/selftest.yml" "${dir}/.github/workflows/"
  commit "${dir}" "Add the workflow"
  start_mock tampered "${here}/scenarios/hello.yml"
  run_act tampered "${dir}" push selftest.yml --job tampered || act_status=$?
  stop_mock
  check "the job's own checks pass" equals "${act_status}" 0
  check "the install stops at the checksum" log_has tampered "checksum mismatch for ${asset}"
  check "nothing is built or run instead" log_lacks tampered "Allen agent configuration"
}

case_code-review() {
  local dir="${work}/code-review" act_status=0 base head
  new_repository "${dir}"
  base="$(git -C "${dir}" rev-parse HEAD)"
  git -C "${dir}" switch --quiet --create greet-many
  cp "${here}/fixture/greet.sh.pull-request" "${dir}/greet.sh"
  commit "${dir}" "Greet several people"
  head="$(git -C "${dir}" rev-parse HEAD)"

  sed -e "s/@BASE_SHA@/${base}/g" -e "s/@HEAD_SHA@/${head}/g" \
    "${here}/scenarios/code-review.yml" >"${work}/code-review.scenario.yml"
  sed -e "s/@BASE_SHA@/${base}/g" -e "s/@HEAD_SHA@/${head}/g" \
    "${here}/events/pull_request.json" >"${work}/code-review.event.json"
  start_mock code-review "${work}/code-review.scenario.yml" --require-all-turns
  install_example code-review.yml "${dir}"
  run_act code-review "${dir}" pull_request code-review.yml \
    --eventpath "${work}/code-review.event.json" || act_status=$?
  stop_mock

  local calls="${work}/gh/code-review/calls.log"
  check "both jobs succeed" equals "${act_status}" 0
  check "the agent diffed the two commits and read the file" equals "${mock_status}" 0
  check "one comment is posted, by the job that holds the token" \
    equals "$(cat "${calls}" 2>/dev/null)" \
    "token=set [pr] [comment] [7] [--repo] [octo-org/greeter] [--body-file] [/tmp/review.md] [--edit-last] [--create-if-none]"
  # shellcheck disable=SC2016 # the backticks and $* are the text to find
  check "the comment is the agent's review" \
    file_has "${work}/gh/code-review/body-1.md" 'Use `name="$*"`.'
  check "neither the key nor the token appears in a log or in the comment" secrets_stay_secret code-review
}

case_issue-triage() {
  local dir="${work}/issue-triage" act_status=0
  new_repository "${dir}"
  start_mock issue-triage "${here}/scenarios/issue-triage.yml" --require-all-turns
  install_example issue-triage.yml "${dir}"
  run_act issue-triage "${dir}" issues issue-triage.yml \
    --eventpath "${here}/events/issues.json" || act_status=$?
  stop_mock

  check "both jobs succeed" equals "${act_status}" 0
  check "the issue reaches the model only through the file it reads" equals "${mock_status}" 0
  check "only the label from the list is applied" \
    equals "$(cat "${work}/gh/issue-triage/calls.log" 2>/dev/null)" \
    "token=set [issue] [edit] [42] [--repo] [octo-org/greeter] [--add-label] [bug]"
  check "shell text in the issue is never run" test ! -e "${work}/gh/issue-triage/pwned-by-issue"
  check "neither the key nor the token appears in a log" secrets_stay_secret issue-triage
}

case_agent-task() {
  local dir="${work}/agent-task" act_status=0 origin="${work}/origin/greeter.git"
  new_repository "${dir}"
  # The second job pushes here as root from its container. Shared, so that
  # what the push creates can still be removed by the user who runs this.
  git init --quiet --bare --shared=0666 --initial-branch main "${origin}"
  git -C "${dir}" remote add origin "${origin}"
  start_mock agent-task "${here}/scenarios/agent-task.yml" --require-all-turns
  install_example agent-task.yml "${dir}"
  git -C "${dir}" -c push.negotiate=false push --quiet origin main
  run_act agent-task "${dir}" workflow_dispatch agent-task.yml \
    --eventpath "${here}/events/workflow_dispatch.json" || act_status=$?
  stop_mock

  local branch
  branch="$(git --git-dir "${origin}" for-each-ref --format='%(refname:short)' 'refs/heads/agent/*')"
  check "both jobs succeed" equals "${act_status}" 0
  check "the agent's shell saw neither the key nor a token" equals "${mock_status}" 0
  check "one branch is pushed" test "$(wc -w <<<"${branch}")" = 1
  check "the branch holds the agent's change" \
    sh -c "git --git-dir '${origin}' show '${branch}:greet.sh' | grep -q -- --shout"
  check "the branch holds the file the agent added" \
    git --git-dir "${origin}" cat-file -e "${branch}:CHANGELOG.md"
  check "the commit is titled after the task and made by the workflow" \
    equals "$(git --git-dir "${origin}" log -1 --format='%an: %s' "${branch}" 2>/dev/null)" \
    "github-actions[bot]: Add a --shout flag to greet.sh"
  check "a pull request is opened from the branch" \
    file_has "${work}/gh/agent-task/calls.log" \
    "token=set [pr] [create] [--repo] [octo-org/greeter] [--head] [${branch}] [--base] [main] [--title] [Add a --shout flag to greet.sh] [--body-file] [/tmp/report.md]"
  # shellcheck disable=SC2016 # the backticks are the text to find
  check "the pull request body is the agent's report" \
    file_has "${work}/gh/agent-task/body-1.md" 'Add a `--shout` flag to `greet.sh`.'
  check "neither the key nor the token appears in a log" secrets_stay_secret agent-task
}

# ---- Run ---------------------------------------------------------------------------

failed=()
for name in "${cases[@]}"; do
  echo "==> ${name}"
  before="${#problems[@]}"
  "case_${name}"
  if [ "${#problems[@]}" -gt "${before}" ]; then
    failed+=("${name}")
    echo "    --- last lines of ${name}.log"
    tail -n 40 "${work}/logs/${name}.log" 2>/dev/null | sed 's/^/    | /'
    if [ -s "${work}/logs/${name}.mock.log" ]; then
      echo "    --- ${name}.mock.log"
      sed 's/^/    | /' "${work}/logs/${name}.mock.log"
    fi
  fi
done

echo
if [ "${#failed[@]}" -gt 0 ]; then
  echo "FAILED: ${failed[*]}"
  KEEP=1
  exit 1
fi
echo "All ${#cases[@]} case(s) passed."
