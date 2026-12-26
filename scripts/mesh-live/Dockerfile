# One "machine" of the live mesh test (see mesh.mjs): a container with its
# own microsandbox, so each node has its own sandboxes and they die with the
# machine. Not for production.
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl git procps libcap-ng0 libdbus-1-3 \
    && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL https://github.com/superradcompany/microsandbox/releases/download/v0.8.7/install.sh \
      | MSB_INSTALL_VERSION=0.8.7 sh \
    && ln -sf /root/.microsandbox/bin/msb /usr/local/bin/msb
CMD ["sleep", "infinity"]
