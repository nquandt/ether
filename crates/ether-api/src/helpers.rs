//! The helper tools of an agent: their names, and what a local session takes
//! from a helper.

pub use ether_data::parts::WAIT;
use serde::{Deserialize, Serialize};

pub const START: &str = "ether_helper_start";

pub const MESSAGE: &str = "ether_helper_message";

pub const TAKE: &str = "ether_helper_take";

pub const STOP: &str = "ether_helper_stop";

pub fn is_tool(name: &str) -> bool {
    matches!(name, START | WAIT | MESSAGE | TAKE | STOP)
}

/// The largest patch that a local session takes.
pub const MAX_PATCH: u64 = 20 << 20;

/// The answer to a call of [`TAKE`] of a local session. The terminal keeps the
/// patch as a file, and says so with [`patch_text`].
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct LocalTake {
    /// For the agent.
    pub text: String,
    pub helper: String,
    /// The patch, base64. None: there is no change.
    pub patch: Option<String>,
}

/// Where the patch of a [`LocalTake`] is, and what to do with it.
pub fn patch_text(path: &str) -> String {
    format!(
        "\nThe patch is in a file outside the project: {path}\n\
         Nothing changed in your files. Read the patch, then apply it in the top folder of the repository, for example with `git apply --3way \"{path}\"`. \
         With --3way the commit above must be there (`git fetch` gets it), and the same files must have no changes that are not staged. The file goes when this session ends."
    )
}
