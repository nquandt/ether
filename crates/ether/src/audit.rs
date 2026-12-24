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

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::{IntoParams, ToSchema};

use crate::app::App;
use crate::model::{Cmd, DEPLOYMENT, Query};
use crate::spaces::{Res, SpaceError};
use crate::tools::types::{ToolCall, ToolResult};
use crate::types::*;

/// A leader with this capability answers [`Query::Audit`].
pub const CAP_AUDIT: &str = "audit/1";

/// The object kinds of the audit records. The index is over these kinds and
/// no others: a new kind makes a new index (the count is in its name).
const KINDS: [(&str, AuditKind); 4] = [
    ("gwcall", AuditKind::Model),
    ("gitcall", AuditKind::Git),
    ("egresscall", AuditKind::Network),
    ("toolcall", AuditKind::Tool),
];

/// How many records one query reads at most. With a narrow filter a page
/// takes several queries, and the space does other work between them.
const SCAN: usize = 20_000;

/// How often the leader looks for records that are too old.
const PRUNE_EVERY: std::time::Duration = std::time::Duration::from_secs(3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditKind {
    /// A call to a model.
    Model,
    /// A Git call to a repository.
    Git,
    /// A network connection of the sandbox.
    Network,
    /// A call to one of the Ether tools: what the run read or did in Ether.
    Tool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditResult {
    Ok,
    /// Refused by Ether, an error of the other side, or broken.
    Failed,
}

/// Which records. All of the filters that are set must agree.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, ToSchema, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct AuditFilter {
    /// The ID of the person whom the run acts as, or who started its thread.
    #[serde(default)]
    pub person: Option<String>,
    /// The ID of the agent that the run acts as.
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub kind: Option<AuditKind>,
    #[serde(default)]
    pub result: Option<AuditResult>,
    /// The oldest time, in ms.
    #[serde(default)]
    pub from: Option<u64>,
    /// The newest time, in ms.
    #[serde(default)]
    pub to: Option<u64>,
}

/// One record of the audit.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct AuditEntry {
    pub id: String,
    pub kind: AuditKind,
    pub created: u64,
    pub run: String,
    /// The thread of the run. None if the run is not there.
    pub thread: Option<String>,
    pub project: Option<String>,
    pub project_name: Option<String>,
    /// Who the run acts as, or who started its thread. None: a schedule or a
    /// trigger of a project started it.
    pub person: Option<String>,
    pub person_name: Option<String>,
    pub agent: Option<String>,
    pub agent_name: Option<String>,
    /// What was done, in a word or two: `call`, `fetch`, `push`, `connect`,
    /// `tool`.
    pub action: String,
    /// The model, the repository, the host with its port, or the tool.
    pub target: String,
    pub ok: bool,
    /// The answer in short: `200`, `refused: <why>`.
    pub result: String,
    pub ms: Option<u64>,
    /// The bytes that left the sandbox, and those that came back.
    pub bytes_up: Option<u64>,
    pub bytes_down: Option<u64>,
    pub tokens: Option<u64>,
    /// At list prices, in millionths of a US dollar.
    pub cost_micros: Option<u64>,
}

/// One page of the audit.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct AuditPage {
    pub entries: Vec<AuditEntry>,
    /// Send it as `cursor` for the next page. None: this is the end.
    pub next: Option<String>,
    /// Ether deletes a record after this number of days. 0: never.
    pub keep_days: u32,
}

/// The place in the list after which a page starts: the time, the object
/// kind and the ID of the last record that was read.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Cursor(pub u64, pub String, pub String);

impl Cursor {
    fn text(&self) -> String {
        format!("{}~{}~{}", self.0, self.1, self.2)
    }

    pub fn parse(s: &str) -> Option<Cursor> {
        let mut p = s.splitn(3, '~');
        Some(Cursor(
            p.next()?.parse().ok()?,
            p.next()?.into(),
            p.next()?.into(),
        ))
    }
}

/// What a leader answers to [`Query::Audit`].
#[derive(Default, Serialize, Deserialize)]
struct Found {
    entries: Vec<AuditEntry>,
    /// The last record that was read, unless it was the last one of all.
    next: Option<Cursor>,
}

// ---- In the store ----

fn kinds_sql() -> String {
    let names: Vec<_> = KINDS.iter().map(|(k, _)| format!("'{k}'")).collect();
    format!("kind IN ({})", names.join(", "))
}

/// The index of the audit records by time.
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS obj_audit_{} ON obj
         (json_extract(data, '$.created'), kind, id) WHERE {};",
        KINDS.len(),
        kinds_sql()
    ))
}

/// Who a run belongs to.
#[derive(Clone, Default)]
struct Whose {
    thread: Option<String>,
    project: Option<String>,
    person: Option<String>,
    agent: Option<String>,
    active: bool,
}

fn whose(conn: &Connection, run: &str) -> rusqlite::Result<Whose> {
    const RUN: &str = "SELECT json_extract(r.data, '$.thread'), json_extract(r.data, '$.project'),
        json_extract(r.data, '$.acts_as.person'), json_extract(r.data, '$.acts_as.agent'),
        json_extract(t.data, '$.created_by'), json_extract(r.data, '$.state')
        FROM obj r LEFT JOIN obj t
          ON t.kind = 'thread' AND t.id = json_extract(r.data, '$.thread')
        WHERE r.kind = 'run' AND r.id = ?1";
    let found = conn
        .prepare_cached(RUN)?
        .query_row([run], |r| {
            let person: Option<String> = r.get(2)?;
            let starter: Option<String> = r.get(4)?;
            let state: Option<String> = r.get(5)?;
            let state = serde_json::from_value::<RunState>(json!(state));
            Ok(Whose {
                thread: r.get(0)?,
                project: r.get(1)?,
                person: person.or(starter).filter(|p| !p.is_empty()),
                agent: r.get(3)?,
                active: state.is_ok_and(RunState::active),
            })
        })
        .optional()?;
    Ok(found.unwrap_or_default())
}

/// `s` without a query or a fragment, and not longer than a line.
fn no_query(s: &str) -> String {
    let end = s.find(['?', '#']).unwrap_or(s.len());
    s[..end].chars().take(200).collect()
}

/// The record in `data` as an entry, with no names yet. None: the record is
/// of a form that this version does not know.
fn entry(kind: AuditKind, data: &str, w: &Whose) -> Option<AuditEntry> {
    let base = |id: String, run: String, created: u64| AuditEntry {
        id,
        kind,
        created,
        run,
        thread: w.thread.clone(),
        project: w.project.clone(),
        project_name: None,
        person: w.person.clone(),
        person_name: None,
        agent: w.agent.clone(),
        agent_name: None,
        action: String::new(),
        target: String::new(),
        ok: false,
        result: String::new(),
        ms: None,
        bytes_up: None,
        bytes_down: None,
        tokens: None,
        cost_micros: None,
    };
    Some(match kind {
        AuditKind::Model => {
            let c: GatewayCall = serde_json::from_str(data).ok()?;
            let tokens = c.input_tokens.map(|_| c.tokens());
            AuditEntry {
                action: "call".into(),
                target: c.model.unwrap_or_else(|| no_query(&c.path)),
                ok: c.status < 400,
                result: c.status.to_string(),
                ms: Some(c.ms),
                bytes_up: Some(c.request_bytes),
                tokens,
                cost_micros: c.cost_micros,
                ..base(c.id, c.run, c.created)
            }
        }
        AuditKind::Git => {
            let c: GitCall = serde_json::from_str(data).ok()?;
            let bad = ["refused", "cut", "ng "];
            AuditEntry {
                action: c.op,
                target: no_query(&c.repo),
                ok: c.status < 400 && !bad.iter().any(|b| c.result.starts_with(b)),
                result: c.result,
                ms: Some(c.ms),
                bytes_up: Some(c.bytes_in),
                bytes_down: Some(c.bytes_out),
                ..base(c.id, c.run, c.created)
            }
        }
        AuditKind::Network => {
            let c: EgressCall = serde_json::from_str(data).ok()?;
            AuditEntry {
                action: "connect".into(),
                target: format!("{}:{}", c.host, c.port),
                ok: c.result.starts_with("ok"),
                result: c.result,
                bytes_up: Some(c.bytes_up),
                bytes_down: Some(c.bytes_down),
                ..base(c.id, c.run, c.created)
            }
        }
        AuditKind::Tool => {
            let c: ToolCall = serde_json::from_str(data).ok()?;
            let ok = matches!(c.result, ToolResult::Ok | ToolResult::Waiting);
            let short = match c.result {
                ToolResult::Ok => "ok",
                ToolResult::Waiting => "waiting for approval",
                ToolResult::Refused => "refused",
                ToolResult::Error => "error",
            };
            AuditEntry {
                action: "tool".into(),
                target: c.tool,
                ok,
                result: match c.reason {
                    Some(why) => format!("{short}: {why}"),
                    None => short.into(),
                },
                ms: Some(c.ms),
                ..base(c.id, c.run, c.created)
            }
        }
    })
}

impl AuditFilter {
    fn takes(&self, e: &AuditEntry) -> bool {
        let is = |want: &Option<String>, has: &Option<String>| want.is_none() || want == has;
        is(&self.person, &e.person)
            && is(&self.agent, &e.agent)
            && is(&self.project, &e.project)
            && self.kind.is_none_or(|k| k == e.kind)
            && self.result.is_none_or(|r| (r == AuditResult::Ok) == e.ok)
    }
}

/// The records after `cursor` that `f` takes, newest first, at most `limit`.
/// Without the records of the runs that work when `ended` is set.
pub fn query(
    conn: &Connection,
    f: &AuditFilter,
    cursor: Option<&Cursor>,
    limit: usize,
    ended: bool,
) -> rusqlite::Result<Value> {
    query_within(conn, f, cursor, limit, ended, SCAN)
}

fn query_within(
    conn: &Connection,
    f: &AuditFilter,
    cursor: Option<&Cursor>,
    limit: usize,
    ended: bool,
    scan: usize,
) -> rusqlite::Result<Value> {
    let n = KINDS.len();
    let sql = format!(
        "SELECT json_extract(data, '$.created') AS at, kind, id, parent, data
         FROM obj INDEXED BY obj_audit_{n} WHERE {}
         AND json_extract(data, '$.created') <= ?1 AND json_extract(data, '$.created') >= ?2
         ORDER BY json_extract(data, '$.created') DESC, kind DESC, id DESC",
        kinds_sql()
    );
    let top = |x: u64| i64::try_from(x).unwrap_or(i64::MAX);
    let to =
        f.to.unwrap_or(u64::MAX)
            .min(cursor.map_or(u64::MAX, |c| c.0));
    let mut st = conn.prepare_cached(&sql)?;
    let mut rows = st.query(params![top(to), top(f.from.unwrap_or(0))])?;
    let mut runs: HashMap<String, Whose> = HashMap::new();
    let mut found = Found::default();
    let mut read = 0;
    let mut last = None;
    while let Some(r) = rows.next()? {
        let at = Cursor(r.get::<_, i64>(0)?.max(0) as u64, r.get(1)?, r.get(2)?);
        if cursor.is_some_and(|c| at >= *c) {
            continue;
        }
        if found.entries.len() >= limit || read >= scan {
            // There is more.
            found.next = last;
            break;
        }
        read += 1;
        let kind = KINDS.iter().find(|(k, _)| *k == at.1).map(|(_, k)| *k);
        last = Some(at);
        let run: Option<String> = r.get(3)?;
        let run = run.unwrap_or_default();
        if !runs.contains_key(&run) {
            runs.insert(run.clone(), whose(conn, &run)?);
        }
        let w = &runs[&run];
        if ended && w.active {
            continue;
        }
        let data: String = r.get(4)?;
        if let Some(e) = kind.and_then(|k| entry(k, &data, w))
            && f.takes(&e)
        {
            found.entries.push(e);
        }
    }
    Ok(serde_json::to_value(found).unwrap_or_default())
}

// ---- On a node ----

/// Asks the leader of `space`. A leader of an earlier version does not know
/// the query, so it gets none.
async fn ask(app: &App, space: &str, q: Query) -> Res<Found> {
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
    pub async fn read(app: &App, team: &str) -> Res<Names> {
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
    app: &App,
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
    v["time"] = json!(crate::triggers::iso_of(e.created));
    let cells: Vec<_> = COLUMNS.iter().map(|c| cell(&v[*c])).collect();
    cells.join(",") + "\r\n"
}

/// All that `filter` takes, in parts, as they are read. An error ends the
/// stream as broken, so that a file that is not whole does not look whole.
pub fn export(
    app: Arc<App>,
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
pub async fn prune(app: &App, cutoff: u64) -> Res<usize> {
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

    fn put(c: &Connection, kind: &str, id: &str, parent: &str, data: Value) {
        c.execute(
            "INSERT INTO obj (kind, id, parent, sort, data) VALUES (?1, ?2, ?3, 1, ?4)",
            params![kind, id, parent, data.to_string()],
        )
        .unwrap();
    }

    fn net(c: &Connection, id: &str, run: &str, at: u64, result: &str) {
        let d = json!({"id": id, "run": run, "seq": 1, "host": "example.com", "port": 443,
            "mode": "pass", "result": result, "bytes_up": 1, "bytes_down": 2, "created": at});
        put(c, "egresscall", id, run, d);
    }

    fn store() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        <crate::model::Model as ether_store::Machine>::init(&c).unwrap();
        c
    }

    fn ids(v: &Value) -> Vec<String> {
        let f: Found = serde_json::from_value(v.clone()).unwrap();
        f.entries.into_iter().map(|e| e.id).collect()
    }

    /// Each record comes once, also with the same time on many of them, with
    /// a page that ends between them and with a scan that ends before a page
    /// is full.
    #[test]
    fn pages_and_scans_lose_and_repeat_nothing() {
        let c = store();
        for i in 0..25 {
            let r = if i % 5 == 0 { "refused: no" } else { "ok" };
            net(&c, &format!("e-{i:02}"), "run-1", 100 + i / 10, r);
        }
        for (f, want) in [
            (AuditFilter::default(), 25),
            (
                AuditFilter {
                    result: Some(AuditResult::Failed),
                    ..Default::default()
                },
                5,
            ),
            (
                AuditFilter {
                    from: Some(101),
                    to: Some(101),
                    ..Default::default()
                },
                10,
            ),
        ] {
            let mut all = Vec::new();
            let mut cursor: Option<Cursor> = None;
            loop {
                let v = query_within(&c, &f, cursor.as_ref(), 4, false, 6).unwrap();
                all.extend(ids(&v));
                cursor = serde_json::from_value(v["next"].clone()).unwrap();
                let Some(at) = &cursor else { break };
                assert_eq!(Cursor::parse(&at.text()).as_ref(), Some(at));
            }
            assert_eq!(all.len(), want, "{all:?}");
            assert!(all.windows(2).all(|w| w[0] > w[1]), "{all:?}");
        }
    }

    /// The index gives the order: a page sorts nothing.
    #[test]
    fn a_page_uses_the_index() {
        let c = store();
        let sql = format!(
            "EXPLAIN QUERY PLAN SELECT data FROM obj INDEXED BY obj_audit_4 WHERE {}
             AND json_extract(data, '$.created') <= 5
             ORDER BY json_extract(data, '$.created') DESC, kind DESC, id DESC",
            kinds_sql()
        );
        let mut st = c.prepare(&sql).unwrap();
        let plan: Vec<String> = st
            .query_map([], |r| r.get(3))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(plan.len(), 1, "{plan:?}");
        assert!(plan[0].contains("obj_audit_4"), "{plan:?}");
    }

    #[test]
    fn a_record_says_who_and_what_and_no_query() {
        let c = store();
        put(&c, "thread", "th-1", "", json!({"created_by": "p-ben"}));
        put(&c, "thread", "th-2", "", json!({"created_by": ""}));
        let run = |id: &str, th: &str, acts: Value, state: &str| {
            put(
                &c,
                "run",
                id,
                "",
                json!({"thread": th, "project": "pr-1", "acts_as": acts, "state": state}),
            );
        };
        let agent = json!({"kind": "agent", "agent": "ag-1"});
        run("r-1", "th-1", agent.clone(), "done");
        run("r-2", "th-2", agent, "running");
        let own = json!({"kind": "owner", "person": "p-ana"});
        run("r-3", "th-1", own, "done");
        let gw = json!({"id": "g", "run": "r-1", "seq": 1, "kind": "anthropic",
            "path": "v1/files?key=hidden", "request_bytes": 9, "status": 403, "ms": 1, "created": 7});
        put(&c, "gwcall", "g", "r-1", gw);
        let git = json!({"id": "t", "run": "r-3", "epoch": 1, "seq": 1, "op": "push",
            "service": "receive-pack", "repo": "github.com/acme/app", "bytes_in": 1,
            "bytes_out": 2, "status": 200, "result": "ng refs/heads/main protected", "ms": 3, "created": 6});
        put(&c, "gitcall", "t", "r-3", git);
        net(&c, "n", "r-2", 5, "ok");
        let tool = json!({"id": "k", "run": "r-1", "thread": "th-1", "worker": "Rook",
            "tool": "ether_project_get", "version": 1, "input_sha256": "00", "result": "refused",
            "reason": "no such project", "ms": 1, "created": 4});
        put(&c, "toolcall", "k", "r-1", tool);

        let v = query(&c, &AuditFilter::default(), None, 10, false).unwrap();
        assert!(!v.to_string().contains("hidden"), "{v}");
        let f: Found = serde_json::from_value(v).unwrap();
        let who = |e: &AuditEntry| (e.person.clone(), e.agent.clone());
        let (g, t, n) = (&f.entries[0], &f.entries[1], &f.entries[2]);
        assert_eq!(who(g), (Some("p-ben".into()), Some("ag-1".into())));
        assert_eq!((g.target.as_str(), g.ok), ("v1/files", false));
        assert_eq!(who(t), (Some("p-ana".into()), None));
        assert!(!t.ok, "the host refused the push");
        assert_eq!(who(n), (None, Some("ag-1".into())));
        assert_eq!((n.target.as_str(), n.ok), ("example.com:443", true));
        let k = &f.entries[3];
        assert_eq!((k.target.as_str(), k.ok), ("ether_project_get", false));
        assert_eq!(k.result, "refused: no such project");

        // The records of a run that works are not for the prune.
        let v = query(&c, &AuditFilter::default(), None, 10, true).unwrap();
        assert_eq!(ids(&v), ["g", "t", "k"]);
    }

    #[test]
    fn a_cell_is_safe_in_a_spreadsheet() {
        assert_eq!(cell(&json!("=1+1")), "'=1+1");
        assert_eq!(cell(&json!("@a,\"b\"")), "\"'@a,\"\"b\"\"\"");
        assert_eq!(cell(&json!("ok")), "ok");
        assert_eq!(cell(&json!(12)), "12");
        assert_eq!(cell(&Value::Null), "");
    }
}
