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
/// The team space, unless the config names another one.
pub const DEFAULT_SPACE: &str = "default";

/// The refusal of an `OutboxDone` for an effect that is done.
pub const ALREADY_DONE: &str = "is done already";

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
    /// `{"set": [..]}` for a list of repositories or PRs changes only the
    /// named entries (see [`crate::types::merge_set`]).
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
        /// Outside effects of this step, added to the outbox in the same
        /// write (see `ether::outbox`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        effects: Vec<NewEffect>,
    },
    /// Several commands in one transaction, and outside effects for the
    /// outbox: all of it is applied, or none.
    Batch {
        cmds: Vec<Cmd>,
        #[serde(default)]
        effects: Vec<NewEffect>,
    },
    /// Inserts an object if it is missing; an object that exists stays as
    /// it is.
    Ensure {
        kind: String,
        id: String,
        parent: Option<String>,
        sort: i64,
        data: Value,
    },
    /// A save from an edit form: merges `patch` and adds one to the
    /// object's `version`. With `version`, it is refused with [`CHANGED`]
    /// unless the object is at that version (optimistic concurrency); with
    /// none, the last write wins (a client of an earlier version).
    Edit {
        kind: String,
        id: String,
        patch: Value,
        version: Option<u64>,
    },
    /// Adds a step to a run as its next step and merges `patch` into the
    /// run. Not fenced: the leader writes the result of an outside effect.
    RunStep {
        id: String,
        step: Value,
        patch: Value,
    },
    /// The effect `key` is done: its result is kept in the row.
    OutboxDone {
        key: String,
        result: Value,
        now: u64,
    },
    /// A try of the effect `key` failed. With `next_try` it is tried again
    /// then; with none it gave up (`failed`), until a person retries it.
    OutboxFailed {
        key: String,
        error: String,
        now: u64,
        next_try: Option<u64>,
    },
    /// A person retries the failed effect `key`.
    OutboxRetry {
        key: String,
        now: u64,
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

/// The start of the refusal of an [`Cmd::Edit`] whose version is old: the
/// API answers 409 `changed` with the current object.
pub const CHANGED: &str = "changed since you opened it";

/// An outside effect to add to the outbox of the space (see
/// `ether::outbox`). A key that is in the outbox already adds nothing: the
/// same effect is carried out once.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewEffect {
    /// Stable: made from what the effect does, never random.
    pub key: String,
    /// For example `open_pr` or `comment`.
    pub kind: String,
    /// The effects of one target (a PR, an issue) are carried out in order.
    pub target: String,
    pub payload: Value,
    pub now: u64,
}

/// The outbox table of a space file.
const OUTBOX: &str = "CREATE TABLE IF NOT EXISTS outbox (
    n INTEGER PRIMARY KEY,
    key TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    target TEXT NOT NULL,
    payload TEXT NOT NULL,
    state TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_try INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    result TEXT,
    created INTEGER NOT NULL,
    updated INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS outbox_todo ON outbox (state, target, n);";

/// Done effects are kept this long (ms), then a later `OutboxDone` removes
/// them. The time comes from the command, so every node keeps the same rows.
pub const OUTBOX_KEEP_MS: u64 = 30 * 24 * 3600 * 1000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "q", rename_all = "snake_case")]
pub enum Query {
    Get {
        kind: String,
        id: String,
    },
    /// Objects of a kind, optionally of one parent, in sort and ID order.
    /// With `after`, only later sort values; `after_id` continues within that
    /// value. `desc` reverses both comparisons.
    List {
        kind: String,
        parent: Option<String>,
        after: Option<i64>,
        #[serde(default)]
        after_id: Option<String>,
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
        expr: Option<String>,
        from: Option<u64>,
        to: Option<u64>,
        kinds: Option<Vec<String>>,
        projects: Option<Vec<String>>,
        #[serde(default)]
        tags: Vec<String>,
        limit: i64,
    },
    /// The rows of the outbox, newest first. With `due`, only the effects
    /// to carry out at that time: the first `to_do` row of each target
    /// whose next try has come, oldest first.
    Outbox {
        due: Option<u64>,
        state: Option<String>,
        key: Option<String>,
        limit: Option<i64>,
    },
    /// The audit records, newest first. Only to a leader that has
    /// `CAP_AUDIT`. With `ended`, not those of a run that
    /// works.
    Audit {
        filter: crate::audit::AuditFilter,
        cursor: Option<crate::audit::Cursor>,
        limit: usize,
        #[serde(default)]
        ended: bool,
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
        conn.execute_batch(OUTBOX)?;
        crate::audit::migrate(conn)?;
        crate::recall::migrate(conn)
    }

    fn migrate(conn: &Connection) -> rusqlite::Result<()> {
        // A space file from before the outbox gets the empty table; the log
        // then fills it like on every other node.
        conn.execute_batch(OUTBOX)?;
        crate::audit::migrate(conn)?;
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

pub fn merge(into: &mut Value, patch: &Value) {
    if let (Some(o), Some(p)) = (into.as_object_mut(), patch.as_object()) {
        for (k, v) in p {
            o.insert(k.clone(), v.clone());
        }
    }
}

impl Cmd {
    /// The command with the fields of v0.1.7 too: each node applies it with
    /// its own code, also when it replays the log of an earlier leader.
    pub fn both_forms(mut self) -> Cmd {
        self.add_old_form();
        self
    }

    fn add_old_form(&mut self) {
        match self {
            Cmd::Put { kind, data, .. }
            | Cmd::Insert { kind, data, .. }
            | Cmd::Ensure { kind, data, .. } => crate::types::both(kind, data),
            Cmd::Patch { kind, patch, .. } | Cmd::Edit { kind, patch, .. } => {
                crate::types::both(kind, patch)
            }
            Cmd::RunCommit { patch, .. } | Cmd::RunStep { patch, .. } => {
                crate::types::both("run", patch)
            }
            Cmd::Batch { cmds, .. } => cmds.iter_mut().for_each(Cmd::add_old_form),
            _ => {}
        }
    }
}

/// [`merge`], for an object of `kind`: a patch may name single entries of a
/// list of repositories (`repos`) or PRs (`prs`). The object gets the form of
/// v0.1.7 too (see [`crate::types::both`]), and takes a patch in that form.
pub fn merge_obj(kind: &str, into: &mut Value, patch: &Value) {
    use crate::types::{LISTS, both, old_fields, upgrade};
    let mut patch = patch.clone();
    let old = |l| old_fields(kind, l);
    if LISTS.iter().all(|l| old(l).is_empty()) {
        return merge(into, &patch);
    }
    upgrade(kind, into);
    for (list, key) in [("repos", "name"), ("prs", "repo")] {
        let Some(set) = patch[list]["set"].as_array().cloned() else {
            continue;
        };
        let mut all = into[list].as_array().cloned().unwrap_or_default();
        crate::types::merge_set(&mut all, key, &set);
        patch[list] = Value::Array(all);
    }
    // The new form of a patch says it all; its old form is for older nodes.
    if let Some(p) = patch.as_object_mut() {
        for l in LISTS.iter().filter(|l| into[**l].is_array()) {
            if p.contains_key(*l) {
                old(l).iter().for_each(|f| drop(p.remove(*f)));
            }
        }
    }
    both(kind, into);
    if let Some(o) = into.as_object_mut() {
        for l in LISTS.iter().filter(|l| patch.get(**l).is_some()) {
            old(l).iter().for_each(|f| drop(o.remove(*f)));
        }
    }
    merge(into, &patch);
    upgrade(kind, into);
    both(kind, into);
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
        } => {
            // A whole object written from an older copy keeps the version of
            // the stored one: the version only goes up (see `Cmd::Edit`).
            let stored = get_raw(tx, kind, id)?
                .and_then(|o| o["version"].as_u64())
                .unwrap_or(0);
            if data.is_object() && stored > data["version"].as_u64().unwrap_or(0) {
                let mut data = data.clone();
                data["version"] = Value::from(stored);
                put(tx, kind, id, parent, *sort, &data, false)?
            } else {
                put(tx, kind, id, parent, *sort, data, false)?
            }
        }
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
            merge_obj(kind, &mut data, patch);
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
            effects,
        } => {
            let mut run = fenced(tx, id, *epoch)?;
            let mut patch = patch.clone();
            let mut seq = 0;
            if let (Some(step), Some(_)) = (step, step_id) {
                // The leader may have added a step since (the result of an
                // outside effect): this one goes after it.
                seq = next_step(&run, *sort);
                add_step(tx, id, step, seq)?;
                patch["step"] = Value::from(seq);
            }
            if let Some(state) = state {
                put(tx, "runstate", id, &None, 0, state, false)?;
            }
            merge_obj("run", &mut run, &patch);
            set_data(tx, "run", id, &run)?;
            for e in effects {
                enqueue(tx, e)?;
            }
            return Ok(Value::from(seq));
        }
        Cmd::Batch { cmds, effects } => {
            let mut out = Vec::with_capacity(cmds.len());
            for c in cmds {
                out.push(apply(tx, c)?);
            }
            for e in effects {
                enqueue(tx, e)?;
            }
            return Ok(Value::Array(out));
        }
        Cmd::Ensure {
            kind,
            id,
            parent,
            sort,
            data,
        } => {
            if get_raw(tx, kind, id)?.is_none() {
                put(tx, kind, id, parent, *sort, data, true)?;
                return Ok(Value::Bool(true));
            }
            return Ok(Value::Bool(false));
        }
        Cmd::Edit {
            kind,
            id,
            patch,
            version,
        } => {
            let Some(mut data) = get_raw(tx, kind, id)? else {
                return refuse(format!("no {kind} {id}"));
            };
            let now = data["version"].as_u64().unwrap_or(0);
            if let Some(v) = version
                && *v != now
            {
                return refuse(format!(
                    "{CHANGED}: {kind} {id} is at version {now}, not {v}"
                ));
            }
            merge_obj(kind, &mut data, patch);
            data["version"] = Value::from(now + 1);
            set_data(tx, kind, id, &data)?;
            return Ok(data);
        }
        Cmd::RunStep { id, step, patch } => {
            let Some(mut run) = get_raw(tx, "run", id)? else {
                return refuse(format!("no run {id}"));
            };
            let seq = next_step(&run, 0);
            add_step(tx, id, step, seq)?;
            let mut patch = patch.clone();
            patch["step"] = Value::from(seq);
            merge_obj("run", &mut run, &patch);
            set_data(tx, "run", id, &run)?;
            return Ok(Value::from(seq));
        }
        Cmd::OutboxDone { key, result, now } => {
            if outbox_row(tx, key)?["state"].as_str() == Some("done") {
                return refuse(format!("effect {key} {}", ALREADY_DONE));
            }
            tx.execute(
                "UPDATE outbox SET state = 'done', result = ?2, updated = ?3, last_error = NULL
                 WHERE key = ?1",
                params![key, result.to_string(), *now as i64],
            )?;
            // Done rows are kept a while to show what was done, then go.
            tx.execute(
                "DELETE FROM outbox WHERE state = 'done' AND updated < ?1",
                params![now.saturating_sub(OUTBOX_KEEP_MS) as i64],
            )?;
        }
        Cmd::OutboxFailed {
            key,
            error,
            now,
            next_try,
        } => {
            outbox_row(tx, key)?;
            let (state, next) = match next_try {
                Some(t) => ("to_do", *t),
                None => ("failed", 0),
            };
            tx.execute(
                "UPDATE outbox SET state = ?2, attempts = attempts + 1, next_try = ?3,
                 last_error = ?4, updated = ?5 WHERE key = ?1",
                params![key, state, next as i64, error, *now as i64],
            )?;
        }
        Cmd::OutboxRetry { key, now } => {
            let row = outbox_row(tx, key)?;
            if row["state"].as_str() != Some("failed") {
                return Ok(Value::Bool(false));
            }
            tx.execute(
                "UPDATE outbox SET state = 'to_do', attempts = 0, next_try = ?2, updated = ?2
                 WHERE key = ?1",
                params![key, *now as i64],
            )?;
            return Ok(Value::Bool(true));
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

/// The number of a new step of `run`: `want`, or the one after the run's
/// last step if that is taken.
fn next_step(run: &Value, want: i64) -> u64 {
    let last = run["step"].as_u64().unwrap_or(0);
    (want.max(0) as u64).max(last + 1)
}

fn add_step(tx: &Connection, run: &str, step: &Value, seq: u64) -> Result<(), Refuse> {
    let mut step = step.clone();
    let sid = format!("{run}-{seq:06}");
    step["id"] = Value::from(sid.as_str());
    step["seq"] = Value::from(seq);
    step["run"] = Value::from(run);
    put(
        tx,
        "step",
        &sid,
        &Some(run.into()),
        seq as i64,
        &step,
        false,
    )
}

/// Adds an effect to the outbox; a key that is there adds nothing.
fn enqueue(tx: &Connection, e: &NewEffect) -> Result<(), Refuse> {
    tx.execute(
        "INSERT INTO outbox (key, kind, target, payload, state, created, updated, next_try)
         VALUES (?1, ?2, ?3, ?4, 'to_do', ?5, ?5, ?5) ON CONFLICT (key) DO NOTHING",
        params![e.key, e.kind, e.target, e.payload.to_string(), e.now as i64],
    )?;
    Ok(())
}

fn outbox_row(tx: &Connection, key: &str) -> Result<Value, Refuse> {
    let mut st = tx.prepare_cached(&format!("SELECT {ROW_COLS} FROM outbox WHERE key = ?1"))?;
    let row = st.query_row(params![key], row_json).optional()?;
    match row {
        Some(r) => Ok(r),
        None => refuse(format!("no effect {key} in the outbox")),
    }
}

const ROW_COLS: &str = "n, key, kind, target, payload, state, attempts, next_try, last_error, result, created, updated";

fn row_json(r: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let parse = |s: Option<String>| {
        s.and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null)
    };
    Ok(serde_json::json!({
        "n": r.get::<_, i64>(0)?,
        "key": r.get::<_, String>(1)?,
        "kind": r.get::<_, String>(2)?,
        "target": r.get::<_, String>(3)?,
        "payload": parse(r.get(4)?),
        "state": r.get::<_, String>(5)?,
        "attempts": r.get::<_, i64>(6)?,
        "next_try": r.get::<_, i64>(7)?,
        "last_error": r.get::<_, Option<String>>(8)?,
        "result": parse(r.get(9)?),
        "created": r.get::<_, i64>(10)?,
        "updated": r.get::<_, i64>(11)?,
    }))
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
            tags,
            limit,
        } => crate::recall::query(
            conn,
            &crate::recall::Search {
                expr: expr.as_deref(),
                from: *from,
                to: *to,
                kinds: kinds.as_deref(),
                projects: projects.as_deref(),
                tags,
                limit: (*limit).clamp(1, 200),
            },
        ),
        Query::Get { kind, id } => Ok(get_raw(conn, kind, id)
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.0.into()))?
            .unwrap_or(Value::Null)),
        Query::List {
            kind,
            parent,
            after,
            after_id,
            limit,
            desc,
        } => {
            let order = if *desc { "DESC" } else { "ASC" };
            let cmp = if *desc { "<" } else { ">" };
            let sql = format!(
                "SELECT data FROM obj WHERE kind = ?1 AND (?2 IS NULL OR parent = ?2)
                 AND (?3 IS NULL OR sort {cmp} ?3 OR
                      (?5 IS NOT NULL AND sort = ?3 AND id {cmp} ?5))
                 ORDER BY sort {order}, id {order} LIMIT ?4"
            );
            let mut st = conn.prepare_cached(&sql)?;
            let rows = st.query_map(
                params![kind, parent, after, limit.unwrap_or(500), after_id],
                |r| r.get::<_, String>(0),
            )?;
            let mut out = Vec::new();
            for raw in rows {
                out.push(serde_json::from_str(&raw?).unwrap_or(Value::Null));
            }
            Ok(Value::Array(out))
        }
        Query::Outbox {
            due,
            state,
            key,
            limit,
        } => {
            let limit = limit.unwrap_or(200).clamp(1, 1000);
            let sql = match due {
                // The head of each target: its oldest effect still to do.
                // A failed effect does not hold up the ones after it.
                Some(_) => format!(
                    "SELECT {ROW_COLS} FROM outbox o WHERE state = 'to_do' AND next_try <= ?1
                     AND n = (SELECT min(n) FROM outbox p WHERE p.target = o.target
                              AND p.state = 'to_do')
                     ORDER BY n LIMIT ?4"
                ),
                None => format!(
                    "SELECT {ROW_COLS} FROM outbox WHERE (?2 IS NULL OR state = ?2)
                     AND (?3 IS NULL OR key = ?3) AND ?1 IS NULL ORDER BY n DESC LIMIT ?4"
                ),
            };
            let mut st = conn.prepare_cached(&sql)?;
            let rows = st.query_map(params![due.map(|d| d as i64), state, key, limit], row_json)?;
            Ok(Value::Array(rows.collect::<rusqlite::Result<_>>()?))
        }
        Query::Audit {
            filter,
            cursor,
            limit,
            ended,
        } => crate::audit::query(conn, filter, cursor.as_ref(), (*limit).min(1000), *ended),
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
        after_id: None,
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
