# One "machine" of the live mesh test (see mesh.mjs): a container with its
# own Docker engine and microsandbox, so each node has its own sandboxes and
# they die with the machine. Not for production.
FROM docker:28-dind AS docker
FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      ca-certificates curl git iptables procps xz-utils libcap-ng0 libdbus-1-3 \
    && rm -rf /var/lib/apt/lists/*
COPY --from=docker /usr/local/bin/ /usr/local/bin/
RUN curl -fsSL https://github.com/superradcompany/microsandbox/releases/download/v0.8.7/install.sh \
      | MSB_INSTALL_VERSION=0.8.7 sh \
    && ln -sf /root/.microsandbox/bin/msb /usr/local/bin/msb
CMD ["sh", "-c", "rm -f /var/run/docker.pid /run/docker/containerd/containerd.pid; exec docker-init -- dind dockerd >/var/log/dockerd.log 2>&1"]
