# The services VM of a sandbox: the Docker engine for its agent, and the
# program that connects it to the node (services/src/main.ts). The build
# context is the repository root.
FROM docker:28.5.2-dind@sha256:2a232a42256f70d78e3cc5d2b5d6b3276710a0de0596c145f627ecfae90282ac
RUN apk add --no-cache nodejs jq && mv /usr/local/bin/runc /usr/local/bin/runc.real
COPY services/runc /usr/local/bin/runc
COPY services/package.json /opt/ether-services/services/package.json
COPY services/src /opt/ether-services/services/src
COPY runner/package.json /opt/ether-services/runner/package.json
COPY runner/src/stream.ts runner/src/gate.ts runner/src/names.ts /opt/ether-services/runner/src/
RUN chmod 755 /usr/local/bin/runc && runc --version
ENTRYPOINT ["node", "/opt/ether-services/services/src/main.ts"]
