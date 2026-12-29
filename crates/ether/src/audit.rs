//! The audit view: the records that the gateway of a node keeps of each
//! model call, Git call and network connection of a run, in one list, newest
//! first. Owners read the records of the team space; the person who made a
//! project reads those of that project. The records of a personal space are
//! in no answer.
//!
//! A record has no prompt, no header, no body and no secret; the view also
//! cuts the query off each path. The leader of a space filters its records
//! ([`query`]), so a page costs one call of the mesh and not one for each run.
//!
//! The records are kept for `audit_days` of the node config: once an hour,
//! the leader of each space deletes those that are older ([`run`]).
//!
//! To add a record kind (a log of tool calls, for example): one row in
//! [`KINDS`], one `case` in [`entry`] and one value in [`AuditKind`].

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::app::App;
use ether_core::facts::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{Cmd, DEPLOYMENT, Query};
use ether_data::types::*;

use ether_data::audit::*;

/// A leader with this capability answers [`Query::Audit`].
pub const CAP_AUDIT: &str = "audit/1";

/// How often the leader looks for records that are too old.
const PRUNE_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

/// One page of the audit.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct AuditPage {
    pub entries: Vec<AuditEntry>,
    /// Send it as `cursor` for the next page. None: this is the end.
    pub next: Option<String>,
    /// Ether deletes a record after this number of days. 0: never.
    pub keep_days: u32,
}

// ---- On a node ----

/// Asks the leader of `space`. A leader of an earlier version does not know
/// the query, so it gets none.
async fn ask(app: &Core, space: &str, q: Query) -> Res<Found> {
    let leader = app.spaces.leader_or_observed(space).await;
    if !app.spaces.leads(space)
        && let Some(id) = leader.and_then(|l| l.parse().ok())
    {
        let mesh = app.spaces.mesh();
        if mesh.caps(&id).is_none() {
            let _ = mesh.ping(id).await;
        }
        let new = mesh
            .caps(&id)
            .is_some_and(|c| c.iter().any(|c| c == CAP_AUDIT));
        if !new {
            return Err(SpaceError::Unavailable(
                "the machine that holds the team space has an older version of Ether: update it to see the audit"
                    .into(),
            ));
        }
    }
    let v = app.spaces.query(space, q).await?;
    serde_json::from_value(v).map_err(|e| SpaceError::Unavailable(e.to_string()))
}

/// The names for the entries, as they are now.
pub struct Names {
    people: BTreeMap<String, String>,
    agents: BTreeMap<String, String>,
    projects: BTreeMap<String, String>,
}

impl Names {
    pub async fn read(app: &Core, team: &str) -> Res<Names> {
        let sp = &app.spaces;
        Ok(Names {
            people: (sp.every::<Person>(DEPLOYMENT, None).await?.into_iter())
                .map(|p| (p.id, p.name))
                .collect(),
            agents: (sp.every::<Agent>(team, None).await?.into_iter())
                .map(|a| (a.id, a.name))
                .collect(),
            projects: (sp.every::<Project>(team, None).await?.into_iter())
                .map(|p| (p.id, p.name))
                .collect(),
        })
    }

    fn put(&self, e: &mut AuditEntry) {
        let name = |m: &BTreeMap<String, String>, id: &Option<String>| {
            id.as_ref().and_then(|id| m.get(id).cloned())
        };
        e.person_name = name(&self.people, &e.person);
        e.agent_name = name(&self.agents, &e.agent);
        e.project_name = name(&self.projects, &e.project);
    }
}

/// A full page of `team` after `cursor`, unless the records end before it.
pub async fn page(
    app: &Core,
    team: &str,
    names: &Names,
    filter: &AuditFilter,
    mut cursor: Option<Cursor>,
    limit: usize,
) -> Res<(Vec<AuditEntry>, Option<Cursor>)> {
    let mut entries = Vec::new();
    loop {
        let q = Query::Audit {
            filter: filter.clone(),
            cursor,
            limit: limit - entries.len(),
            ended: false,
        };
        let found = ask(app, team, q).await?;
        entries.extend(found.entries);
        cursor = found.next;
        if cursor.is_none() || entries.len() >= limit {
            entries.iter_mut().for_each(|e| names.put(e));
            return Ok((entries, cursor));
        }
    }
}

impl AuditPage {
    pub fn new(app: &App, entries: Vec<AuditEntry>, next: Option<Cursor>) -> AuditPage {
        AuditPage {
            entries,
            next: next.map(|c| c.text()),
            keep_days: app.audit_days,
        }
    }
}

// ---- The export ----

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditFormat {
    #[default]
    Csv,
    Json,
}

/// The columns of the CSV file, in order: the names of the entry's fields.
const COLUMNS: [&str; 20] = [
    "created",
    "time",
    "kind",
    "action",
    "target",
    "ok",
    "result",
    "person",
    "person_name",
    "agent",
    "agent_name",
    "project",
    "project_name",
    "thread",
    "run",
    "ms",
    "bytes_up",
    "bytes_down",
    "tokens",
    "cost_micros",
];

/// One cell. A text that a spreadsheet would run as a formula gets a `'`:
/// the sandbox picks some of these texts.
fn cell(v: &Value) -> String {
    let s = match v {
        Value::Null => return String::new(),
        Value::String(s) => s.clone(),
        v => return v.to_string(),
    };
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{s}")
    } else {
        s
    };
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s
    }
}

fn csv_line(e: &AuditEntry) -> String {
    let mut v = serde_json::to_value(e).unwrap_or_default();
    v["time"] = json!(ether_data::util::iso_of(e.created));
    let cells: Vec<_> = COLUMNS.iter().map(|c| cell(&v[*c])).collect();
    cells.join(",") + "\r\n"
}

/// All that `filter` takes, in parts, as they are read. An error ends the
/// stream as broken, so that a file that is not whole does not look whole.
pub fn export(
    app: Arc<Core>,
    team: String,
    names: Names,
    filter: AuditFilter,
    format: AuditFormat,
) -> impl futures_util::Stream<Item = Result<String, std::io::Error>> {
    const PAGE: usize = 1000;
    let (tx, rx) = tokio::sync::mpsc::channel(2);
    tokio::spawn(async move {
        let csv = format == AuditFormat::Csv;
        let mut part = if csv {
            COLUMNS.join(",") + "\r\n"
        } else {
            "[".to_string()
        };
        let mut first = true;
        let mut cursor = None;
        loop {
            let r = page(&app, &team, &names, &filter, cursor, PAGE).await;
            let (entries, next) = match r {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.send(Err(std::io::Error::other(e.to_string()))).await;
                    return;
                }
            };
            for e in &entries {
                if csv {
                    part += &csv_line(e);
                } else {
                    part += if first { "\n" } else { ",\n" };
                    part += &serde_json::to_string(e).unwrap_or_default();
                }
                first = false;
            }
            let end = next.is_none();
            if end && !csv {
                part += "\n]\n";
            }
            if tx.send(Ok(std::mem::take(&mut part))).await.is_err() || end {
                return;
            }
            cursor = next;
        }
    });
    tokio_stream::wrappers::ReceiverStream::new(rx)
}

// ---- How long the records stay ----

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
pub async fn run(app: Arc<App>, mut stop: tokio::sync::watch::Receiver<bool>) {
    if app.audit_days == 0 {
        return;
    }
    let keep = u64::from(app.audit_days) * 24 * 3600 * 1000;
    let mut tick = tokio::time::interval(PRUNE_EVERY);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.changed() => return,
        }
        tokio::select! {
            // Boxed: the node's start holds this future on its stack.
            r = Box::pin(prune(&app, app.now().saturating_sub(keep))) => if let Err(e) = r {
                app.spaces.log_failed("the old audit records", &e);
            },
            _ = stop.changed() => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cell_is_safe_in_a_spreadsheet() {
        assert_eq!(cell(&json!("=1+1")), "'=1+1");
        assert_eq!(cell(&json!("@a,\"b\"")), "\"'@a,\"\"b\"\"\"");
        assert_eq!(cell(&json!("ok")), "ok");
        assert_eq!(cell(&json!(12)), "12");
        assert_eq!(cell(&Value::Null), "");
    }
}
