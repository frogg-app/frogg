# syntax=docker/dockerfile:1
#
# The image a sandbox runs in (docs/plans/guest-access.md, apps/daemon-rs/src/guests/): the daemon
# in guest mode, the web client, git, Node with npm, and the provider CLIs. Build it with build.sh,
# which sends the daemon bundle as the context.
#
# Nothing secret goes in: accounts reach a sandbox when it starts, never through the image.

# Everything from outside is pinned. To move a version, change it here and build again.
FROM node:22-trixie-slim@sha256:45721e27b64d8e502e2f73c1662ecc4ec1e21da6c750402cbff7b508b4e42298

# Which CLIs to install, and their versions. The label is what the daemon checks before it makes a
# sandbox, so it lists only what was installed.
ARG PROVIDERS="claude codex antigravity pi"
ARG CLAUDE_VERSION=2.1.358
ARG CODEX_VERSION=0.180.0
ARG PI_PACKAGE=@earendil-works/pi-coding-agent
ARG PI_VERSION=1.12.0
# From https://antigravity-cli-auto-updater-974169037036.us-central1.run.app/manifests/linux_<arch>.json
ARG AGY_RELEASE=1.6.7-6098544143237120
ARG AGY_SHA512_AMD64=2de21550d8eebf98b21e7c5bbb430dadece3dc66a1ae021cab3feeab2fe42b76fc5729f446f4d7158f645225034b78465dcbdbcda4b7cab20500744de58fba6b
ARG AGY_SHA512_ARM64=07912ba513449f8804faf28dccf258482a104121f1c661f517f61dba1518533abcccef3451ef7b0463648a7260745ef2f088964a1c2de82d9727aacbab57eddd

RUN set -eux; \
    apt-get update; \
    apt-get install -y --no-install-recommends bash ca-certificates curl git openssh-client \
      procps python3 ripgrep socat; \
    rm -rf /var/lib/apt/lists/*

RUN set -eux; \
    for provider in ${PROVIDERS}; do \
      case "$provider" in \
        claude) npm install -g "@anthropic-ai/claude-code@${CLAUDE_VERSION}"; claude --version ;; \
        codex) npm install -g "@openai/codex@${CODEX_VERSION}"; codex --version ;; \
        pi) npm install -g "${PI_PACKAGE}@${PI_VERSION}"; pi --version ;; \
        antigravity) \
          case "$(dpkg --print-architecture)" in \
            amd64) file=linux-x64/cli_linux_x64; sum="${AGY_SHA512_AMD64}" ;; \
            arm64) file=linux-arm/cli_linux_arm64; sum="${AGY_SHA512_ARM64}" ;; \
          esac; \
          curl -fsSL -o /tmp/agy.tar.gz "https://storage.googleapis.com/antigravity-public/antigravity-cli/${AGY_RELEASE}/${file}.tar.gz"; \
          echo "${sum}  /tmp/agy.tar.gz" | sha512sum -c -; \
          tar -xzf /tmp/agy.tar.gz -C /tmp antigravity; \
          install -m 0755 /tmp/antigravity /usr/local/bin/agy; \
          agy --version ;; \
        *) echo "unknown provider: $provider" >&2; exit 1 ;; \
      esac; \
    done; \
    rm -rf /root/.npm /root/.cache /root/.claude* /root/.codex /tmp/*

LABEL app.frogg.sandbox.providers="${PROVIDERS}"

COPY --chmod=0755 bundle/bin/ /opt/frogg/bin/
COPY bundle/daemon/ /opt/frogg/daemon/
COPY --chmod=0755 entrypoint /usr/local/bin/frogg-sandbox
RUN set -eux; \
    mkdir -p /opt/frogg/node/bin /home/guest /workspace /etc/frogg-guest /run/frogg/out /run/frogg/page; \
    ln -s /usr/local/bin/node /opt/frogg/node/bin/node; \
    /opt/frogg/bin/frogg-daemond --version

# The daemon runs this as its own user's id, which need not exist in here.
USER 1000:1000

ENV HOME=/home/guest \
    USER=guest \
    LANG=C.UTF-8 \
    FROGG_GUEST_CONFIG=/etc/frogg-guest/guest.json \
    FROGG_HOME=/home/guest/.frogg \
    FROGG_LISTEN=127.0.0.1:7000 \
    FROGG_WEB_UI_ENABLED=true \
    FROGG_LOG_LEVEL=info \
    HTTPS_PROXY=http://127.0.0.1:3128 \
    HTTP_PROXY=http://127.0.0.1:3128 \
    https_proxy=http://127.0.0.1:3128 \
    http_proxy=http://127.0.0.1:3128 \
    NO_PROXY=127.0.0.1,localhost \
    no_proxy=127.0.0.1,localhost \
    NODE_USE_ENV_PROXY=1 \
    DISABLE_AUTOUPDATER=1

ENTRYPOINT ["/usr/local/bin/frogg-sandbox"]
