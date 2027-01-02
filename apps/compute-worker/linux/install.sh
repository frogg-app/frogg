#!/usr/bin/env bash
# Installs Frogg Worker for this user: ./install.sh [--yes] [<pairing link>], or ./install.sh --uninstall
# It asks before each step that needs an administrator. The worker itself never runs as one.
set -euo pipefail
here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
to="$HOME/.local/lib/frogg-worker"
unit="$HOME/.config/systemd/user/frogg-worker.service"
profile=/etc/apparmor.d/frogg-worker-bwrap
yes=false link=""

die() {
  echo "$*" >&2
  exit 1
}
[ "$(id -u)" != 0 ] || die "Run this as the user who will lend the PC, not as root."

if [ "${1:-}" = --uninstall ]; then
  systemctl --user disable --now frogg-worker.service 2>/dev/null || true
  rm -rf "$to"
  rm -f "$unit" "$HOME/.local/bin/frogg-worker"
  systemctl --user daemon-reload
  echo "Removed. Settings and logs are still in ~/.frogg-worker."
  [ ! -e "$profile" ] || echo "To remove the AppArmor rule too: sudo apparmor_parser -R $profile && sudo rm $profile"
  exit 0
fi
for arg in "$@"; do
  case "$arg" in
    --yes) yes=true ;;
    -*) die "usage: ./install.sh [--yes] [<pairing link>] | --uninstall" ;;
    *) link=$arg ;;
  esac
done
[ "$(uname -m)" = x86_64 ] || die "Frogg Worker needs a 64-bit Intel or AMD PC."
if [ ! -x "$here/frogg-worker" ] || [ ! -d "$here/runtime" ]; then
  die "Extract the whole archive and run this from there."
fi

ask() { # <what and why>
  echo "$1"
  $yes && return
  [ -t 0 ] || die "Run it in a terminal, or with --yes."
  read -rp "Go on? [y/N] " answer
  [[ "$answer" == [yY]* ]] || die "Stopped. Nothing was installed."
}

# The browser's libraries. A sandbox sees this system's own.
missing() {
  find "$here/runtime/browsers" -name chrome -type f -exec ldd {} + | awk '/not found/ {print $1}' | sort -u
}
# curl and unzip are how the worker gets its updates.
need=()
command -v bwrap >/dev/null || need+=(bubblewrap)
for tool in curl unzip; do command -v "$tool" >/dev/null || need+=("$tool"); done
if [ ${#need[@]} -gt 0 ]; then
  ask "These packages are needed and not installed yet: ${need[*]}. Bubblewrap makes the sandbox that jobs run in."
  if command -v apt-get >/dev/null; then
    sudo apt-get update && sudo apt-get install -y "${need[@]}"
  elif command -v dnf >/dev/null; then
    sudo dnf install -y "${need[@]}"
  elif command -v pacman >/dev/null; then
    sudo pacman -S --needed --noconfirm "${need[@]}"
  elif command -v zypper >/dev/null; then
    sudo zypper install -y "${need[@]}"
  else
    die "Install them, then run this again."
  fi
fi
if [ -n "$(missing)" ]; then
  if command -v apt-get >/dev/null; then
    ask "The browser needs libraries this system doesn't have:"$'\n'"$(missing)"
    core=("$here"/runtime/node_modules/playwright-core-*)
    "$here/runtime/node" "${core[-1]}/cli.js" install-deps chromium
  fi
  [ -z "$(missing)" ] || die "Install the packages with these libraries, then run this again:"$'\n'"$(missing)"
fi

# The status window behind the icon. A PC without a desktop has no use for it, and everything else works
# without it.
window_works() { ! ldd "$here/runtime/frogg-worker-window" 2>/dev/null | grep -q "not found"; }
if [ -n "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ] && ! window_works; then
  if command -v apt-get >/dev/null; then
    webkit="apt-get install -y libwebkit2gtk-4.1-0"
  elif command -v dnf >/dev/null; then
    webkit="dnf install -y webkit2gtk4.1"
  elif command -v pacman >/dev/null; then
    webkit="pacman -S --needed --noconfirm webkit2gtk-4.1"
  else
    webkit=""
  fi
  if [ -n "$webkit" ]; then
    ask "The window behind the status bar icon needs WebKitGTK, which isn't installed yet."
    # shellcheck disable=SC2086 # words, not one name
    sudo $webkit || true
  fi
  window_works || echo "The status window can't open without WebKitGTK 4.1. The icon's menu works without it."
fi

if ! "$here/frogg-worker" --check; then
  restricted=$(cat /proc/sys/kernel/apparmor_restrict_unprivileged_userns 2>/dev/null || echo 0)
  [ "$restricted" = 1 ] || die "Fix that, then run this again."
  ask "Ubuntu lets only listed programs make sandboxes. This adds Bubblewrap to the list ($profile).
Any program on this PC can then use Bubblewrap to get a user namespace, as on other Linux systems."
  sudo tee "$profile" >/dev/null <<PROFILE
# Lets Frogg Worker's jobs run in a sandbox.
abi <abi/4.0>,
include <tunables/global>
profile frogg-worker-bwrap $(readlink -f "$(command -v bwrap)") flags=(unconfined) {
  userns,
}
PROFILE
  sudo apparmor_parser -r "$profile"
  "$here/frogg-worker" --check || die "Fix that, then run this again."
fi

systemctl --user stop frogg-worker.service 2>/dev/null || true
if [ "$here" != "$to" ]; then
  mkdir -p "$(dirname "$to")"
  rm -rf "$to.new"
  cp -a "$here" "$to.new"
  rm -rf "$to"
  mv "$to.new" "$to"
fi
mkdir -p "$HOME/.local/bin" "$(dirname "$unit")"
ln -sf "$to/frogg-worker" "$HOME/.local/bin/frogg-worker"
cat >"$unit" <<UNIT
[Unit]
Description=Frogg Worker

[Service]
ExecStart="$to/frogg-worker"
Restart=on-failure
RestartSec=5
KillMode=mixed
TimeoutStopSec=30

[Install]
WantedBy=default.target
UNIT
systemctl --user daemon-reload
systemctl --user enable --now frogg-worker.service
loginctl enable-linger 2>/dev/null ||
  echo "It runs while you are signed in. For always: sudo loginctl enable-linger $USER"
for card in /dev/dri/renderD*; do
  [ ! -e "$card" ] || [ -w "$card" ] ||
    echo "This user can't use the graphics card. To change that: sudo usermod -aG render $USER, then restart."
done
if [ -n "$link" ]; then
  sleep 2
  "$to/frogg-worker" --pair "$link"
  sleep 3
fi
echo
"$to/frogg-worker" --status
echo "Pair:       ~/.local/bin/frogg-worker --pair <link from Frogg, Workers, Install>"
echo "Then see:   ~/.local/bin/frogg-worker --status, and --help for builds, CI jobs and limits"
