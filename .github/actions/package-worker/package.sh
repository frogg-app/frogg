#!/usr/bin/env bash
# Packs the Windows Frogg Worker: the two programs CI built, plus a Node runtime, and playwright-core
# and Chromium for each Playwright version, laid out as the worker expects. Everything fetched is
# pinned by version and SHA-256, and none of it is run here.
# Usage: package.sh <folder with frogg-worker.exe and frogg-worker-guest.exe> <out.zip>
#
# A Playwright version decides its Chromium and ffmpeg revisions (its browsers.json, checked below).
# The versions must match PLAYWRIGHT_VERSIONS in plugins/workers/src/daemon.ts.
set -euo pipefail
programs=$(realpath "$1")
out=$(realpath -m "$2")

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root="$work/frogg-worker"
runtime="$root/runtime"
mkdir -p "$runtime"

fetch() { # <url> <sha256> <file>
  curl -fsSL --proto '=https' --proto-redir '=https' --retry 4 --retry-all-errors -o "$3" "$1"
  echo "$2  $3" | sha256sum -c --quiet - || {
    echo "::error::$1 is not the pinned file"
    exit 1
  }
}

fetch https://nodejs.org/dist/v22.23.2/win-x64/node.exe \
  0d0f5e39f9f3d9587bc19f73eab3c2c9c4903fd02d6dbf9c853dd81b3d95fad4 "$runtime/node.exe"

playwright() { # <version> <sha256> <chromium revision> <its version> <sha256> <ffmpeg revision> <sha256>
  local core="$runtime/node_modules/playwright-core-${1%.*}" dir
  local chromium="$runtime/browsers/chromium-$3" ffmpeg="$runtime/browsers/ffmpeg-$6"
  mkdir -p "$core" "$chromium" "$ffmpeg"
  fetch "https://registry.npmjs.org/playwright-core/-/playwright-core-$1.tgz" "$2" "$work/core.tgz"
  fetch "https://cdn.playwright.dev/builds/cft/$4/win64/chrome-win64.zip" "$5" "$work/chromium.zip"
  fetch "https://cdn.playwright.dev/dbazure/download/playwright/builds/ffmpeg/$6/ffmpeg-win64.zip" \
    "$7" "$work/ffmpeg.zip"
  tar -xzf "$work/core.tgz" -C "$core" --strip-components=1
  unzip -q "$work/chromium.zip" -d "$chromium"
  unzip -q "$work/ffmpeg.zip" -d "$ffmpeg"
  # What `playwright install` leaves to say a browser is complete.
  for dir in "$chromium" "$ffmpeg"; do
    touch "$dir/INSTALLATION_COMPLETE" "$dir/DEPENDENCIES_VALIDATED"
  done
  jq -e --arg c "$3" --arg v "$4" --arg f "$6" \
    '(.browsers[] | select(.name == "chromium") | .revision == $c and .browserVersion == $v)
      and (.browsers[] | select(.name == "ffmpeg") | .revision == $f)' \
    "$core/browsers.json" >/dev/null || {
    echo "::error::playwright-core $1 wants other Chromium or ffmpeg revisions than the pinned ones"
    exit 1
  }
}
playwright 1.63.0 208593d4e1bcd8f8fe5f869cad1cc332dc7f1d70dc1d58c102dc3ac36e30f26c \
  1243 153.0.8010.12 415968b02065d4a9e2c10b85f0ae9f489b8fba500e94d9d0a7b7c4852a7234c1 \
  1011 8d08827c019ad36e7b9d49d3648447d884534cb2acf200e71c715f6dd834cc50
playwright 1.66.1 278b23535e0c0047aba3e773dc6733320afcc029d045664ee56b6e0d272ec743 \
  1260 161.0.8219.4 9d85b561e6bcf0e5997a7abc86ace7187acfa6aca82f7808e21434bd16044af9 \
  1013 0c4ee6c694e9bffea27128ab543ae573466c5245d7d16c054e40115d7d743874

cp "$programs/frogg-worker.exe" "$root/"
cp "$programs/frogg-worker-guest.exe" "$runtime/"
mkdir -p "$(dirname "$out")"
rm -f "$out"
# Python rather than zip: sorted names and one fixed date, so the same inputs give the same file.
python3 -I - "$work" "$out" <<'PY'
import os, sys, zipfile
base, out = sys.argv[1:]
paths = [os.path.join(d, f) for d, _, fs in os.walk(os.path.join(base, "frogg-worker")) for f in fs]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for path in sorted(paths):
        info = zipfile.ZipInfo(os.path.relpath(path, base), (2020, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        info.external_attr = 0o100644 << 16
        with open(path, "rb") as f:
            z.writestr(info, f.read())
PY
ls -l "$out"
