#!/usr/bin/env bash
# Prints `runner=<JSON for runs-on>` and `worker=true|false`. Anything unreadable means no worker.
# Workers turn down pull requests, so only events in EVENTS (plugins/workers/src/github.ts) get one.
# Env: STATE, {"until": <unix seconds>, "tools": [...]}; TOOLS, names apart by spaces; OTHERWISE.
set -euo pipefail
case "${GITHUB_EVENT_NAME:-}" in
  push | workflow_dispatch | schedule | repository_dispatch | release) ;;
  *) STATE= ;;
esac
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
