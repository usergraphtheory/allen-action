#!/usr/bin/env bash
# Print a digest of the sources the allen-action binary is built from.
#
# Usage: scripts/source-digest.sh [repository-root]
#
# A build that sets ALLEN_ACTION_SOURCE_DIGEST to this value records it in the
# binary, and `allen-action version` prints it. scripts/install.sh compares the
# two, so a binary is only ever used with the copy of the action it was built
# from: a release binary for other sources is set aside and the action builds
# its own.
#
# The digest covers the workspace manifest, the lock file, the toolchain file
# and every file under crates/.
set -euo pipefail

root="${1:-$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
cd "${root}"

if command -v sha256sum >/dev/null 2>&1; then
  sha256=(sha256sum)
else
  sha256=(shasum -a 256)
fi

{
  for file in Cargo.toml Cargo.lock rust-toolchain.toml; do
    if [ -f "${file}" ]; then
      printf '%s\0' "${file}"
    fi
  done
  find crates -name target -prune -o -type f -print0
} | LC_ALL=C sort -z | xargs -0 "${sha256[@]}" | "${sha256[@]}" | cut -c1-16
