#!/usr/bin/env bash
# Packs the Frogg Worker for Windows or Linux (x64): the two programs CI built, plus a Node runtime, and playwright-core
# and Chromium for each Playwright version, laid out as the worker expects. Everything fetched is
# pinned by version and SHA-256, and none of it is run here.
# Usage: package.sh <windows|linux> <folder with frogg-worker and frogg-worker-guest> <out.zip>
#
# A Playwright version decides its Chromium and ffmpeg revisions (its browsers.json, checked below).
# The versions must match PLAYWRIGHT_VERSIONS in plugins/workers/src/daemon.ts.
set -euo pipefail
repo=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
system=$1
programs=$(realpath "$2")
out=$(realpath -m "$3")
case "$system" in
  windows) exe=.exe chrome=win64 ffmpeg_name=win64 ;;
  linux) exe="" chrome=linux64 ffmpeg_name=linux ;;
  *) echo "::error::windows or linux, not $system" && exit 1 ;;
esac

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

if [ "$system" = windows ]; then
  fetch https://nodejs.org/dist/v22.23.2/win-x64/node.exe \
    0d0f5e39f9f3d9587bc19f73eab3c2c9c4903fd02d6dbf9c853dd81b3d95fad4 "$runtime/node.exe"
else
  fetch https://nodejs.org/dist/v22.23.2/node-v22.23.2-linux-x64.tar.xz \
    d60acfe00a2932254bb0ad20e01b0d74397a0875595de719654b214f4b03f307 "$work/node.tar.xz"
  tar -xJf "$work/node.tar.xz" -C "$runtime" --strip-components=2 node-v22.23.2-linux-x64/bin/node
fi

playwright() { # <version> <sha256> <chromium revision> <its version> <sha256> <ffmpeg revision> <sha256>
  local core="$runtime/node_modules/playwright-core-${1%.*}" dir
  local chromium="$runtime/browsers/chromium-$3" ffmpeg="$runtime/browsers/ffmpeg-$6"
  mkdir -p "$core" "$chromium" "$ffmpeg"
  fetch "https://registry.npmjs.org/playwright-core/-/playwright-core-$1.tgz" "$2" "$work/core.tgz"
  fetch "https://cdn.playwright.dev/builds/cft/$4/$chrome/chrome-$chrome.zip" "$5" "$work/chromium.zip"
  fetch "https://cdn.playwright.dev/dbazure/download/playwright/builds/ffmpeg/$6/ffmpeg-$ffmpeg_name.zip" \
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
if [ "$system" = windows ]; then
  chromium_sha=(415968b02065d4a9e2c10b85f0ae9f489b8fba500e94d9d0a7b7c4852a7234c1
    9d85b561e6bcf0e5997a7abc86ace7187acfa6aca82f7808e21434bd16044af9)
  ffmpeg_sha=(8d08827c019ad36e7b9d49d3648447d884534cb2acf200e71c715f6dd834cc50
    0c4ee6c694e9bffea27128ab543ae573466c5245d7d16c054e40115d7d743874)
else
  chromium_sha=(8aac35011c18f6e2d10696154af89a5728ac2ddd6dc6fad24ffdf243c3fcfd5a
    bab3d35844e4db61a3393fef2347fb6c8f41d2e8a5eaafb2aa87e4696684d859)
  ffmpeg_sha=(ebc74fc5b94830176a3c2914ae96bd8bc7f6a91f4f33890230f84a172ee61ccc
    ee986434d158f74fb5d9c5ff1092026ceedb63f324fe90b5be89460926b7b679)
fi
playwright 1.63.0 208593d4e1bcd8f8fe5f869cad1cc332dc7f1d70dc1d58c102dc3ac36e30f26c \
  1243 153.0.8010.12 "${chromium_sha[0]}" 1011 "${ffmpeg_sha[0]}"
playwright 1.66.1 278b23535e0c0047aba3e773dc6733320afcc029d045664ee56b6e0d272ec743 \
  1260 161.0.8219.4 "${chromium_sha[1]}" 1013 "${ffmpeg_sha[1]}"

install -m 755 "$programs/frogg-worker$exe" "$root/"
install -m 755 "$programs/frogg-worker-guest$exe" "$runtime/"
mkdir -p "$(dirname "$out")"
rm -f "$out"
if [ "$system" = linux ]; then
  install -m 755 "$repo/apps/compute-worker/linux/install.sh" "$root/"
  install -m 755 "$programs/frogg-worker-window" "$runtime/"
fi
# Python rather than zip: sorted names and one fixed date, so the same inputs give the same file.
python3 -I - "$work" "$out" <<'PY'
import os, sys, zipfile
base, out = sys.argv[1:]
paths = [os.path.join(d, f) for d, _, fs in os.walk(os.path.join(base, "frogg-worker")) for f in fs]
with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
    for path in sorted(paths):
        info = zipfile.ZipInfo(os.path.relpath(path, base), (2020, 1, 1, 0, 0, 0))
        info.compress_type = zipfile.ZIP_DEFLATED
        # Zips made on Unix say which files are programs.
        info.external_attr = (0o100755 if os.stat(path).st_mode & 0o100 else 0o100644) << 16
        with open(path, "rb") as f:
            z.writestr(info, f.read())
PY
ls -l "$out"
