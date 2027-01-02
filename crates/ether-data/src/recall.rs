//! The full-text index of a space file: its tables and triggers, and the
//! search on one space (`ether_recall::search` asks all spaces that a person reads).
//!
//! The index is an SQLite FTS5 table (`recall`) with a map table
//! (`recall_map`) from each object part to its row. Triggers on `obj` keep it
//! in step with every write.

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

/// The version of the index schema. A higher version drops the index and
/// fills it again from the data.
pub const VERSION: i64 = 3;

/// The object kinds that the index follows.
const KINDS: &str = "('message', 'thread', 'run', 'step', 'workitem')";

/// The parts of each object, as rows to index. One object can give more than
/// one part (a thread: its title, details and PR).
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
SELECT o.kind, o.id, 'details', 'thread',
       trim(coalesce(json_extract(o.data, '$.note'), '') || ' ' ||
            coalesce((SELECT group_concat(j.value, ' ') FROM json_each(o.data, '$.tags') j), '') || ' ' ||
            coalesce((SELECT group_concat(trim(coalesce(json_extract(j.value, '$.text'), '') || ' ' ||
                                                   coalesce(json_extract(j.value, '$.url'), '')), ' ')
                        FROM json_each(o.data, '$.links') j), '')),
       o.id, json_extract(o.data, '$.project'), json_extract(o.data, '$.updated'), NULL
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

/// The filters of one search on a space file.
#[derive(Clone, Copy)]
pub struct Search<'a> {
    pub expr: Option<&'a str>,
    pub from: Option<u64>,
    pub to: Option<u64>,
    pub kinds: Option<&'a [String]>,
    pub projects: Option<&'a [String]>,
    pub tags: &'a [String],
    pub limit: i64,
}

/// Runs a search on one space file (on the leader of the space).
pub fn query(conn: &Connection, search: &Search<'_>) -> rusqlite::Result<Value> {
    let Search {
        expr,
        from,
        to,
        kinds,
        projects,
        tags,
        limit,
    } = *search;
    let kinds = kinds.map(|k| json!(k).to_string());
    let projects = projects.map(|p| json!(p).to_string());
    let (matches, snippet, order) = match expr {
        Some(_) => (
            "recall MATCH ?1",
            "snippet(recall, 0, char(2), char(3), '…', 24)",
            "bm25(recall), CAST(r.at AS INTEGER) DESC, m.rid",
        ),
        None => (
            "r.kind = 'thread' AND m.part = 'details'",
            "substr(r.body, 1, 160)",
            "CAST(r.at AS INTEGER) DESC, m.rid",
        ),
    };
    let sql = format!(
        "SELECT r.kind, m.okind, m.oid, r.thread, json_extract(t.data, '$.title'), r.project,
                CAST(r.at AS INTEGER), r.who, {snippet}, bm25(recall)
           FROM recall r
           JOIN recall_map m ON m.rid = r.rowid
           LEFT JOIN obj t ON t.kind = 'thread' AND t.id = r.thread
          WHERE {matches}
            AND (?2 IS NULL OR CAST(r.at AS INTEGER) >= ?2)
            AND (?3 IS NULL OR CAST(r.at AS INTEGER) < ?3)
            AND (?4 IS NULL OR r.kind IN (SELECT value FROM json_each(?4)))
            AND (?5 IS NULL OR r.project IN (SELECT value FROM json_each(?5)))
            AND NOT EXISTS (
                SELECT 1 FROM json_each(?6) wanted
                 WHERE NOT EXISTS (
                     SELECT 1 FROM json_each(t.data, '$.tags') actual
                      WHERE lower(actual.value) = lower(wanted.value)))
          ORDER BY {order}
          LIMIT ?7"
    );
    let mut st = conn.prepare_cached(&sql)?;
    let rows = st.query_map(
        params![
            expr,
            from.map(|v| v as i64),
            to.map(|v| v as i64),
            kinds,
            projects,
            json!(tags).to_string(),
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
            &Search {
                expr: Some(&match_expr(q).unwrap()),
                from: range.map(|r| r.0),
                to: range.map(|r| r.1),
                kinds,
                projects,
                tags: &[],
                limit: 50,
            },
        )
        .unwrap();
        serde_json::from_value(v).unwrap()
    }

    fn tagged(c: &Connection, tags: &[String]) -> Vec<Row> {
        serde_json::from_value(
            query(
                c,
                &Search {
                    expr: None,
                    from: None,
                    to: None,
                    kinds: None,
                    projects: None,
                    tags,
                    limit: 50,
                },
            )
            .unwrap(),
        )
        .unwrap()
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
    fn thread_details_are_searchable_and_tags_filter_without_words() {
        let mut c = db();
        house(&mut c);
        write(
            &mut c,
            Cmd::Patch {
                kind: "thread".into(),
                id: "th-1".into(),
                patch: json!({
                    "note": "Remember the cedar estimate",
                    "tags": ["Home", "Urgent"],
                    "links": [{"url": "https://example.com/roof", "text": "Roof plan"}]
                }),
            },
        );
        assert_eq!(find(&c, "estimate")[0].kind, "thread");
        assert_eq!(find(&c, "example roof")[0].kind, "thread");
        assert_eq!(find(&c, "roof plan")[0].kind, "thread");
        let rows = tagged(&c, &["home".into()]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "th-1");
        assert!(tagged(&c, &["home".into(), "missing".into()]).is_empty());
        write(
            &mut c,
            Cmd::Patch {
                kind: "thread".into(),
                id: "th-1".into(),
                patch: json!({"note": "A changed note", "tags": ["Home"]}),
            },
        );
        assert!(find(&c, "estimate").is_empty());
        assert!(tagged(&c, &["urgent".into()]).is_empty());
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
}
