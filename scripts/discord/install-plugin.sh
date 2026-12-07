#!/usr/bin/env bash
# Build the frogg-discord plugin and install it as a systemd user service (Linux). This takes
# over from the discord.mjs timer: it stops and disables frogg-discord-triage.timer. Run it only
# as the deliberate cut-over step (see apps/discord-plugin/README.md).
set -euo pipefail
root="$(cd "$(dirname "$0")/../.." && pwd)"
cargo build --release --locked --manifest-path "$root/apps/discord-plugin/Cargo.toml"
mkdir -p ~/.local/bin ~/.config/systemd/user
install -m 0755 "$root/apps/discord-plugin/target/release/frogg-discord" ~/.local/bin/frogg-discord
systemctl --user disable --now frogg-discord-triage.timer 2>/dev/null || true
systemctl --user disable --now frogg-discord-sidecar.service 2>/dev/null || true
rm -f ~/.config/systemd/user/frogg-discord-sidecar.service
cp "$root/scripts/discord/systemd/frogg-discord-plugin.service" ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now frogg-discord-plugin.service
systemctl --user status frogg-discord-plugin.service --no-pager | head -5
