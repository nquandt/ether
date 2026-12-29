//! For tests only (the feature `testing`): a fake GitHub Copilot. The tests of
//! `ether-e2e` use it too, so it is here and not in `tests/`.

mod github;

pub use github::{GitHub, TOKEN, TOKEN_LIFE_MS, has_copilot_headers};
