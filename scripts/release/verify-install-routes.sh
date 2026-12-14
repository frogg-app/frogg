#!/usr/bin/env bash
# Exercises the brand's public install routes end to end: install the
# daemon, verify it runs, uninstall it, and verify it is gone.
#
# It runs the whole cycle inside a throwaway container. That is not caution for
# its own sake: uninstall.sh calls `systemctl --user disable --now <serviceName>`
# without reference to the install dir override, so running it on this host would stop
# the real daemon -- which is the parent of any agent session running under it.
# The container has no systemd and no view of the host's services, so the same
# script that would be destructive here is inert there.
#
# Usage: scripts/release/verify-install-routes.sh [image]
#        FROGG_ROUTE_BASE=https://staging.example scripts/release/verify-install-routes.sh
#
# Names come from the prepared brand (.generated/branding/brand.json): the route
# base defaults to the directory of links.installer, and the install dir, CLI
# link and state dir follow id, cliName and homeDir.
#
# Exits non-zero if any step fails, so it works as a post-deploy smoke test for
# the Worker in deploy/install-worker.
set -euo pipefail

IMAGE="${1:-ubuntu:24.04}"
brand_field() {
  node -p "const b = require('./.generated/branding/brand.json'); String($1 ?? '')"
}
cd "$(dirname "$0")/../.."
[ -f .generated/branding/brand.json ] || node --import tsx scripts/dev/brand.mts prepare >/dev/null
BRAND_NAME=$(brand_field b.name)
BRAND_ID=$(brand_field b.id)
BRAND_CLI=$(brand_field b.cliName)
BRAND_HOME_DIR=$(brand_field b.homeDir)
BRAND_ENV_PREFIX=$(brand_field b.envPrefix)
INSTALLER=$(brand_field b.links.installer)
BASE="${FROGG_ROUTE_BASE:-${INSTALLER%/*}}"
[ -n "${BASE}" ] || { echo "Set links.installer in brand.json or FROGG_ROUTE_BASE" >&2; exit 1; }

echo "=== ${BRAND_NAME} install-route verification ==="
echo "base:  ${BASE}"
echo "image: ${IMAGE}"
echo "date:  $(date -Is)"
echo

# ---------------------------------------------------------------------------
# 1. The routes themselves, from this host.
# ---------------------------------------------------------------------------
echo "--- 1. route reachability ---"
for script in install.sh uninstall.sh install-docker.sh; do
  code=$(curl -s -o /dev/null -w '%{http_code}' "${BASE}/${script}")
  ctype=$(curl -sI "${BASE}/${script}" | awk -F': ' 'tolower($1)=="content-type"{print $2}' | tr -d '\r')
  source=$(curl -sI "${BASE}/${script}" | awk -F': ' 'tolower($1)=="x-frogg-source"{print $2}' | tr -d '\r')
  # Read the whole body then take line 1: piping curl into `head` makes curl
  # exit 23 when head closes the pipe, which trips pipefail.
  body=$(curl -fsSL "${BASE}/${script}" 2>/dev/null || true)
  first=${body%%$'\n'*}
  printf '%-20s %s  %-34s %s\n' "${script}" "${code}" "${ctype}" "${source}"
  printf '%-20s shebang: %s\n' '' "${first}"
  [ "${code}" = "200" ] || { echo "FAIL: ${script} returned ${code}"; exit 1; }
  case "${first}" in "#!"*) ;; *) echo "FAIL: ${script} is not a shell script"; exit 1 ;; esac
done
echo

echo "--- 2. allowlist holds (non-script paths are not proxied) ---"
for path in nope.sh deploy/install.sh install.sh/extra; do
  printf '  %-24s %s\n' "/${path}" "$(curl -s -o /dev/null -w '%{http_code}' "${BASE}/${path}")"
done
echo

# ---------------------------------------------------------------------------
# 3. A real install/uninstall cycle, isolated in a container.
# ---------------------------------------------------------------------------
echo "--- 3. install + uninstall cycle (container) ---"
docker run --rm -i \
  -e BASE="${BASE}" \
  -e BRAND_ID="${BRAND_ID}" \
  -e BRAND_CLI="${BRAND_CLI}" \
  -e BRAND_HOME_DIR="${BRAND_HOME_DIR}" \
  -e BRAND_ENV_PREFIX="${BRAND_ENV_PREFIX}" \
  -e DEBIAN_FRONTEND=noninteractive \
  "${IMAGE}" bash -euo pipefail -s <<'CONTAINER'
echo "[container] $(. /etc/os-release && echo "${PRETTY_NAME}") $(uname -m)"
apt-get update -qq >/dev/null 2>&1
apt-get install -y -qq curl ca-certificates >/dev/null 2>&1
curl_v=$(curl --version); echo "[container] curl $(echo "${curl_v%%$'\n'*}" | cut -d' ' -f2)"
echo

# No service manager in here, so install without one. Everything else is the
# stock path a new user gets.
# A custom brand reads only its own prefix; upstream frogg reads FROGG_.
export FROGG_NO_SERVICE=1
export "${BRAND_ENV_PREFIX}_NO_SERVICE=1"
install_dir="${HOME}/.local/share/${BRAND_ID}"
cli_link="${HOME}/.local/bin/${BRAND_CLI}"
state_dir="${HOME}/${BRAND_HOME_DIR}"

echo ">>> curl -fsSL \${BASE}/install.sh | bash"
curl -fsSL "${BASE}/install.sh" | bash
echo "<<< install exit: $?"
echo

echo ">>> installed layout"
ls -l "${install_dir}" 2>/dev/null || echo "  (no install dir)"
echo "  current -> $(readlink "${install_dir}/current" 2>/dev/null || echo none)"
ls -l "${cli_link}" 2>/dev/null || echo "  (no ${BRAND_CLI} link)"
echo

echo ">>> the installed binary runs"
ver=$("${cli_link}" --version 2>&1) || { echo "  FAIL: ${BRAND_CLI} --version failed: ${ver}"; exit 1; }
echo "  ${ver}"
echo

echo ">>> curl -fsSL \${BASE}/uninstall.sh | bash"
curl -fsSL "${BASE}/uninstall.sh" | bash
echo "<<< uninstall exit: $?"
echo

echo ">>> after uninstall"
if [ -e "${install_dir}" ]; then
  echo "  FAIL: install dir still present:"; ls -l "${install_dir}"; exit 1
fi
echo "  install dir removed"
if [ -e "${cli_link}" ]; then
  echo "  FAIL: ${BRAND_CLI} link still present"; exit 1
fi
echo "  ${BRAND_CLI} link removed"
# Daemon state is deliberately kept unless <PREFIX>_PURGE=1.
[ -e "${state_dir}" ] && echo "  ~/${BRAND_HOME_DIR} kept (expected; ${BRAND_ENV_PREFIX}_PURGE=1 removes it)" || echo "  ~/${BRAND_HOME_DIR} absent"
CONTAINER

echo
echo "=== done ==="
