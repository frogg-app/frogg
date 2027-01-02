#!/usr/bin/env bash
# Builds the sandbox image on this host, from an unpacked daemon bundle.
#
# Usage:
#   deploy/docker/sandbox/build.sh [--bundle <dir>] [--daemon <frogg-daemond>] [--tag <image>]
#                                  [--web <dist>] [--providers "claude codex"]
#
# --bundle    an unpacked daemon bundle (default: the installed Frogg Next daemon)
# --daemon    another daemon binary to put in place of the bundle's, for a development build
# --web       a built web client to put in place of the bundle's (apps/client/ui/dist)
# --tag       default: frogg-sandbox:<the daemon's version>, the name the daemon looks for
# --providers the CLIs to install (default: all). Each adds 100 to 400 MB.
#
# Other versions of a CLI: pass --build-arg after "--", e.g. -- --build-arg CODEX_VERSION=0.180.0
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
bundle="$HOME/.local/share/frogg-next/current"
daemon=""
web=""
tag=""
args=()
while [ "$#" -gt 0 ]; do
  case "$1" in
    --bundle) bundle="$2"; shift 2 ;;
    --daemon) daemon="$2"; shift 2 ;;
    --web) web="$2"; shift 2 ;;
    --tag) tag="$2"; shift 2 ;;
    --providers) args+=(--build-arg "PROVIDERS=$2"); shift 2 ;;
    --) shift; args+=("$@"); break ;;
    *) echo "unknown argument: $1" >&2; exit 1 ;;
  esac
done
bundle="$(cd "$bundle" && pwd -P)"
daemon="${daemon:-$bundle/bin/frogg-daemond}"
tag="${tag:-frogg-sandbox:$("$daemon" --version)}"

context="$(mktemp -d)"
trap 'rm -rf "$context"' EXIT
mkdir -p "$context/bundle/bin"
cp "$here/Dockerfile" "$here/entrypoint" "$context/"
cp "$daemon" "$context/bundle/bin/frogg-daemond"
# Not the bundle's Node (the image has one), nor the speech engines and the Claude SDK's own
# binary: a sandbox has no voice, and Claude runs from its CLI.
tar -C "$bundle" -cf - \
  --exclude='daemon/node_modules/sherpa-onnx*' \
  --exclude='daemon/node_modules/onnxruntime*' \
  --exclude='daemon/node_modules/@anthropic-ai' \
  daemon | tar -C "$context/bundle" -xf -
if [ -n "$web" ]; then
  page="$context/bundle/daemon/packages/server/dist/server/web-ui"
  rm -rf "$page"
  cp -r "$web" "$page"
fi

docker build --tag "$tag" "${args[@]}" "$context"
echo "$tag"
