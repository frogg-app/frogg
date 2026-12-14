#!/usr/bin/env bash
# Frogg daemon installer for Linux and macOS hosts.
#
#   installer="$(mktemp)" && curl -fsSL https://frogg.app/install.sh -o "${installer}" && bash "${installer}"; rm -f "${installer}"
#
# Installs a self-contained daemon bundle (Node runtime + daemon + CLI) into a
# versioned directory, links `frogg` and `frogg` into a bin directory, and
# registers a systemd user service (Linux) or launchd agent (macOS) that keeps
# the daemon running. The service inherits the PATH of the shell that ran the
# installer, so agent CLIs visible here are visible to the daemon.
# Non-interactive and idempotent: re-running upgrades in place and restarts
# the service. Later upgrades can also run on the host itself with
# `frogg update` (or from a connected client), which uses the same
# layout: versions/<v>, the `current` link, and the `previous` marker it
# rolls back to when a new version fails to come up.
#
# Environment overrides:
#   FROGG_VERSION       release to install (default: the newest release of this build's
#                     channel: the Latest release for stable, the newest -beta.N for beta)
#   FROGG_INSTALL_DIR   install root (default: ~/.local/share/frogg)
#   FROGG_BIN_DIR       where frogg/frogg are linked (default: ~/.local/bin)
#   FROGG_RELEASE_BASE  release download base (default: GitHub releases). A GitLab distribution
#                     reads its releases API and generic package registry instead unless this
#                     points somewhere else (a mirror with the GitHub download layout)
#   FROGG_RELEASES_TOKEN  GitLab read token for a private project, sent as PRIVATE-TOKEN to the
#                     GitLab host only; also written into the service so the daemon's own
#                     release checks and updates can read the project
#   FROGG_BUNDLE_URL    download this exact bundle URL (plus its .sha256 sidecar)
#                     instead of resolving one from FROGG_RELEASE_BASE
#   FROGG_BUNDLE_FILE   install from a local bundle tarball instead of downloading
#   FROGG_DOWNLOAD_HEADER_FILE  file of HTTP header lines (curl -H @file) sent with downloads from
#                     FROGG_DOWNLOAD_AUTH_ORIGIN only, never to redirect targets; for daemons
#                     hosted in a private registry. The file is deleted when the installer exits.
#                     A download refused with 401/403/404 prints one machine-readable line,
#                     FROGG_DOWNLOAD_AUTH_REQUIRED {"status":N,"url":"...","kind":"api|bundle|checksum",
#                     "bundleUrl":"..."|null,"authSent":bool}, on stderr.
#   FROGG_DOWNLOAD_AUTH_ORIGIN  scheme://host[:port] the header file belongs to
#   FROGG_BUNDLE_FILE_TEMPORARY=1  delete FROGG_BUNDLE_FILE (and its .sha256) when done
#   FROGG_NO_SERVICE=1  skip service installation
#   FROGG_NO_MODIFY_PATH=1  leave shell startup files unchanged
#   FROGG_LISTEN        daemon listen address for the service (default: the distribution's bind
#                     host and port; 0.0.0.0:9999 for stock Frogg, loopback for
#                     other brands unless their brand.json sets daemon.bind)
#   FROGG_HOME          daemon state directory for the service (default: ~/.frogg)
#   FROGG_HEALTH_TIMEOUT seconds to verify the running version (default: 30)
set -euo pipefail

# BEGIN BRAND DEFAULTS — replaced only in generated distribution scripts.
BRAND_ID='frogg'
BRAND_NAME='Frogg'
BRAND_FULL_NAME='Frogg'
BRAND_APPLICATION_ID='app.frogg.frogg'
BRAND_ENV_PREFIX='FROGG'
BRAND_CLI='frogg'
BRAND_HOME='.frogg'
BRAND_SERVICE='frogg-daemon'
BRAND_LAUNCHD='app.frogg.frogg-daemon'
BRAND_DAEMON_PREFIX='frogg-daemon'
BRAND_ARTIFACT_PREFIX='Frogg'
BRAND_LEGACY_ARTIFACT_CUTOFF='0.2.16'
BRAND_PORT='9999'
BRAND_WEB_PORT='9998'
BRAND_BIND_HOST='0.0.0.0'
BRAND_RELEASE_BASE='https://github.com/frogg-app/frogg/releases'
BRAND_RELEASE_PROVIDER='github'
BRAND_RELEASES_API='https://api.github.com/repos/frogg-app/frogg/releases'
BRAND_PACKAGE_BASE=''
BRAND_DOCKER_IMAGE='froggapp/frogg'
BRAND_LEGACY='true'
BRAND_CHANNEL='stable'
BRAND_COMMANDS=(frogg frogg)
# END BRAND DEFAULTS

# Environment names inside this script remain implementation details. Only the
# selected product's public overrides are imported for a custom distribution.
if [ "${BRAND_LEGACY}" != "true" ]; then
  for suffix in INSTALL_DIR BIN_DIR RELEASE_BASE LISTEN VERSION BUNDLE_FILE BUNDLE_URL NO_SERVICE NO_MODIFY_PATH HOME PURGE IMAGE PORT BIND WORKSPACE PASSWORD CONTAINER NO_PULL UPDATE HEALTH_TIMEOUT RELEASES_TOKEN DOWNLOAD_HEADER_FILE DOWNLOAD_AUTH_ORIGIN BUNDLE_FILE_TEMPORARY PREFERRED_VERSION REQUIRE_LINGER; do
    key="${BRAND_ENV_PREFIX}_${suffix}"
    printf -v "FROGG_${suffix}" '%s' "${!key-}"
  done
fi

FROGG_INSTALL_DIR="${FROGG_INSTALL_DIR:-${HOME}/.local/share/${BRAND_ID}}"
FROGG_BIN_DIR="${FROGG_BIN_DIR:-${HOME}/.local/bin}"
FROGG_RELEASE_BASE="${FROGG_RELEASE_BASE:-${BRAND_RELEASE_BASE}}"
FROGG_LISTEN="${FROGG_LISTEN:-${BRAND_BIND_HOST}:${BRAND_PORT}}"
FROGG_VERSION="${FROGG_VERSION:-}"
# Used instead of the newest release when it is published (e.g. the app's own
# version); unlike FROGG_VERSION it is never assumed to exist.
FROGG_PREFERRED_VERSION="${FROGG_PREFERRED_VERSION:-}"
# 1: fail when the user service would stop at logout (remote deploys need it running).
FROGG_REQUIRE_LINGER="${FROGG_REQUIRE_LINGER:-0}"
FROGG_BUNDLE_FILE="${FROGG_BUNDLE_FILE:-}"
FROGG_BUNDLE_URL="${FROGG_BUNDLE_URL:-}"
FROGG_NO_SERVICE="${FROGG_NO_SERVICE:-0}"
FROGG_NO_MODIFY_PATH="${FROGG_NO_MODIFY_PATH:-0}"
FROGG_HOME="${FROGG_HOME:-}"
FROGG_RELEASES_TOKEN="${FROGG_RELEASES_TOKEN:-}"
FROGG_DOWNLOAD_HEADER_FILE="${FROGG_DOWNLOAD_HEADER_FILE:-}"
FROGG_DOWNLOAD_AUTH_ORIGIN="${FROGG_DOWNLOAD_AUTH_ORIGIN:-}"
FROGG_BUNDLE_FILE_TEMPORARY="${FROGG_BUNDLE_FILE_TEMPORARY:-0}"

SERVICE_NAME="${BRAND_SERVICE}"
LAUNCHD_LABEL="${BRAND_LAUNCHD}"

log() { printf '[%s] %s\n' "${BRAND_CLI}" "$*"; }
die() { printf '[%s] error: %s\n' "${BRAND_CLI}" "$*" >&2; exit 1; }

validate_install_owner() {
  if [ -f "${FROGG_INSTALL_DIR}/.brand-identity" ]; then
    [ "$(cat "${FROGG_INSTALL_DIR}/.brand-identity")" = "${BRAND_ID}:${BRAND_APPLICATION_ID}" ] || die "install directory belongs to another product"
  elif [ -e "${FROGG_INSTALL_DIR}/current/manifest.json" ]; then
    validate_bundle_identity "${FROGG_INSTALL_DIR}/current"
  elif [ "${BRAND_LEGACY}" != "true" ] && [ -d "${FROGG_INSTALL_DIR}" ] && [ -n "$(ls -A "${FROGG_INSTALL_DIR}")" ]; then
    die "install directory has no product ownership metadata"
  fi
}
validate_bundle_identity() {
  local bundle="$1"
  [ -x "${bundle}/node/bin/node" ] || die "bundle has no Node runtime for identity validation"
  "${bundle}/node/bin/node" - "${bundle}/manifest.json" "${BRAND_ID}" "${BRAND_APPLICATION_ID}" "${BRAND_LEGACY}" <<'JS'
const fs = require('node:fs');
const [file, id, applicationId, legacy] = process.argv.slice(2);
const metadata = JSON.parse(fs.readFileSync(file, 'utf8'));
if (metadata.brand ? metadata.brand.id !== id || metadata.brand.applicationId !== applicationId : legacy !== 'true') {
  console.error('Bundle belongs to another product'); process.exit(1);
}
JS
}

need() {
  command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

detect_platform() {
  case "$(uname -s)" in
    Linux) PLATFORM=linux ;;
    Darwin) PLATFORM=darwin ;;
    *) die "unsupported operating system: $(uname -s)" ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) ARCH=x64 ;;
    aarch64 | arm64) ARCH=arm64 ;;
    *) die "unsupported architecture: $(uname -m)" ;;
  esac
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

# Fallback when /releases/latest does not resolve (e.g. every newer release is
# still a draft): newest plain vX.Y.Z from the API, skipping betas and the old
# companion-preview / execution-test prereleases.
resolve_newest_stable_version() {
  local api body tag
  api="$(printf '%s' "${FROGG_RELEASE_BASE}" |
    sed -n 's#^https://github.com/\([^/]*\)/\([^/]*\)/releases/*$#https://api.github.com/repos/\1/\2/releases?per_page=30#p')"
  [ -n "${api}" ] || die "could not resolve the latest release from ${FROGG_RELEASE_BASE}/latest"
  body="$(curl -fsSL "${api}")" || die "could not resolve the latest release from ${api}"
  # A stable release is vX.Y.Z, or a fork rebuild of one (vX.Y.Z-acme.2): any suffix that
  # does not start with a channel name.
  tag="$(printf '%s\n' "${body}" | tr ',{' '\n\n' |
    sed -nE 's/^ *"tag_name" *: *"(v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?)" *$/\1/p' |
    grep -Eiv -- "${CHANNEL_SUFFIX}" | sed -n '1p')"
  FROGG_VERSION="${tag#v}"
  [ -n "${FROGG_VERSION}" ] || die "no stable release found at ${api}"
}

# A version suffix that starts with an upstream channel name marks a beta
# (scripts/release/release-channel.mjs has the same list).
CHANNEL_SUFFIX='-(alpha|beta|rc|pre|preview|next|canary|dev|nightly|snapshot)(\.|$)'

# Keeps FROGG_PREFERRED_VERSION when the release list ($1, one version per
# line) has it; otherwise leaves the newest release already chosen.
prefer_listed_version() {
  local preferred="${FROGG_PREFERRED_VERSION#v}"
  [ -n "${preferred}" ] || return 0
  if printf '%s\n' "$1" | grep -qxF -- "${preferred}"; then
    FROGG_VERSION="${preferred}"
  else
    log "${preferred} is not published; installing ${FROGG_VERSION:-the newest release}"
  fi
}

# The beta build installs betas only: newest vX.Y.Z-beta.N from the API. GitHub has
# no "latest prerelease" alias, and a stable release carries no beta bundles.
resolve_newest_beta_version() {
  local api body tag
  api="$(printf '%s' "${FROGG_RELEASE_BASE}" |
    sed -n 's#^https://github.com/\([^/]*\)/\([^/]*\)/releases/*$#https://api.github.com/repos/\1/\2/releases?per_page=30#p')"
  [ -n "${api}" ] || die "set ${BRAND_ENV_PREFIX}_VERSION: ${FROGG_RELEASE_BASE} is not a GitHub releases URL"
  body="$(curl -fsSL "${api}")" || die "could not list releases from ${api}"
  # A beta's suffix starts with a channel name: v1.6.0-beta.2, or a fork's v1.8.0-rc.1.acme.2.
  local tags
  tags="$(printf '%s\n' "${body}" | tr ',{' '\n\n' |
    sed -nE 's/^ *"tag_name" *: *"(v[0-9]+\.[0-9]+\.[0-9]+-[0-9A-Za-z.]+)" *$/\1/p' |
    grep -Ei -- "${CHANNEL_SUFFIX}" | sed 's/^v//')"
  tag="$(printf '%s\n' "${tags}" | sort -V | tail -n1)"
  FROGG_VERSION="${tag}"
  [ -n "${FROGG_VERSION}" ] || die "no beta release found at ${api}"
  prefer_listed_version "${tags}"
}

# A GitLab distribution lists releases through its API and downloads from its generic package
# registry, unless FROGG_RELEASE_BASE was pointed at a mirror with the GitHub layout.
gitlab_source() {
  [ "${BRAND_RELEASE_PROVIDER}" = "gitlab" ] && [ -n "${BRAND_PACKAGE_BASE}" ] &&
    [ "${FROGG_RELEASE_BASE%/}" = "${BRAND_RELEASE_BASE%/}" ]
}

json_escape() { printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g'; }
url_origin() { printf '%s' "$1" | sed -E 's#^(https?://[^/?#]+).*#\1#'; }

# Removes what the installer was handed for this run only: the download header file and a
# temporary (uploaded) bundle.
cleanup_inputs() {
  [ -z "${FROGG_DOWNLOAD_HEADER_FILE}" ] || rm -f "${FROGG_DOWNLOAD_HEADER_FILE}"
  if [ "${FROGG_BUNDLE_FILE_TEMPORARY}" = "1" ] && [ -n "${FROGG_BUNDLE_FILE}" ]; then
    rm -f "${FROGG_BUNDLE_FILE}" "${FROGG_BUNDLE_FILE}.sha256"
    rmdir "$(dirname "${FROGG_BUNDLE_FILE}")" 2>/dev/null || true
  fi
}

# The GitLab read token becomes a header file too, so it never reaches curl's argv.
prepare_download_auth() {
  if [ -z "${FROGG_DOWNLOAD_HEADER_FILE}" ] && [ -n "${FROGG_RELEASES_TOKEN}" ] && [ -n "${BRAND_RELEASES_API}" ]; then
    FROGG_DOWNLOAD_HEADER_FILE="${WORK_DIR}/download-headers"
    (umask 077; printf 'PRIVATE-TOKEN: %s\n' "${FROGG_RELEASES_TOKEN}" > "${FROGG_DOWNLOAD_HEADER_FILE}")
    FROGG_DOWNLOAD_AUTH_ORIGIN="$(url_origin "${BRAND_RELEASES_API}")"
  fi
  if [ -n "${FROGG_DOWNLOAD_HEADER_FILE}" ]; then
    [ -f "${FROGG_DOWNLOAD_HEADER_FILE}" ] || die "download header file does not exist"
    [ -n "${FROGG_DOWNLOAD_AUTH_ORIGIN}" ] || die "a download header file needs ${BRAND_ENV_PREFIX}_DOWNLOAD_AUTH_ORIGIN"
  fi
}

# GET $1 into $2. Credentials go to FROGG_DOWNLOAD_AUTH_ORIGIN only: a redirect (package files
# may be served from object storage) is followed by hand, without them. On an HTTP error
# HTTP_STATUS holds the status; 401/403/404 also print FROGG_DOWNLOAD_AUTH_REQUIRED.
HTTP_STATUS=""
# The bundle URL once it is known, for the refusal report (null while listing releases).
RESOLVED_BUNDLE_URL=""
http_get() {
  local url="$1" out="$2" kind="${3:-bundle}" first="$1" result status next hops=0
  local auth=()
  while :; do
    auth=()
    if [ -n "${FROGG_DOWNLOAD_HEADER_FILE}" ] && [ "$(url_origin "${url}")" = "${FROGG_DOWNLOAD_AUTH_ORIGIN%/}" ]; then
      auth=(-H "@${FROGG_DOWNLOAD_HEADER_FILE}")
    fi
    result="$(curl -sS --retry 3 -o "${out}" -w '%{http_code} %{redirect_url}' ${auth[@]+"${auth[@]}"} "${url}")" || return 1
    status="${result%% *}"
    next="${result#* }"
    [ "${next}" = "${result}" ] && next=""
    HTTP_STATUS="${status}"
    case "${status}" in
      2??) return 0 ;;
      3??)
        [ -n "${next}" ] || return 1
        case "${next}" in https://*) ;; http://*) case "${first}" in http://*) ;; *) return 1 ;; esac ;; *) return 1 ;; esac
        hops=$((hops + 1))
        [ "${hops}" -le 5 ] || return 1
        url="${next}"
        ;;
      401 | 403 | 404)
        rm -f "${out}"
        # Only the URL the user asked for: a redirect target may carry a signed query.
        printf 'FROGG_DOWNLOAD_AUTH_REQUIRED {"status":%s,"url":"%s","kind":"%s","bundleUrl":%s,"authSent":%s}\n' "${status}" \
          "$(json_escape "${first}")" "${kind}" \
          "$([ -n "${RESOLVED_BUNDLE_URL}" ] && printf '"%s"' "$(json_escape "${RESOLVED_BUNDLE_URL}")" || echo null)" \
          "$([ -n "${FROGG_DOWNLOAD_HEADER_FILE}" ] && echo true || echo false)" >&2
        return 1
        ;;
      *) rm -f "${out}"; return 1 ;;
    esac
  done
}

# A refused download names the status rather than dumping curl's output.
download_failed() {
  case "${HTTP_STATUS}" in
    401 | 403) die "$1 was refused (HTTP ${HTTP_STATUS}): ${2} needs credentials" ;;
    404) die "$1 was not found (HTTP 404): ${2} (a private registry reports 404 without credentials)" ;;
    "") die "$1 failed: ${2}" ;;
    *) die "$1 failed (HTTP ${HTTP_STATUS}): ${2}" ;;
  esac
}

# Newest release of this build's channel from the GitLab releases API.
resolve_gitlab_version() {
  local body tags
  body="$(mktemp)"
  http_get "${BRAND_RELEASES_API}?per_page=100" "${body}" api ||
    { rm -f "${body}"; download_failed "listing releases" "${BRAND_RELEASES_API}"; }
  tags="$(tr ',{' '\n\n' < "${body}" |
    sed -nE 's/^ *"tag_name" *: *"(v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?)" *$/\1/p' | sed 's/^v//')"
  rm -f "${body}"
  if [ "${BRAND_CHANNEL}" = "beta" ]; then
    FROGG_VERSION="$(printf '%s\n' "${tags}" | grep -Ei -- "${CHANNEL_SUFFIX}" | sort -V | tail -n1)"
  else
    FROGG_VERSION="$(printf '%s\n' "${tags}" | grep -Eiv -- "${CHANNEL_SUFFIX}" | sed '/^$/d' | sort -V | tail -n1)"
  fi
  [ -n "${FROGG_VERSION}" ] || die "no ${BRAND_CHANNEL} release found at ${BRAND_RELEASES_API}"
  prefer_listed_version "${tags}"
}

resolve_latest_version() {
  [ -n "${FROGG_RELEASE_BASE}" ] || die "No release source configured; supply ${BRAND_ENV_PREFIX}_BUNDLE_FILE or ${BRAND_ENV_PREFIX}_BUNDLE_URL"
  need curl
  if gitlab_source; then
    resolve_gitlab_version
    return
  fi
  if [ "${BRAND_CHANNEL}" = "beta" ]; then
    resolve_newest_beta_version
    return
  fi
  local effective candidate
  effective="$(curl -fsSL -o /dev/null -w '%{url_effective}' "${FROGG_RELEASE_BASE}/latest")" ||
    die "could not resolve the latest release from ${FROGG_RELEASE_BASE}/latest"
  candidate="${effective##*/}"
  candidate="${candidate#v}"
  case "${candidate}" in
    [0-9]*)
      FROGG_VERSION="${candidate}"
      return
      ;;
  esac
  resolve_newest_stable_version
}

# Sets BUNDLE_PATH to a verified tarball, downloading it when needed.
# Historical Frogg releases use the old filenames; new releases also publish aliases
# so existing installations can update without changing their download contract.
brand_legacy_artifact_version() {
  [[ "$1" =~ ^([0-9]+)\.([0-9]+)\.([0-9]+)([-+]|$) ]] || return 1
  local major=$((10#${BASH_REMATCH[1]})) minor=$((10#${BASH_REMATCH[2]})) patch=$((10#${BASH_REMATCH[3]}))
  local cutoff_major cutoff_minor cutoff_patch
  IFS=. read -r cutoff_major cutoff_minor cutoff_patch <<< "$BRAND_LEGACY_ARTIFACT_CUTOFF"
  (( major < cutoff_major || (major == cutoff_major && minor < cutoff_minor) ||
     (major == cutoff_major && minor == cutoff_minor && patch < cutoff_patch) ))
}

acquire_bundle() {
  local name public_platform public_arch
  if [ -n "${FROGG_BUNDLE_FILE}" ]; then
    [ -f "${FROGG_BUNDLE_FILE}" ] || die "FROGG_BUNDLE_FILE does not exist: ${FROGG_BUNDLE_FILE}"
    BUNDLE_PATH="${FROGG_BUNDLE_FILE}"
    if [ -f "${FROGG_BUNDLE_FILE}.sha256" ]; then
      verify_bundle "${BUNDLE_PATH}" "${FROGG_BUNDLE_FILE}.sha256"
    fi
    return
  fi

  need curl
  local url
  if [ -n "${FROGG_BUNDLE_URL}" ]; then
    url="${FROGG_BUNDLE_URL}"
    name="${url##*/}"
  else
    [ -n "${FROGG_VERSION}" ] || resolve_latest_version
    # Bundle names drop a fork's build counter (1.8.0-acme.2 ships ...-1.8.0-...) and keep a
    # beta's channel part (1.8.0-rc.1.acme.2 ships ...-1.8.0-rc.1-...), like the CLI updater.
    artifact_version="$(printf '%s' "${FROGG_VERSION}" |
      sed -E 's/^([0-9]+\.[0-9]+\.[0-9]+)(-((alpha|beta|rc|pre|preview|next|canary|dev|nightly|snapshot)(\.[0-9]+)*))?(\..*|-.*)?$/\1\2/')"
    name="${BRAND_DAEMON_PREFIX}-${artifact_version}-${PLATFORM}-${ARCH}.tar.gz"
    if [ "$BRAND_LEGACY" = true ] && ! brand_legacy_artifact_version "$FROGG_VERSION"; then
      public_platform="$PLATFORM"
      public_arch="$ARCH"
      [ "$public_platform" = "darwin" ] && public_platform="mac"
      [ "$public_arch" = "x64" ] && public_arch="x86_64"
      name="${BRAND_ARTIFACT_PREFIX}-${artifact_version}-${public_platform}-${public_arch}-daemon.tar.gz"
    fi
    url="${FROGG_RELEASE_BASE}/download/v${FROGG_VERSION}/${name}"
    if gitlab_source; then
      # Generic package version = the tag without its v.
      url="${BRAND_PACKAGE_BASE%/}/${FROGG_VERSION}/${name}"
      BUNDLE_PATH="${WORK_DIR}/${name}"
      RESOLVED_BUNDLE_URL="${url}"
      log "downloading ${name}"
      http_get "${url}" "${BUNDLE_PATH}" || download_failed "download" "${url}"
      if ! http_get "${url}.sha256" "${BUNDLE_PATH}.sha256" checksum 2>/dev/null; then
        # No sidecar: take the bundle's line from the release's SHA256SUMS.
        http_get "${BRAND_PACKAGE_BASE%/}/${FROGG_VERSION}/SHA256SUMS" "${WORK_DIR}/SHA256SUMS" checksum ||
          download_failed "checksum download for ${name}" "${BRAND_PACKAGE_BASE%/}/${FROGG_VERSION}/SHA256SUMS"
        grep -E "^[0-9a-fA-F]{64}[[:space:]]+\*?(\./)?${name//./\\.}\$" "${WORK_DIR}/SHA256SUMS" > "${BUNDLE_PATH}.sha256" ||
          die "SHA256SUMS lists no checksum for ${name}"
      fi
      verify_bundle "${BUNDLE_PATH}" "${BUNDLE_PATH}.sha256"
      return
    fi
  fi
  BUNDLE_PATH="${WORK_DIR}/${name}"
  RESOLVED_BUNDLE_URL="${url}"
  log "downloading ${name}"
  http_get "${url}" "${BUNDLE_PATH}" || download_failed "download" "${url}"
  http_get "${url}.sha256" "${BUNDLE_PATH}.sha256" checksum ||
    download_failed "checksum download for ${name}" "${url}.sha256"
  verify_bundle "${BUNDLE_PATH}" "${BUNDLE_PATH}.sha256"
}

verify_bundle() {
  local expected actual
  expected="$(awk 'NR==1 {print $1}' "$2")"
  actual="$(sha256_of "$1")"
  [ "${expected}" = "${actual}" ] || die "checksum mismatch for $1 (expected ${expected}, got ${actual})"
  log "checksum verified"
}

# Reads the bundle version from its manifest so FROGG_BUNDLE_FILE installs land
# in the right versioned directory.
read_bundle_version() {
  local manifest
  # Only the bundle's top-level manifest.json: the web UI ships its own PWA manifest.json deeper
  # in the tree, and a wildcard match would pick that one up.
  local manifest_entry
  manifest_entry="$(tar -tzf "${BUNDLE_PATH}" | grep -E '^[^/]+/manifest\.json$' | head -n1)"
  [ -n "${manifest_entry}" ] || die "bundle has no top-level manifest.json"
  manifest="$(tar -xzOf "${BUNDLE_PATH}" "${manifest_entry}")"
  BUNDLE_VERSION="$(printf '%s' "${manifest}" | sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' | head -n1)"
  [[ "${BUNDLE_VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+([+-][A-Za-z0-9.-]+)?$ ]] || die "bundle manifest has no valid version"
  local bundle_target
  bundle_target="$(printf '%s' "${manifest}" | sed -n 's/.*"platform": *"\([^"]*\)".*/\1/p' | head -n1)-$(printf '%s' "${manifest}" | sed -n 's/.*"arch": *"\([^"]*\)".*/\1/p' | head -n1)"
  [ "${bundle_target}" = "${PLATFORM}-${ARCH}" ] || die "bundle is for ${bundle_target}, this host is ${PLATFORM}-${ARCH}"
}

install_bundle() {
  local versions_dir target staging
  versions_dir="${FROGG_INSTALL_DIR}/versions"
  target="${versions_dir}/${BUNDLE_VERSION}"
  mkdir -p "${versions_dir}" "${FROGG_BIN_DIR}"

  if [ -x "${target}/bin/${BRAND_CLI}" ] && [ -f "${target}/manifest.json" ]; then
    validate_bundle_identity "${target}"
    log "version ${BUNDLE_VERSION} already present at ${target}"
  else
    staging="$(mktemp -d "${versions_dir}/.staging.${BUNDLE_VERSION}.XXXXXX")"
    tar -xzf "${BUNDLE_PATH}" --strip-components=1 -C "${staging}"
    [ -x "${staging}/bin/${BRAND_CLI}" ] || die "bundle is missing bin/frogg"
    validate_bundle_identity "${staging}"
    rm -rf "${target}"
    mv "${staging}" "${target}"
    log "installed version ${BUNDLE_VERSION} to ${target}"
  fi

  # Atomic `current` swap: rename a fresh symlink over the old one.
  ln -sfn "versions/${BUNDLE_VERSION}" "${FROGG_INSTALL_DIR}/current.new"
  if mv -T "${FROGG_INSTALL_DIR}/current.new" "${FROGG_INSTALL_DIR}/current" 2>/dev/null; then
    :
  else
    rm -f "${FROGG_INSTALL_DIR}/current.new"
    ln -sfn "versions/${BUNDLE_VERSION}" "${FROGG_INSTALL_DIR}/current"
  fi

  # The rollback target for `${BRAND_CLI} update`; only changes on a real
  # version switch so a re-run never points previous at the current version.
  if [ -n "${PREVIOUS_VERSION}" ] && [ "${PREVIOUS_VERSION}" != "${BUNDLE_VERSION}" ]; then
    printf '%s\n' "${PREVIOUS_VERSION}" > "${FROGG_INSTALL_DIR}/previous"
  fi

  for name in "${BRAND_COMMANDS[@]}"; do
    if [ -e "${FROGG_BIN_DIR}/${name}" ] || [ -L "${FROGG_BIN_DIR}/${name}" ]; then
      [ "$(readlink "${FROGG_BIN_DIR}/${name}" 2>/dev/null || true)" = "${FROGG_INSTALL_DIR}/current/bin/${name}" ] || die "command ${name} already belongs to another installation"
    fi
    ln -sfn "${FROGG_INSTALL_DIR}/current/bin/${name}" "${FROGG_BIN_DIR}/${name}"
    log "linked ${FROGG_BIN_DIR}/${name}"
  done
  printf '%s:%s\n' "${BRAND_ID}" "${BRAND_APPLICATION_ID}" > "${FROGG_INSTALL_DIR}/.brand-identity"

}

prune_old_versions() {
  # A daemon using this install may retain any older runtime, even when this
  # installer has no FROGG_EXECUTION_SERVICE environment setting or shares no home.
  log "retaining installed versions; remove old versions only after stopping all execution"
}

systemd_quote() { printf '"%s"' "$(printf '%s' "$1" | sed 's/\\/\\\\/g; s/"/\\"/g; s/%/%%/g')"; }
xml() { printf '%s' "$1" | sed 's/\&/\&amp;/g; s/</\&lt;/g; s/>/\&gt;/g; s/"/\&quot;/g'; }
write_systemd_unit() {
  local unit_dir unit kill_mode execution_env stop_command
  kill_mode=mixed
  execution_env=
  stop_command=
  if [ "${FROGG_EXECUTION_SERVICE:-}" = 1 ]; then
    kill_mode=process
    execution_env=Environment=${BRAND_ENV_PREFIX}_EXECUTION_SERVICE=1
    stop_command="ExecStop=$(systemd_quote "${FROGG_INSTALL_DIR}/current/bin/${BRAND_CLI}") daemon stop --force"
  fi
  unit_dir="${XDG_CONFIG_HOME:-${HOME}/.config}/systemd/user"
  unit="${unit_dir}/${SERVICE_NAME}.service"
  if [ -f "${unit}" ] && ! grep -Fq "${FROGG_INSTALL_DIR}/current" "${unit}"; then die "service belongs to another installation"; fi
  mkdir -p "${unit_dir}"
  cat > "${unit}" <<EOF
[Unit]
Description=${BRAND_NAME} daemon (${BRAND_FULL_NAME})
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
ExecStart=$(systemd_quote "${FROGG_INSTALL_DIR}/current/bin/${BRAND_CLI}") daemon start --foreground
Environment=${BRAND_ENV_PREFIX}_LISTEN=${FROGG_LISTEN}
Environment=${BRAND_ENV_PREFIX}_WEB_UI_ENABLED=true
Environment=$(systemd_quote "PATH=${FROGG_BIN_DIR}:${PATH}")
Environment=$(systemd_quote "${BRAND_ENV_PREFIX}_INSTALL_DIR=${FROGG_INSTALL_DIR}")
${FROGG_HOME:+Environment=$(systemd_quote "${BRAND_ENV_PREFIX}_HOME=${FROGG_HOME}")}
${FROGG_RELEASES_TOKEN:+Environment=$(systemd_quote "${BRAND_ENV_PREFIX}_RELEASES_TOKEN=${FROGG_RELEASES_TOKEN}")}
Restart=on-failure
RestartSec=5
${execution_env}
${stop_command}
KillMode=${kill_mode}
TimeoutStopSec=30

[Install]
WantedBy=default.target
EOF
  # The unit can carry the release token; keep it to this user.
  [ -z "${FROGG_RELEASES_TOKEN}" ] || chmod 600 "${unit}"
  log "wrote ${unit}"
}

# A user service stops with the user's last session unless lingering is on.
# logind lets users turn it on for themselves on most distributions.
ensure_linger() {
  [ "$(id -u)" != "0" ] || return 0
  command -v loginctl >/dev/null 2>&1 || return 0
  local user
  user="$(id -un)"
  [ "$(loginctl show-user "${user}" --property=Linger --value 2>/dev/null)" = "yes" ] && return 0
  if loginctl enable-linger "${user}" >/dev/null 2>&1; then
    log "enabled lingering so the daemon keeps running after logout"
    return 0
  fi
  if [ "${FROGG_REQUIRE_LINGER}" = "1" ]; then
    die "the daemon would stop when you log out of this host. Run on the host: sudo loginctl enable-linger ${user}   then try again"
  fi
  log "to keep the daemon running after logout: sudo loginctl enable-linger ${user}"
}

install_systemd_service() {
  write_systemd_unit
  if ! systemctl --user daemon-reload >/dev/null 2>&1; then
    log "systemctl --user is not available in this session; enable the service later with:"
    log "  systemctl --user enable --now ${SERVICE_NAME}"
    start_detached_daemon
    return
  fi
  systemctl --user enable "${SERVICE_NAME}" >/dev/null 2>&1 || true
  ensure_linger
  restart_systemd_service
}

# True when this installer runs inside the daemon's own service cgroup, which
# is the normal case for an upgrade started from a terminal the daemon hosts.
# Stopping the unit from there kills this script, the systemctl that issued the
# stop, and everything else in the cgroup, so the start that should follow
# never runs and the host is left with no daemon at all.
# FROGG_CGROUP_FILE exists so the tests can stand in for /proc/self/cgroup.
inside_service_cgroup() {
  local cgroup_file="${FROGG_CGROUP_FILE:-/proc/self/cgroup}"
  [ -r "${cgroup_file}" ] || return 1
  grep -Fq "/${SERVICE_NAME}.service" "${cgroup_file}" 2>/dev/null
}

restart_systemd_service() {
  if inside_service_cgroup && command -v systemd-run >/dev/null 2>&1; then
    # A transient unit lives outside the daemon's cgroup, so it survives the
    # stop and can complete the start. This shell probably will not: say so
    # before handing over, because nothing after this line is guaranteed to
    # print.
    log "this shell runs inside ${SERVICE_NAME}; handing the restart to a transient unit"
    log "restarting ${SERVICE_NAME} (systemd user service); this terminal ends with the daemon that hosts it"
    log "the restart continues without this shell; check it with: ${BRAND_CLI} status"
    if systemd-run --user --collect --quiet \
      --unit="${SERVICE_NAME}-install-$$" \
      -- /bin/sh -c "systemctl --user stop '${SERVICE_NAME}'; '${FROGG_INSTALL_DIR}/current/bin/${BRAND_CLI}' daemon stop --force >/dev/null 2>&1; systemctl --user start '${SERVICE_NAME}'"; then
      SERVICE_RESTART_HANDED_OFF=1
      return 0
    fi
    log "systemd-run was refused; restarting inline (this shell may be terminated)"
  fi
  if systemctl --user is-active --quiet "${SERVICE_NAME}"; then
    systemctl --user stop "${SERVICE_NAME}"
  fi
  stop_existing_daemon
  systemctl --user start "${SERVICE_NAME}"
  log "started ${SERVICE_NAME} (systemd user service)"
}

start_detached_daemon() {
  stop_existing_daemon
  local log_dir
  log_dir="${FROGG_INSTALL_DIR}/logs"
  mkdir -p "${log_dir}"
  if [ -n "${FROGG_HOME}" ]; then
    nohup env "${BRAND_ENV_PREFIX}_LISTEN=${FROGG_LISTEN}" "${BRAND_ENV_PREFIX}_WEB_UI_ENABLED=true" "${BRAND_ENV_PREFIX}_INSTALL_DIR=${FROGG_INSTALL_DIR}" "${BRAND_ENV_PREFIX}_HOME=${FROGG_HOME}" \
      "${FROGG_INSTALL_DIR}/current/bin/${BRAND_CLI}" daemon start --foreground >> "${log_dir}/fallback-daemon.log" 2>&1 < /dev/null &
  else
    nohup env "${BRAND_ENV_PREFIX}_LISTEN=${FROGG_LISTEN}" "${BRAND_ENV_PREFIX}_WEB_UI_ENABLED=true" "${BRAND_ENV_PREFIX}_INSTALL_DIR=${FROGG_INSTALL_DIR}" \
      "${FROGG_INSTALL_DIR}/current/bin/${BRAND_CLI}" daemon start --foreground >> "${log_dir}/fallback-daemon.log" 2>&1 < /dev/null &
  fi
  log "started the daemon for this login; its fallback log is ${log_dir}/fallback-daemon.log"
}

write_launchd_plist() {
  local plist log_dir
  plist="${HOME}/Library/LaunchAgents/${LAUNCHD_LABEL}.plist"
  log_dir="${FROGG_INSTALL_DIR}/logs"
  mkdir -p "${HOME}/Library/LaunchAgents" "${log_dir}"
  cat > "${plist}" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>${LAUNCHD_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>$(xml "${FROGG_INSTALL_DIR}/current/bin/${BRAND_CLI}")</string>
    <string>daemon</string>
    <string>start</string>
    <string>--foreground</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>${BRAND_ENV_PREFIX}_LISTEN</key><string>${FROGG_LISTEN}</string>
    <key>${BRAND_ENV_PREFIX}_WEB_UI_ENABLED</key><string>true</string>
    <key>PATH</key><string>$(xml "${FROGG_BIN_DIR}:${PATH}")</string>
    <key>${BRAND_ENV_PREFIX}_INSTALL_DIR</key><string>$(xml "${FROGG_INSTALL_DIR}")</string>
${FROGG_HOME:+    <key>${BRAND_ENV_PREFIX}_HOME</key><string>$(xml "${FROGG_HOME}")</string>}
${FROGG_RELEASES_TOKEN:+    <key>${BRAND_ENV_PREFIX}_RELEASES_TOKEN</key><string>$(xml "${FROGG_RELEASES_TOKEN}")</string>}
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>StandardOutPath</key><string>${log_dir}/launchd.log</string>
  <key>StandardErrorPath</key><string>${log_dir}/launchd.log</string>
</dict>
</plist>
EOF
  [ -z "${FROGG_RELEASES_TOKEN}" ] || chmod 600 "${plist}"
  log "wrote ${plist}"
  LAUNCHD_PLIST="${plist}"
}

install_launchd_agent() {
  write_launchd_plist
  local domain
  domain="gui/$(id -u)"
  launchctl bootout "${domain}" "${LAUNCHD_PLIST}" >/dev/null 2>&1 || true
  stop_existing_daemon
  launchctl bootstrap "${domain}" "${LAUNCHD_PLIST}" || die "launchctl bootstrap failed"
  log "started ${LAUNCHD_LABEL} (launchd agent)"
}

stop_existing_daemon() {
  "${FROGG_INSTALL_DIR}/current/bin/${BRAND_CLI}" daemon stop --home "${FROGG_HOME:-${HOME}/${BRAND_HOME}}" ||
    die "could not stop the existing daemon; the new version has not been started"
}

# Inline because the downloaded installer must work without repository files.
verify_running_daemon() {
  "${FROGG_INSTALL_DIR}/current/node/bin/node" - "${FROGG_LISTEN}" "${BUNDLE_VERSION}" "${BRAND_ID}" "${BRAND_APPLICATION_ID}" "${BRAND_LEGACY}" "${FROGG_HEALTH_TIMEOUT:-30}" <<'JS' || die "the new daemon could not be verified; inspect ${FROGG_HOME:-${HOME}/${BRAND_HOME}}/daemon.log and the service logs"
const http = require('node:http');
const [listen, expected, brandId, applicationId, legacy, seconds] = process.argv.slice(2);
const timeout = Number(seconds) * 1000;
if (!Number.isFinite(timeout) || timeout <= 0) {
  console.error('Health timeout must be a positive number of seconds'); process.exit(1);
}
const target = listen.replace(/^tcp:\/\//, '');
const socketPath = target.startsWith('/') ? target : null;
const address = target.replace(/^0\.0\.0\.0:/, '127.0.0.1:').replace(/^\[?::\]?:/, '[::1]:');
const deadline = Date.now() + timeout;
function get(route) {
  return new Promise((resolve, reject) => {
    const options = socketPath ? { socketPath, path: route } : new URL(`http://${address}${route}`);
    const request = http.get(options, (response) => {
      let body = '';
      response.setEncoding('utf8');
      response.on('data', (chunk) => {
        body += chunk;
        if (body.length > 65536) request.destroy(new Error(`${route}: response is too large`));
      });
      response.on('error', reject);
      response.on('end', () => {
        try {
          if (response.statusCode !== 200) throw new Error(`${route}: HTTP ${response.statusCode}`);
          resolve({ body: JSON.parse(body), headers: response.headers });
        } catch (error) { reject(error); }
      });
    });
    const timer = setTimeout(() => request.destroy(new Error(`${route}: timed out`)), Math.max(1, Math.min(1500, deadline - Date.now())));
    request.once('close', () => clearTimeout(timer));
    request.on('error', reject);
  });
}
(async function verify() {
  let reason = 'daemon did not answer';
  while (Date.now() < deadline) {
    try {
      const identity = await get('/api/identity');
      const version = identity.headers['x-frogg-gateway-version'] ?? identity.body.version;
      const owner = identity.body.brand;
      const owned = owner ? owner.id === brandId && owner.applicationId === applicationId : legacy === 'true' && identity.body.product === 'frogg';
      if (!owned) throw new Error('another product is listening on the daemon address');
      if (version !== expected) throw new Error(`daemon reports version ${version ?? 'unknown'}, expected ${expected}`);
      const health = await get('/api/health');
      if (health.body.status !== 'ok') throw new Error('daemon health check did not report ok');
      return;
    } catch (error) { reason = error.message; }
    await new Promise((resolve) => setTimeout(resolve, Math.min(1000, Math.max(0, deadline - Date.now()))));
  }
  console.error(`Daemon activation failed: ${reason}. Check the service and daemon logs, then rerun the installer.`);
  process.exitCode = 1;
})();
JS
  log "verified running daemon ${BUNDLE_VERSION}"
  # For deploy tools: the address the running daemon answered on.
  printf 'FROGG_DAEMON_LISTEN %s\n' "${FROGG_LISTEN#tcp://}"
}

# Keep this inline: install.sh also runs standalone through curl | bash.
configure_shell_path() {
  local shell_name quoted_bin path_line file login_file
  local files=()
  # Single quotes protect custom paths from expansion when the shell starts.
  quoted_bin="'$(printf '%s' "${FROGG_BIN_DIR}" | sed "s/'/'\\\\''/g")'"
  path_line="case \":\${PATH}:\" in *:${quoted_bin}:*) ;; *) export PATH=${quoted_bin}:\"\${PATH}\" ;; esac"
  shell_name="${SHELL:-}"
  shell_name="${shell_name##*/}"
  PATH_COMMAND="export PATH=${quoted_bin}:\"\$PATH\""
  case "${shell_name}" in
    bash)
      files=("${HOME}/.bashrc")
      # Bash reads only the first existing login profile.
      login_file="${HOME}/.profile"
      for file in "${HOME}/.bash_profile" "${HOME}/.bash_login"; do
        if [ -f "${file}" ]; then login_file="${file}"; break; fi
      done
      files+=("${login_file}")
      ;;
    zsh) files=("${ZDOTDIR:-${HOME}}/.zshrc" "${ZDOTDIR:-${HOME}}/.zprofile") ;;
    fish)
      # Fish single quotes also interpret backslashes, unlike POSIX shells.
      quoted_bin="'$(printf '%s' "${FROGG_BIN_DIR}" | sed "s/\\\\/\\\\\\\\/g; s/'/\\\\'/g")'"
      path_line="contains -- ${quoted_bin} \$PATH; or set -gx PATH ${quoted_bin} \$PATH"
      PATH_COMMAND="${path_line}"
      files=("${XDG_CONFIG_HOME:-${HOME}/.config}/fish/config.fish")
      ;;
    sh|dash|ksh) files=("${HOME}/.profile") ;;
    *) log "shell ${SHELL:-unknown} is not supported for automatic PATH setup"; return ;;
  esac
  [ "${FROGG_NO_MODIFY_PATH}" != "1" ] || return 0
  for file in "${files[@]}"; do
    if [ -f "${file}" ] && grep -Fqx -- "${path_line}" "${file}"; then continue; fi
    if mkdir -p "$(dirname "${file}")" && printf '\n# Frogg CLI\n%s\n' "${path_line}" >> "${file}"; then
      log "configured PATH in ${file}"
    else
      log "could not update ${file}; configure PATH manually"
    fi
  done
}

# Use the bundled runtime so this also works on macOS without hostname -I.
web_ui_urls() {
  "${FROGG_INSTALL_DIR}/current/node/bin/node" - "${FROGG_LISTEN}" <<'JS'
const { networkInterfaces } = require('node:os');
const listen = process.argv[2].replace(/^tcp:\/\//, '');
if (listen.startsWith('/')) process.exit(0);
const separator = listen.lastIndexOf(':');
const host = listen.slice(0, separator).replace(/^\[|\]$/g, '');
const port = listen.slice(separator + 1);
let addresses = [host];
if (host === '0.0.0.0' || host === '::') {
  addresses = Object.values(networkInterfaces()).flat()
    .filter((entry) => !entry.internal && (host === '::' || entry.family === 'IPv4'))
    .filter((entry) => !entry.scopeid)
    .map((entry) => entry.address);
}
for (const address of new Set(addresses)) {
  const authority = address.includes(':') ? `[${address}]` : address;
  process.stdout.write(`http://${authority}:${port}/\n`);
}
JS
}

print_next_steps() {
  local host port urls url listen
  listen="${FROGG_LISTEN#tcp://}"
  host="${listen%:*}"
  port="${FROGG_LISTEN##*:}"
  echo
  log "${BRAND_NAME} daemon ${BUNDLE_VERSION} installed."
  if [ "${FROGG_NO_SERVICE}" = "1" ]; then
    log "no service installed; start the daemon with: ${BRAND_CLI} start --listen ${FROGG_LISTEN} --web-ui"
  else
    urls="$(web_ui_urls)"
    if [ -n "${urls}" ]; then
      while IFS= read -r url; do
        log "web UI: ${url}"
      done <<< "${urls}"
    elif [[ "${listen}" = /* ]]; then
      log "web UI: listening on Unix socket ${listen}; use a proxy or TCP listener for browser access"
    else
      log "web UI: no network address detected; check the host's network configuration"
    fi
    if [ "${host}" = "127.0.0.1" ] || [ "${host}" = "localhost" ] || [ "${host}" = "[::1]" ] || [ "${host}" = "::1" ]; then
      log "the daemon listens on loopback; reach it through an SSH tunnel or re-run with FROGG_LISTEN=0.0.0.0:${port}"
    elif [[ "${listen}" != /* ]]; then
      log "the daemon is network-reachable; set a password with: ${BRAND_CLI} auth set-password"
    fi
  fi
  log "pair a client:     ${BRAND_CLI} auth pair"
  log "check status:      ${BRAND_CLI} status"
  log "update later:      ${BRAND_CLI} update   (rolls back by itself if the new version fails)"
  case ":${PATH}:" in
    *":${FROGG_BIN_DIR}:"*) ;;
    *)
      log "to use ${BRAND_CLI} in this terminal, run:"
      log "  ${PATH_COMMAND}"
      ;;
  esac
}

main() {
  trap cleanup_inputs EXIT
  need tar
  need uname
  detect_platform
  validate_install_owner
  WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/frogg-install.XXXXXX")"
  trap 'rm -rf "${WORK_DIR}"; cleanup_inputs' EXIT
  prepare_download_auth

  SERVICE_RESTART_HANDED_OFF=0
  PREVIOUS_VERSION=""
  if [ -L "${FROGG_INSTALL_DIR}/current" ]; then
    PREVIOUS_VERSION="$(basename "$(readlink "${FROGG_INSTALL_DIR}/current")")"
  fi

  acquire_bundle
  read_bundle_version
  install_bundle
  prune_old_versions
  configure_shell_path

  if [ "${FROGG_NO_SERVICE}" != "1" ]; then
    case "${PLATFORM}" in
      linux) install_systemd_service ;;
      darwin) install_launchd_agent ;;
    esac
    # A hand-off runs the restart outside this process precisely because this
    # process is about to be killed; there is nothing here left to verify with.
    if [ "${SERVICE_RESTART_HANDED_OFF}" != "1" ]; then
      verify_running_daemon
    fi
  fi
  print_next_steps
}

main "$@"
