//! The program `ether` again, for the end-to-end tests in `tests/`: Cargo
//! builds a program for the tests of its own package only
//! (`CARGO_BIN_EXE_ether-e2e`). It is in no release.

fn main() {
    ether::cli::main();
}
