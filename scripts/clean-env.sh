#!/bin/sh
# Cargo starts each program that it built through this script. In a sandbox of
# Ether, a test must not inherit the proxy and the CA of the sandbox: the nodes
# that the tests start would use them in place of their own.
if [ -n "$ETHER_EGRESS_PROXY" ]; then
  unset HTTP_PROXY HTTPS_PROXY NO_PROXY http_proxy https_proxy no_proxy \
    CARGO_HTTP_CAINFO CURL_CA_BUNDLE GIT_SSL_CAINFO NODE_EXTRA_CA_CERTS \
    NODE_USE_SYSTEM_CA NPM_CONFIG_CAFILE PIP_CERT REQUESTS_CA_BUNDLE \
    SSL_CERT_FILE ETHER_EGRESS_CA ETHER_EGRESS_CA_FILE ETHER_EGRESS_GITHUB \
    ETHER_EGRESS_PROXY
fi
exec "$@"
