//! The sandboxes that wait for the next run of a thread, as they are stored.

use ether_core::Core;
use ether_data::types::KeptSandbox;

/// The newest idle sandbox of `thread`.
pub async fn idle_of(app: &Core, space: &str, thread: &str) -> Option<KeptSandbox> {
    let now = app.now();
    app.spaces
        .every::<KeptSandbox>(space, Some(thread))
        .await
        .ok()?
        .into_iter()
        .filter(|r| r.run.is_none() && r.until > now && !r.node.is_empty())
        .max_by_key(|r| r.idle)
}

/// The node where the next run of `thread` is best: it holds an idle sandbox
/// of the thread, or the one that waits for the message of `person`.
pub async fn holder(app: &Core, space: &str, thread: &str, person: &str) -> Option<String> {
    if let Some(r) = idle_of(app, space, thread).await {
        return Some(r.node);
    }
    waiting_for(app, space, person)
        .await
        .into_iter()
        .find(|r| r.until > app.now() && !r.node.is_empty())
        .map(|r| r.node)
}

/// The sandboxes in `space` that wait for the first message of `person`.
pub async fn waiting_for(app: &Core, space: &str, person: &str) -> Vec<KeptSandbox> {
    let all = app.spaces.every::<KeptSandbox>(space, Some("")).await;
    let mut v = all.unwrap_or_default();
    v.retain(|r| r.person == person && r.run.is_none());
    v
}
