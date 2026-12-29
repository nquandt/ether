# Progress

- Started 2026-12-28 20:40 (local time). Stop at about 6 hours.
- First base commit: `45a7077`. After a rebase: `4400d5f`. All timings and the correctness run use `4400d5f`.
- Tools and `CARGO_HOME` are in `.nx-study/`, which `.git/info/exclude` lists.

## Steps

- [x] Branch and brief
- [x] Baseline: CI from the logs of 18 runs (`bench/results/ci-*`), local from `bench.py`, setup `today`
- [x] Add Nx: `nx.json`, `.nx/ether.mjs`, `.nx/nxw.js`, `.github/workflows/ci-nx.yml`
- [ ] Measure: running (`bench/results/local.csv`)
- [x] Correctness: 12 patches (`bench/results/correctness.csv`)
- [ ] Case 7: restore the cache of Nx in another checkout
- [ ] Cost, with a trial split of a crate
- [ ] Rebase onto the newest `main`
- [ ] Report

## Added to the scope while the work ran

- Is it better to wait with Nx until the crate split is done?
- What can the measurements here tell the agent that does the split?

## Notes

- In CI, 18 of 18 pull request runs before #327: compile 111 s, `it` 474 s, all tests 517 s (medians). `ether` depends on all other crates, so each Rust change runs `it`.
- #327 (16 tests at once, and the build of `main` in the cache) came to `main` during this study. With it, `it` takes about 156 s in CI. It is now the best plain setup to compare with.
- `@monodon/rust` 3.0.0 needs `@nx/devkit` 22, so the plugin here is our own.
- Nx names its list of results after the machine. In CI it needs `NX_DB_NAME`.
- `rustc -V` does not name the system, so the key uses `rustc -vV`.
- `nextest` cannot list `ether-supervisor::supervisor` (its own harness). That program runs with `cargo test`.
- #329 moved files that embed `runner/` into `ether-client`. The table `reads` in `.nx/ether.mjs` was wrong at once.
- `get::a_computer_installs_ether_from_its_own_ether` takes 125 s on this Mac: it packs the debug program with a compressor that is compiled with no optimization.
- Today `changes.sh` skips two tests that must fail: `deploy/server/Dockerfile` (patch 05) and `web/openapi.json` (patch 06).
