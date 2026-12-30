#!/usr/bin/env bash
# Install the allen-action binary for this runner.
#
# Called by action.yml. The binary is taken, in this order, from:
#   1. the path in the binary-path input,
#   2. the runner tool cache,
#   3. the GitHub release that matches the action's version (checksum verified),
#   4. a build from the action's own source with cargo.
#
# A binary from the cache or a release is used only if it reports the digest
# of the sources in this copy of the action (scripts/source-digest.sh). That
# keeps action.yml and the binary in step whichever ref the action is used at:
# a branch or commit that no release was built from gets a build of its own.
#
# It writes three step outputs: binary (absolute path), version, and source
# (provided, cache, release or build).
#
# Inputs, as environment variables:
#   INPUT_BINARY_PATH        path of a binary to use as is
#   INPUT_RELEASE_BASE_URL   where release assets live; default
#                            <server>/<action repository>/releases/download
#   INPUT_BUILD_FROM_SOURCE  auto (default), always or never
set -euo pipefail

log() { printf '%s\n' "$*"; }
in_group=0
group() {
  log "::group::$*"
  in_group=1
}
end_group() {
  if [ "${in_group}" -eq 1 ]; then
    log "::endgroup::"
    in_group=0
  fi
}
fail() {
  end_group
  printf '::error title=allen-action install::%s\n' "$*"
  exit 1
}

action_dir="${GITHUB_ACTION_PATH:-}"
[ -n "${action_dir}" ] || action_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
[ -f "${action_dir}/Cargo.toml" ] || fail "cannot find the action source at ${action_dir}"

version="$(awk -F'"' '
  /^\[workspace\.package\]/ { in_section = 1; next }
  /^\[/ { in_section = 0 }
  in_section && /^version[[:space:]]*=/ { print $2; exit }
' "${action_dir}/Cargo.toml")"
[ -n "${version}" ] || fail "cannot read the version from ${action_dir}/Cargo.toml"

build_mode="${INPUT_BUILD_FROM_SOURCE:-auto}"
case "${build_mode}" in
  auto | always | never) ;;
  *) fail "input build-from-source must be auto, always or never, got '${build_mode}'" ;;
esac

report() {
  # report <binary> <source>
  local reported
  reported="$("$1" version 2>/dev/null | head -n 1 || true)"
  [ -n "${reported}" ] || fail "$1 does not run on this runner"
  log "Using ${reported} (${2}) at $1"
  if [ -n "${GITHUB_OUTPUT:-}" ]; then
    {
      printf 'binary=%s\n' "$1"
      printf 'version=%s\n' "${reported#allen-action }"
      printf 'source=%s\n' "$2"
    } >>"${GITHUB_OUTPUT}"
  fi
}

# 1. A binary the workflow author supplies.
if [ -n "${INPUT_BINARY_PATH:-}" ]; then
  provided="${INPUT_BINARY_PATH}"
  case "${provided}" in
    /*) ;;
    *) provided="${GITHUB_WORKSPACE:-${PWD}}/${provided}" ;;
  esac
  [ -x "${provided}" ] || fail "binary-path ${provided} is not an executable file"
  found="$("${provided}" version 2>/dev/null | head -n 1 || true)"
  if [ -n "${found}" ] && [ "${found}" != "allen-action ${version}" ]; then
    printf '::warning title=allen-action install::binary-path holds %s, but this copy of the action is version %s\n' \
      "${found}" "${version}"
  fi
  report "${provided}" provided
  exit 0
fi

os="${RUNNER_OS:-$(uname -s)}"
arch="${RUNNER_ARCH:-$(uname -m)}"
case "${os}" in
  Linux | linux) target_os="unknown-linux-gnu" ;;
  macOS | Darwin) target_os="apple-darwin" ;;
  *) fail "${os} runners are not supported; use a Linux or macOS runner" ;;
esac
case "${arch}" in
  X64 | x86_64 | amd64) target_arch="x86_64" ;;
  ARM64 | arm64 | aarch64) target_arch="aarch64" ;;
  *) fail "${arch} runners are not supported; use an x64 or arm64 runner" ;;
esac
target="${target_arch}-${target_os}"

digest="$(bash "${action_dir}/scripts/source-digest.sh" "${action_dir}")"
[ -n "${digest}" ] || fail "cannot compute the digest of the action source"

scratch="${RUNNER_TEMP:-${TMPDIR:-/tmp}}"
install_dir="${RUNNER_TOOL_CACHE:-${scratch}}/allen-action/${version}-${digest}/${target}"
if ! mkdir -p "${install_dir}" 2>/dev/null || [ ! -w "${install_dir}" ]; then
  install_dir="${scratch}/allen-action/${version}-${digest}/${target}"
  mkdir -p "${install_dir}"
fi
binary="${install_dir}/allen-action"

# The binary runs here, has this version and was built from these sources.
belongs_here() {
  [ -x "$1" ] || return 1
  [ "$("$1" version 2>/dev/null || true)" = "allen-action ${version}"$'\n'"source: ${digest}" ]
}

# 2. An earlier job on this runner already installed it.
if belongs_here "${binary}"; then
  report "${binary}" cache
  exit 0
fi

# Put a binary into the tool cache in one step, so that a job that starts at
# the same moment on the same machine never finds half a file.
place() {
  if ! install -m 0755 "$1" "${binary}.new.$$" || ! mv -f "${binary}.new.$$" "${binary}"; then
    fail "cannot write ${binary}"
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | cut -d' ' -f1
  else
    shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

# 3. The release asset for this version and platform.
download_release() {
  local base="${INPUT_RELEASE_BASE_URL:-}"
  if [ -z "${base}" ]; then
    # A local action (uses: ./) has no repository to download from.
    [ -n "${GITHUB_ACTION_REPOSITORY:-}" ] || return 1
    base="${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_ACTION_REPOSITORY}/releases/download"
  fi
  base="${base%/}"
  local protocols
  case "${base}" in
    https://*) protocols="=https" ;;
    http://127.0.0.1:* | http://127.0.0.1/* | http://localhost:* | http://localhost/*) protocols="=http" ;;
    *) fail "release-base-url must use https, got ${base}" ;;
  esac
  command -v curl >/dev/null 2>&1 || {
    log "curl is not available, so the release cannot be downloaded."
    return 1
  }

  local asset="allen-action-v${version}-${target}.tar.gz"
  local url="${base}/v${version}/${asset}"
  local work
  work="$(mktemp -d "${scratch}/allen-action-download.XXXXXX")"
  log "Downloading ${url}"
  if ! curl --fail --silent --show-error --location --proto "${protocols}" \
    --retry 3 --retry-delay 2 --max-time 300 \
    --output "${work}/${asset}" "${url}" ||
    ! curl --fail --silent --show-error --location --proto "${protocols}" \
      --retry 3 --retry-delay 2 --max-time 60 \
      --output "${work}/${asset}.sha256" "${url}.sha256"; then
    rm -rf "${work}"
    log "No release asset for v${version} on ${target}."
    return 1
  fi

  local expected actual
  expected="$(cut -d' ' -f1 <"${work}/${asset}.sha256")"
  actual="$(sha256_of "${work}/${asset}")"
  if [ -z "${expected}" ] || [ "${expected}" != "${actual}" ]; then
    rm -rf "${work}"
    fail "checksum mismatch for ${asset}: expected '${expected}', got '${actual}'"
  fi
  log "Checksum verified: ${actual}"

  tar -xzf "${work}/${asset}" -C "${work}" allen-action ||
    fail "cannot unpack ${asset}"
  if ! belongs_here "${work}/allen-action"; then
    # A C library older than the one the release was built with, or a
    # release that was built from other sources than this copy of the action.
    log "The release binary does not run here or was built from other sources:"
    log "$("${work}/allen-action" version 2>&1 | head -n 2 || true)"
    log "wanted: allen-action ${version}, source: ${digest}"
    rm -rf "${work}"
    return 1
  fi
  place "${work}/allen-action"
  rm -rf "${work}"
}

if [ "${build_mode}" != "always" ]; then
  group "Install allen-action ${version} for ${target}"
  if download_release; then
    end_group
    report "${binary}" release
    exit 0
  fi
  end_group
fi

# 4. Build from the action's own source.
[ "${build_mode}" != "never" ] ||
  fail "no allen-action ${version} binary for ${target} matches this copy of the action and build-from-source is 'never'"
command -v cargo >/dev/null 2>&1 ||
  fail "no allen-action ${version} binary for ${target} matches this copy of the action, and cargo is not installed to build one"

group "Build allen-action ${version} from source (this takes a few minutes)"
build_dir="${scratch}/allen-action-build"
(
  # rustup reads rust-toolchain.toml from the working directory.
  cd "${action_dir}"
  ALLEN_ACTION_SOURCE_DIGEST="${digest}" \
    cargo build --release --locked --package allen-action --target-dir "${build_dir}"
)
place "${build_dir}/release/allen-action"
end_group
belongs_here "${binary}" || fail "the binary built from source does not report this version and source"
report "${binary}" build
