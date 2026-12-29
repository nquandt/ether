# Would Nx make Ether's checks faster?

**No, not now. And do not plan it for the end of the crate split.** Nx picks the right tests, but a script of 59 lines picks the same ones and is as fast. What takes the time is `it`, the integration tests of the crate `ether`. `ether` uses every other crate, so each Rust change must run `it`, with Nx or without.

Do these instead, in this order:

1. **Repair `changes.sh`.** Today a pull request that changes only `deploy/server/Dockerfile` or only `web/openapi.json` skips the Rust test that must fail (patches 05 and 06).
2. **Use `cargo nextest` for local work**, with the crates that a change touches (`bench/affected.mjs`). It was the fastest in each Rust case. It cannot list the test `supervisor`, so that one stays with `cargo test`.
3. **Look at Nx again** only when slow tests live in crates that `ether` does not pull in again. See "For the crate split".

## Measured

On a Mac (M4, 10 cores), commit `4400d5f`, 5 runs each: median seconds (range). `it` is not in these times, because it is the same in each setup: **add 177 s (162–182) to each cell with a star**. "Today" is what `AGENTS.md` asks for.

| Case | Today | Script | Script + nextest | Nx |
| --- | --- | --- | --- | --- |
| 1. From nothing * | 167 (167–168) | not run | not run | 211 (210–215) |
| 2. No change | 0.02 | 0.08 | 0.08 | 0.5 (0.5–0.7) |
| 3. Private function in `ether-lease` * | 81 (81–89) | 61 (58–62) | **48** (47–52) | 63 (62–64) |
| 4. Public type in `ether-data` * | 134 (132–136) | 105 (103–105) | **94** (93–99) | 109 (104–109) |
| 5. Only `web/` | 5.0 (4.8–5.1) | 4.9 (4.8–5.3) | 4.9 (4.8–5.5) | 5.2 (5.1–5.5) |
| 6. A comment in `ether-lease` * | 77 (74–80) | 52 (51–57) | **41** (41–50) | 58 (55–63) |
| 6. Only a doc | 0.02 | 0.08 | 0.08 | 0.5 (0.5–0.6) |
| 7. New checkout, build of `main` there, change of case 3 * | not run | 60 (59–63) | not run | 63 (60–69) |

- **With `it`,** case 3 took 274 s today, 248 s with the script, 234 s with Nx and 217 s with nextest (one run each; `it` alone varies by 20 s). So the best setup saves about a fifth, and most of the rest is `it`.
- **From nothing, Nx is slower:** it starts Cargo once per crate, and each start chooses other features, so dependencies compile again. Its `target` is 9.3 GB, not 6.4 GB.
- **Case 7:** the cache of Nx is 1.3 MB and unpacks in 0.02 s here. With no change, all 49 tasks come from it in 0.7 s. With a change it gives nothing: the tasks that `affected` picks are the ones with no kept result (0 of 19). Without the build of `main`, the same change takes 183 s, so Nx does not replace that cache.
- **CI today** (from logs, not from my runs): before #327, `cargo test` took 629 s (18 pull requests, 592–668), of which `it` 474 s. After #327 there are few runs: `it` takes 136–157 s. The cache with the build of `main` is 1.9 GB and takes 43–57 s to restore (one run). `ci-nx.yml` has never run.
- **Correctness:** 12 breaking changes. Nx ran the test that must fail in 12 of 12. This needs a table of the files that crates read outside their folder. Without it, Nx misses 4 of 12. The script with the same table: 12 of 12. `changes.sh`: 10 of 12.
- **Tried with no gain:** `it` spends its time waiting, not computing. A faster build of the compressor made the slowest test twice as fast alone (16 s to 8 s), but not `it` as a whole (185 s, 3 runs).

## Cost

- **Configuration:** 184 lines by hand (`nx.json` 21, `.nx/ether.mjs` 94, `ci-nx.yml` 69) and the wrapper of Nx, 123 lines.
- **Dependencies:** Nx 24.1.1 and what it needs (67 MB), and Node for each Rust change. Only the version of Nx is pinned here, not all packages below it.
- **A crate added or split:** I moved `throttle.rs` into a new crate (`trial-split.patch`). Nx needed 0 changed lines, as it did for the 4 crates that came with #328 and #329. The graph comes from `cargo metadata`.
- **The table is the real cost.** A crate that starts to read a file outside its folder needs a line in it, and nothing tells you. #329 did this with `ether-client`. No test was missed, but only because that crate uses `ether-sandbox`, which has the line.
- **What one must know:** the table; which variables change a result; that Nx 24 keeps results in `~/.nx` for all checkouts unless told not to; and that CI needs `NX_DB_NAME`, or it silently finds no kept result (0 of 15 tasks, and 14 of 15 with it).

## Read, not measured

- **Base commit:** Nx takes `NX_BASE` or `--base` and finds the merge base with `HEAD`. `ci-nx.yml` gives it the base of the pull request, and a full checkout.
- **Remote cache with no Nx Cloud:** `actions/cache` as in `ci-nx.yml`, or your own server with the [API of Nx](https://nx.dev/docs/kb/self-hosted-caching). Only `main` may write it: [CVE-2025-36852](https://nx.dev/blog/creep-vulnerability-build-cache-security) lets a pull request put a false result into a cache that `main` reads.
- **`@monodon/rust`** 3.0.0 needs `@nx/devkit` 22, two versions behind. So the plugin here is our own.

## For the crate split

This part can be read on its own. It says nothing about the other reasons for the split. For faster checks, this is what counts:

1. **Moving code alone does not skip tests.** `it` is 97 % of all test time (2,695 of 2,775 s, added up over tests that run at once). The split so far moved no integration test: all 69 files are still in `crates/ether/tests`, and 62 of them name a whole `Node`, which only `ether` has. So a change in any crate still runs all of them.
2. **Move the test with the code.** When a feature leaves, write its tests against the new crate, with a fake or `Core` in place of a `Node`. Keep a few tests of the whole in `ether`. The largest groups: `owner` 609 s (23 %), `local_session` 277 s (10 %), `tools` 154 s, `get` 132 s, `push` 123 s, `files` 114 s. Half of the time is in 6 of 56 modules.
3. **Do not make a crate for the tests that uses `ether`.** Each change would still run it.
4. **Keep reads of `runner/`, `services/`, `sandbox/` and `deploy/` in one or two crates.** Now `ether`, `ether-sandbox` and `ether-client` have them. Each one is a hidden dependency that Cargo's graph does not show to a script or to Nx.
5. **Move the test `the_server_image_has_every_embedded_folder` from `ether-sandbox` to `ether`.** It reads the source of all crates. So each Rust change must run the tests of `ether-sandbox` and of all that use it, such as `ether-client`.
6. **Nothing to prepare for Nx.** If it comes later, it finds new crates by itself.

**When to ask again:** when a typical change can skip a third or more of the time of `it`. The script gives most of that gain too, so try it first.

## Limits

One Mac; no CI run of `ci-nx.yml`, which also leaves out the job `end-to-end`. Case 7 ran with `cacheDirectory` set, the other cases before that. On the newest `main` (`b337245`) I checked only that all 58 tasks of Nx pass, without `it`, and that patches 05, 06, 07 and 10 still pick the right test. The first runs of Nx kept results in `~/.nx`, outside the checkout. The logs that I have of the timed runs show no hit from there.
