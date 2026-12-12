#!/usr/bin/env bash
# Build the base agent's turn-1 rundown: project layout + rules + review-page conventions.
# Output: $VFL_STATE_DIR/rundown.md (fork.mjs hashes it; a changed rundown recreates the base).
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
: "${VFL_ROOT:=@VFL_ROOT@}" "${VFL_STATE_DIR:=$VFL_ROOT/state}" "${VFL_CWD:=@VFL_CWD@}"
: "${VFL_BRANCH:=@VFL_BRANCH@}" "${VFL_DISCORD_THREAD:=@VFL_DISCORD_THREAD@}"
: "${VFL_DISCORD_REPO:=@VFL_DISCORD_REPO@}"
: "${VFL_GH_REPO:=@VFL_GH_REPO@}" "${VFL_PLUGIN_REPO:=@HOME@/.frogg-beta/plugins/src/frogg-plugins}"
export VFL_ROOT VFL_CWD VFL_BRANCH VFL_DISCORD_THREAD VFL_DISCORD_REPO VFL_GH_REPO VFL_PLUGIN_REPO
mkdir -p "$VFL_STATE_DIR"
git -C "$VFL_CWD" fetch -q origin "$VFL_BRANCH" || true
{
  echo "# Project rundown (read once; a specific feedback item follows later)"
  echo; echo "## Conventions for this review loop"; envsubst '$VFL_ROOT $VFL_CWD $VFL_BRANCH $VFL_DISCORD_THREAD $VFL_DISCORD_REPO $VFL_GH_REPO $VFL_PLUGIN_REPO' < "$HERE/conventions.md"
  echo; echo "## Repo layout ($VFL_BRANCH, top two levels of apps/ and packages/)"
  git -C "$VFL_CWD" ls-tree -d --name-only "origin/$VFL_BRANCH" apps/ packages/ | sed 's/^/- /'
  for f in CLAUDE.md AGENTS.md; do echo; echo "## $f (origin/$VFL_BRANCH)"; git -C "$VFL_CWD" show "origin/$VFL_BRANCH:$f"; done
  echo; echo "## Review-page tools ($VFL_ROOT/tools)"
  for f in "$VFL_ROOT"/tools/*.sh "$VFL_ROOT"/tools/*.py; do [ -f "$f" ] || continue; echo "- $(basename "$f"): $(grep -m1 -E '^# ?(usage|Usage)' "$f" | sed 's/^# *//' || true)"; done
} > "$VFL_STATE_DIR/rundown.md.tmp"
mv "$VFL_STATE_DIR/rundown.md.tmp" "$VFL_STATE_DIR/rundown.md"
wc -c "$VFL_STATE_DIR/rundown.md"
