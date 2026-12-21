FROM node:22-bookworm-slim
ARG PI_VERSION=1.5.2
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates ripgrep fd-find curl jq python3 \
    && rm -rf /var/lib/apt/lists/* && ln -s /usr/bin/fdfind /usr/local/bin/fd
RUN npm install -g @earendil-works/pi-coding-agent@${PI_VERSION} && npm cache clean --force
# The build context is the repository root (the runner lives in runner/).
COPY sandbox/ask.ts /ether/ask.ts
# ether-runner: the in-sandbox runner (runner/). Node runs its TypeScript
# as is; it has no runtime dependencies, so nothing is installed at run time.
# A run through the node's sandbox group starts it as the sandbox's command.
COPY runner/package.json /opt/ether-runner/package.json
COPY runner/src /opt/ether-runner/src
COPY runner/assets /opt/ether-runner/assets
RUN printf '#!/bin/sh\nexec node /opt/ether-runner/src/main.ts "$@"\n' > /usr/local/bin/ether-runner \
    && chmod 755 /usr/local/bin/ether-runner
RUN git config --system user.name "Ether sandbox" && git config --system user.email "sandbox@ether.invalid" \
    && git config --system --add safe.directory '*'
WORKDIR /work
