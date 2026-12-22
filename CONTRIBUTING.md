# Contributing

Thank you for your interest in Ether. The project is in the design phase, so issues and design comments help most now.

## Terms for contributions

Ether is licensed under the Functional Source License 1.1, ALv2 Future License (FSL-1.1-ALv2). The copyright holder keeps the right to offer Ether commercially and to change the license of later versions. So that this stays possible, each contribution needs these terms:

1. You wrote the contribution, or you have the right to submit it.
2. You keep the copyright of your contribution.
3. You give the copyright holder of Ether a perpetual, worldwide, non-exclusive, royalty-free and irrevocable license to use, copy, change, sublicense and distribute your contribution, under any license, including commercial licenses.
4. Others receive your contribution under FSL-1.1-ALv2, the same as the rest of Ether, and under the Apache License 2.0 when that version's two years end.

When you open a pull request, you agree to these terms.

## Rules for every change

- Do not commit private information: no email addresses, tenant or subscription IDs, keys, tokens, internal host names or names of real people.
- Do not commit screenshots of real systems unless you checked that they show no private data.
- Put code for one OS (`cfg(windows)`, `cfg(unix)`, `target_os`, `std::os::`) into `crates/ether-os`, behind a plain function. CI refuses it in the other crates, because a pull request tests those on Linux only ([docs/architecture.md](docs/architecture.md#code-for-one-os)).

## Architecture changes

- A pull request that changes how a part works updates [docs/architecture.md](docs/architecture.md) and the table in [docs/architecture-drift.md](docs/architecture-drift.md) in the same pull request.
- A pull request that moves away from a decision adds or changes the decision in [docs/decisions.md](docs/decisions.md) first. The drift row then says `changed on purpose` and links the decision.
- Write "today" in these pages only for what you checked in the code.
- A pull request that changes what a person sees or does also updates the [user guide](docs/guide/README.md), once its page exists.
