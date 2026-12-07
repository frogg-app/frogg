#!/usr/bin/env bash
# usage: fb-reply.sh <feedbackId> <text>   — append an agent message to that feedback conversation (atomic).
# Author defaults to "agent"; set FB_AUTHOR (e.g. your agent title) to override.
set -euo pipefail
[ $# -ge 2 ] || { echo "usage: $0 <feedbackId> <text>" >&2; exit 2; }
exec python3 "$(dirname "$0")/feedback.py" msg "$1" agent "${FB_AUTHOR:-agent}" "$2"
