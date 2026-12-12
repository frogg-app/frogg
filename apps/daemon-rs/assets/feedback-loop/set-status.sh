#!/usr/bin/env bash
# usage: set-status.sh <id> <pending|rendering|done|no-ui|failed|iterating|blocked> [note]
# Atomically updates @VFL_ROOT@/site/items.json (sets status, statusNote, updatedAt).
# More: python3 @VFL_ROOT@/tools/items.py --help (add renders, set notes/title/area).
set -euo pipefail
[ $# -ge 2 ] || { echo "usage: $0 <id> <status> [note]" >&2; exit 2; }
exec python3 "$(dirname "$0")/items.py" status "$@"
