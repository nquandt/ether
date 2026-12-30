//! The work items of Azure DevOps, as its client reads them.

use ether_data::types::ItemState;
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::html_text::to_markdown;
use ether_data::util::clip;

/// The longest text that Ether takes of an item.
pub const MAX_BODY: usize = 20_000;

/// The most open items of a project: the ones that changed last. It is also
/// the most that Azure DevOps gives in one call.
pub const MAX_ITEMS: usize = 200;

/// An item as Azure DevOps has it now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outside {
    pub number: u64,
    pub kind: String,
    pub title: String,
    pub body: String,
    pub state: String,
    pub column: ItemState,
    pub assigned_to: Option<String>,
    pub created: u64,
    pub changed: u64,
    pub url: String,
}

/// The open items that fit, and whether there are more.
pub struct Open {
    pub items: Vec<Outside>,
    pub more: bool,
}

/// The column of a state category of Azure DevOps. A state of a category that
/// Ether does not know (or could not read) goes by its usual name.
pub fn column(category: Option<&str>, state: &str) -> ItemState {
    match category {
        Some("Proposed") => return ItemState::Todo,
        Some("InProgress") => return ItemState::Doing,
        Some("Resolved") => return ItemState::Review,
        Some("Completed" | "Removed") => return ItemState::Done,
        _ => {}
    }
    match state.to_lowercase().as_str() {
        "new" | "to do" | "proposed" | "approved" => ItemState::Todo,
        "resolved" => ItemState::Review,
        "closed" | "done" | "completed" | "removed" => ItemState::Done,
        _ => ItemState::Doing,
    }
}

/// A comment of the item in Azure DevOps.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct OutsideComment {
    pub id: u64,
    pub author_name: String,
    /// Markdown.
    pub body: String,
    pub created: u64,
}

/// Text of a field of an item, not longer than Ether takes.
pub fn field(v: &Value) -> String {
    clip(&to_markdown(v.as_str().unwrap_or_default()), MAX_BODY).to_string()
}
