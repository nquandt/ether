//! Recall: a full-text index inside each space file, and a search that fans
//! out over the spaces that a person can read now.
//!
//! - The index is an SQLite FTS5 table (`recall`) with a map table
//!   (`recall_map`) from each object part to its row. Triggers on `obj` keep
//!   it in step with every write, so it is part of the space file, of its
//!   snapshots and of every restore. [`migrate`] builds it for a space file
//!   that has none yet (it runs when the space opens).
//! - What is indexed: messages, thread titles, the PR title of a thread, the
//!   plan of a run, the questions and answers of a run (decisions), and work
//!   items.
//! - [`search`] asks the leader of each space that the person reads now: their
//!   own space, and the team space limited to the projects that they are a
//!   member of (archived projects included). There is no central copy.
//!
//! See `docs/decisions.md`, "Recall across projects (2026-12-20)".

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::app::App;
use crate::model::Query;
use crate::spaces::SpaceError;
use crate::types::{Person, Project};

/// The version of the index schema. A higher version drops the index and
/// fills it again from the data.
pub const VERSION: i64 = 1;

/// The object kinds that the index follows.
const KINDS: &str = "('message', 'thread', 'run', 'step', 'workitem')";

/// The parts of each object, as rows to index. One object can give more than
/// one part (a thread: its title and its PR).
const SOURCE: &str = "CREATE VIEW recall_src AS
SELECT o.kind AS okind, o.id AS oid, 'body' AS part, 'message' AS skind,
       json_extract(o.data, '$.body') AS body,
       json_extract(o.data, '$.thread') AS thread,
       (SELECT json_extract(t.data, '$.project') FROM obj t
         WHERE t.kind = 'thread' AND t.id = json_extract(o.data, '$.thread')) AS project,
       json_extract(o.data, '$.created') AS at,
       json_extract(o.data, '$.author_name') AS who
  FROM obj o WHERE o.kind = 'message'
UNION ALL
SELECT o.kind, o.id, 'title', 'thread', json_extract(o.data, '$.title'), o.id,
       json_extract(o.data, '$.project'), json_extract(o.data, '$.created'), NULL
  FROM obj o WHERE o.kind = 'thread'
UNION ALL
SELECT o.kind, o.id, 'pr', 'pr',
       (SELECT group_concat('PR #' || json_extract(p.value, '$.number') || ' '
                 || json_extract(p.value, '$.title'), char(10))
          FROM json_each(CASE WHEN json_type(o.data, '$.prs') IS NOT NULL
                 THEN json_extract(o.data, '$.prs')
                 ELSE json_array(json_extract(o.data, '$.pr')) END) p),
       o.id, json_extract(o.data, '$.project'), json_extract(o.data, '$.updated'), NULL
  FROM obj o WHERE o.kind = 'thread'
   AND COALESCE(json_extract(o.data, '$.prs[0].title'), json_extract(o.data, '$.pr.title'))
       IS NOT NULL
UNION ALL
SELECT o.kind, o.id, 'plan', 'plan',
       (SELECT group_concat(json_extract(p.value, '$.text'), char(10))
          FROM json_each(o.data, '$.plan') p),
       json_extract(o.data, '$.thread'), json_extract(o.data, '$.project'),
       json_extract(o.data, '$.started'), json_extract(o.data, '$.worker')
  FROM obj o WHERE o.kind = 'run' AND json_array_length(o.data, '$.plan') > 0
UNION ALL
SELECT o.kind, o.id, 'decision', 'decision',
       trim(json_extract(o.data, '$.title') || ' ' || coalesce(json_extract(o.data, '$.detail'), '')),
       (SELECT json_extract(r.data, '$.thread') FROM obj r
         WHERE r.kind = 'run' AND r.id = json_extract(o.data, '$.run')),
       (SELECT json_extract(r.data, '$.project') FROM obj r
         WHERE r.kind = 'run' AND r.id = json_extract(o.data, '$.run')),
       json_extract(o.data, '$.created'), NULL
  FROM obj o WHERE o.kind = 'step' AND json_extract(o.data, '$.kind') IN ('question', 'answer')
UNION ALL
SELECT o.kind, o.id, 'item', 'work_item',
       json_extract(o.data, '$.key') || ' ' || json_extract(o.data, '$.title') || char(10) ||
         coalesce(json_extract(o.data, '$.body'), ''),
       json_extract(o.data, '$.thread'), json_extract(o.data, '$.project'),
       json_extract(o.data, '$.created'), NULL
  FROM obj o WHERE o.kind = 'workitem'";

fn add_rows(who: &str) -> String {
    format!(
        "INSERT INTO recall_map (okind, oid, part)
           SELECT okind, oid, part FROM recall_src WHERE okind = {who}.kind AND oid = {who}.id;
         INSERT INTO recall (rowid, body, kind, thread, project, at, who)
           SELECT m.rid, s.body, s.skind, s.thread, s.project, s.at, s.who
             FROM recall_src s JOIN recall_map m
               ON m.okind = s.okind AND m.oid = s.oid AND m.part = s.part
            WHERE s.okind = {who}.kind AND s.oid = {who}.id;"
    )
}

fn drop_rows(who: &str) -> String {
    format!(
        "DELETE FROM recall WHERE rowid IN
           (SELECT rid FROM recall_map WHERE okind = {who}.kind AND oid = {who}.id);
         DELETE FROM recall_map WHERE okind = {who}.kind AND oid = {who}.id;"
    )
}

/// Builds the index if the file has none (or an older one), and fills it
/// from the data. Safe to run again. Runs in one transaction.
pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS recall_meta (k TEXT PRIMARY KEY, v INTEGER NOT NULL)",
        [],
    )?;
    let v: Option<i64> = conn
        .query_row("SELECT v FROM recall_meta WHERE k = 'version'", [], |r| {
            r.get(0)
        })
        .optional()?;
    if v == Some(VERSION) {
        return Ok(());
    }
    let sql = format!(
        "BEGIN;
         DROP TRIGGER IF EXISTS recall_ai;
         DROP TRIGGER IF EXISTS recall_ad;
         DROP TRIGGER IF EXISTS recall_au;
         DROP VIEW IF EXISTS recall_src;
         DROP TABLE IF EXISTS recall;
         DROP TABLE IF EXISTS recall_map;
         CREATE TABLE recall_map (
             rid INTEGER PRIMARY KEY,
             okind TEXT NOT NULL,
             oid TEXT NOT NULL,
             part TEXT NOT NULL,
             UNIQUE (okind, oid, part)
         );
         CREATE VIRTUAL TABLE recall USING fts5(
             body, kind UNINDEXED, thread UNINDEXED, project UNINDEXED, at UNINDEXED, who UNINDEXED,
             tokenize = 'porter unicode61 remove_diacritics 2'
         );
         {SOURCE};
         CREATE TRIGGER recall_ai AFTER INSERT ON obj WHEN new.kind IN {KINDS} BEGIN {ins_new} END;
         CREATE TRIGGER recall_ad AFTER DELETE ON obj WHEN old.kind IN {KINDS} BEGIN {del_old} END;
         CREATE TRIGGER recall_au AFTER UPDATE ON obj WHEN old.kind IN {KINDS} OR new.kind IN {KINDS}
           BEGIN {del_old} {ins_new} END;
         INSERT INTO recall_map (okind, oid, part)
           SELECT okind, oid, part FROM recall_src ORDER BY okind, oid, part;
         INSERT INTO recall (rowid, body, kind, thread, project, at, who)
           SELECT m.rid, s.body, s.skind, s.thread, s.project, s.at, s.who
             FROM recall_src s JOIN recall_map m
               ON m.okind = s.okind AND m.oid = s.oid AND m.part = s.part;
         INSERT INTO recall_meta (k, v) VALUES ('version', {VERSION})
           ON CONFLICT (k) DO UPDATE SET v = excluded.v;
         COMMIT;",
        ins_new = add_rows("new"),
        del_old = drop_rows("old"),
    );
    if let Err(e) = conn.execute_batch(&sql) {
        let _ = conn.execute_batch("ROLLBACK");
        return Err(e);
    }
    Ok(())
}

/// What a search finds: one kind of record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A message of a thread (a person's or an agent's).
    Message,
    /// The title of a thread.
    Thread,
    /// A question that a run asked, or the answer to it.
    Decision,
    /// The plan (checklist) of a run.
    Plan,
    /// A work item: its key, title and text.
    WorkItem,
    /// The title of a thread's pull request.
    Pr,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Message => "message",
            Kind::Thread => "thread",
            Kind::Decision => "decision",
            Kind::Plan => "plan",
            Kind::WorkItem => "work_item",
            Kind::Pr => "pr",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s.trim() {
            "message" | "messages" => Kind::Message,
            "thread" | "threads" => Kind::Thread,
            "decision" | "decisions" | "answer" | "answers" => Kind::Decision,
            "plan" | "plans" => Kind::Plan,
            "work_item" | "work_items" | "workitem" | "item" => Kind::WorkItem,
            "pr" | "prs" => Kind::Pr,
            _ => return None,
        })
    }
}

/// The FTS5 query for the words that a person typed: every word must match,
/// as a word or the start of one. Operators and quotes are taken as text.
pub fn match_expr(q: &str) -> Option<String> {
    let words: Vec<String> = q
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(12)
        .map(|w| format!("\"{}\"*", w.to_lowercase()))
        .collect();
    if words.is_empty() {
        None
    } else {
        Some(words.join(" "))
    }
}

/// One row that a leader found, before the access filter and the merge.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Row {
    pub kind: String,
    pub okind: String,
    pub id: String,
    pub thread: Option<String>,
    pub thread_title: Option<String>,
    pub project: Option<String>,
    pub at: u64,
    pub who: Option<String>,
    /// The snippet, with \u{2} before and \u{3} after each matched word.
    pub snippet: String,
    pub score: f64,
}

/// Runs a search on one space file (on the leader of the space).
pub fn query(
    conn: &Connection,
    expr: &str,
    from: Option<u64>,
    to: Option<u64>,
    kinds: Option<&[String]>,
    projects: Option<&[String]>,
    limit: i64,
) -> rusqlite::Result<Value> {
    let kinds = kinds.map(|k| json!(k).to_string());
    let projects = projects.map(|p| json!(p).to_string());
    let mut st = conn.prepare_cached(
        "SELECT r.kind, m.okind, m.oid, r.thread, json_extract(t.data, '$.title'), r.project,
                CAST(r.at AS INTEGER), r.who,
                snippet(recall, 0, char(2), char(3), '…', 24), bm25(recall)
           FROM recall r
           JOIN recall_map m ON m.rid = r.rowid
           LEFT JOIN obj t ON t.kind = 'thread' AND t.id = r.thread
          WHERE recall MATCH ?1
            AND (?2 IS NULL OR CAST(r.at AS INTEGER) >= ?2)
            AND (?3 IS NULL OR CAST(r.at AS INTEGER) < ?3)
            AND (?4 IS NULL OR r.kind IN (SELECT value FROM json_each(?4)))
            AND (?5 IS NULL OR r.project IN (SELECT value FROM json_each(?5)))
          ORDER BY bm25(recall), CAST(r.at AS INTEGER) DESC, m.rid
          LIMIT ?6",
    )?;
    let rows = st.query_map(
        params![
            expr,
            from.map(|v| v as i64),
            to.map(|v| v as i64),
            kinds,
            projects,
            limit
        ],
        |r| {
            Ok(Row {
                kind: r.get(0)?,
                okind: r.get(1)?,
                id: r.get(2)?,
                thread: r.get(3)?,
                thread_title: r.get(4)?,
                project: r.get(5)?,
                at: r.get::<_, Option<i64>>(6)?.unwrap_or(0).max(0) as u64,
                who: r.get(7)?,
                snippet: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                score: r.get(9)?,
            })
        },
    )?;
    let mut out = Vec::new();
    for row in rows {
        out.push(serde_json::to_value(row?).expect("rows serialize"));
    }
    Ok(Value::Array(out))
}

// ---- The search across spaces ----

/// A search, as the API and the Assistant's tool give it.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub q: String,
    /// From this time (ms), included.
    pub from: Option<u64>,
    /// Up to this time (ms), not included.
    pub to: Option<u64>,
    /// One space: the person's own space, the team space, or a project ID.
    pub space: Option<String>,
    pub kinds: Vec<Kind>,
    pub limit: Option<usize>,
}

/// A piece of a snippet: matched words are `hit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Part {
    pub text: String,
    pub hit: bool,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Hit {
    pub kind: Kind,
    /// The space of the thread: open it at `/s/{space}/threads/{thread}`.
    pub space: String,
    /// The ID of what matched: a message, thread, run, step or work item.
    pub id: String,
    pub thread: Option<String>,
    pub thread_title: Option<String>,
    /// The thread is a helper's: the thread that it worked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<crate::helpers::ParentThread>,
    pub project: Option<String>,
    pub project_name: Option<String>,
    /// The project is archived (read-only).
    pub archived: bool,
    /// When it was written (ms).
    pub at: u64,
    /// Who wrote it, for a message or a plan.
    pub who: Option<String>,
    /// The snippet as text, with `**` around the matched words.
    pub snippet: String,
    pub parts: Vec<Part>,
    /// The web app's path of the thread (or the work item's project).
    pub link: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    /// Spaces that no node could answer for now: their results are missing.
    pub missing: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RecallError {
    #[error("{0}")]
    Bad(String),
    #[error("{0}")]
    Forbidden(String),
    #[error(transparent)]
    Space(#[from] SpaceError),
}

/// The most hits that one search returns.
pub const MAX_HITS: usize = 50;
pub const DEFAULT_HITS: usize = 20;

/// Splits a snippet with \u{2} and \u{3} marks into parts.
pub fn parts_of(snippet: &str) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    let mut cur = String::new();
    let mut hit = false;
    for c in snippet.chars() {
        match c {
            '\u{2}' | '\u{3}' => {
                if !cur.is_empty() {
                    out.push(Part {
                        text: std::mem::take(&mut cur),
                        hit,
                    });
                }
                hit = c == '\u{2}';
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(Part { text: cur, hit });
    }
    out
}

fn plain(parts: &[Part]) -> String {
    parts
        .iter()
        .map(|p| {
            if p.hit {
                format!("**{}**", p.text)
            } else {
                p.text.clone()
            }
        })
        .collect()
}

/// What a search or a read may reach: a person's own space and the projects
/// that they read now, or the one project of an agent's run.
#[derive(Clone, Debug)]
pub struct Reach {
    /// The person's own space; None for the run of a project.
    pub own: Option<String>,
    pub projects: Vec<Project>,
}

impl Reach {
    /// All that `person` reads now, archived projects included.
    pub async fn of(app: &App, person: &Person) -> Result<Reach, SpaceError> {
        let projects = match app.deployment().await? {
            Some(d) => app
                .spaces
                .list::<Project>(&d.team_space, None)
                .await?
                .into_iter()
                .filter(|p| p.readable_by(person))
                .collect(),
            None => Vec::new(),
        };
        Ok(Reach {
            own: Some(person.space.clone()),
            projects,
        })
    }
}

/// Searches every space that `person` reads now: their own space, and in
/// the team space the projects that they are a member of, archived ones
/// included. A person who left a project finds nothing of it.
pub async fn search(app: &App, person: &Person, f: &Filter) -> Result<SearchResult, RecallError> {
    search_in(app, &Reach::of(app, person).await?, f).await
}

/// [`search`] within `reach`, and nothing else.
pub async fn search_in(app: &App, reach: &Reach, f: &Filter) -> Result<SearchResult, RecallError> {
    let expr = match_expr(&f.q).ok_or_else(|| RecallError::Bad("type a word to search".into()))?;
    if let (Some(a), Some(b)) = (f.from, f.to)
        && a >= b
    {
        return Err(RecallError::Bad("`from` must be before `to`".into()));
    }
    let limit = f.limit.unwrap_or(DEFAULT_HITS).clamp(1, MAX_HITS);
    let team = app.deployment().await?.map(|d| d.team_space);
    let mine = &reach.projects;
    let own = reach.own.as_deref();
    // (space, the projects to keep there; None keeps all)
    let mut plan: Vec<(String, Option<Vec<String>>)> = Vec::new();
    let all_mine = || mine.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
    match f.space.as_deref().filter(|s| !s.is_empty()) {
        None => {
            if let Some(own) = own {
                plan.push((own.to_string(), None));
            }
            if let Some(t) = &team {
                plan.push((t.clone(), Some(all_mine())));
            }
        }
        Some(s) if Some(s) == own => plan.push((s.to_string(), None)),
        Some(s) if team.as_deref() == Some(s) => plan.push((s.to_string(), Some(all_mine()))),
        Some(s) => {
            if !mine.iter().any(|p| p.id == s) {
                return Err(RecallError::Forbidden(
                    "you can search only your own space and the projects you are a member of"
                        .into(),
                ));
            }
            if let Some(t) = &team {
                plan.push((t.clone(), Some(vec![s.to_string()])));
            }
        }
    }
    let kinds: Option<Vec<String>> = if f.kinds.is_empty() {
        None
    } else {
        Some(f.kinds.iter().map(|k| k.as_str().to_string()).collect())
    };
    let mut rows: Vec<(String, Row)> = Vec::new();
    let mut missing = Vec::new();
    for (space, projects) in plan {
        // A member of no project reads nothing of the team space.
        if projects.as_ref().is_some_and(|p| p.is_empty()) {
            continue;
        }
        let q = Query::Search {
            expr: expr.clone(),
            from: f.from,
            to: f.to,
            kinds: kinds.clone(),
            projects: projects.clone(),
            limit: limit as i64,
        };
        match app.spaces.list_q::<Row>(&space, q).await {
            Ok(found) => rows.extend(found.into_iter().map(|r| (space.clone(), r))),
            Err(SpaceError::Unavailable(_)) => missing.push(space),
            Err(e) => return Err(e.into()),
        }
    }
    // The leader filters too; this keeps the rule in one more place.
    rows.retain(|(space, r)| {
        Some(space.as_str()) != team.as_deref()
            || r.project
                .as_ref()
                .is_some_and(|p| mine.iter().any(|m| &m.id == p))
    });
    rows.sort_by(|a, b| {
        a.1.score
            .total_cmp(&b.1.score)
            .then(b.1.at.cmp(&a.1.at))
            .then(a.1.id.cmp(&b.1.id))
    });
    rows.truncate(limit);
    let hits = rows
        .into_iter()
        .map(|(space, r)| {
            let project = r
                .project
                .as_ref()
                .and_then(|id| mine.iter().find(|p| &p.id == id));
            let parts = parts_of(&r.snippet);
            let link = match (&r.thread, &project) {
                (Some(t), _) => Some(format!("/threads/{space}/{t}")),
                (None, Some(p)) => Some(format!("/projects/{}/work", p.id)),
                _ => None,
            };
            Hit {
                kind: Kind::parse(&r.kind).unwrap_or(Kind::Message),
                space,
                id: r.id,
                thread: r.thread,
                thread_title: r.thread_title,
                parent: None,
                project: r.project.clone(),
                project_name: project.map(|p| p.name.clone()),
                archived: project.is_some_and(|p| p.archived.is_some()),
                at: r.at,
                who: r.who,
                snippet: plain(&parts),
                parts,
                link,
            }
        })
        .collect();
    let mut hits: Vec<Hit> = hits;
    let mut parents = std::collections::HashMap::new();
    for h in &mut hits {
        let Some(t) = &h.thread else { continue };
        let at = (h.space.clone(), t.clone());
        if !parents.contains_key(&at) {
            let of = match app.spaces.get::<crate::types::Thread>(&at.0, &at.1).await {
                Ok(Some(t)) => crate::helpers::parent(app, &t).await.ok().flatten(),
                _ => None,
            };
            parents.insert(at.clone(), of);
        }
        h.parent = parents[&at].clone();
    }
    Ok(SearchResult { hits, missing })
}

/// A date as `YYYY-MM-DD` (UTC).
pub fn day_of(ms: u64) -> String {
    let t = time::OffsetDateTime::from_unix_timestamp((ms / 1000) as i64)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let fmt = time::macros::format_description!("[year]-[month]-[day]");
    t.format(&fmt).unwrap_or_default()
}

/// The hits as text, for the Assistant's tool.
pub fn as_text(r: &SearchResult) -> String {
    let mut s = String::new();
    if r.hits.is_empty() {
        s.push_str("Nothing found.\n");
    }
    for (i, h) in r.hits.iter().enumerate() {
        let place = match (&h.project_name, h.archived) {
            (Some(p), true) => format!("project {p} (archived)"),
            (Some(p), false) => format!("project {p}"),
            (None, _) => "own space".to_string(),
        };
        let of = h.parent.as_ref().map(|p| {
            let title = &p.title;
            format!(" (a helper of thread \"{title}\", {})", p.id)
        });
        s.push_str(&format!(
            "{}. [{}] {} · {} · thread \"{}\"{}\n   space={} thread={}{}\n   {}\n",
            i + 1,
            h.kind.as_str(),
            day_of(h.at),
            place,
            h.thread_title.as_deref().unwrap_or("-"),
            of.unwrap_or_default(),
            h.space,
            h.thread.as_deref().unwrap_or("-"),
            h.project
                .as_ref()
                .map(|p| format!(" project={p}"))
                .unwrap_or_default(),
            h.snippet.replace('\n', " "),
        ));
    }
    if !r.missing.is_empty() {
        s.push_str(&format!(
            "\nNothing could answer for these spaces now, so their results are missing: {}\n",
            r.missing.join(", ")
        ));
    }
    s
}

/// The text of one thread for the Assistant: its title, project, PR, plan,
/// decisions and messages. The same rule as [`search`]: the person's own
/// space, or a thread of a project that they are a member of now.
pub async fn read_thread(
    app: &App,
    person: &Person,
    space: &str,
    id: &str,
) -> Result<String, String> {
    let reach = Reach::of(app, person).await.map_err(|e| e.to_string())?;
    read_thread_in(app, &reach, space, id).await
}

/// [`read_thread`] within `reach`, and nothing else.
pub async fn read_thread_in(
    app: &App,
    reach: &Reach,
    space: &str,
    id: &str,
) -> Result<String, String> {
    use crate::types::{Message, Run, Step, StepKind, Thread};
    let team = app
        .deployment()
        .await
        .map_err(|e| e.to_string())?
        .map(|d| d.team_space);
    let own = reach.own.as_deref() == Some(space);
    if !own && team.as_deref() != Some(space) {
        return Err("you can read only your own space and your projects".into());
    }
    let thread = app
        .spaces
        .get::<Thread>(space, id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("no such thread")?;
    let mut project: Option<&Project> = None;
    if !own {
        let pid = thread.project.as_deref().ok_or("no such thread")?;
        let pr = reach
            .projects
            .iter()
            .find(|p| p.id == pid)
            .ok_or("you are not a member of this thread's project")?;
        project = Some(pr);
    }
    let mut s = format!("# {}\n", thread.title);
    s.push_str(&format!(
        "Started {} by {}",
        day_of(thread.created),
        thread.worker
    ));
    if let Some(p) = project {
        s.push_str(&format!(
            " · project {}{}",
            p.name,
            if p.archived.is_some() {
                " (archived)"
            } else {
                ""
            }
        ));
    }
    s.push('\n');
    for pr in &thread.prs {
        let of = match thread.prs.len() {
            1 => String::new(),
            _ => format!(" in {}", pr.repo),
        };
        s.push_str(&format!(
            "PR #{}{of} {} ({})\n",
            pr.number, pr.title, pr.state
        ));
    }
    if let Some(r) = &thread.run
        && let Some(run) = app
            .spaces
            .get::<Run>(space, r)
            .await
            .map_err(|e| e.to_string())?
    {
        if !run.plan.is_empty() {
            s.push_str("\n## Plan\n");
            for p in &run.plan {
                let mark = if p.state == "done" { "x" } else { " " };
                s.push_str(&format!("- [{mark}] {}\n", p.text));
            }
        }
        let steps = app
            .spaces
            .list::<Step>(space, Some(r))
            .await
            .map_err(|e| e.to_string())?;
        let decisions: Vec<&Step> = steps
            .iter()
            .filter(|st| matches!(st.kind, StepKind::Question | StepKind::Answer))
            .collect();
        if !decisions.is_empty() {
            s.push_str("\n## Questions and answers\n");
            for st in decisions {
                s.push_str(&format!("- {} {}\n", day_of(st.created), st.title));
            }
        }
    }
    let msgs = app
        .spaces
        .list::<Message>(space, Some(id))
        .await
        .map_err(|e| e.to_string())?;
    s.push_str("\n## Messages\n");
    for m in msgs {
        s.push_str(&format!(
            "\n[{}] {}:\n{}\n",
            day_of(m.created),
            m.author_name,
            m.body
        ));
    }
    Ok(s)
}

/// A date or a time for `from` and `to`: ms since 1970, or `YYYY-MM-DD`
/// (UTC). As `to`, a date means the end of that day.
pub fn parse_time(s: &str, end: bool) -> Result<u64, String> {
    let s = s.trim();
    if let Ok(ms) = s.parse::<u64>() {
        return Ok(ms);
    }
    let fmt = time::macros::format_description!("[year]-[month]-[day]");
    let d = time::Date::parse(s, &fmt)
        .map_err(|_| format!("`{s}` is not a date: use YYYY-MM-DD or ms since 1970"))?;
    let d = if end { d.next_day().unwrap_or(d) } else { d };
    let secs = d.midnight().assume_utc().unix_timestamp();
    Ok((secs.max(0) as u64) * 1000)
}

/// The kinds of a `kind=` value: names split by commas.
pub fn parse_kinds(s: &str) -> Result<Vec<Kind>, String> {
    s.split(',')
        .filter(|k| !k.trim().is_empty())
        .map(|k| {
            Kind::parse(k).ok_or_else(|| {
                format!(
                    "unknown kind `{}`: use message, thread, decision, plan, work_item or pr",
                    k.trim()
                )
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cmd, Model};
    use ether_store::Machine;

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        Model::init(&c).unwrap();
        c
    }

    fn write(c: &mut Connection, cmd: Cmd) {
        let tx = c.transaction().unwrap();
        Model::apply(&tx, &cmd).unwrap();
        tx.commit().unwrap();
    }

    fn put(c: &mut Connection, kind: &str, id: &str, parent: Option<&str>, data: Value) {
        write(
            c,
            Cmd::Put {
                kind: kind.into(),
                id: id.into(),
                parent: parent.map(String::from),
                sort: 0,
                data,
            },
        );
    }

    fn find(c: &Connection, q: &str) -> Vec<Row> {
        find_in(c, q, None, None, None)
    }

    fn find_in(
        c: &Connection,
        q: &str,
        kinds: Option<&[String]>,
        projects: Option<&[String]>,
        range: Option<(u64, u64)>,
    ) -> Vec<Row> {
        let v = query(
            c,
            &match_expr(q).unwrap(),
            range.map(|r| r.0),
            range.map(|r| r.1),
            kinds,
            projects,
            50,
        )
        .unwrap();
        serde_json::from_value(v).unwrap()
    }

    fn house(c: &mut Connection) {
        put(
            c,
            "thread",
            "th-1",
            None,
            json!({"id": "th-1", "title": "House renovation", "project": "prj-h", "created": 1000, "updated": 1000}),
        );
        put(
            c,
            "message",
            "msg-1",
            Some("th-1"),
            json!({"id": "msg-1", "thread": "th-1", "author_name": "Ana",
                   "body": "The roofer quoted 12400 for the new roof", "created": 2000}),
        );
    }

    #[test]
    fn insert_update_and_delete_keep_the_index_in_step() {
        let mut c = db();
        house(&mut c);
        let found = find(&c, "roofer");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].kind, "message");
        assert_eq!(found[0].id, "msg-1");
        assert_eq!(found[0].thread.as_deref(), Some("th-1"));
        assert_eq!(found[0].thread_title.as_deref(), Some("House renovation"));
        assert_eq!(found[0].project.as_deref(), Some("prj-h"));
        assert_eq!(found[0].at, 2000);
        assert_eq!(found[0].who.as_deref(), Some("Ana"));
        assert!(found[0].snippet.contains("\u{2}roofer\u{3}"));

        // A patch changes the text: the old words go, the new ones come.
        write(
            &mut c,
            Cmd::Patch {
                kind: "message".into(),
                id: "msg-1".into(),
                patch: json!({"body": "We chose the slate tiles"}),
            },
        );
        assert!(find(&c, "roofer").is_empty());
        assert_eq!(find(&c, "slate").len(), 1);
        // A put over the same ID replaces it.
        put(
            &mut c,
            "message",
            "msg-1",
            Some("th-1"),
            json!({"id": "msg-1", "thread": "th-1", "author_name": "Ana", "body": "Copper gutters", "created": 2000}),
        );
        assert!(find(&c, "slate").is_empty());
        assert_eq!(find(&c, "gutters").len(), 1);
        // A delete removes it.
        write(
            &mut c,
            Cmd::Delete {
                kind: "message".into(),
                id: "msg-1".into(),
            },
        );
        assert!(find(&c, "gutters").is_empty());
        let map: i64 = c
            .query_row(
                "SELECT count(*) FROM recall_map WHERE okind = 'message'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(map, 0);
        // The thread title is still there.
        assert_eq!(find(&c, "renovation")[0].kind, "thread");
    }

    #[test]
    fn every_kind_is_indexed_and_can_be_filtered() {
        let mut c = db();
        house(&mut c);
        put(
            &mut c,
            "run",
            "run-1",
            Some("prj-h"),
            json!({"id": "run-1", "thread": "th-1", "project": "prj-h", "worker": "Assistant", "started": 3000,
                   "plan": [{"text": "Compare roof quotes", "state": "done"}, {"text": "Order tiles", "state": "todo"}]}),
        );
        put(
            &mut c,
            "step",
            "st-1",
            Some("run-1"),
            json!({"id": "st-1", "run": "run-1", "kind": "answer", "title": "You answered: buy the slate roof",
                   "detail": null, "created": 4000}),
        );
        put(
            &mut c,
            "step",
            "st-2",
            Some("run-1"),
            json!({"id": "st-2", "run": "run-1", "kind": "tool", "title": "slate tool call", "created": 4100}),
        );
        put(
            &mut c,
            "workitem",
            "wi-1",
            Some("prj-h"),
            json!({"id": "wi-1", "project": "prj-h", "key": "HOU-3", "title": "Fix the roof",
                   "body": "slate or copper", "thread": "th-1", "created": 5000}),
        );
        write(
            &mut c,
            Cmd::Patch {
                kind: "thread".into(),
                id: "th-1".into(),
                patch: json!({"pr": {"number": 7, "title": "Roof budget sheet"}, "updated": 6000}),
            },
        );
        let kinds = |q: &str| {
            let mut k: Vec<String> = find(&c, q).into_iter().map(|r| r.kind).collect();
            k.sort();
            k
        };
        assert_eq!(kinds("slate"), ["decision", "work_item"]);
        assert_eq!(kinds("compare"), ["plan"]);
        assert_eq!(kinds("budget"), ["pr"]);
        assert_eq!(
            kinds("roof"),
            ["decision", "message", "plan", "pr", "work_item"]
        );
        let decision = &find(&c, "slate")
            .into_iter()
            .find(|r| r.kind == "decision")
            .unwrap();
        assert_eq!(decision.thread.as_deref(), Some("th-1"));
        assert_eq!(decision.project.as_deref(), Some("prj-h"));

        let only = vec!["plan".to_string()];
        assert_eq!(find_in(&c, "roof", Some(&only), None, None).len(), 1);
        let other = vec!["prj-other".to_string()];
        assert!(find_in(&c, "roof", None, Some(&other), None).is_empty());
        let mine = vec!["prj-h".to_string()];
        assert_eq!(find_in(&c, "roof", None, Some(&mine), None).len(), 5);
        // A date range: from is included, to is not.
        let r = find_in(&c, "roof", None, None, Some((3000, 5000)));
        let mut k: Vec<_> = r.into_iter().map(|r| r.kind).collect();
        k.sort();
        assert_eq!(k, ["decision", "plan"]);
    }

    #[test]
    fn an_old_space_file_gets_the_index_when_it_opens() {
        let mut c = Connection::open_in_memory().unwrap();
        // A file from before the index: the object table only.
        c.execute_batch(
            "CREATE TABLE obj (kind TEXT NOT NULL, id TEXT NOT NULL, parent TEXT,
                 sort INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY (kind, id));",
        )
        .unwrap();
        c.execute(
            "INSERT INTO obj VALUES ('thread', 'th-9', NULL, 0, ?1)",
            [
                json!({"id": "th-9", "title": "Garden shed plan", "project": null, "created": 10})
                    .to_string(),
            ],
        )
        .unwrap();
        c.execute(
            "INSERT INTO obj VALUES ('message', 'm-9', 'th-9', 0, ?1)",
            [json!({"id": "m-9", "thread": "th-9", "body": "Cedar boards cost 800", "created": 11}).to_string()],
        )
        .unwrap();
        Model::migrate(&c).unwrap();
        assert_eq!(find(&c, "cedar").len(), 1);
        assert_eq!(find(&c, "shed")[0].kind, "thread");
        // Again: nothing changes, nothing doubles.
        Model::migrate(&c).unwrap();
        assert_eq!(find(&c, "cedar").len(), 1);
        // And writes after it are followed.
        put(
            &mut c,
            "message",
            "m-10",
            Some("th-9"),
            json!({"id": "m-10", "thread": "th-9", "body": "Pine is cheaper", "created": 12}),
        );
        assert_eq!(find(&c, "pine").len(), 1);
    }

    #[test]
    fn the_triggers_look_up_by_key_not_by_scan() {
        let c = db();
        let plan: Vec<String> = c
            .prepare(
                "EXPLAIN QUERY PLAN SELECT okind, oid, part FROM recall_src
                  WHERE okind = 'message' AND oid = 'x'",
            )
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        assert!(
            plan.iter().all(|l| !l.starts_with("SCAN o")),
            "the source view scans obj: {plan:?}"
        );
    }

    #[test]
    fn typed_words_become_a_safe_match() {
        assert_eq!(
            match_expr("What did we decide?").as_deref(),
            Some("\"what\"* \"did\"* \"we\"* \"decide\"*")
        );
        assert_eq!(
            match_expr("\"roof\" OR NEAR(").as_deref(),
            Some("\"roof\"* \"or\"* \"near\"*")
        );
        assert_eq!(match_expr("  -- ** "), None);
        let mut c = db();
        house(&mut c);
        assert_eq!(find(&c, "roof\" OR (").len(), 0);
        assert_eq!(find(&c, "ROOFER new").len(), 1);
    }

    #[test]
    fn snippets_split_into_parts() {
        let p = parts_of("the \u{2}roof\u{3} and \u{2}tiles\u{3}");
        assert_eq!(
            p,
            vec![
                Part {
                    text: "the ".into(),
                    hit: false
                },
                Part {
                    text: "roof".into(),
                    hit: true
                },
                Part {
                    text: " and ".into(),
                    hit: false
                },
                Part {
                    text: "tiles".into(),
                    hit: true
                },
            ]
        );
        assert_eq!(plain(&p), "the **roof** and **tiles**");
    }

    #[test]
    fn times_and_kinds_parse() {
        assert_eq!(
            parse_time("1700000000000", false).unwrap(),
            1_700_000_000_000
        );
        assert_eq!(parse_time("2026-01-01", false).unwrap(), 1_767_225_600_000);
        assert_eq!(parse_time("2026-01-01", true).unwrap(), 1_767_312_000_000);
        assert!(parse_time("last year", false).is_err());
        assert_eq!(
            parse_kinds("message,pr").unwrap(),
            [Kind::Message, Kind::Pr]
        );
        assert!(parse_kinds("cost").is_err());
        assert!(parse_kinds("").unwrap().is_empty());
    }
}
