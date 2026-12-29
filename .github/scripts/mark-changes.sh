#!/usr/bin/env bash
# Cargo compiles a crate again when one of its files is newer than its last
# build. A checkout makes every file new. This gives each file an old time,
# and the files that differ from the commit of the build in `target` the time
# of now. See .github/actions/build-cache.
set -euo pipefail
echo "CARGO_INCREMENTAL=1" >> "${GITHUB_ENV:-/dev/null}"
built=target/built-commit
if [ ! -f "$built" ]; then
  echo "no build of main: everything compiles"
  exit 0
fi
commit=$(cat "$built")
# Until the end of a new build, `target` is no build of one commit.
rm "$built"
if ! git cat-file -e "$commit^{commit}" 2>/dev/null && ! git fetch -q --depth 1 origin "$commit"; then
  echo "the commit $commit is gone: everything compiles"
  exit 0
fi
git ls-files -z | xargs -0 touch -h -d 2000-01-01
# --no-renames: a moved file counts at its new place. A file that is gone
# needs no mark, Cargo sees that by itself.
git diff --name-only -z --no-renames --diff-filter=d "$commit" HEAD > "${RUNNER_TEMP:-/tmp}/changed"
xargs -0 -r touch -h < "${RUNNER_TEMP:-/tmp}/changed"
echo "build of $commit; files that differ: $(tr -cd '\0' < "${RUNNER_TEMP:-/tmp}/changed" | wc -c)"
