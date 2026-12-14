#!/usr/bin/env bash
# Install the system libraries headless Chromium needs for this repo's
# Playwright and Vitest browser tests (apps/ui `browser` project, Playwright
# e2e, scripts/ci/branding-browser.mjs, docs screenshots). For these tests
# only: not a dev-machine baseline, and nothing another repo needs.
# Run as root after `npm ci`. Safe to re-run: every step is a no-op when
# already satisfied.
#
#   sudo bash scripts/dev/browser-test-setup.sh [--user <name>] [--dry-run] [--only <step>]
#
#   --user <name>  who runs the tests, checked after the install. Default: the
#                  owner of this checkout (root on a CI VM that cloned as root).
#   --dry-run      list what is missing and what would run; change nothing.
#                  Needs no root, nor does --only check.
#
# Steps (for --only): deps, check.
#
# WHAT IT INSTALLS
#   deps      `playwright install-deps chromium`, run with the repo's pinned
#             Playwright: the same apt packages as CI's
#             `npx playwright install --with-deps chromium`, chosen by
#             Playwright for this distro and release (NSS/NSPR, ALSA, GBM,
#             mesa, fonts, xvfb, ...). Playwright supports Ubuntu 22.04/24.04
#             and Debian 12/13; elsewhere it falls back to its Ubuntu list
#             and says so.
#   check     as --user: Playwright reports no missing system dependency, the
#             user's Chromium build is downloaded, and headless Chromium
#             launches.
#
# Not here: the browser itself. Each user downloads it into their own
# ~/.cache/ms-playwright with `npx playwright install chromium` (no root);
# `check` says so when it is missing.

set -uo pipefail

DRY=0
ONLY=""
CHECK_USER=""
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
PW_CLI=$ROOT/node_modules/playwright/cli.js

while [ $# -gt 0 ]; do
  case $1 in
    --user) CHECK_USER=$2; shift 2 ;;
    --dry-run) DRY=1; shift ;;
    --only) ONLY=$2; shift 2 ;;
    -h | --help) sed -n '2,32p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
case $ONLY in "" | deps | check) ;; *) echo "unknown step: $ONLY (deps, check)" >&2; exit 2 ;; esac

c_ok=$'\e[32m'; c_no=$'\e[31m'; c_wa=$'\e[33m'; c_hd=$'\e[1;36m'; c_off=$'\e[0m'
[ -t 1 ] || { c_ok=; c_no=; c_wa=; c_hd=; c_off=; }
step() { printf '\n%s-- %s%s\n' "$c_hd" "$*" "$c_off"; }
ok() { printf '  %sok%s   %s\n' "$c_ok" "$c_off" "$*"; }
warn() { printf '  %swarn%s %s\n' "$c_wa" "$c_off" "$*"; }
die() { printf '  %sfail%s %s\n' "$c_no" "$c_off" "$*"; exit 1; }
want() { [ -z "$ONLY" ] || [ "$ONLY" = "$1" ]; }
indent() { sed 's/^/       /'; }

[ "$(uname -s)" = Linux ] || die "Linux only; on macOS and Windows Playwright needs no system packages"
command -v apt-get >/dev/null || die "needs an apt-based distro: Playwright's install-deps only knows apt"
command -v node >/dev/null || die "node is not on PATH for $(id -un)"
[ -f "$PW_CLI" ] || die "no Playwright in $ROOT/node_modules: run npm ci first (as the test user)"
PW_VERSION=$(node -p "require('$ROOT/node_modules/playwright/package.json').version")

[ -n "$CHECK_USER" ] || CHECK_USER=$(stat -c %U "$ROOT")
id -u "$CHECK_USER" >/dev/null 2>&1 || die "user $CHECK_USER does not exist: pass --user <name>"
# check only reads, so it also runs under --dry-run when asked for by name.
RUN_DEPS=0; RUN_CHECK=0
want deps && RUN_DEPS=1
want check && { [ "$DRY" = 0 ] || [ "$ONLY" = check ]; } && RUN_CHECK=1
if [ "$(id -u)" -ne 0 ]; then
  [ "$RUN_DEPS" = 0 ] || [ "$DRY" = 1 ] || die "run this as root: sudo bash $0 (or --dry-run to only look)"
  [ "$RUN_CHECK" = 0 ] || [ "$CHECK_USER" = "$(id -un)" ] \
    || die "only root can check as $CHECK_USER: run as root, or pass --user $(id -un)"
fi

# Run a command as CHECK_USER from a login shell in the checkout: what that
# user gets is what counts, not root's environment.
as_user() {
  if [ "$(id -un)" = "$CHECK_USER" ]; then
    (cd "$ROOT" && bash -lc "$1")
  else
    runuser -u "$CHECK_USER" -- bash -lc "cd $(printf %q "$ROOT") && $1"
  fi
}

# `install-deps --dry-run` simulates the apt install and lists only what is
# missing; exit 1 means something is. Playwright warns rather than fails on a
# platform it has no list for, so that warning is turned into a failure here.
probe_deps() {
  local out rc
  out=$(node "$PW_CLI" install-deps --dry-run chromium 2>&1)
  rc=$?
  if grep -q "Cannot install dependencies" <<<"$out"; then
    printf '%s\n' "$out" | indent
    die "Playwright $PW_VERSION has no dependency list for this platform"
  fi
  grep -q "BEWARE" <<<"$out" && warn "$(grep BEWARE <<<"$out")"
  PROBE_OUT=$out
  return $rc
}

# ------------------------------------------------------------------- deps
if [ "$RUN_DEPS" = 1 ]; then
  step "Chromium system dependencies (Playwright $PW_VERSION)"
  if probe_deps; then
    ok "already present"
  elif ! grep -q "^Missing system dependencies" <<<"$PROBE_OUT"; then
    printf '%s\n' "$PROBE_OUT" | indent
    die "Playwright could not work out what is missing"
  elif [ "$DRY" = 1 ]; then
    printf '%s\n' "$PROBE_OUT" | indent
    printf '  %sdry%s  node %s install-deps chromium\n' "$c_wa" "$c_off" "$PW_CLI"
  else
    printf '  installing: %s\n' "$(grep '^  ' <<<"$PROBE_OUT" | xargs)"
    export DEBIAN_FRONTEND=noninteractive
    node "$PW_CLI" install-deps chromium 2>&1 | indent
    [ "${PIPESTATUS[0]}" = 0 ] || die "playwright install-deps chromium failed"
    probe_deps || { printf '%s\n' "$PROBE_OUT" | indent; die "still missing after the install"; }
    ok "installed"
  fi
fi

# ------------------------------------------------------------------ check
if [ "$RUN_CHECK" = 1 ]; then
  step "Check as $CHECK_USER"
  out=$(as_user "node $(printf %q "$PW_CLI") install-deps --dry-run chromium" 2>&1) \
    || { printf '%s\n' "$out" | indent; die "system dependencies missing: run the deps step as root"; }
  ok "system dependencies"

  # A headless launch uses the user's chromium_headless_shell build; Playwright
  # names the path it looked in when that was never downloaded.
  out=$(as_user "node -e \"require('playwright').chromium.launch().then(async b => { console.log(b.version()); await b.close() })\"" 2>&1)
  if [ $? != 0 ]; then
    if grep -q "Executable doesn't exist" <<<"$out"; then
      warn "Chromium for Playwright $PW_VERSION is not downloaded for $CHECK_USER"
      echo
      echo "  Next, as $CHECK_USER (no root): cd $ROOT && npx playwright install chromium"
      echo "  then check again: bash $0 --only check"
      exit 0
    fi
    # The log opens with Chromium's whole command line; the cause is at the end.
    printf '%s\n' "$out" | tail -n 15 | indent
    die "headless Chromium does not launch"
  fi
  ok "headless Chromium $out launches"
  echo
  echo "  Browser tests are ready, e.g.: npx vitest run --root apps/ui --project browser"
fi
