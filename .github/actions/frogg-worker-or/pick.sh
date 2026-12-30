#!/usr/bin/env bash
# Prints `runner=<JSON for runs-on>` and `worker=true|false`. Anything unreadable means no worker.
# Env: STATE, {"until": <unix seconds>, "tools": [...]}; TOOLS, names apart by spaces; OTHERWISE.
set -euo pipefail
picked=$(jq -cn --arg state "${STATE:-}" --arg tools "${TOOLS:-}" '
  ($state | try fromjson catch null) as $s
  | ($tools | [splits("[ ,\n]+") | select(. != "")]) as $need
  | if ($s | type) == "object" and ($s.until | type) == "number" and $s.until > now
      and ($s.tools | type) == "array" and ($need - $s.tools) == []
    then ["self-hosted", "windows", "x64", "frogg-worker"] + $need else empty end')
if [ -n "$picked" ]; then
  echo "A Frogg Worker is free." >&2
  echo "runner=$picked"
  echo "worker=true"
else
  echo "No Frogg Worker is free with: ${TOOLS:-no tools}. Using $OTHERWISE." >&2
  echo "runner=$(jq -cn --arg r "$OTHERWISE" '$r')"
  echo "worker=false"
fi
