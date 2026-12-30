#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

[ "$(./greet.sh)" = "Hello, world!" ]
[ "$(./greet.sh Ada)" = "Hello, Ada!" ]
echo "all tests passed"
