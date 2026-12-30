//! An answer to a run that waits, and the stop of a run.

use ether_core::Core;
use ether_core::facts::refused;
use ether_core::spaces::Res;
use ether_core::work::{helpers_of, run_of};
use ether_data::types::{Run, RunState, Thread, ThreadState};
use ether_data::util::{is_seed, now_ms};
use serde_json::json;
use tokio::sync::Notify;

pub async fn answer(app: &Core, space: &str, run: &str, text: &str) -> Res<()> {
    // No node runs a seeded run: the answer ends its question at once.
    if is_seed(run)
        && let Some(r) = app.spaces.get::<Run>(space, run).await?
    {
        app.spaces
            .patch::<Run>(
                space,
                run,
                json!({"answer": text, "question": null, "state": RunState::Done, "activity": null}),
            )
            .await?;
        return app
            .spaces
            .patch::<Thread>(space, &r.thread, json!({"state": ThreadState::Idle}))
            .await;
    }
    app.spaces
        .patch::<Run>(space, run, json!({"answer": text}))
        .await
}

/// Stops run `run`. The request is in the store before the look at the run,
/// and a node that takes or parks a run looks at the request after its own
/// write: one of the two always sees the other, so no Stop is lost. `wake`
/// wakes the placement of this node: a slot can be free now.
pub async fn request_stop(app: &Core, wake: &Notify, space: &str, run: &str) -> Res<()> {
    let get = || async {
        let r = app.spaces.get::<Run>(space, run).await?;
        r.ok_or_else(|| refused("no such run"))
    };
    get().await?;
    app.spaces
        .patch::<Run>(space, run, json!({"stop_requested": true}))
        .await?;
    let r = get().await?;
    // No node runs a queued, a parked or a seeded run: it stops at once. A
    // taken run is queued until its first commit: its node stops it.
    let free = r.lease_until < app.now();
    let parked = r.parked && r.state == RunState::NeedsInput;
    if (free && (r.state == RunState::Queued || parked)) || is_seed(&r.id) {
        app.spaces
            .patch::<Run>(
                space,
                run,
                json!({"state": RunState::Stopped, "activity": null, "question": null,
                       "ui_request": null, "waiting": null, "waits_on": null, "updated": now_ms()}),
            )
            .await?;
        app.spaces
            .patch::<Thread>(space, &r.thread, json!({"state": ThreadState::Idle}))
            .await?;
        parent_ended(app, wake, &r).await?;
        wake.notify_one();
    }
    Ok(())
}

/// A Stop that came while run `run` parked: it stops now. It must not wait
/// for a free slot, because the helpers of the run can hold all of them.
pub async fn stop_parked(app: &Core, wake: &Notify, space: &str, run: &str) -> Res<()> {
    match app.spaces.get::<Run>(space, run).await? {
        Some(r) if r.parked && r.stop_requested => request_stop(app, wake, space, run).await,
        _ => Ok(()),
    }
}

/// The run of a parent ended, or the person closed the local session: its
/// helpers that still work stop.
pub async fn parent_ended(app: &Core, wake: &Notify, run: &Run) -> Res<()> {
    if run.helper.is_some() {
        return Ok(());
    }
    for t in helpers_of(app, &run.space, &run.thread).await? {
        let mine = t.helper.as_ref().is_some_and(|h| h.parent_run == run.id);
        if let Some(r) = run_of(app, &t).await?.filter(|r| mine && r.state.active()) {
            Box::pin(request_stop(app, wake, &t.space, &r.id)).await?;
        }
    }
    Ok(())
}
