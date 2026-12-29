//! The audit view: the records that the gateway of a node keeps of each
//! model call, Git call and network connection of a run, in one list, newest
//! first. Owners read the records of the team space; the person who made a
//! project reads those of that project. The records of a personal space are
//! in no answer.
//!
//! A record has no prompt, no header, no body and no secret; the view also
//! cuts the query off each path. The leader of a space filters its records
//! ([`Query::Audit`]), so a page costs one call of the mesh and not one for each run.
//!
//! The records are kept for `audit_days` of the node config: once an hour,
//! the leader of each space deletes those that are older ([`run`]).
//!
//! To add a record kind (a log of tool calls, for example): one row in
//! `KINDS`, one `case` in `entry` and one value in `AuditKind`, all in
//! `ether-data/src/audit.rs`.
//!
//! `ether` makes one [`Audit`], gives it to the router of [`routes`], and
//! starts [`run`].

mod api;
mod view;

pub use view::AuditFormat;

use std::sync::Arc;

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::audit::{AuditFilter, KINDS};
use ether_data::model::{Cmd, Query};
use ether_http::{Gate, HasGate};
use utoipa_axum::router::OpenApiRouter;

use crate::view::ask;

/// A leader with this capability answers [`Query::Audit`].
pub const CAP_AUDIT: &str = "audit/1";

/// How often the leader looks for records that are too old.
const PRUNE_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

/// The state of the routes and of the hourly look.
pub struct Audit {
    core: Arc<Core>,
    gate: Arc<Gate>,
    keep_days: u32,
}

impl Audit {
    /// `gate` is the one of the node. Ether deletes a record after `keep_days`
    /// days; 0: never.
    pub fn new(core: Arc<Core>, gate: Arc<Gate>, keep_days: u32) -> Arc<Audit> {
        Arc::new(Audit {
            core,
            gate,
            keep_days,
        })
    }
}

impl HasGate for Audit {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// The routes, with their part of the API document. They run on the node that
/// gets them: it asks the leader of the space.
pub fn routes() -> OpenApiRouter<Arc<Audit>> {
    api::routes()
}

/// Deletes the records from before `cutoff` in each space that this node
/// leads. The records of a run that works stay: its limits and its count of
/// tokens go on from them.
pub async fn prune(app: &Core, cutoff: u64) -> Res<usize> {
    let mut gone = 0;
    for space in app.spaces.leading() {
        let mut cursor = None;
        loop {
            let q = Query::Audit {
                filter: AuditFilter {
                    to: Some(cutoff.saturating_sub(1)),
                    ..Default::default()
                },
                cursor,
                limit: 500,
                ended: true,
            };
            let found = ask(app, &space, q).await?;
            let kind = |k| KINDS.iter().find(|(_, x)| *x == k).map(|(n, _)| *n);
            let cmds: Vec<_> = (found.entries.iter())
                .filter_map(|e| {
                    Some(Cmd::Delete {
                        kind: kind(e.kind)?.into(),
                        id: e.id.clone(),
                    })
                })
                .collect();
            gone += cmds.len();
            if !cmds.is_empty() {
                let cmd = Cmd::Batch {
                    cmds,
                    effects: Vec::new(),
                };
                app.spaces.write(&space, cmd).await?;
            }
            cursor = found.next;
            if cursor.is_none() {
                break;
            }
        }
    }
    Ok(gone)
}

/// The hourly look of a node.
pub async fn run(app: Arc<Audit>, mut stop: tokio::sync::watch::Receiver<bool>) {
    if app.keep_days == 0 {
        return;
    }
    let keep = u64::from(app.keep_days) * 24 * 3600 * 1000;
    let mut tick = tokio::time::interval(PRUNE_EVERY);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.changed() => return,
        }
        tokio::select! {
            // Boxed: the node's start holds this future on its stack.
            r = Box::pin(prune(&app.core, app.core.now().saturating_sub(keep))) => if let Err(e) = r {
                app.core.spaces.log_failed("the old audit records", &e);
            },
            _ = stop.changed() => return,
        }
    }
}
