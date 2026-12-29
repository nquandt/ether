# Progress

- Started 2026-12-28 20:40 (local time). Stop at about 6 hours.
- Base commit: `45a7077` (`main`).
- Tools and `CARGO_HOME` are in `.nx-study/`, which `.git/info/exclude` lists.

## Steps

- [x] Branch and brief
- [ ] Baseline
- [ ] Add Nx
- [ ] Measure
- [ ] Correctness
- [ ] Cost, with a trial split of a crate
- [ ] Report

## Added to the scope while the work ran

- Is it better to wait with Nx until the crate split is done?
- What can the measurements here tell the agent that does the split?

## Notes

- In CI, 18 of 18 pull request runs: compile 111 s, `it` 474 s, all tests 517 s (medians). `ether` depends on all other crates, so each Rust change runs `it`.
- Nx 24.1.1, own plugin `.nx/ether.mjs`. `@monodon/rust` 3.0.0 needs `@nx/devkit` 22.
