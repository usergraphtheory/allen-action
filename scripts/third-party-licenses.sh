#!/usr/bin/env bash
# Write the licenses of every crate that is compiled into the binary.
#
# Usage: scripts/third-party-licenses.sh [output-file]
#
# The default output is THIRD-PARTY-LICENSES.md at the root of the repository,
# where scripts/package.sh picks it up for release archives. Needs cargo-about
# (https://github.com/EmbarkStudios/cargo-about). Fails if a crate comes under
# a license that about.toml does not accept.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
output="${1:-${root}/THIRD-PARTY-LICENSES.md}"

cd "${root}"
# License texts are read from the downloaded crates, without the network.
cargo fetch --locked
cargo about generate --frozen --fail \
  --manifest-path crates/allen-action/Cargo.toml --config about.toml \
  about.hbs --output-file "${output}"
echo "${output}"
