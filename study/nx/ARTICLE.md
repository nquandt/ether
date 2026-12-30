# We tried Nx on a Rust monorepo, and the slow part was waiting

Ether is one Rust program built from a workspace of crates, with a web app and a TypeScript runner beside it. Its checks had become slow. On a typical pull request, `cargo test` took more than ten minutes in CI.

Nx promises to fix this kind of problem: run only what a change affects, keep the results, and run the rest in parallel. So we added it on a branch, measured it against simpler setups, and broke the code on purpose to see what it would miss.

We are not adopting it. Here is why, and what we learned that is useful without it.

## The setup

Nx knows JavaScript well and Rust not at all. The best-known Rust plugin was two major versions behind, so we wrote our own: 94 lines that read `cargo metadata` and make one project per crate. The configuration came to 184 lines with the CI workflow. New crates appear by themselves. When we split a module into its own crate as a trial, Nx needed no changes.

We compared four setups:

- **Today:** format, Clippy and all tests, for any Rust change.
- **A script:** 59 lines that ask Cargo which crates a change touches and check only those.
- **The script with `cargo nextest`** in place of `cargo test`.
- **Nx**, with `nx affected` and its cache.

## What we measured

This is a small change in one low-level crate, on a 10-core Mac, with everything included. It is one full run per setup:

| Setup | Time |
| --- | --- |
| Today | 274 s |
| Script | 248 s |
| Nx | 234 s |
| Script with nextest | 217 s |

One part, the integration tests, takes between 162 and 182 s from run to run, so small gaps in this table mean little. We also timed the rest without those tests, five times per setup. There, Nx (63 s) and the script (61 s) were level, nextest was fastest (48 s), and today's setup took 81 s.

From an empty checkout, Nx was the slowest: 211 s against 167 s. It starts Cargo once per crate. Each start can turn on a different set of features, and then Cargo compiles dependencies again.

## Why it could not do more

Look at the integration tests again. They are about 170 of those 217 seconds, and every setup runs them.

They live in the top crate, which uses all the others. A change anywhere below affects the top, so the tests must run. Nx sees that correctly. So does the script. No tool that respects the graph can skip them.

The cache does not help either. Its keys are made from the inputs, and the tasks that a change affects are the ones whose inputs are new. With no change at all, 49 tasks came back in 0.7 s. With a change in that low-level crate, 0 of 19 did.

Then there is what those tests do all day. A full test run took 262 seconds and used 207 seconds of processor time, on a machine with ten cores. So most of the machine was idle. The tests wait: for a lease to run out, for a node to start, for a message to arrive.

That explains the largest gain we saw, which was not ours. While we were measuring, a change to the project's CI let 16 tests run at once. The integration tests went from about 474 s to between 136 and 157 s. It needed no new tool.

It also explains an idea of ours that failed. The slowest test packs a large file with a compressor that was built without optimization. We optimized it, and the test took 8 s instead of 16 s when run alone. The whole set did not get faster.

## Breaking things on purpose

A tool that skips tests has one serious way to fail: it skips the test that would have caught the bug, and shows green. So we made 12 breaking changes and checked that the right test ran.

Nx ran it 12 times out of 12, but only with help. Some crates embed or read files outside their own folder: a Dockerfile, an API description, the source of the runner. Neither Cargo's package graph nor Nx shows this, so we listed those files by hand. Without the list, Nx missed 4 of the 12.

That list is the real price of Nx here, and of the script too. When someone makes a crate read a new file, nothing says that the list is out of date. It happened during the study. No test was lost, by luck: another crate in the chain had the line.

The same 12 changes also tested the CI filter that we already had. It missed 2 of them. A pull request that changed only the server's Dockerfile, or only the API description, skipped the Rust test that checks it.

## Two traps in Nx 24

- **The cache may not be where you think.** By default Nx now keeps results in your home folder, shared by all checkouts of the repository. Our first CI workflow saved `.nx/cache`, a folder that did not exist. Set `cacheDirectory` if you want the results in the checkout.
- **Results are tied to a machine.** Nx names its database after the computer. Restore it on another CI runner and you get no hits and no error. Setting `NX_DB_NAME` took us from 0 of 15 to 14 of 15. We found it in the source, not in the documentation.

## What we would do

1. Find out what the slow part is before choosing a tool. If it waits, run more of it at once.
2. Try the small script and nextest first. In our repeated runs the script was level with Nx, and nextest was faster.
3. Break things on purpose, with whatever filter you have now. It found two real gaps for us.
4. If you split crates to get faster checks, move the tests too. We moved code into new crates, but every integration test stayed at the top, so every change still runs them all.

Nx would become interesting if the slow tests moved into crates that can be tested alone. Then there would be something to skip. The script would skip it too.

## How far to trust this

All of our own times come from one Mac. The CI numbers come from the logs of normal runs, and there were only a few after the change to 16 tests. Our Nx workflow never ran in CI. The scripts, the raw numbers and the 12 breaking changes are in this folder, and [REPORT.md](REPORT.md) has the full table.
