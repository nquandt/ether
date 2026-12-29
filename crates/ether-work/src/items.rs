//! Making a work item.

use ether_core::Core;
use ether_core::spaces::SpaceError;
use ether_data::types::*;
use ether_data::util::now_ms;
use ether_http::{Fail, bad, writable};
use serde_json::json;

/// What a new work item starts with. `by`: the person who adds it.
pub struct ItemText {
    pub title: String,
    pub body: String,
    pub assignee: Option<Assignee>,
    pub by: Option<String>,
}

/// Makes the work item with the ID `id` in the project, once. The number
/// and the item go in one write.
pub async fn make_item(
    app: &Core,
    t: &str,
    pr: Project,
    new: ItemText,
    id: String,
) -> Result<WorkItem, Fail> {
    use ether_data::model::{Cmd, insert_cmd, patch_cmd};
    writable(&pr)?;
    if let Some(made) = app.spaces.get::<WorkItem>(t, &id).await? {
        return Ok(made);
    }
    let n = pr.next_item;
    let now = now_ms();
    let item = WorkItem {
        version: 0,
        id,
        project: pr.id.clone(),
        key: format!("{}-{n}", pr.key),
        title: new.title.trim().into(),
        body: new.body,
        state: ItemState::Todo,
        thread: None,
        prs: Vec::new(),
        created: now,
        updated: now,
        assignee: new.assignee,
        created_by: new.by,
        source: None,
    };
    let cmds = vec![
        insert_cmd(&item),
        patch_cmd::<Project>(&pr.id, json!({"next_item": n + 1})),
    ];
    let effects = Vec::new();
    match app.spaces.write(t, Cmd::Batch { cmds, effects }).await {
        // The same request on another node made it just now.
        Err(SpaceError::Refused(w)) => match app.spaces.get(t, &item.id).await? {
            Some(made) => Ok(made),
            None => Err(bad(w)),
        },
        r => r.map(|_| item).map_err(Fail::from),
    }
}
