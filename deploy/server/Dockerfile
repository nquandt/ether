# The Ether server image: the `ether` binary and the built web app, running
# one node in the foreground in container mode (docs/deploy-azure.md).
#
# Build from the repository root:
#   docker build -f deploy/server/Dockerfile -t ether-server .
#
# CI builds it on each release tag and pushes it to GHCR
# (.github/workflows/server-image.yml). The base images are pinned by digest;
# to move to a newer one, change the tag and the digest together.

# ---- The web app ----
FROM node:22-bookworm-slim@sha256:c88745c2d38bc82ba20d2bdfdb18423b1d2b8968dbcfc6dbae140044ed14b31e AS web
WORKDIR /src/web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

# ---- The binary ----
FROM rust:1.97-bookworm@sha256:0e2bcaef56d041a486784e54104a81aebe0da44bd03019bd70bc0401e42e4a97 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
# `ether` embeds sandbox/Dockerfile, the Pi extensions, the runner's
# sources with its protocol schema, and the services image at build time.
# A test in harness.rs checks that no folder is missing here.
COPY sandbox/ sandbox/
COPY runner/ runner/
COPY services/ services/
RUN cargo build --release --locked -p ether

# ---- The runtime ----
FROM debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates git \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 ether \
    && useradd --system --uid 10001 --gid ether --home-dir /var/lib/ether --shell /usr/sbin/nologin ether \
    && mkdir -p /var/lib/ether \
    && chown ether:ether /var/lib/ether \
    && chmod 700 /var/lib/ether
# The program folder is read-only for the node: the image is the version.
COPY --from=build /src/target/release/ether /opt/ether/ether
COPY --from=web /src/web/dist /opt/ether/web/dist
# The data folder is on the container's own disk. SQLite must never be on a
# network share; the space stores come back from the bucket at each start.
ENV ETHER_CONTAINER=1 \
    ETHER_DATA=/var/lib/ether \
    ETHER_HTTP=0.0.0.0:4747 \
    PATH=/opt/ether:$PATH
USER 10001:10001
WORKDIR /var/lib/ether
# 4747: the web app and the API. 4748: the sandbox listener, when
# ETHER_GATEWAY_HTTP puts it on a non-loopback address (never public).
EXPOSE 4747 4748
# Probes: GET /api/v1/version (no sign-in needed).
ENTRYPOINT ["/opt/ether/ether", "node", "run", "--container"]
