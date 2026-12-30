#!/usr/bin/env bash
# Package an allen-action binary as a release asset.
#
# Usage: scripts/package.sh <binary> <target-triple> <output-dir>
#
# Writes allen-action-v<version>-<target>.tar.gz and a .sha256 file next to
# it, in the layout scripts/install.sh downloads. The release workflow and the
# local runner tests (tests/act/run.sh) both call this script, so the tests
# exercise the same packaging a release uses.
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 <binary> <target-triple> <output-dir>" >&2
  exit 2
fi
binary="$1"
target="$2"
output="$3"

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
version="$(awk -F'"' '
  /^\[workspace\.package\]/ { in_section = 1; next }
  /^\[/ { in_section = 0 }
  in_section && /^version[[:space:]]*=/ { print $2; exit }
' "${root}/Cargo.toml")"
[ -n "${version}" ] || {
  echo "cannot read the version from ${root}/Cargo.toml" >&2
  exit 1
}
[ -f "${binary}" ] || {
  echo "${binary} is not a file" >&2
  exit 1
}

asset="allen-action-v${version}-${target}.tar.gz"
stage="$(mktemp -d)"
trap 'rm -rf "${stage}"' EXIT

install -m 0755 "${binary}" "${stage}/allen-action"
names=(allen-action)
for extra in LICENSE-MIT LICENSE-APACHE NOTICE README.md THIRD-PARTY-LICENSES.md; do
  if [ -f "${root}/${extra}" ]; then
    install -m 0644 "${root}/${extra}" "${stage}/${extra}"
    names+=("${extra}")
  fi
done

mkdir -p "${output}"
output="$(cd "${output}" && pwd)"
# Fixed order, owner and times, so the same input gives the same archive.
tar_options=(--create --file - --directory "${stage}")
if tar --version 2>/dev/null | grep -q 'GNU tar'; then
  tar_options+=(--owner=0 --group=0 --numeric-owner --mtime='2000-01-01 00:00:00Z')
fi
tar "${tar_options[@]}" "${names[@]}" | gzip -9 -n >"${output}/${asset}"

(
  cd "${output}"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "${asset}" >"${asset}.sha256"
  else
    shasum -a 256 "${asset}" >"${asset}.sha256"
  fi
)
echo "${output}/${asset}"
