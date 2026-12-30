#!/usr/bin/env bash
# Print a greeting.
set -euo pipefail

name="${1:-world}"
echo "Hello, ${name}!"
