#!/usr/bin/env bash
# Install the Discord triage timer as a systemd user unit (Linux).
set -euo pipefail
dir="$(cd "$(dirname "$0")" && pwd)/systemd"
mkdir -p ~/.config/systemd/user
cp "$dir"/frogg-discord-triage.{service,timer} ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now frogg-discord-triage.timer
systemctl --user list-timers frogg-discord-triage.timer --no-pager
