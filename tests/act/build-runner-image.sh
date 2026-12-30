#!/usr/bin/env bash
# Build a small Ubuntu image for act to use as the job container.
#
# The usual choice is ghcr.io/catthehacker/ubuntu:act-latest, and run.sh uses
# it by default. This script is for machines that cannot pull from a container
# registry: it bootstraps Ubuntu from the package archive and imports the
# result into the local Docker daemon. It needs root, debootstrap and Docker.
#
#   sudo tests/act/build-runner-image.sh [image-tag]
#   ACT_IMAGE=allen-action/act-runner:noble tests/act/run.sh
#
# Environment: SUITE, the Ubuntu release to build (default noble, which also
# names the image tag), and MIRROR (default archive.ubuntu.com).
set -euo pipefail

suite="${SUITE:-noble}"
image="${1:-allen-action/act-runner:${suite}}"
mirror="${MIRROR:-http://archive.ubuntu.com/ubuntu}"
# What the action and the test workflows call: bash and coreutils come with
# minbase, the rest is listed here. nodejs is for JavaScript actions.
packages="ca-certificates,curl,git,jq,tar,gzip,xz-utils,unzip,sudo,openssl,file,procps,nodejs"

for tool in debootstrap docker tar; do
  command -v "${tool}" >/dev/null 2>&1 || {
    echo "error: ${tool} is required" >&2
    exit 1
  }
done
if [ "$(id -u)" -ne 0 ]; then
  echo "error: debootstrap needs root; run this script with sudo" >&2
  exit 1
fi

work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

echo "Bootstrapping Ubuntu ${suite} from ${mirror}"
debootstrap --variant=minbase --components=main,universe \
  --include="${packages}" "${suite}" "${work}/rootfs" "${mirror}"

rm -rf "${work}/rootfs/var/cache/apt/archives/"*.deb "${work}/rootfs/var/lib/apt/lists/"*

echo "Importing ${image}"
tar -C "${work}/rootfs" -c . | docker import \
  --change 'ENV DEBIAN_FRONTEND=noninteractive' \
  --change 'ENV LANG=C.UTF-8' \
  --change 'CMD ["/bin/bash"]' \
  - "${image}" >/dev/null

docker image inspect "${image}" --format 'Built {{index .RepoTags 0}} ({{.Size}} bytes)'
