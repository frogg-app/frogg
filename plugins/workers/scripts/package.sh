#!/usr/bin/env bash
# Lays out the plugin as it is published, ready for `frogg plugins pack`. The frogg-plugins repository
# runs this from a pinned commit; it works the same anywhere with Docker, Node and esbuild on npm's path.
# Usage: package.sh <new folder>
#
# - The hub is built in a pinned image: the same compiler and paths every time, and an old glibc (2.31),
#   so it runs on older systems than the one that builds it.
# - `pack` keeps only dist, assets and the files at the top, so bin and client go below assets.
# - Frogg Worker itself is far over the size limit. The plugin gets it later; see src/worker-app.ts.
set -euo pipefail
image=rust:1.97.1-slim-bullseye@sha256:b015aa055657c177e783b690c79b0517cda38fae1fa677b133a954d61f4afdc3
plugin=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$plugin/../.." && pwd)
out=$(realpath -m "$1")
[[ ! -e "$out" ]] || { echo "error: $out exists already" >&2; exit 1; }

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/cargo" "$work/target"
docker run --rm --platform linux/amd64 --user "$(id -u):$(id -g)" \
  -v "$repo/apps/compute-worker:/src:ro" -v "$work/cargo:/cargo" -v "$work/target:/target" \
  -e CARGO_HOME=/cargo -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}" \
  -w /src "$image" cargo build --release --locked --bin frogg-workers-hub
npm run --prefix "$plugin" build

mkdir -p "$out/dist" "$out/assets/bin/linux-x64"
cp "$plugin/frogg-plugin.json" "$plugin/package.json" "$plugin/README.md" "$out/"
cp "$plugin/dist/daemon.js" "$out/dist/"
cp -R "$plugin/client" "$out/assets/client"
install -m 755 "$work/target/release/frogg-workers-hub" "$out/assets/bin/linux-x64/"
