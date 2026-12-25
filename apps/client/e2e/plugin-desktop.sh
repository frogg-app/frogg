#!/usr/bin/env bash
# Runs plugin-desktop.mts, the plugin walk in the real Linux desktop app, in a container: its own
# network, so the app can't find a daemon you run (it looks on 9969 and 9999), and its own home,
# session bus and display. The checkout is mounted read-only. Needs docker.
#
#   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
#   (cd apps/client && cargo build -p frogg-app --features tauri/custom-protocol)
#   apps/client/e2e/plugin-desktop.sh [directory for screenshots]
#
# Env: PAGES_APP, another build of the app inside this checkout (a release one, say).
set -euo pipefail
root=$(cd "$(dirname "$0")/../../.." && pwd)
image=frogg-plugin-desktop-e2e
docker build -q -t "$image" - >/dev/null <<'DOCKER'
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      webkit2gtk-driver libwebkit2gtk-4.1-0 libayatana-appindicator3-1 librsvg2-2 libssl3 \
      xvfb xauth dbus ca-certificates git fonts-dejavu-core xdotool \
    && rm -rf /var/lib/apt/lists/*
DOCKER
shots=()
if [ $# -gt 0 ]; then
  mkdir -p "$1"
  shots=(-v "$(realpath "$1"):/shots" -e PAGES_SHOTS=/shots)
fi
node=$(dirname "$(dirname "$(realpath "$(command -v node)")")")
exec docker run --rm --init --user "$(id -u):$(id -g)" --shm-size 1g --cap-add SYS_ADMIN \
  --security-opt seccomp=unconfined --security-opt apparmor=unconfined \
  -v "$root:$root:ro" -v "$node/bin/node:/usr/local/bin/node:ro" --tmpfs /tmp:exec,mode=1777 \
  ${PAGES_APP:+-e PAGES_APP="$(realpath "$PAGES_APP")"} -e HOME=/tmp/home -e FROGG_E2E_CONTAINER=1 "${shots[@]}" -w "$root" "$image" \
  sh -c 'mkdir -p "$HOME" && exec dbus-run-session -- xvfb-run -a -s "-screen 0 1440x960x24" \
    node --import tsx apps/client/e2e/plugin-desktop.mts'
