#!/usr/bin/env bash
# Install the Discord triage dispatch timer and the 2-minute watch timer as systemd user units (Linux).
set -euo pipefail
dir="$(cd "$(dirname "$0")" && pwd)/systemd"
repo=~/.frogg/discord-triage/repo
units=~/.config/systemd/user
[ -d "$repo" ] || git -C "$(dirname "$0")/../.." worktree add --detach "$repo" origin/frogg-next
mkdir -p "$units"
cp "$dir"/frogg-discord-triage.{service,timer} "$dir"/frogg-discord-watch.{service,timer} "$units"/
# The watch runs against the same daemon as dispatch: reuse dispatch's drop-ins (FROGG_HOME etc.).
if [ -d "$units/frogg-discord-triage.service.d" ]; then
  mkdir -p "$units/frogg-discord-watch.service.d"
  cp "$units"/frogg-discord-triage.service.d/*.conf "$units/frogg-discord-watch.service.d/"
fi
systemctl --user daemon-reload
systemctl --user enable --now frogg-discord-triage.timer frogg-discord-watch.timer
systemctl --user list-timers 'frogg-discord-*' --no-pager
