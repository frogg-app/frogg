#!/usr/bin/env bash
# usage: install.sh <vfl.env> [--units] [--page]
# Copies the tools into $VFL_ROOT/tools with placeholders filled. --page also seeds site/ (never overwrites
# items.json/feedback.json), --units writes systemd --user units (does not start or restart them).
# Never writes the feedback passphrase: create $VFL_ROOT/feedback-pass yourself (chmod 600).
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"; SK="$(dirname "$HERE")"
[ -f "${1:-}" ] || { echo "usage: $0 <vfl.env> [--units] [--page]" >&2; exit 2; }
set -a; . "$1"; set +a; shift
for a in "$@"; do case "$a" in --units|--page) ;; *) echo "unknown option $a" >&2; exit 2 ;; esac; done
for v in VFL_ROOT VFL_PORT VFL_CWD VFL_BRANCH VFL_HOST VFL_ACCOUNT_ID VFL_CONFIG_DIR VFL_DISCORD_THREAD VFL_DISCORD_REPO; do [ -n "${!v:-}" ] || { echo "missing $v" >&2; exit 2; }; done
VFL_APP_NAME="${VFL_APP_NAME:-Frogg}"; APP_SED=$(printf %s "$VFL_APP_NAME" | sed -e 's/[#&\\]/\\&/g')
fill() { sed -e "s#@VFL_ROOT@#$VFL_ROOT#g; s#@VFL_PORT@#$VFL_PORT#g; s#@VFL_CWD@#$VFL_CWD#g; s#@VFL_BRANCH@#$VFL_BRANCH#g; s#@VFL_HOST@#$VFL_HOST#g; s#@VFL_ACCOUNT_ID@#$VFL_ACCOUNT_ID#g; s#@VFL_CONFIG_DIR@#$VFL_CONFIG_DIR#g; s#@VFL_DISCORD_THREAD@#$VFL_DISCORD_THREAD#g; s#@VFL_DISCORD_REPO@#$VFL_DISCORD_REPO#g; s#@VFL_APP_NAME@#$APP_SED#g; s#@VFL_GH_REPO@#${VFL_GH_REPO:-frogg-app/frogg}#g; s#@HOME@#$HOME#g" "$1" > "$2"; }
mkdir -p "$VFL_ROOT"/{tools,state,site/img}
for f in "$HERE"/* "$HERE"/render/*; do [ -f "$f" ] || continue; b=$(basename "$f"); [ "$b" = install.sh ] && continue
  fill "$f" "$VFL_ROOT/tools/$b"; [ -x "$f" ] && chmod +x "$VFL_ROOT/tools/$b"; done
for a in "$@"; do case "$a" in
  --page) fill "$SK/page/index.html" "$VFL_ROOT/site/index.html"
          [ -f "$VFL_ROOT/site/items.json" ] || python3 -c 'import json,sys;print(json.dumps({"appName":sys.argv[1],"subtitle":sys.argv[2],"items":[]},ensure_ascii=False))' "$VFL_APP_NAME" "${VFL_SUBTITLE:-}" > "$VFL_ROOT/site/items.json"
          [ -f "$VFL_ROOT/site/feedback.json" ] || echo '{"feedback":[]}' > "$VFL_ROOT/site/feedback.json" ;;
  --units) mkdir -p "$HOME/.config/systemd/user"; for u in "$SK"/systemd/*.service; do fill "$u" "$HOME/.config/systemd/user/$(basename "$u")"; done
           systemctl --user daemon-reload ;;
esac; done
echo "installed into $VFL_ROOT/tools"
