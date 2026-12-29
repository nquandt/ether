#!/usr/bin/env python3
"""Case 7: a new checkout that gets what `main` kept. Writes results/new-checkout.csv.

  new-checkout.py prepare   fill the cache of Nx, as the job of main does, and pack it
  new-checkout.py N         N rounds. Each has a new clone at the same path, as in CI.

Rows: unpack-nx    the pack of Nx (cache and database)
      nx-all       every test, lint and format task, no change: all from the cache
      nx-leaf      a change in ether-lease, nx affected, the build of main there
      script-leaf  the same change with affected.mjs, no Nx
      nx-leaf-nobuild  the same, with the pack of Nx only, no `target`
`it` does not run (no-it.sh). Getting the build of main is not in the times.
"""
import csv, os, shutil, subprocess as sp, sys, time
import bench as b

b.env["NX_DB_NAME"] = "ci"
W, S, PACK = b.W, b.S, b.S / "nx-main.tgz"
ALL = "node .nx/nxw.js run-many -t test,lint,format,bundle --outputStyle=static"
REV = sp.run("git rev-parse HEAD", shell=True, cwd=b.TOP, capture_output=True, text=True).stdout.strip()

def fresh(target):
    if (W / ".nx/installation").exists():
        b.sh("node .nx/nxw.js daemon --stop", check=False)
    shutil.rmtree(W, ignore_errors=True)
    b.sh(f"git clone -q {b.TOP} {W} && cd {W} && git checkout -q --detach {REV}", cwd=b.TOP)
    for p in ["web/node_modules", "runner/node_modules", ".nx/installation"]:
        b.clone(b.TOP / p, W / p)
    shutil.copy(b.TOP / ".git/info/exclude", W / ".git/info/exclude")
    if target:
        b.clone(S / "warm-ci-target", W / "target")
        # What mark-changes.sh does in CI (its `touch` is the one of Linux).
        files = sp.run("git ls-files -z", shell=True, cwd=W, capture_output=True, text=True).stdout
        for f in filter(None, files.split("\0")):
            os.utime(W / f, (946684800, 946684800), follow_symlinks=False)

def timed(row, cmd):
    log = open(S / f"logs2/new-{row}.log", "w")
    t = time.time()
    rc = b.sh(cmd, log=log, check=False)
    s = time.time() - t
    with open(b.HERE / "results/new-checkout.csv", "a") as f:
        csv.writer(f).writerow([REV[:7], row, f"{s:.2f}", rc])
    print(row, f"{s:.2f}", rc, flush=True)

def prepare():
    fresh(False)
    if (b.warm("nx") / "target").exists():
        b.clone(b.warm("nx") / "target", W / "target")
    b.sh(ALL, log=open(S / "logs2/new-prepare.log", "w"))
    b.sh("node .nx/nxw.js daemon --stop", check=False)
    b.sh(f"tar czf {PACK} .nx/cache .nx/workspace-data && du -sh .nx/cache .nx/workspace-data {PACK} > {S}/logs2/new-size.txt")
    b.clone(W / "target", S / "warm-ci-target")

def rounds(n):
    for _ in range(n):
        for row in ["nx-leaf", "script-leaf", "nx-leaf-nobuild"]:
            fresh(row != "nx-leaf-nobuild")
            b.leaf()
            if row.startswith("nx"):
                timed("unpack-nx", f"tar xzf {PACK}")
                if row == "nx-leaf":
                    timed("nx-all", ALL)
            b.CASES["3-leaf"]()
            timed(row, b.AFF if row == "script-leaf" else b.NX)

prepare() if sys.argv[1] == "prepare" else rounds(int(sys.argv[1]))
