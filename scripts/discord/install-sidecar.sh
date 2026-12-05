#!/usr/bin/env bash
# Build the Discord triage sidecar and install it as a systemd user service (Linux). This takes
# over from the discord.mjs timer: it stops and disables frogg-discord-triage.timer. Run it only
# as the deliberate cut-over step (see apps/discord-sidecar/README.md).
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
cargo build --release --locked --manifest-path "$root/apps/discord-sidecar/Cargo.toml"
mkdir -p ~/.local/bin ~/.config/systemd/user
install -m 0755 "$root/apps/discord-sidecar/target/release/frogg-discord" ~/.local/bin/frogg-discord
systemctl --user disable --now frogg-discord-triage.timer 2>/dev/null || true
cp "$root/scripts/discord/systemd/frogg-discord-sidecar.service" ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now frogg-discord-sidecar.service
systemctl --user status frogg-discord-sidecar.service --no-pager | head -5
