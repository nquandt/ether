# Organizing a Rust project as a multi-crate workspace from day one

How to lay out crates, dependencies, state and tests so that a project never has to be split apart later.

## Contents

1. [The situation to avoid](#1-the-situation-to-avoid)
2. [Principles](#2-principles)
3. [The layer model](#3-the-layer-model)
4. [Vertical slices and the three seams](#4-vertical-slices-and-the-three-seams)
5. [State and wiring: no god object](#5-state-and-wiring-no-god-object)
6. [Cargo mechanics that matter](#6-cargo-mechanics-that-matter)
7. [Enforce the graph in CI](#7-enforce-the-graph-in-ci)
8. [Test topology and what a pull request runs](#8-test-topology-and-what-a-pull-request-runs)
9. [When to split a crate, and when not to](#9-when-to-split-a-crate-and-when-not-to)
10. [Day-one checklist and starter layout](#10-day-one-checklist-and-starter-layout)
11. [If you are already late: how to split safely](#11-if-you-are-already-late-how-to-split-safely)

---

## 1. The situation to avoid

A Rust project usually starts as one crate, and one crate is the right start for a prototype. The trouble is that nothing in a single crate tells you when it stopped being a prototype. Inside a crate every module can reach every other module, so the dependency graph between features is invisible and free to grow in any direction.

The decay follows the same path almost every time:

1. **A shared state struct appears.** It starts as `App { db, config }` and is passed to every handler. It is convenient, so every new feature adds a field to it.
2. **Features reach sideways.** Feature A needs one helper from feature B and calls it through `crate::b::helper`. Nothing objects. A year later the module graph has a cycle that covers most of the code.
3. **The compile unit is the whole product.** A one-line change recompiles everything, and incremental compilation only hides this for a while.
4. **The test unit is the whole product too.** Every test builds the entire application and often starts a full instance of it. CI has no sound way to run less than everything, so every pull request pays the full price.
5. **The cost of leaving grows with every commit.** Splitting later means untangling a cycle, and a cycle has no natural first cut.

In the project that prompted this article, one crate grew to about 62,000 lines. A dependency cycle covered 55 modules and 54,000 of those lines. Its own tests took four to five minutes, and every pull request ran all of them. Splitting it into 59 crates took more than 200 commits, and it surfaced real bugs that the single crate had hidden. One bug was introduced by the split itself, and only an independent review caught it.

None of that work was intellectually hard. It was expensive only because it was late. The rest of this article is about making the same structure cheap by putting it in place on day one.

## 2. Principles

A crate boundary is the only boundary in Rust that the compiler enforces between features. Module privacy is advisory inside a crate, because anyone can widen `pub(crate)`. A crate cannot use what it does not list in its `Cargo.toml`, and Cargo refuses a cycle between crates. So the crate graph is where you write your architecture down in a form that cannot drift without someone noticing.

Six principles follow from that.

1. **The crate graph is the architecture.** If a rule matters ("billing never calls the scheduler"), express it as an absent edge between crates. A rule that lives only in a document will be broken.
2. **Dependencies point one way: from what changes often to what changes rarely.** Stable things (data types, pure rules, protocol definitions) sit at the bottom. Volatile things (features, HTTP handlers, the command line) sit at the top. A change then rebuilds only what is above it, and the volatile code has little above it.
3. **A feature is one crate, cut vertically.** Its routes, state, storage access, settings and tests live together. Do not cut horizontally into `handlers`, `services` and `models` crates: every feature change then touches all three, and you have rebuilt the monolith with extra steps.
4. **Features never depend on each other.** When feature A needs something from feature B, that is a design decision, and it gets made explicitly through one of the three seams in section 4. This single rule is what keeps the graph a tree instead of a ball.
5. **The binary crate only wires.** It constructs each feature, hands it what it needs, merges the routers and starts the loops. It has no business logic, and it re-exports nothing.
6. **Every rule is checked by a machine in CI.** Reviewers get tired and deadlines arrive. A script does not care. If a rule cannot be checked, treat it as a preference, not as a rule.

The payoff is concrete. Build and test cost becomes proportional to what a change touches, because both Cargo and your CI can read the graph and skip the rest. And each crate stays small enough that a person, or a tool, can reason about it alone.

## 3. The layer model

Give every crate exactly one layer. A crate may depend only on crates in earlier layers. Slices additionally may not depend on each other.

| Layer | What lives here | May depend on | Changes |
| --- | --- | --- | --- |
| 1. Base | Data records, IDs, pure rules, error types, the shared HTTP toolkit (session extractor, error-to-response), the storage core | Base only, and sparingly | Rarely |
| 2. Adapters | One crate per outside system or mechanism: Git host client, object store, identity provider, sandbox runtime, token signing | Base, other adapters | Sometimes |
| 3. Test kit | Fakes of outside systems and a small test world. Never compiled into the product | Base, adapters | With the adapters |
| 4. Slices | One crate per feature: routes, state, rules, storage access, tests | Base, adapters. **Never another slice.** Test kit as a dev-dependency | Often |
| 5. Assembly | Settings parsing, the binary, the installer, the CLI client | Everything above. Only the binary depends on all slices | When features are added |
| 6. End-to-end | Tests of the whole product. Nothing depends on it | Everything | With behavior |

The same thing as a picture, with dependencies pointing down:

```text
        e2e tests
            |
   app (binary: wiring only)  ---  config, cli, installer
            |
  +---------+----------+-----------+
  |         |          |           |
threads  projects   billing     notifications     <- slices, no edges between them
  |         |          |           |
  +----+----+-----+----+-----+-----+
       |          |          |
   git-host    object-store  identity             <- adapters
       |          |          |
       +----------+----------+
                  |
        data   core   http-kit                    <- base
```

Three details make this model hold up in practice.

**Settings belong to the assembly, not the base.** If slices depend on the settings crate, every new setting rebuilds every slice, and slices start reading each other's settings. Instead each slice declares the small config struct that it needs, and the assembly maps the settings file onto those structs.

**Keep the base honest.** The base is the one place where a change rebuilds the world, so it tempts people to use it as a dumping ground ("put it in `core` so both can use it"). Admit only three things: records that are stored or sent over the wire, pure functions over those records, and the minimum shared plumbing. Split the base into a few crates by rate of change, so a new record type does not rebuild the storage engine.

**Adapters are where you spend your cross-cutting budget.** When two slices need the same capability, the capability usually belongs one layer down as an adapter with a narrow API, and both slices call it. Moving code down is the normal, healthy way to resolve "A needs B".

## 4. Vertical slices and the three seams

### What a slice looks like

Every slice has the same small public surface, so the assembly can treat them uniformly:

```rust
// crates/billing/src/lib.rs
pub struct Billing { /* private: core handle, config, clients */ }

impl Billing {
    pub fn new(core: Arc<Core>, gate: Gate, cfg: BillingConfig) -> Arc<Self> { /* ... */ }

    /// Background work, if any. The assembly decides how often it runs.
    pub async fn tick(&self) -> Result<()> { /* ... */ }
}

/// All routes of this feature, with their state already attached.
pub fn routes(state: Arc<Billing>) -> Router { /* ... */ }
```

A slice owns its state type and never sees the application's state. It receives handles to base and adapter services through its constructor, and it never constructs global things itself. Its tests live in its own `tests/` folder and start only that slice on a tiny router, so they run in milliseconds and need nothing else to compile.

### When one slice needs another

This is the moment where a codebase either stays a tree or starts to knot. There are exactly three allowed answers, in order of preference.

**Seam 1: a record in the base.** Slices communicate through data. Billing does not call `projects::get_project()`. It reads the `Project` record from the store, because the record type lives in the base data crate and the store is shared. Most "A needs B" turns out to be "A needs to read what B wrote", and this seam costs nothing.

**Seam 2: a pure rule in the base.** When two slices must make the same decision ("may this person read this project?"), the decision is a pure function over base records, and it moves down into the base. Access rules especially belong here: one implementation, tested once, called by every slice.

**Seam 3: one small trait, declared by the slice that needs it.** When a slice must cause something in another slice, it declares a narrow trait for exactly that need, and the assembly supplies the implementation:

```rust
// In the slice that needs it (threads):
#[async_trait]
pub trait Terminals: Send + Sync {
    async fn find(&self, thread: &ThreadId) -> Option<Box<dyn Terminal>>;
}

// In the binary crate, a few lines of glue:
struct LocalTerminals(Arc<local_sessions::Sessions>);
impl threads::Terminals for LocalTerminals { /* delegate */ }
```

The trait is owned by the consumer, not the provider, so the consumer's crate has no edge to the provider. Every such trait comes with two things, and both are mandatory:

- **A fake**, shipped by the declaring crate behind a `testing` feature, so the slice's own tests need nothing else.
- **One contract test suite**, written as a function generic over the trait, that runs against the fake in the slice and against the real implementation in the assembly's tests. Without the contract, the fake and the real thing drift apart, and your fast tests prove things about a system that does not exist.

Keep seam 3 rare. If a slice declares more than two or three traits, or if two slices need traits pointing at each other, they are one feature and should be one crate. Events are a fourth option some teams like, but an event bus hides the graph you are trying to make visible, so use it only for true fan-out such as audit logs and notifications.

## 5. State and wiring: no god object

The shared `App` struct is the root cause of most monoliths, so it deserves its own rules.

**Split state by owner.** There is a small `Core` in the base that holds what truly everything needs: the store handle, the clock, the node's identity. Everything else is the private state of the one crate that owns it. If two crates need the same counter or table, it belongs to one of them or to an adapter below both, with methods, never as a public field.

**The binary constructs each thing exactly once.** The start function reads like a parts list:

```rust
let core = Core::open(&settings.store).await?;
let gate = Gate::new(core.clone(), settings.sign_in.clone())?;
let git = GitHost::new(core.clone(), settings.git.clone());
let projects = Projects::new(core.clone(), gate.clone());
let threads = Threads::new(core.clone(), gate.clone(), Arc::new(LocalTerminals(sessions.clone())));

let router = Router::new()
    .merge(projects::routes(projects.clone()))
    .merge(threads::routes(threads.clone()))
    .layer(/* body limits, same-origin, compression: once, here */);
```

A long start function is fine. It is the one place where order matters, and a reader can see the whole product in it. What it must not contain is a decision about behavior.

**Background work is a list, not a loop.** The classic mistake is one "main loop" that calls every feature's periodic work in sequence. Then a slow call in one feature (a Git host that does not answer) stalls every other feature, and the loop's owner depends on all of them. Instead each slice exposes `tick()`, and the assembly holds one table:

```rust
vec![
    Tick { name: "notifications", every: secs(2),  wake: Some(runs_woke), finish_on_stop: true,  run: notifications.tick() },
    Tick { name: "pr-watch",      every: secs(30), wake: None,           finish_on_stop: false, run: pr_watch.tick() },
]
```

Each entry runs on its own task, a panic ends only that turn, and the table documents the product's entire background behavior in one screen.

**Security-critical constructors are sealed.** Types that represent authority (an authenticated person, a session token, a "this request was forwarded by a trusted node" mark) have private fields and exactly one constructor. Put those constructors on a deny list (`clippy.toml`, `disallowed-methods`) with a short list of permitted call sites that CI counts. A new crate then cannot mint authority by accident. Give secret-bearing types a hand-written `Debug` that masks the secret, on the day you create them.

## 6. Cargo mechanics that matter

A few properties of Cargo decide whether a multi-crate workspace is pleasant or painful.

**Use one virtual workspace with central versions.**

```toml
# Cargo.toml (root)
[workspace]
members = ["crates/*"]
resolver = "2"

[workspace.package]
edition = "2024"
license = "MIT"

[workspace.dependencies]
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
serde = { version = "1", features = ["derive"] }
# internal crates too, so a path is written once:
app-data = { path = "crates/app-data" }

[workspace.lints.rust]
unsafe_code = "forbid"
```

Each crate then writes `tokio.workspace = true` and `[lints] workspace = true`. One version of each dependency, one lint policy, one place to change them.

**Feature unification hides missing features.** Cargo builds each dependency once with the union of features that any crate in the current build asks for. So crate A can use a feature of `time` that only crate B enables, and `cargo build --workspace` passes. Build A alone and it fails. The same happens with your own `testing` features. The cure is a CI job that runs `cargo check -p <crate>` and `cargo check -p <crate> --all-targets` for each crate by itself. In our split this exact fault reached the integration branch the first time the check was skipped.

**Test support goes behind a `testing` feature, never `#[cfg(test)]`.** `cfg(test)` items are invisible to other crates, so a fake that another crate's tests need cannot live there. Declare `testing = []` in the crate, gate the fakes and contract suites with `#[cfg(any(test, feature = "testing"))]`, and enable the feature only from `[dev-dependencies]`. With resolver 2, dev-dependency features do not leak into normal builds, so fakes never ship.

**Dev-dependencies are edges too, but a different kind.** A slice may dev-depend on the test kit. Track normal edges and dev edges separately in your layer check: a dev edge affects which tests must run after a change, but it does not affect what the product links.

**Mind what lives in the base for build-time reasons.** Proc-macro-heavy dependencies and code generators at the bottom of the graph are paid for by every crate. Keep the base's own dependency list short, and keep heavyweight dependencies (cloud SDKs, TLS stacks, archive formats) inside the one adapter that needs them.

**Give each crate one integration test binary.** Every file directly in `tests/` is its own binary and links the whole crate again. Use `tests/it/main.rs` with modules beneath it. Link time is the dominant cost of a test run in a large workspace, and this keeps it at one link per crate.

**An honest cost.** More crates means more link steps. After our split, a change in a low-level crate made a whole-workspace test build slower (about 40 s against 22 s), because twenty test binaries relinked. Work on a single feature got far faster (2.5 s to rebuild and test one slice). That is the right trade, because feature work is the common case, but know that it is a trade.

## 7. Enforce the graph in CI

Write the layers down as data, once, in a script that CI runs on every pull request. `cargo metadata` gives you the real graph as JSON, so the check is short:

```bash
layers='
base     app-data app-core app-http
adapter  app-git app-store app-identity
testkit  app-testkit
slice    app-threads app-projects app-billing
assembly app-config app
e2e      app-e2e
'
# cargo metadata --format-version 1 --no-deps | jq ...
# For every edge A -> B between workspace members:
#   fail if layer(B) is later than layer(A)
#   fail if A and B are both slices
#   fail if a crate is in no layer
```

A useful boundary script checks these things:

- **Every crate is in exactly one layer**, so a new crate cannot be added without a decision.
- **No edge points upward, and no slice depends on a slice.** Normal and dev edges are checked separately.
- **Exceptions are listed by name with a count.** "Exceptions: 1" printed on every run is honest and visible. Silent `allow` lists are how boundaries die.
- **No re-exports of other workspace crates** (`pub use other_crate::...`), which would smuggle an edge past the check.
- **Each crate compiles alone**, as described above.
- **OS-specific and `unsafe` code only where permitted**, by a grep over paths.

Add `cargo deny` for licenses and duplicate dependency versions, and the `disallowed-methods` list for sealed constructors. Then the answer to "is the architecture intact?" is a green check instead of an opinion.

One more mechanical guard earned its place the hard way: when the public HTTP API is described by a generated file such as an OpenAPI document, commit the file and have one test compare it with what the code generates. During a large restructuring, "the API file is byte-equal" is the cheapest strong evidence that nothing changed for clients.

## 8. Test topology and what a pull request runs

The crate graph decides the shape of your tests as much as the shape of your code.

| Kind | Lives in | Starts | Proves |
| --- | --- | --- | --- |
| Unit | `src/`, next to the code | Nothing | Pure rules |
| Slice | The slice's `tests/it/` | The slice on a small router, with fakes | The feature's behavior, access checks, status codes |
| Contract | A generic function in the crate that declares a trait | The fake and the real implementation | That the fake tells the truth |
| Wiring | The binary crate's `tests/` | The real router, no outside systems | Every route is mounted, behind the session check, with its limits |
| End-to-end | The `e2e` crate, in named groups | Whole nodes, real helpers | Chains that cross features, multi-node behavior, upgrades |

Most tests should be slice tests. They are fast because they compile one crate, and they are stable because they own their world. Keep the wiring tests few and table-driven: one row per route asserting "needs a session", "is forwarded correctly", "has a body limit" catches the mistakes that only the assembly can make.

**Selection must be derived, not maintained by hand.** With the graph in place, CI can compute what a pull request needs: the changed crates, everything that depends on them (from `cargo metadata`), and the end-to-end groups that exercise them. Two lessons from doing this:

- The mapping from crates to end-to-end groups started as a hand-written list. A machine check that derived it from the routes each test file calls found 121 missing entries. Generate it, or at least verify it, from the code.
- Hidden inputs break naive selection. Look for `include_str!` and `include_bytes!` across crate boundaries, `build.rs` files, generated files that a test compares, the lock file, and non-Rust folders that Rust tests read. Each needs an explicit rule, and the selection script needs its own test suite with cases for each rule.

When in doubt, select more. A selection that skips a test that could have failed is worse than no selection, because it produces a green check that means nothing. And run everything on the main branch after merge regardless, so a selection mistake is caught within one commit.

**Rules for test quality that matter more in a split codebase:**

- A test waits for a state, never for a duration. Flaky tests are almost always a wait on the wrong state.
- A test that causes something should cause it the way a user does. Slice tests that write records directly into the store are fast, but keep at least one end-to-end test per important chain that goes through the real API.
- For each important rule, break the code on purpose once and confirm that a test fails. We did this at every step of the split and found a missing test roughly one time in three, including several for security checks that had a second guard behind them and so had never been caught.

## 9. When to split a crate, and when not to

More crates is not the goal. The goal is that the graph matches how the code changes. Use these signals.

**Split when:**

- Two parts change for different reasons and at different rates. Volatile code deserves a small crate so that its frequent rebuilds are cheap; stable code can be larger.
- A part has a heavy dependency that the rest does not need.
- A part is security-sensitive and benefits from a small, reviewable surface and a sealed API.
- You want a rule ("X never touches Y") that only a crate boundary can enforce.
- A part's tests are slow and most changes do not concern them.

**Do not split when:**

- The two parts always change together. That is one feature; a boundary between them only adds ceremony.
- The split would need traits pointing in both directions. That is a cycle in disguise.
- The only motivation is line count. A 3,000-line crate with one job is fine. A 300-line crate that five others reach into is not.

**A shared crate for two closely related features is fine** if it changes rarely. The test is the rebuild cost: who recompiles when this file changes, and how often does it change?

As a rough guide, a healthy workspace for a product of 50,000 to 100,000 lines has three to six base crates, one adapter per outside system, one slice per user-visible feature, and an assembly crate of a few thousand lines that is mostly a start function and a command line.

## 10. Day-one checklist and starter layout

Do these before the second feature exists. Together they take an afternoon.

- [ ] A virtual workspace with `crates/*`, `[workspace.dependencies]`, `[workspace.lints]`, a pinned toolchain file and a committed lock file.
- [ ] Five crates to start: `app-data` (records), `app-core` (store handle and `Core`), `app-http` (session extractor, error type), one slice for the first feature, and `app` (the binary, wiring only).
- [ ] An `app-testkit` crate and an `app-e2e` crate, even if nearly empty, so their place in the graph is fixed.
- [ ] The layer script in CI, with every crate assigned and zero exceptions.
- [ ] The "each crate compiles alone" check in CI.
- [ ] The slice shape decided and written down: `State::new(...)`, `routes(state)`, optional `tick()`, tests in `tests/it/`.
- [ ] The three seams written down as the only ways for features to interact.
- [ ] No `App` struct with public fields. A `Core` with methods, and per-crate state.
- [ ] Sealed constructors and masked `Debug` for anything that carries authority or a secret.
- [ ] A committed API description with a test that compares it to the code.
- [ ] A short architecture page that lists the layers and has a recipe: "how to add a feature". If adding a feature the right way is the easiest way, people will do it.

```text
my-project/
  Cargo.toml                 # [workspace], shared deps and lints
  rust-toolchain.toml
  clippy.toml                # disallowed-methods for sealed constructors
  .github/scripts/
    crate-boundary.sh        # the layers as data, checked with cargo metadata
    changes.sh               # what a pull request must test
    changes.test.sh          # tests of the selection itself
  crates/
    app-data/                # base: records, IDs
    app-core/                # base: Core, store, pure access rules
    app-http/                # base: session, errors, shared extractors
    app-git/                 # adapter
    app-testkit/             # fakes, test world (dev-dependency only)
    app-threads/             # slice
      src/lib.rs             #   State, routes(), tick()
      tests/it/main.rs       #   one test binary
    app-projects/            # slice
    app-config/              # assembly: settings file -> each slice's config
    app/                     # assembly: main, start, stop, router, ticks
    app-e2e/                 # end-to-end groups
  docs/architecture.md
```

The recipe for a new feature is then mechanical: create the crate, add it to the slice line of the layer script, give it `new`, `routes` and tests, and add three lines to the start function. Nothing else in the workspace needs to change, and CI will tell you if you reached for something you should not have.

## 11. If you are already late: how to split safely

If you are reading this with a large single crate in front of you, the structure above is still the target. These are the practices that made a late split work, and the mistakes worth not repeating.

**Order of work**

1. **Measure the cycle first.** Compute the module dependency graph and its strongly connected components. The largest component is the real problem; everything outside it can move at once.
2. **Extract downward before you extract sideways.** Move records, pure rules and the shared HTTP toolkit into base crates first. This is what breaks the cycle, and each move makes the next one smaller.
3. **Break up the state struct in place.** Give each cluster of fields its own type with methods while still inside the old crate. Moving a type between crates is easy; untangling shared fields across a crate boundary is not.
4. **Then move leaf features, easiest first,** to establish the slice pattern and the scripts, and finish with the hard center (in our case the run loop and the node lifecycle).
5. **Finish by emptying the binary** until it only wires.

**Rules for each step**

- **A move commit changes no logic.** Behavior fixes get their own commits, before or after, each with a test that fails without the fix.
- **Write the missing tests before moving risky code.** For shared mutable state, first write tests that pass on the old code (a slot is released after success, failure, stop and panic), then move.
- **Integrate continuously on one branch, and keep it green.** Run the full test suite, including the slow real-system tests, after every step. The two real regressions we caught before review both showed up only there.
- **Keep wire formats and stored records untouched.** A rolling upgrade means old and new versions run together, and a rollback means the old version reads what the new one wrote.

**Verification that actually proves "nothing changed"**

Tests passing is necessary and not sufficient. In our split, a scripted text replacement turned a `"@@ "` string into `"App "` in product code and in its unit test, in the same commit. Every test and six full CI runs stayed green. What catches this class of error:

- **A mechanical old-versus-new comparison, done by someone who did not do the move.** Tokenize both trees, match functions by name, normalize only paths and visibility, and read every remaining difference. Compare the multiset of string and numeric literals per function. This found the bug in minutes.
- **The same comparison for tests:** every test name accounted for, assertion by assertion, plus attributes such as runtime flavor and `#[ignore]`.
- **Pin stored and wire formats with fixed expected values,** not values computed by the code under test. A test that derives its expectation from the same code moves with the bug.
- **A data round trip:** the old binary writes a realistic data folder, the new one reads it, writes to it, and the old one reads it again, with every API response compared byte for byte.
- **A real upgrade:** an old node updates itself to the new build, with a mixed old-and-new cluster in between.
- **A browser pass** driving the real UI against both versions and comparing requests, console output and screenshots.
- **Never use blind search-and-replace across a tree.** If a script must rewrite code, have it print every replacement and review the list; and avoid placeholder tokens that can occur in real strings.

**What a late split will find**

Expect to uncover real bugs, because one crate hides them. Ours surfaced a panic path that leaked a capacity slot forever, a slow external host that stalled all job starts because unrelated work shared one loop, and a write conflict that was never retried. Decide in advance how to handle them: fix forward in separate commits, log what is not urgent, and list every intentional behavior difference in the final pull request so the reviewer does not have to find them.

And expect the lesson this article started with: every one of these steps is cheap on day one and expensive in year two. Start with five crates and a boundary check, and the graph will stay the shape you chose.
