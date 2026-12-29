#!/usr/bin/env python3
"""Applies each patch of ../patches as a commit, with the results of the last
good run in the cache, and says who runs the test that must fail.

  correct.py [<start of a patch name> ...]     writes results/correctness.csv
"""
import csv, json, re, subprocess as sp, sys
from bench import HERE, S, W, env, restore, save, sh, everything

PATCHES = HERE.parent / "patches"
# The task of Nx, and what its output says when the right test fails.
MUST = {
    "01": ("ether-lease:test", r"FAILED"),
    "02": ("ether-data:test", r"a_list_with_equal_folders\S* \.\.\. FAILED"),
    "03": ("ether-git:test", r"ado::\S+ \.\.\. FAILED"),
    "04": ("ether:test", r"pi_models::\S+ \.\.\. FAILED"),
    "05": ("ether-sandbox:test", r"the_server_image_has_every_embedded_folder \.\.\. FAILED"),
    "06": ("ether:test", r"the_api_file_of_the_web_app_is_current \.\.\. FAILED"),
    "07": ("ether:test", r"files::\S+ \.\.\. FAILED"),
    "08": ("runner:test", r"✖ .*"),
    "09": ("web:test", r"stands alone with a capital"),
    "10": ("ether-sandbox:test", r"the_server_image_has_every_embedded_folder \.\.\. FAILED"),
    "11": ("ether-lease:test", r"unable to verify that `semver"),
    "12": ("runner:lint", r"src/conn\.ts.*error TS2322"),
}

def out(c):
    r = sp.run(c, shell=True, cwd=W, env=env, capture_output=True, text=True)
    return r.stdout

def tasks():
    f = S / "tasks.json"
    f.unlink(missing_ok=True)
    out(f"node .nx/nxw.js affected -t test,lint,format,bundle --base=HEAD~1 --graph={f}")
    return set(json.loads(f.read_text())["tasks"]["tasks"]) if f.exists() else set()

def main():
    top = sp.run("git rev-parse nx-study", shell=True, cwd=HERE, capture_output=True, text=True).stdout.strip()
    if "--warm" in sys.argv:
        restore("nx")
        sh("git fetch -q origin")
        sh(f"git checkout -q -f --detach {top}")
        with open(S / "logs2/rewarm.log", "w") as log:
            assert everything("nx", log) == 0
        save("nx")
        return
    rows = []
    want = sys.argv[1:]
    for p in sorted(PATCHES.glob("*.patch")):
        n = p.name[:2]
        if want and n not in want:
            continue
        task, says = MUST[n]
        project = task.split(":")[0]
        sh(f"git checkout -q -f --detach {top}")
        restore("nx")
        sh(f"git apply {p} && git add -A && git -c user.name=study -c user.email=study@example.com commit -qm break")
        picked = tasks()
        # The same without the table of files outside the crates.
        plugin = W / ".nx/ether.mjs"
        full = plugin.read_text()
        plugin.write_text(re.sub(r"const reads = \{.*?\n\};", "const reads = {};", full, flags=re.S))
        sh("git add -A && git -c user.name=study -c user.email=study@example.com commit -q --amend --no-edit && git -c user.name=study -c user.email=study@example.com commit -q --allow-empty -m x")
        # The plugin is an input of all crates, so take it out of this comparison.
        nj = (W / "nx.json").read_text()
        (W / "nx.json").write_text(re.sub(r',\s*"\{workspaceRoot\}/\.nx/ether\.mjs"', "", nj))
        f = S / "tasks0.json"
        f.unlink(missing_ok=True)
        files = ",".join(out(f"git apply --numstat {p}").split()[2::3])
        out(f"node .nx/nxw.js affected -t test,lint,format,bundle --files={files} --graph={f}")
        bare = set(json.loads(f.read_text())["tasks"]["tasks"]) if f.exists() else set()
        sh(f"git checkout -q -f --detach {top} && git apply {p} && git add -A && git -c user.name=study -c user.email=study@example.com commit -qm break")
        script = json.loads(out(f"node {HERE/'affected.mjs'} HEAD~1 --list"))
        by_script = script.get(project) if project in ("web", "runner") else project in script["crates"]
        today = dict(l.split("=", 1) for l in out("bash .github/scripts/changes.sh HEAD~1").splitlines())
        by_today = today["web" if project == "web" else "rust"] == "true"
        if n == "12":
            sh("npm ci --prefix runner")
        env["IT_ONLY"] = "the_api_file_of_the_web_app" if n == "06" else "no_such_test"
        log = S / f"logs2/correct-{n}.log"
        with open(log, "w") as l:
            rc = sh("node .nx/nxw.js affected -t test,lint,format,bundle --base=HEAD~1 --outputStyle=static --nxBail=false", log=l, check=False)
        text = re.sub(r"\x1b\[[0-9;]*m", "", log.read_text())
        failed = bool(re.search(says, text))
        rows.append([p.stem, task, "yes" if task in picked else "NO", "yes" if failed and rc else "NO",
                     "yes" if task in bare else "NO", "yes" if by_script else "NO", "yes" if by_today else "NO", len(picked)])
        print(rows[-1], flush=True)
        if n == "12":
            sh("git checkout -q -f HEAD~1 && npm ci --prefix runner")
    sh(f"git checkout -q -f --detach {top}")
    with open(HERE / "results/correctness.csv", "w" if not want else "a", newline="") as f:
        w = csv.writer(f)
        if not want:
            w.writerow(["patch", "task that must fail", "nx picks it", "nx run fails on it", "nx without the table picks it", "script picks it", "changes.sh of today picks it", "tasks picked"])
        w.writerows(rows)

main()
