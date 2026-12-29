#!/usr/bin/env python3
"""Times each case in each setup, in a clone in .nx-study/, one at a time.

  bench.py prepare                     make the clone, and a warm build per setup
  bench.py run <setup,..> <case,..> N  add N rows per pair to results/local.csv

Setups: today    all Rust checks when changes.sh asks for them (AGENTS.md)
        script   affected.mjs with cargo test
        nextest  affected.mjs with nextest
        nx       nx affected
Each run starts from a copy of the same warm state (APFS clones). `it` does not
run here (no-it.sh), but with FULL=1 it does.
"""
import csv, os, re, shutil, subprocess as sp, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOP = HERE.parents[2]
S = TOP / ".nx-study"
W = S / "w"  # the clone
FULL = os.environ.get("FULL") == "1"
env = {
    **os.environ,
    "CARGO_HOME": str(S / "cargo-home"),
    "PATH": f"{S/'bin'}:{os.environ['PATH']}",
    "npm_config_cache": str(S / "npm-cache"),
    "npm_config_ignore_scripts": "true",
    "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER": str(HERE / "no-it.sh"),
    "RUST_TEST_THREADS": "16",
    "NEXTEST_TEST_THREADS": "16",
    "NO_IT": "0" if FULL else "1",
    "NX_TUI": "false",
}
env.pop("CARGO_TARGET_DIR", None)
RUST = ["cargo fmt --all --check", "cargo clippy --all-targets --locked -- -D warnings",
        "bash .github/scripts/os-boundary.sh", "cargo test --locked"]
AFF = f"node {HERE/'affected.mjs'} HEAD"
NX = "node .nx/nxw.js affected -t test,lint,format,bundle --base=HEAD --outputStyle=static"
SETUPS = {"today": None, "script": AFF, "nextest": AFF + " --nextest", "nx": NX}

def sh(c, cwd=W, log=None, check=True):
    r = sp.run(c, shell=True, cwd=cwd, env=env, stdout=log or sp.DEVNULL, stderr=sp.STDOUT)
    if check and r.returncode:
        raise SystemExit(f"failed: {c}")
    return r.returncode

def today():
    """The filter of CI, on the changed files; then what AGENTS.md says."""
    files = sp.run("git diff --name-only HEAD", shell=True, cwd=W, capture_output=True, text=True).stdout.split()
    rust = any(not re.match(r"(web|docs|deploy)/|.*\.md$", f) for f in files)
    web = any(f.startswith("web/") for f in files)
    return (RUST if rust else []) + (["cd web && npm run build && npm test"] if web else [])

def sub(path, old, new):
    p = W / path
    t = p.read_text()
    assert t.count(old) >= 1, (path, old)
    p.write_text(t.replace(old, new, 1))

def append(path, text):
    with open(W / path, "a") as f:
        f.write(text)

N = lambda: str(time.time_ns())

def new_type():
    """A new public constant on the type Project."""
    p = W / "crates/ether-data/src/types.rs"
    t = p.read_text()
    at = t.index("\n}\n", t.index("pub struct Project {")) + 3
    p.write_text(t[:at] + f"\nimpl Project {{\n    pub const STUDY: u64 = {N()};\n}}\n" + t[at:])

CASES = {
    "1-cold": lambda: append("rust-toolchain.toml", f"# {N()}\n"),  # all is affected
    "2-none": lambda: None,
    "3-leaf": lambda: sub("crates/ether-lease/src/elector.rs", LEAF, LEAF + f"\n        let _study = {N()}u64;"),
    "4-type": new_type,
    "5-web": lambda: append("web/src/lib/format.ts", f"\nexport const study = '{N()}';\n"),
    "6-doc": lambda: append("docs/architecture.md", f"\n{N()}\n"),
    "6-comment": lambda: append("crates/ether-lease/src/elector.rs", f"// {N()}\n"),
}
LEAF = ""

def leaf():
    """The signature of a private method of the elector."""
    global LEAF
    t = (W / "crates/ether-lease/src/elector.rs").read_text()
    LEAF = re.search(r"\n    async fn follow\([^{;]*\{", t).group(0)

def clone(a, b):
    if b.exists():
        shutil.rmtree(b)
    sp.run(["cp", "-Rcp", str(a), str(b)], check=True)

def warm(name):
    return S / f"warm-{name}"

STATE = ["target", ".nx/cache", ".nx/workspace-data"]

def save(name):
    d = warm(name)
    if d.exists():
        shutil.rmtree(d)
    (d / ".nx").mkdir(parents=True)
    for s in STATE:
        if (W / s).exists():
            clone(W / s, d / s)

def restore(name):
    for s in STATE:
        if (warm(name) / s).exists():
            clone(warm(name) / s, W / s)
        elif (W / s).exists():
            shutil.rmtree(W / s)

def everything(name, log):
    if name == "nx":
        return sh("node .nx/nxw.js run-many -t test,lint,format,bundle --outputStyle=static", log=log)
    if name == "nextest":
        sh("cargo clippy --all-targets --locked -- -D warnings", log=log)
        return sh("cargo nextest run --locked -E 'not binary(supervisor)'", log=log)
    return [sh(c, log=log) for c in RUST]

def prepare():
    if not W.exists():
        sh(f"git clone -q {TOP} {W}", cwd=TOP)
    sh(f"git fetch -q origin && git checkout -q --detach origin/nx-study && git reset -q --hard && git clean -fdq", check=False)
    for p in ["web", "runner"]:
        clone(TOP / p / "node_modules", W / p / "node_modules")
    clone(TOP / ".nx/installation", W / ".nx/installation")
    (S / "logs2").mkdir(exist_ok=True)
    for name in ["nx", "today", "nextest"]:
        for s in STATE:
            shutil.rmtree(W / s, ignore_errors=True)
        t = time.time()
        with open(S / f"logs2/prepare-{name}.log", "w") as log:
            everything(name, log)
        print(name, "from nothing", round(time.time() - t, 1), flush=True)
        save(name)
    clone(warm("today"), warm("script"))

def one(setup, case):
    sh("git checkout -q .")
    if case == "1-cold":
        for s in STATE:
            shutil.rmtree(W / s, ignore_errors=True)
    else:
        restore(setup)
    CASES[case]()
    log = open(S / f"logs2/{setup}-{case}{'-full' if FULL else ''}.log", "w")
    t = time.time()
    if setup == "today":
        rc = max([sh(c, log=log, check=False) for c in today()], default=0)
    else:
        rc = sh(SETUPS[setup], log=log, check=False)
    return time.time() - t, rc

def main():
    if sys.argv[1] == "prepare":
        return prepare()
    leaf()
    out = HERE / "results/local.csv"
    new = not out.exists()
    commit = sp.run("git rev-parse --short HEAD", shell=True, cwd=W, capture_output=True, text=True).stdout.strip()
    for case in sys.argv[3].split(","):
        for _ in range(int(sys.argv[4])):
            for setup in sys.argv[2].split(","):
                s, rc = one(setup, case)
                with open(out, "a") as f:
                    w = csv.writer(f)
                    if new:
                        w.writerow(["commit", "case", "setup", "it", "seconds", "exit"])
                        new = False
                    w.writerow([commit, case, setup, "yes" if FULL else "no", f"{s:.2f}", rc])
                print(case, setup, f"{s:.2f}", rc, flush=True)
    sh("git checkout -q .")

if __name__ == "__main__":
    main()
