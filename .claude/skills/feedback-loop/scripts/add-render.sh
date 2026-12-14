#!/usr/bin/env bash
# usage: add-render.sh <id> <before.png|-> <after.png|-> <caption> [beforeCaption] [afterCaption]
# Files are relative to @VFL_ROOT@/site/img. Same caption replaces the existing render.
set -euo pipefail
exec python3 "$(dirname "$0")/items.py" render "$@"
