#!/usr/bin/env bash
# Point a copy of this repository at its own name.
#
# Usage: scripts/rename.sh <owner>/<repository>
#
# For a repository made from this one with "Use this template". The examples,
# the tests and the documentation name the action by its repository. This
# replaces that name in every tracked file, and the owner in CODEOWNERS.
#
# It leaves alone the license files, the name of the binary, and `name` in
# action.yml: set that one yourself, because the GitHub Marketplace wants
# every action's name to be unique.
set -euo pipefail

new="${1:-}"
if ! printf '%s' "${new}" | grep -Eq '^[A-Za-z0-9][A-Za-z0-9-]*/[A-Za-z0-9._-]+$'; then
  echo "usage: $0 <owner>/<repository>" >&2
  exit 2
fi

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "${root}"

# The current name is whatever Cargo.toml says, so this can be run again.
old="$(sed -n 's#^repository = "https://github.com/\(.*\)"$#\1#p' Cargo.toml)"
[ -n "${old}" ] || {
  echo "cannot read the current repository name from Cargo.toml" >&2
  exit 1
}
if [ "${old}" = "${new}" ]; then
  echo "The repository is already named ${new}."
  exit 0
fi

changed=0
while IFS= read -r -d '' file; do
  case "${file}" in
    LICENSE-* | Cargo.lock) continue ;;
  esac
  if [ -f "${file}" ] && grep -Iq -F -- "${old}" "${file}"; then
    sed -i.rename-backup -e "s#${old}#${new}#g" "${file}"
    rm -f "${file}.rename-backup"
    changed=$((changed + 1))
  fi
done < <(git ls-files -z)

if [ -f .github/CODEOWNERS ]; then
  sed -i.rename-backup -e "s#@${old%%/*}\$#@${new%%/*}#" .github/CODEOWNERS
  rm -f .github/CODEOWNERS.rename-backup
fi

echo "Renamed ${old} to ${new} in ${changed} file(s)."
echo "Still yours to do: set \`name\` and \`description\` in action.yml, and review README.md."
