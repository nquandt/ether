FROM node:22-bookworm-slim
ARG PI_VERSION=1.5.2
# The second line is what the toolchains need: a C compiler and linker (Rust,
# cgo, node-gyp), OpenSSL's headers, ICU (.NET), archive tools, ps.
RUN apt-get update && apt-get install -y --no-install-recommends git ca-certificates ripgrep fd-find curl jq python3 python3-pip python3-venv \
    build-essential pkg-config libssl-dev libicu72 unzip xz-utils procps \
    && rm -rf /var/lib/apt/lists/* && ln -s /usr/bin/fdfind /usr/local/bin/fd
# The agent may add system packages in its sandbox (it runs as root there).
# The egress layer takes HTTPS only, so apt uses the mirror over HTTPS.
RUN sed -i 's|http://deb.debian.org|https://deb.debian.org|g' /etc/apt/sources.list.d/debian.sources \
    && ! rg -q '^URIs: http:' /etc/apt/sources.list.d/debian.sources
# Pi always runs on the image's own Node: `pi` starts it by its path, because
# a project may put another Node first on PATH (the mise shims below).
RUN npm install -g @earendil-works/pi-coding-agent@${PI_VERSION} && npm cache clean --force \
    && cli="$(readlink -f /usr/local/bin/pi)" && rm /usr/local/bin/pi \
    && printf '#!/bin/sh\nexec /usr/local/bin/node %s "$@"\n' "$cli" > /usr/local/bin/pi \
    && chmod 755 /usr/local/bin/pi && pi --version
# mise installs the tools that a project declares, when a run starts
# (runner/src/tools.ts); no toolchain is in the image. The sums are from the
# release's SHASUMS256.txt: change them together with the version.
ARG MISE_VERSION=2026.12.12
ARG MISE_SHA256_AMD64=cc98a038f7c1cc65842e94f2f6640c030f992482163f50cdb86f38232b6a7a7b
ARG MISE_SHA256_ARM64=5e5eaeefa5d7fcb82194ebda95259fc10829c945f734cf96b15b452f7f409266
RUN case "$(dpkg --print-architecture)" in \
      amd64) arch=x64 sum="$MISE_SHA256_AMD64" ;; \
      arm64) arch=arm64 sum="$MISE_SHA256_ARM64" ;; \
      *) echo "no mise for this architecture" >&2; exit 1 ;; \
    esac \
    && mkdir -p /opt/ether-runner/bin /opt/mise/shims \
    && curl -fsSL -o /opt/ether-runner/bin/mise "https://github.com/jdx/mise/releases/download/v${MISE_VERSION}/mise-v${MISE_VERSION}-linux-${arch}" \
    && echo "$sum  /opt/ether-runner/bin/mise" | sha256sum -c - \
    && chmod 755 /opt/ether-runner/bin/mise && ln -s /opt/ether-runner/bin/mise /usr/local/bin/mise \
    && printf 'PATH="/opt/mise/shims:$HOME/.cargo/bin:$HOME/go/bin:$HOME/.dotnet/tools:$HOME/.local/bin:$PATH"\n' > /etc/profile.d/ether-mise.sh
# The runner sets the same for all that it starts; here for everyone else.
ENV MISE_DATA_DIR=/opt/mise \
    MISE_IDIOMATIC_VERSION_FILE_ENABLE_TOOLS=rust,dotnet,node,go \
    MISE_IDIOMATIC_VERSION_FILE_DISABLE_FILES=node:package.json \
    MISE_TRUSTED_CONFIG_PATHS=/work \
    MISE_YES=1 \
    MISE_GO_SET_GOBIN=false \
    DOTNET_CLI_TELEMETRY_OPTOUT=1 \
    PIP_BREAK_SYSTEM_PACKAGES=1 \
    PATH=/opt/mise/shims:/root/.cargo/bin:/root/go/bin:/root/.dotnet/tools:/root/.local/bin:$PATH
# The Docker client, Compose and buildx, static programs of the version of the
# engine in the services VM (services/Dockerfile). The runner makes the socket
# (runner/src/docker.ts); there is no engine here.
COPY --from=docker:28.5.2-cli@sha256:625d9431a9f54c5a2bc90f24f0e1c3d55b1349fd857dd85035f98c2c9acbdd4d /usr/local/bin/docker /usr/local/bin/docker
COPY --from=docker:28.5.2-cli@sha256:625d9431a9f54c5a2bc90f24f0e1c3d55b1349fd857dd85035f98c2c9acbdd4d /usr/local/libexec/docker/cli-plugins /usr/local/libexec/docker/cli-plugins
# The build context is the repository root (the runner lives in runner/).
COPY sandbox/ask.ts /ether/ask.ts
# ether-runner: the in-sandbox runner (runner/). Node runs its TypeScript
# as is; it has no runtime dependencies, so nothing is installed at run time.
# A run through the node's sandbox group starts it as the sandbox's command.
COPY runner/package.json /opt/ether-runner/package.json
COPY runner/src /opt/ether-runner/src
COPY runner/assets /opt/ether-runner/assets
# The limit of 1024 open files (microsandbox) is too low for databases, watchers
# and large test suites. All that the runner starts gets this one.
RUN printf '#!/bin/sh\nulimit -n 65536 2>/dev/null || true\nexec /usr/local/bin/node /opt/ether-runner/src/main.ts "$@"\n' > /usr/local/bin/ether-runner \
    && chmod 755 /usr/local/bin/ether-runner
RUN git config --system user.name "Ether sandbox" && git config --system user.email "sandbox@ether.invalid" \
    && git config --system --add safe.directory '*'
WORKDIR /work
