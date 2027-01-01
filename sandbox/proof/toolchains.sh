#!/usr/bin/env bash
# Builds and runs a small project with one public package in Rust, Go, .NET,
# Node, Maven and Gradle, using the tools that the runner's setup step installs
# from each project's own version file. Runs in a container of the sandbox
# image; with ETHER_EGRESS_PROXY and ETHER_EGRESS_CA it goes through Ether's
# egress gateway (see the sandbox image workflow), and it also reads public
# GitHub. Exits with 1 if one fails.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
node=${ETHER_PROOF_NODE:-/usr/local/bin/node}
root=$(mktemp -d)
trap 'chmod -R u+w "$root"; rm -rf "$root"' EXIT

# project <name> <expected output> <command>: the files are in $root/<name>.
project() {
  echo "== $1"
  local out
  out=$(PATH="${ETHER_PROOF_MISE:+$(dirname "$ETHER_PROOF_MISE"):}$PATH" "$node" "$here/step.ts" "$root/$1" "$3" 2>&1) || { echo "$out"; echo "$1: failed"; exit 1; }
  echo "$out"
  case "$out" in *"$2"*) ;; *) echo "$1: no \"$2\" in the output"; exit 1 ;; esac
}

mkdir -p "$root"/{rust/src,go,dotnet,node,java,maven/src/main/java/example,gradle/src/main/java/example,agent,plain,blocked,public/src,python}

cat > "$root/rust/rust-toolchain.toml" <<'X'
[toolchain]
channel = "1.90.0"
components = ["clippy", "rustfmt"]
profile = "minimal"
X
cat > "$root/rust/Cargo.toml" <<'X'
[package]
name = "hello"
version = "0.1.0"
edition = "2021"
[dependencies]
itoa = "1"
X
echo 'fn main() { println!("hello from rust {}", itoa::Buffer::new().format(42)); }' > "$root/rust/src/main.rs"

printf 'module example.com/hello\n\ngo 1.24.5\n\nrequire rsc.io/quote v1.5.2\n' > "$root/go/go.mod"
cat > "$root/go/main.go" <<'X'
package main

import (
	"fmt"

	"rsc.io/quote"
)

func main() { fmt.Println("hello from go:", quote.Go()) }
X

echo '{"sdk":{"version":"9.0.100","rollForward":"latestFeature"}}' > "$root/dotnet/global.json"
cat > "$root/dotnet/hello.csproj" <<'X'
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net9.0</TargetFramework></PropertyGroup>
  <ItemGroup><PackageReference Include="Newtonsoft.Json" Version="13.0.3" /></ItemGroup>
</Project>
X
echo 'System.Console.WriteLine("hello from dotnet " + Newtonsoft.Json.JsonConvert.SerializeObject(new[] { 1 }));' > "$root/dotnet/Program.cs"

echo '20.18.1' > "$root/node/.nvmrc"
echo '{"name":"hello","version":"1.0.0","type":"module","dependencies":{"is-odd":"3.0.1"}}' > "$root/node/package.json"
echo 'import odd from "is-odd"; console.log("hello from node", process.version, odd(3));' > "$root/node/main.js"

project rust 'hello from rust 42' 'cargo run -q && cargo clippy -q && cargo fmt --version'
# Then a newer Go than the installed one: `go` fetches it from the module proxy.
project go 'hello from go' 'go mod tidy && go run . && GOTOOLCHAIN=go1.24.6 go version'
project dotnet 'hello from dotnet [1]' 'export DOTNET_CLI_TELEMETRY_OPTOUT=1; dotnet run'
# The install of Node must not change the Node of the runner and of Pi.
project node 'hello from node v20.18.1 true' 'npm install --no-fund && node main.js'

# Java tool clients use JAVA_TOOL_OPTIONS from runner/src/egress.ts. The
# local Maven and Gradle caches are new for this proof, so both resolve their
# dependency through the real gateway.
echo 'java openjdk-21.0.2' > "$root/java/.tool-versions"
project java 'openjdk 21.0.2' 'java --version'

cat > "$root/maven/.tool-versions" <<'X'
java openjdk-21.0.2
maven 3.9.9
X
cat > "$root/maven/pom.xml" <<'X'
<project xmlns="http://maven.apache.org/POM/4.0.0" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"
         xsi:schemaLocation="http://maven.apache.org/POM/4.0.0 https://maven.apache.org/xsd/maven-4.0.0.xsd">
  <modelVersion>4.0.0</modelVersion>
  <groupId>example</groupId><artifactId>egress-proof</artifactId><version>1.0</version>
  <properties><maven.compiler.release>21</maven.compiler.release><project.build.sourceEncoding>UTF-8</project.build.sourceEncoding></properties>
  <dependencies><dependency><groupId>org.apache.commons</groupId><artifactId>commons-lang3</artifactId><version>3.17.0</version></dependency></dependencies>
</project>
X
cat > "$root/maven/src/main/java/example/Main.java" <<'X'
package example;
import org.apache.commons.lang3.StringUtils;
public class Main { public static void main(String[] args) { System.out.println("maven " + StringUtils.reverse("hello")); } }
X
project maven 'maven olleh' 'mvn -B -q -Dmaven.repo.local="$PWD/../maven-cache" package && java -cp target/classes:"$PWD/../maven-cache/org/apache/commons/commons-lang3/3.17.0/commons-lang3-3.17.0.jar" example.Main'

cat > "$root/gradle/.tool-versions" <<'X'
java openjdk-21.0.2
gradle 8.12.1
X
cat > "$root/gradle/settings.gradle" <<'X'
rootProject.name = 'egress-proof'
X
cat > "$root/gradle/build.gradle" <<'X'
plugins { id 'application' }
repositories { mavenCentral() }
dependencies { implementation 'org.apache.commons:commons-lang3:3.17.0' }
application { mainClass = 'example.Main' }
X
cat > "$root/gradle/src/main/java/example/Main.java" <<'X'
package example;
import org.apache.commons.lang3.StringUtils;
public class Main { public static void main(String[] args) { System.out.println("gradle " + StringUtils.reverse("hello")); } }
X
project gradle 'gradle olleh' 'GRADLE_USER_HOME="$PWD/../gradle-cache" gradle --no-daemon --no-build-cache --console=plain -q run'

# What the agent installs itself, with nothing declared: each program must be
# on PATH for the next command, and the repository must not change.
project agent 'repository unchanged' '
  set -e; git init -q .
  quiet() { "$@" > ../log 2>&1 || { cat ../log; exit 1; }; }
  quiet mise use -g node@20.18.1 go@1.24.5 rust@1.90.0 dotnet@9.0.100
  node --version; go version; dotnet --version
  npm install -g --silent cowsay@1.6.0; cowsay npm | head -2
  cargo install -q --locked hexyl@0.16.0; hexyl --version
  go install golang.org/x/example/hello@latest; hello
  quiet dotnet tool install -g dotnetsay --version 2.1.7; command -v dotnetsay
  test -z "$(git status --porcelain)" && echo "repository unchanged"'

# No version file: no step, and the image's own Node and Python.
project plain '[nothing to install]' 'command -v node python3'

if [ -n "${ETHER_EGRESS_PROXY:-}" ]; then
  # The hosts of pip, and a write to a feed.
  project plain 'write: 405' 'curl -fsS -o /dev/null https://pypi.org/simple/six/ &&
    curl -fsSI -o /dev/null https://files.pythonhosted.org/packages/source/s/six/six-1.16.0.tar.gz &&
    curl -sS -o /dev/null -w "write: %{http_code}\n" -X PUT -d x https://registry.npmjs.org/x'

  # One read for the other presets. curl stops at the first refusal.
  project plain 'presets: read' 'for u in \
      https://repo.maven.apache.org/maven2/junit/junit/4.13.2/junit-4.13.2.pom \
      https://archive.apache.org/dist/maven/maven-3/3.9.9/binaries/apache-maven-3.9.9-bin.tar.gz.sha512 \
      https://rubygems.org/gems/rake-13.2.1.gem \
      https://repo.packagist.org/packages.json \
      https://jsr.io/@std/path/meta.json \
      https://releases.astral.sh/installers/uv/latest/uv-installer.sh \
      https://registry.terraform.io/.well-known/terraform.json \
      https://dl.k8s.io/release/stable.txt \
      https://packages.microsoft.com/debian/12/prod/dists/bookworm/InRelease \
      https://docs.rs/itoa/latest/itoa/; do
      curl -fsS -o /dev/null "$u" || { echo "no read: $u"; exit 1; }
    done; curl -fsSIL -o /dev/null https://cdn.playwright.dev/dbazure/download/playwright/builds/chromium/1140/chromium-linux.zip &&
    echo "presets: read"'

  # Public GitHub, with no token here: repositories that are not the run's
  # own. Python and trunk are GitHub release files (mise checks the signature
  # of this Python against the signing roots); the two Git clients
  # (Cargo's own and git) read other repositories.
  echo '3.13.18' > "$root/python/.python-version"
  printf '[tools]\npython = "3.13.18"\n"github:trunk-rs/trunk" = "0.21.14"\n' > "$root/python/mise.toml"
  project python 'python 3.13.18, trunk 0.21.14' '
    echo "python $(python -c "import platform; print(platform.python_version())"), $(trunk --version)"'
  printf '[toolchain]\nchannel = "1.90.0"\nprofile = "minimal"\n' > "$root/public/rust-toolchain.toml"
  cat > "$root/public/Cargo.toml" <<'X'
[package]
name = "public"
version = "0.1.0"
edition = "2021"
[dependencies]
itoa = { git = "https://github.com/dtolnay/itoa", tag = "1.0.15" }
X
  echo 'fn main() { println!("hello from a git dependency {}", itoa::Buffer::new().format(7)); }' > "$root/public/src/main.rs"
  project public 'hello from a git dependency 7' 'cargo run -q'
  project plain 'cloned: README' '
    git clone -q --depth 1 https://github.com/octocat/Hello-World ../clone && echo "cloned: $(ls ../clone)"'
  # And nothing else of GitHub: no write, no other API, no storage host; a
  # repository that is not there is not found, with no password prompt.
  project plain 'refused: 403 403 403 403 404 000' '
    code() { curl -sS -o /dev/null -w "%{http_code} " "$@" 2>/dev/null || true; }
    echo "refused: $(code -X POST -d {} https://api.github.com/repos/octocat/Hello-World/issues
      code "https://github.com/octocat/Hello-World.git/info/refs?service=git-receive-pack"
      code https://api.github.com/user
      code https://api.github.com/graphql
      code "https://github.com/octocat/no-such-repository-here.git/info/refs?service=git-upload-pack"
      code https://release-assets.githubusercontent.com/x)"'
  project plain 'error: 403' 'git -C ../clone push origin HEAD:refs/heads/x && echo "the push passed"; true'

  # A tool from a host that no preset has: the step says so.
  echo "== blocked"
  echo 'zig 0.13.0' > "$root/blocked/.tool-versions"
  if out=$("$node" "$here/step.ts" "$root/blocked" true 2>&1); then
    echo "$out"
    echo "blocked: the install passed"
    exit 1
  fi
  echo "$out"
  case "$out" in *"Blocked: "*"Settings, Network access"*) ;; *) echo "blocked: the host is not named"; exit 1 ;; esac
fi

if [ -x /opt/ether-runner/bin/mise ]; then
  # In the image, where this is root: Python and system packages.
  project agent 'apt: hello from apt' 'set -e; id -un; pip install -q cowsay==6.1; cowsay -t pip | head -3
    apt-get update -qq; DEBIAN_FRONTEND=noninteractive apt-get install -y -qq hello; hello -g "apt: hello from apt"'
fi
echo "all passed"
