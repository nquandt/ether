#!/usr/bin/env bash
# What an agent does with Docker, in a real sandbox next to a real services
# VM. The test in crates/ether-e2e/tests/services.rs runs it as the setup command
# of a project, so it has what a tool of the agent has.
set -euo pipefail
t0=$SECONDS
step() { echo "== $1 ($((SECONDS - t0)) s)"; }
fail() { echo "FAILED: $1"; exit 1; }
trap 'echo "FAILED at line $LINENO"' ERR
mkdir -p /tmp/proof /work/shop/data
cd /tmp/proof

step "the engine"
docker version --format 'engine {{.Server.Version}} on {{.Server.Os}}/{{.Server.Arch}}'

step "a build that installs a package through the egress gateway"
mkdir -p ctx
printf 'FROM alpine:3.22\nRUN apk add --no-cache jq\n' > ctx/Dockerfile
docker build -q -t proof:1 ctx
test "$(docker run --rm proof:1 jq -n 1+1)" = 2
# The proxy is only for the build.
if docker run --rm proof:1 env | rg -i proxy; then fail "the proxy is in the container"; fi

step "a stream in both directions, with an end on one side"
head -c 20000000 /dev/zero > zeros
test "$(docker run --rm -i alpine:3.22 wc -c < zeros | tr -d ' ')" = 20000000

step "Compose: a build, a database in an empty folder, a file as a mount"
cd /work/shop
echo first > motd
cat > Dockerfile <<'D'
FROM alpine:3.22
COPY motd /built
CMD ["sleep", "infinity"]
D
cat > compose.yaml <<'Y'
services:
  web:
    image: traefik/whoami:v1.11
    ports: ["8080:80"]
  job:
    build: .
    init: true
    volumes: ["./motd:/etc/motd:ro"]
  db:
    image: postgres:17-alpine
    environment: { POSTGRES_PASSWORD: pw }
    ports: ["5432:5432"]
    volumes: ["./data:/var/lib/postgresql/data"]
    healthcheck: { test: "pg_isready -qh localhost -U postgres", interval: 1s, retries: 60 }
Y
docker compose --progress plain up -d --build --wait 2>&1 | tail -n 25
test "$(docker compose exec -T db psql -U postgres -tAc 'select 41 + 1')" = 42
test "$(docker compose exec -T job cat /built /etc/motd | tr '\n' ' ')" = "first first "

step "the published ports are at localhost"
curl -fsS http://localhost:8080/ | rg '^Hostname'
python3 - <<'P'
import socket, struct
s = socket.create_connection(("localhost", 5432), 10)
s.sendall(struct.pack("!II", 8, 80877103))  # Postgres: do you have TLS?
assert s.recv(1) == b"N"
P

step "the HTTPS names, for curl, Python and Node"
curl -fsS https://web.shop.ether.test/ | rg -i '^X-Forwarded-Proto: https'
python3 -c 'import urllib.request as u; assert b"Hostname" in u.urlopen("https://web.shop.ether.test/").read()'
node -e 'fetch("https://web.shop.ether.test/").then((r) => r.text()).then((t) => process.exit(t.includes("Hostname") ? 0 : 1))'

step "a restart copies a changed file again"
echo second > motd
docker compose restart -t 1 job 2>&1 | tail -n 3
test "$(docker compose exec -T job cat /etc/motd)" = second

step "what is not possible says why"
no() { local out; if out=$(docker run --rm "$@" 2>&1); then fail "$* works"; fi; echo "$out" | head -n 2; echo "$out" | rg -q "$want" || fail "no reason"; }
want="Ether: a mount of the project folder" no -v /work:/w alpine:3.22 true
want="rivileged" no --privileged alpine:3.22 true
want="host" no --network host alpine:3.22 true

step "a container with the Docker socket gets the same rules"
sock() { docker run --rm -v /var/run/docker.sock:/var/run/docker.sock docker:28.5.2-cli "$@"; }
test "$(sock docker ps -q --filter name=shop-db | wc -l)" = 1
if sock docker run --rm --privileged alpine:3.22 true 2>&1; then fail "privileged through the socket"; fi

step "a port is free again after the end"
docker compose down -v -t 1 2>&1 | tail -n 3
if curl -fsS -m 3 http://localhost:8080/ 2>/dev/null; then fail "the port is still open"; fi
if rg -q ether.test /etc/hosts; then fail "the names are still there"; fi
step "done"
