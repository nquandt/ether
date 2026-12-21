//! The data of a space: one table of typed objects, written by commands.
//!
//! Every space file has the same schema. A team space holds projects, agents,
//! threads, runs, work items and the Inbox. A personal space holds the
//! person's own threads and runs. The deployment space holds people, sessions
//! and connections.
//!
//! Commands are deterministic: the caller puts IDs and times into them. The
//! leader of the space applies them (see `ether-store`).

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The space that holds people, sessions and connections. Every member node
/// may forward requests to it.
pub const DEPLOYMENT: &str = "deployment";

/// A stored object kind.
pub trait Obj: Serialize + DeserializeOwned {
    const KIND: &'static str;
    fn id(&self) -> &str;
    /// The object that this one belongs to, for lists.
    fn parent(&self) -> Option<&str> {
        None
    }
    /// The order in a list.
    fn sort(&self) -> i64;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Cmd {
    /// Insert or replace an object.
    Put {
        kind: String,
        id: String,
        parent: Option<String>,
        sort: i64,
        data: Value,
    },
    /// Insert an object; refused if it exists.
    Insert {
        kind: String,
        id: String,
        parent: Option<String>,
        sort: i64,
        data: Value,
    },
    /// Merge fields into an object (a JSON merge patch on the top level).
    Patch {
        kind: String,
        id: String,
        patch: Value,
    },
    Delete {
        kind: String,
        id: String,
    },
    /// Takes the session lease of a run for `node`. Refused while another
    /// node holds a lease that is still valid at `now`.
    RunTake {
        id: String,
        node: String,
        now: u64,
        ttl: u64,
    },
    /// Keeps the lease. Refused if the epoch changed (another node took it).
    RunRenew {
        id: String,
        node: String,
        epoch: u64,
        now: u64,
        ttl: u64,
    },
    /// A fenced write of a run step or a run change: refused if the epoch
    /// changed. `step` is an object of kind `step`; `patch` changes the run.
    RunCommit {
        id: String,
        epoch: u64,
        step: Option<Value>,
        sort: i64,
        step_id: Option<String>,
        patch: Value,
        /// The harness state to resume from (kind `runstate`, same ID).
        #[serde(default)]
        state: Option<Value>,
    },
    /// Uses a one-time claim code. Refused if it is used or expired.
    UseClaim {
        code_hash: String,
        now: u64,
    },
    /// Uses a one-time object of `kind` (fields `used` and `expires`) and
    /// returns it. Refused if it is missing, used or expired at `now`.
    UseOnce {
        kind: String,
        id: String,
        now: u64,
    },
    /// Adds spend to an agent's month. Refused when the agent is stopped.
    Spend {
        agent: String,
        cents: i64,
    },
    /// A patch that also sets the parent. Refused if the object is gone, so
    /// a renewal never brings back a session that was signed out.
    Touch {
        kind: String,
        id: String,
        parent: Option<String>,
        patch: Value,
    },
    /// An approver approves or denies a pairing request. Refused unless it
    /// is pending at `now` and `code` is its code. Approval records the
    /// approver as the person to sign in.
    DecidePairing {
        id: String,
        person: String,
        approve: bool,
        code: String,
        now: u64,
    },
    /// The requester picks up an approved pairing: refused unless the
    /// secret matches and it is approved, unused and not expired. Marks it
    /// used and returns it.
    UsePairing {
        id: String,
        secret_hash: String,
        now: u64,
    },
    /// Takes or renews the named lease `id` (kind `lease`) for `node` until
    /// `now + ttl`. Refused while another node holds it at `now`. With
    /// `ttl` 0 it releases the lease if `node` holds it, and else changes
    /// nothing. Returns the holder.
    Lease {
        id: String,
        node: String,
        now: u64,
        ttl: u64,
    },
}

/// What a write returns: for `RunTake`, the new lease epoch.
pub type Out = Value;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "q", rename_all = "snake_case")]
pub enum Query {
    Get {
        kind: String,
        id: String,
    },
    /// Objects of a kind, optionally of one parent, in sort order. With
    /// `after`, only objects with a larger sort value. `desc` reverses.
    List {
        kind: String,
        parent: Option<String>,
        after: Option<i64>,
        limit: Option<i64>,
        #[serde(default)]
        desc: bool,
    },
    /// The last sequence number of the space: it changes at each write.
    Seq,
    /// A full-text search of the space's recall index (see
    /// [`crate::recall`]). `expr` is an FTS5 query from
    /// [`crate::recall::match_expr`]. `projects` keeps only rows of these
    /// projects; `kinds` only these kinds.
    Search {
        expr: String,
        from: Option<u64>,
        to: Option<u64>,
        kinds: Option<Vec<String>>,
        projects: Option<Vec<String>>,
        limit: i64,
    },
}

pub struct Model;

impl ether_store::Machine for Model {
    type Cmd = Cmd;
    type Out = Out;

    fn init(conn: &Connection) -> rusqlite::Result<()> {
        conn.execute_batch(
            "CREATE TABLE obj (
                kind TEXT NOT NULL,
                id TEXT NOT NULL,
                parent TEXT,
                sort INTEGER NOT NULL,
                data TEXT NOT NULL,
                PRIMARY KEY (kind, id)
            );
            CREATE INDEX obj_list ON obj (kind, parent, sort);
            CREATE INDEX obj_kind ON obj (kind, sort);",
        )?;
        crate::recall::migrate(conn)
    }

    fn migrate(conn: &Connection) -> rusqlite::Result<()> {
        crate::recall::migrate(conn)
    }

    fn apply(tx: &Transaction<'_>, cmd: &Cmd) -> Result<Out, String> {
        apply(tx, cmd).map_err(|e| e.0)
    }
}

struct Refuse(String);

impl From<rusqlite::Error> for Refuse {
    fn from(e: rusqlite::Error) -> Self {
        Refuse(e.to_string())
    }
}

impl From<serde_json::Error> for Refuse {
    fn from(e: serde_json::Error) -> Self {
        Refuse(e.to_string())
    }
}

fn refuse<T>(why: impl Into<String>) -> Result<T, Refuse> {
    Err(Refuse(why.into()))
}

fn get_raw(tx: &Connection, kind: &str, id: &str) -> Result<Option<Value>, Refuse> {
    let raw: Option<String> = tx
        .query_row(
            "SELECT data FROM obj WHERE kind = ?1 AND id = ?2",
            params![kind, id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match raw {
        Some(s) => Some(serde_json::from_str(&s)?),
        None => None,
    })
}

fn set_data(tx: &Connection, kind: &str, id: &str, data: &Value) -> Result<(), Refuse> {
    tx.execute(
        "UPDATE obj SET data = ?3 WHERE kind = ?1 AND id = ?2",
        params![kind, id, data.to_string()],
    )?;
    Ok(())
}

fn merge(into: &mut Value, patch: &Value) {
    if let (Some(o), Some(p)) = (into.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
            o.insert(k.clone(), v.clone());
        }
    }
}

fn put(
    tx: &Connection,
    kind: &str,
    id: &str,
    parent: &Option<String>,
    sort: i64,
    data: &Value,
    insert: bool,
) -> Result<(), Refuse> {
    let sql = if insert {
        "INSERT INTO obj (kind, id, parent, sort, data) VALUES (?1, ?2, ?3, ?4, ?5)"
    } else {
        "INSERT INTO obj (kind, id, parent, sort, data) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (kind, id) DO UPDATE SET parent = ?3, sort = ?4, data = ?5"
    };
    match tx.execute(sql, params![kind, id, parent, sort, data.to_string()]) {
        Ok(_) => Ok(()),
        Err(rusqlite::Error::SqliteFailure(e, _))
            if e.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            refuse(format!("{kind} {id} exists"))
        }
        Err(e) => Err(e.into()),
    }
}

fn apply(tx: &Transaction<'_>, cmd: &Cmd) -> Result<Out, Refuse> {
    match cmd {
        Cmd::Put {
            kind,
            id,
            parent,
            sort,
            data,
        } => put(tx, kind, id, parent, *sort, data, false)?,
        Cmd::Insert {
            kind,
            id,
            parent,
            sort,
            data,
        } => put(tx, kind, id, parent, *sort, data, true)?,
        Cmd::Patch { kind, id, patch } => {
            let Some(mut data) = get_raw(tx, kind, id)? else {
                return refuse(format!("no {kind} {id}"));
            };
            merge(&mut data, patch);
            set_data(tx, kind, id, &data)?;
        }
        Cmd::Delete { kind, id } => {
            tx.execute(
                "DELETE FROM obj WHERE kind = ?1 AND id = ?2",
                params![kind, id],
            )?;
        }
        Cmd::RunTake { id, node, now, ttl } => {
            let Some(mut run) = get_raw(tx, "run", id)? else {
                return refuse(format!("no run {id}"));
            };
            let holder = run["holder"].as_str().unwrap_or_default().to_string();
            let until = run["lease_until"].as_u64().unwrap_or(0);
            let epoch = run["lease_epoch"].as_u64().unwrap_or(0);
            if !holder.is_empty() && holder != *node && until > *now {
                return refuse(format!("run {id} is held by node {holder}"));
            }
            let next = epoch + 1;
            merge(
                &mut run,
                &serde_json::json!({"holder": node, "lease_epoch": next, "lease_until": now + ttl}),
            );
            set_data(tx, "run", id, &run)?;
            return Ok(Value::from(next));
        }
        Cmd::RunRenew {
            id,
            node,
            epoch,
            now,
            ttl,
        } => {
            let mut run = fenced(tx, id, *epoch)?;
            if run["holder"].as_str() != Some(node) {
                return refuse("fenced: another node holds the run");
            }
            merge(&mut run, &serde_json::json!({"lease_until": now + ttl}));
            set_data(tx, "run", id, &run)?;
        }
        Cmd::RunCommit {
            id,
            epoch,
            step,
            sort,
            step_id,
            patch,
            state,
        } => {
            let mut run = fenced(tx, id, *epoch)?;
            if let (Some(step), Some(sid)) = (step, step_id) {
                put(tx, "step", sid, &Some(id.clone()), *sort, step, false)?;
            }
            if let Some(state) = state {
                put(tx, "runstate", id, &None, 0, state, false)?;
            }
            merge(&mut run, patch);
            set_data(tx, "run", id, &run)?;
        }
        Cmd::UseClaim { code_hash, now } => {
            let Some(mut c) = get_raw(tx, "claim", code_hash)? else {
                return refuse("this code is not valid");
            };
            if c["used"].as_bool() == Some(true) {
                return refuse("this code was used");
            }
            if c["expires"].as_u64().unwrap_or(0) <= *now {
                return refuse("this code expired: run `ether setup` again for a new one");
            }
            merge(&mut c, &serde_json::json!({"used": true}));
            set_data(tx, "claim", code_hash, &c)?;
        }
        Cmd::UseOnce { kind, id, now } => {
            let Some(mut o) = get_raw(tx, kind, id)? else {
                return refuse("this sign-in is not valid: start again");
            };
            if o["used"].as_bool() == Some(true) {
                return refuse("this sign-in was used: start again");
            }
            if o["expires"].as_u64().unwrap_or(0) <= *now {
                return refuse("this sign-in expired: start again");
            }
            merge(&mut o, &serde_json::json!({"used": true}));
            set_data(tx, kind, id, &o)?;
            return Ok(o);
        }
        Cmd::Spend { agent, cents } => {
            let Some(mut a) = get_raw(tx, "agent", agent)? else {
                return refuse(format!("no agent {agent}"));
            };
            if a["stopped"].as_bool() == Some(true) {
                return refuse("the agent is stopped");
            }
            let spent = a["spent_cents"].as_i64().unwrap_or(0) + cents;
            merge(&mut a, &serde_json::json!({"spent_cents": spent}));
            set_data(tx, "agent", agent, &a)?;
            return Ok(Value::from(spent));
        }
        Cmd::Touch {
            kind,
            id,
            parent,
            patch,
        } => {
            let Some(mut data) = get_raw(tx, kind, id)? else {
                return refuse(format!("no {kind} {id}"));
            };
            merge(&mut data, patch);
            tx.execute(
                "UPDATE obj SET data = ?3, parent = ?4 WHERE kind = ?1 AND id = ?2",
                params![kind, id, data.to_string(), parent],
            )?;
        }
        Cmd::DecidePairing {
            id,
            person,
            approve,
            code,
            now,
        } => {
            let Some(mut p) = get_raw(tx, "pairing", id)? else {
                return refuse("this sign-in request is gone");
            };
            if p["state"].as_str() != Some("pending") {
                return refuse("this sign-in request was already answered");
            }
            if p["expires"].as_u64().unwrap_or(0) <= *now {
                return refuse("this sign-in request expired");
            }
            if p["code"].as_str() != Some(code.as_str()) {
                return refuse("the code does not match this sign-in request");
            }
            let patch = if *approve {
                serde_json::json!({"state": "approved", "person": person})
            } else {
                serde_json::json!({"state": "denied"})
            };
            merge(&mut p, &patch);
            set_data(tx, "pairing", id, &p)?;
            return Ok(p);
        }
        Cmd::UsePairing {
            id,
            secret_hash,
            now,
        } => {
            let Some(mut p) = get_raw(tx, "pairing", id)? else {
                return refuse("this sign-in request is gone: start again");
            };
            if p["secret_hash"].as_str() != Some(secret_hash.as_str()) {
                return refuse("this sign-in request belongs to another browser");
            }
            if p["used"].as_bool() == Some(true) {
                return refuse("this sign-in request was used: start again");
            }
            if p["expires"].as_u64().unwrap_or(0) <= *now {
                return refuse("this sign-in request expired: start again");
            }
            if p["state"].as_str() != Some("approved") {
                return refuse("this sign-in request is not approved");
            }
            merge(&mut p, &serde_json::json!({"used": true}));
            set_data(tx, "pairing", id, &p)?;
            return Ok(p);
        }
        Cmd::Lease { id, node, now, ttl } => {
            let held = get_raw(tx, "lease", id)?;
            let holder = held
                .as_ref()
                .and_then(|l| l["node"].as_str())
                .unwrap_or_default()
                .to_string();
            let until = held.as_ref().and_then(|l| l["until"].as_u64()).unwrap_or(0);
            let free = holder.is_empty() || holder == *node || until <= *now;
            if *ttl == 0 {
                if holder == *node {
                    tx.execute(
                        "DELETE FROM obj WHERE kind = 'lease' AND id = ?1",
                        params![id],
                    )?;
                }
                return Ok(Value::Null);
            }
            if !free {
                return refuse(format!("node {holder} holds the lease {id}"));
            }
            let data = serde_json::json!({"id": id, "node": node, "until": now + ttl});
            put(tx, "lease", id, &None, 0, &data, false)?;
            return Ok(Value::from(node.as_str()));
        }
    }
    Ok(Value::Null)
}

fn fenced(tx: &Connection, id: &str, epoch: u64) -> Result<Value, Refuse> {
    let Some(run) = get_raw(tx, "run", id)? else {
        return refuse(format!("no run {id}"));
    };
    let now = run["lease_epoch"].as_u64().unwrap_or(0);
    if now != epoch {
        return refuse(format!(
            "fenced: run {id} is at lease epoch {now}, not {epoch}"
        ));
    }
    Ok(run)
}

/// Runs a query on a space file.
pub fn query(conn: &Connection, q: &Query, seq: u64) -> Result<Value, String> {
    let r: rusqlite::Result<Value> = (|| match q {
        Query::Seq => Ok(Value::from(seq)),
        Query::Search {
            expr,
            from,
            to,
            kinds,
            projects,
            limit,
        } => crate::recall::query(
            conn,
            expr,
            *from,
            *to,
            kinds.as_deref(),
            projects.as_deref(),
            (*limit).clamp(1, 200),
        ),
        Query::Get { kind, id } => Ok(get_raw(conn, kind, id)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.0.into()))?
            .unwrap_or(Value::Null)),
        Query::List {
            kind,
            parent,
            after,
            limit,
            desc,
        } => {
            let order = if *desc { "DESC" } else { "ASC" };
            let cmp = if *desc { "<" } else { ">" };
            let sql = format!(
                "SELECT data FROM obj WHERE kind = ?1 AND (?2 IS NULL OR parent = ?2)
                 AND (?3 IS NULL OR sort {cmp} ?3) ORDER BY sort {order}, id {order} LIMIT ?4"
            );
            let mut st = conn.prepare_cached(&sql)?;
            let rows = st.query_map(params![kind, parent, after, limit.unwrap_or(500)], |r| {
                r.get::<_, String>(0)
            })?;
            let mut out = Vec::new();
            for raw in rows {
                out.push(serde_json::from_str(&raw?).unwrap_or(Value::Null));
            }
            Ok(Value::Array(out))
        }
    })();
    r.map_err(|e| e.to_string())
}

/// A typed put command for an object.
pub fn put_cmd<T: Obj>(o: &T) -> Cmd {
    Cmd::Put {
        kind: T::KIND.into(),
        id: o.id().into(),
        parent: o.parent().map(String::from),
        sort: o.sort(),
        data: serde_json::to_value(o).expect("objects serialize"),
    }
}

pub fn insert_cmd<T: Obj>(o: &T) -> Cmd {
    match put_cmd(o) {
        Cmd::Put {
            kind,
            id,
            parent,
            sort,
            data,
        } => Cmd::Insert {
            kind,
            id,
            parent,
            sort,
            data,
        },
        _ => unreachable!(),
    }
}

pub fn patch_cmd<T: Obj>(id: &str, patch: Value) -> Cmd {
    Cmd::Patch {
        kind: T::KIND.into(),
        id: id.into(),
        patch,
    }
}

pub fn get_q<T: Obj>(id: &str) -> Query {
    Query::Get {
        kind: T::KIND.into(),
        id: id.into(),
    }
}

pub fn list_q<T: Obj>(parent: Option<&str>) -> Query {
    Query::List {
        kind: T::KIND.into(),
        parent: parent.map(String::from),
        after: None,
        limit: None,
        desc: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_store::Machine;

    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        Model::init(&c).unwrap();
        c
    }

    fn lease(c: &mut Connection, node: &str, now: u64, ttl: u64) -> Result<Out, String> {
        let tx = c.transaction().unwrap();
        let cmd = Cmd::Lease {
            id: "update".into(),
            node: node.into(),
            now,
            ttl,
        };
        let r = Model::apply(&tx, &cmd);
        tx.commit().unwrap();
        r
    }

    #[test]
    fn one_node_holds_a_lease_until_it_expires_or_is_released() {
        let mut c = db();
        assert_eq!(lease(&mut c, "a", 100, 50).unwrap(), "a");
        assert!(lease(&mut c, "b", 120, 50).is_err());
        // The holder renews it.
        assert_eq!(lease(&mut c, "a", 140, 50).unwrap(), "a");
        assert!(lease(&mut c, "b", 189, 50).is_err());
        // Expired: another node takes it.
        assert_eq!(lease(&mut c, "b", 190, 50).unwrap(), "b");
        // Only the holder releases it.
        lease(&mut c, "a", 200, 0).unwrap();
        assert!(lease(&mut c, "a", 200, 50).is_err());
        lease(&mut c, "b", 200, 0).unwrap();
        assert_eq!(lease(&mut c, "a", 201, 50).unwrap(), "a");
    }
}
