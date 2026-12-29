//! What the features say about a work item from Azure DevOps: its state on the
//! board, and where Ether comments about it. Reading the items is in
//! `ether-automation`.

use crate::types::{EventKind, ItemSource, ItemState, PrRef, SourceRef};

/// Why a person cannot change the title, the text or the state of a copy.
pub const CHANGE_THERE: &str = "this item comes from Azure DevOps: change its title, text and state there. Ether shows the change in a few minutes, or at once with \"Read now\" in the settings of the project";

/// The state that the board shows. Azure DevOps says when an item is done;
/// Ether knows that a thread works on it, and that a PR waits.
pub fn shown(column: ItemState, thread: bool, prs: &[PrRef]) -> ItemState {
    match column {
        ItemState::Done => ItemState::Done,
        _ if prs.iter().any(|p| p.state == "open") => ItemState::Review,
        ItemState::Todo if thread => ItemState::Doing,
        c => c,
    }
}

/// A name of the project as a repository name has it, for the connection and
/// for the comments (`ether_git::ado::split` reads the project from it).
pub fn repo_name(project: &str) -> String {
    let last = project.rsplit('/').next().unwrap_or(project);
    format!("{project}/{last}")
}

/// Where Ether comments about the item: also the source of its thread.
pub fn source_ref(s: &ItemSource) -> SourceRef {
    SourceRef {
        host: s.host,
        repo: repo_name(&s.project),
        kind: EventKind::Issue,
        number: s.number,
        url: s.url.clone(),
    }
}

/// What a comment of `name` says in Azure DevOps, where Ether's own identity
/// writes it.
pub fn outside_text(name: &str, body: &str) -> String {
    format!("{name} in Ether:\n\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_board_shows_the_work_in_ether_too() {
        use ItemState::*;
        assert_eq!(shown(Todo, false, &[]), Todo);
        assert_eq!(shown(Todo, true, &[]), Doing);
        assert_eq!(shown(Review, true, &[]), Review);
        assert_eq!(shown(Done, true, &[]), Done);
    }
}
