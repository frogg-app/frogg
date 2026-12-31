# syntax=docker/dockerfile:1
#
# The image a sandbox runs in (docs/plans/guest-access.md, apps/daemon-rs/src/guests/): the daemon
# in guest mode, the web client, git, Node with npm, and the provider CLIs. Build it with build.sh,
# which sends the daemon bundle as the context.
#
# Nothing secret goes in: accounts reach a sandbox when it starts, never through the image.

FROM node:22-trixie-slim

# Which CLIs to install, and their versions. The label is what the daemon checks before it makes a
# sandbox, so it lists only what was installed.
ARG PROVIDERS="claude codex antigravity opencode pi"
ARG CLAUDE_VERSION=latest
ARG CODEX_VERSION=latest
ARG OPENCODE_VERSION=latest
ARG PI_PACKAGE=@earendil-works/pi-coding-agent
ARG PI_VERSION=latest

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
        opencode) npm install -g "opencode-ai@${OPENCODE_VERSION}"; opencode --version ;; \
        pi) npm install -g "${PI_PACKAGE}@${PI_VERSION}"; pi --version ;; \
        antigravity) \
          curl -fsSL https://antigravity.google/cli/install.sh -o /tmp/agy.sh; \
          HOME=/tmp/agy bash /tmp/agy.sh; \
          install -m 0755 "$(readlink -f /tmp/agy/.local/bin/agy)" /usr/local/bin/agy; \
          agy --version ;; \
        *) echo "unknown provider: $provider" >&2; exit 1 ;; \
      esac; \
    done; \
    rm -rf /root/.npm /root/.cache /root/.claude* /root/.codex /tmp/*

LABEL app.frogg.sandbox.providers="${PROVIDERS}"

COPY bundle/ /opt/frogg/
COPY entrypoint /usr/local/bin/frogg-sandbox
RUN set -eux; \
    chmod 0755 /usr/local/bin/frogg-sandbox /opt/frogg/bin/frogg-daemond; \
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
