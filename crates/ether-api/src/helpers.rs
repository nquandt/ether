//! The subagent tools of an agent: their names, and what a local session takes
//! from a subagent.

pub use ether_data::parts::WAIT;
use serde::{Deserialize, Serialize};

pub const START: &str = "ether_subagent_start";

pub const MESSAGE: &str = "ether_subagent_message";

pub const TAKE: &str = "ether_subagent_take";

pub const STOP: &str = "ether_subagent_stop";

/// The prior tool names remain accepted for calls already in flight and older runners.
pub const LEGACY_START: &str = "ether_helper_start";
pub use ether_data::parts::LEGACY_WAIT;
pub const LEGACY_MESSAGE: &str = "ether_helper_message";
pub const LEGACY_TAKE: &str = "ether_helper_take";
pub const LEGACY_STOP: &str = "ether_helper_stop";

/// Converts an older helper tool name to its current subagent name.
pub fn canonical(name: &str) -> Option<&'static str> {
    Some(match name {
        START | LEGACY_START => START,
        WAIT | LEGACY_WAIT => WAIT,
        MESSAGE | LEGACY_MESSAGE => MESSAGE,
        TAKE | LEGACY_TAKE => TAKE,
        STOP | LEGACY_STOP => STOP,
        _ => return None,
    })
}

pub fn is_tool(name: &str) -> bool {
    canonical(name).is_some()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_tool_name_generations_resolve_to_the_subagent_tools() {
        for (old, current) in [
            (LEGACY_START, START),
            (LEGACY_WAIT, WAIT),
            (LEGACY_MESSAGE, MESSAGE),
            (LEGACY_TAKE, TAKE),
            (LEGACY_STOP, STOP),
        ] {
            assert!(is_tool(old));
            assert_eq!(canonical(old), Some(current));
            assert_eq!(canonical(current), Some(current));
        }
        assert!(!is_tool("ether_helper_unknown"));
    }
}
