FROM node:22-bookworm-slim
ARG PI_VERSION=1.5.2
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates ripgrep fd-find curl jq python3 \
    && rm -rf /var/lib/apt/lists/* && ln -s /usr/bin/fdfind /usr/local/bin/fd
RUN npm install -g @earendil-works/pi-coding-agent@${PI_VERSION} && npm cache clean --force
COPY ask.ts /ether/ask.ts
RUN git config --system user.name "Ether sandbox" && git config --system user.email "sandbox@ether.invalid" \
    && git config --system --add safe.directory '*'
WORKDIR /work
