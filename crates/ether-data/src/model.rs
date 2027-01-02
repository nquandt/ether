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
    /// Adds agent tags or replaces a person's tags, comparing and changing
    /// them in one transaction. Other detail fields and events share it.
    ThreadTags {
        id: String,
        expected: Vec<String>,
        tags: Vec<String>,
        editor: ThreadTagEditor,
        at: u64,
        event_id: String,
        patch: Value,
        events: Vec<Value>,
    },
    /// Moves a root project thread and its helper tree to another project in
    /// this space. Checks and every change happen in this transaction.
    ThreadMove {
        id: String,
        to: String,
        person: String,
        at: u64,
        event_id: String,
    },
    /// A compare used at the start of a run, in the same transaction as the
    /// run write, so a stale read cannot start a run in the old project.
    CheckThreadProject {
        id: String,
        project: Option<String>,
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
/// A run was built from the project of a thread before it moved.
pub const THREAD_MOVED: &str = "the thread moved to another project";

/// How the tag update was made.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case")]
pub enum ThreadTagEditor {
    Person {
        person: String,
        /// Tags the person explicitly added relative to the form they opened.
        #[serde(default)]
        added: Vec<String>,
    },
    Agent {
        run: String,
        worker: String,
    },
}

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
    /// The current reasons and affected counts for moving a thread.
    ThreadMove {
        id: String,
        to: String,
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

#[derive(Debug)]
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
        Cmd::ThreadTags { .. } => return update_thread_tags(tx, cmd),
        Cmd::ThreadMove {
            id,
            to,
            person,
            at,
            event_id,
        } => {
            return move_thread(tx, id, to, person, *at, event_id);
        }
        Cmd::CheckThreadProject { id, project } => {
            let Some(thread) = get_raw(tx, "thread", id)? else {
                return refuse("the thread changed; reload it before starting a run");
            };
            if thread["project"].as_str() != project.as_deref() {
                return refuse(format!("{THREAD_MOVED}; reload it before starting a run"));
            }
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

fn has_thread_tag(tags: &[String], wanted: &str) -> bool {
    let wanted = wanted.to_lowercase();
    tags.iter().any(|tag| tag.to_lowercase() == wanted)
}

fn update_thread_tags(tx: &Connection, cmd: &Cmd) -> Result<Out, Refuse> {
    let Cmd::ThreadTags {
        id,
        expected,
        tags: wanted,
        editor,
        at,
        event_id,
        patch,
        events,
    } = cmd
    else {
        unreachable!("update_thread_tags is called for a ThreadTags command")
    };
    let Some(mut thread) = get_raw(tx, "thread", id)? else {
        return refuse(format!("no thread {id}"));
    };
    let old: Vec<String> = serde_json::from_value(thread["tags"].clone()).unwrap_or_default();
    if old.as_slice() != expected.as_slice() {
        return Ok(serde_json::json!({"state": "changed"}));
    }
    let mut tag_event = None;
    let added: Vec<String>;
    let mut removed = Vec::new();
    match editor {
        ThreadTagEditor::Agent { run, worker } => {
            let new: Vec<String> = wanted
                .iter()
                .filter(|tag| !has_thread_tag(&old, tag))
                .cloned()
                .collect();
            if new.is_empty() {
                return Ok(serde_json::json!({"state": "unchanged"}));
            }
            let rejected: Vec<String> =
                serde_json::from_value(thread["rejected_agent_tags"].clone()).unwrap_or_default();
            if let Some(tag) = new.iter().find(|tag| has_thread_tag(&rejected, tag)) {
                return Ok(serde_json::json!({
                    "state": "refused",
                    "reason": format!("A person removed the tag '{tag}'; ask them to add it back if it fits.")
                }));
            }
            let current_agent: Vec<String> =
                serde_json::from_value(thread["agent_tags"].clone()).unwrap_or_default();
            let current_agent: Vec<String> = current_agent
                .into_iter()
                .filter(|tag| has_thread_tag(&old, tag))
                .collect();
            if current_agent.len() + new.len() > 3 {
                return Ok(serde_json::json!({
                    "state": "refused",
                    "reason": "This thread already has three agent-added tags; ask the person to add any more.",
                }));
            }
            if old.len() + new.len() > 20 {
                return Ok(serde_json::json!({
                    "state": "refused",
                    "reason": "This thread already has 20 tags; ask the person to remove one before adding another.",
                }));
            }
            let mut all = old.clone();
            all.extend(new.iter().cloned());
            let mut agent_tags = current_agent;
            agent_tags.extend(new.iter().cloned());
            thread["tags"] = serde_json::json!(all);
            thread["agent_tags"] = serde_json::json!(agent_tags);
            added = new;
            tag_event = Some(serde_json::json!({
                "id": event_id,
                "thread": id,
                "who": "",
                "at": at,
                "field": "tags",
                "run": run,
                "worker": worker,
                "added": added,
                "removed": [],
            }));
        }
        ThreadTagEditor::Person {
            person,
            added: person_added,
        } => {
            let old_agent: Vec<String> =
                serde_json::from_value(thread["agent_tags"].clone()).unwrap_or_default();
            let agent_tags: Vec<String> = old_agent
                .iter()
                .filter(|tag| has_thread_tag(wanted, tag) && !has_thread_tag(person_added, tag))
                .cloned()
                .collect();
            let rejected: Vec<String> =
                serde_json::from_value(thread["rejected_agent_tags"].clone()).unwrap_or_default();
            let mut rejected: Vec<String> = rejected
                .into_iter()
                .filter(|tag| !has_thread_tag(wanted, tag))
                .collect();
            for tag in old
                .iter()
                .filter(|tag| !has_thread_tag(wanted, tag) && has_thread_tag(&old_agent, tag))
            {
                if !has_thread_tag(&rejected, tag) {
                    rejected.push(tag.clone());
                }
            }
            if rejected.len() > 20 {
                rejected.drain(..rejected.len() - 20);
            }
            added = wanted
                .iter()
                .filter(|tag| !has_thread_tag(&old, tag))
                .cloned()
                .collect();
            removed = old
                .iter()
                .filter(|tag| !has_thread_tag(wanted, tag))
                .cloned()
                .collect();
            if !added.is_empty() || !removed.is_empty() {
                tag_event = Some(serde_json::json!({
                    "id": event_id,
                    "thread": id,
                    "who": person,
                    "at": at,
                    "field": "tags",
                    "added": added,
                    "removed": removed,
                }));
            }
            thread["tags"] = serde_json::json!(wanted);
            thread["agent_tags"] = serde_json::json!(agent_tags);
            thread["rejected_agent_tags"] = serde_json::json!(rejected);
        }
    }
    merge_obj("thread", &mut thread, patch);
    set_data(tx, "thread", id, &thread)?;
    for event in events {
        let event_id = event["id"].as_str().unwrap_or_default();
        let at = event["at"].as_u64().unwrap_or_default();
        put(
            tx,
            "threadevent",
            event_id,
            &Some(id.into()),
            at as i64,
            event,
            true,
        )?;
    }
    if let Some(event) = tag_event {
        put(
            tx,
            "threadevent",
            event_id,
            &Some(id.into()),
            *at as i64,
            &event,
            true,
        )?;
    }
    let state = match editor {
        ThreadTagEditor::Agent { .. } if !added.is_empty() => "added",
        ThreadTagEditor::Agent { .. } => "unchanged",
        ThreadTagEditor::Person { .. } => "saved",
    };
    Ok(serde_json::json!({"state": state, "added": added, "removed": removed}))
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

/// The thread and its subagents at any depth, those of an imported thread
/// too.
fn thread_move_rows(conn: &Connection, id: &str) -> rusqlite::Result<Vec<(String, Value)>> {
    let mut statement = conn.prepare(
        "WITH RECURSIVE tree(id) AS (
             SELECT ?1
             UNION
             SELECT child.id FROM obj child JOIN tree parent
               ON parent.id IN (json_extract(child.data, '$.helper.parent'),
                                json_extract(child.data, '$.imported.parent'))
              WHERE child.kind = 'thread'
         )
         SELECT obj.id, obj.data FROM obj JOIN tree USING (id)
          WHERE obj.kind = 'thread' ORDER BY obj.id",
    )?;
    statement
        .query_map([id], |row| {
            let id: String = row.get(0)?;
            let data: String = row.get(1)?;
            Ok((id, serde_json::from_str(&data).unwrap_or(Value::Null)))
        })?
        .collect()
}

struct ThreadMovePlan {
    from: Option<String>,
    threads: Vec<(String, Value)>,
    runs: Vec<(String, Value)>,
    kept: Vec<(String, Value)>,
    reasons: Vec<String>,
}

fn thread_move_plan_inner(
    conn: &Connection,
    id: &str,
    to: &str,
) -> rusqlite::Result<ThreadMovePlan> {
    let threads = thread_move_rows(conn, id)?;
    let root = threads.iter().find(|(thread_id, _)| thread_id == id);
    let mut reasons = Vec::new();
    let mut reason = |text: &str| {
        if !reasons.iter().any(|existing| existing == text) {
            reasons.push(text.to_string());
        }
    };
    let from = root.and_then(|(_, data)| data["project"].as_str().map(str::to_string));
    if let Some((_, thread)) = root {
        if thread["helper"].is_object() || thread["imported"]["parent"].is_string() {
            reason("Only a root session can move; move its parent instead.");
        }
        if thread["quick"].as_bool() == Some(true) {
            reason("Keep a quick chat in place; it cannot move.");
        }
        if from.is_none() {
            reason("Only a session in a project can move.");
        }
        if from.as_deref() == Some(to) {
            reason("Choose a different project.");
        }
    } else {
        reason("This thread no longer exists; reload it.");
    }
    let source = from
        .as_deref()
        .map(|project| get_raw(conn, "project", project))
        .transpose()
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.0.into()))?
        .flatten();
    let target = get_raw(conn, "project", to)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.0.into()))?;
    if source.is_none() || target.is_none() {
        reason("Choose a project that you can read.");
    }
    if source
        .as_ref()
        .is_some_and(|project| !project["archived"].is_null())
        || target
            .as_ref()
            .is_some_and(|project| !project["archived"].is_null())
    {
        reason("Unarchive both projects before moving this thread.");
    }
    for (_, thread) in &threads {
        if thread["local"]["open"].as_bool() == Some(true)
            || thread["local"]["working"].as_bool() == Some(true)
        {
            reason("End the local session before moving this thread.");
        }
        if thread["work_item"].is_string() {
            reason("Remove this thread from its work item before moving it.");
        }
        if !thread["source"].is_null() {
            reason("A thread started by an issue or pull request must stay in its project.");
        }
        if thread["prs"]
            .as_array()
            .is_some_and(|prs| prs.iter().any(|pr| pr["state"].as_str() == Some("open")))
            || thread["pr"]["state"].as_str() == Some("open")
        {
            reason("Close or merge the open pull request before moving this thread.");
        }
    }
    let runs = rows_of_threads(conn, "run", &threads)?;
    for (_, run) in &runs {
        if let Some("queued" | "running" | "needs_input" | "paused") = run["state"].as_str() {
            reason("Wait for every run and subagent to finish before moving this thread.");
        }
    }
    // Only the newest run of the root says what waits now: an older run keeps
    // the marks that it ended with, and the changes of a subagent are its
    // parent's.
    let newest = root
        .and_then(|(_, thread)| thread["run"].as_str())
        .and_then(|newest| runs.iter().find(|(run, _)| run == newest));
    if let Some((_, run)) = newest {
        let any = |is: &dyn Fn(&Value) -> bool| {
            run["repos"]
                .as_array()
                .is_some_and(|repos| repos.iter().any(is))
        };
        let waits = |repo: &Value| {
            repo["kept"].as_bool() == Some(true) || repo["unpushed"].as_bool() == Some(true)
        };
        if run["kept"].is_object() || any(&waits) {
            reason(
                "This session has changes that are not pushed. Open a pull request for them, or let the agent remove them, before moving this thread.",
            );
        }
        if any(&|repo| repo["pr"]["state"].as_str() == Some("open")) {
            reason("Close or merge the open pull request before moving this thread.");
        }
    }
    let opens: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM outbox WHERE kind = ?1 AND state = 'to_do'
            AND json_extract(payload, '$.thread') IN (SELECT value FROM json_each(?2)))",
        params![crate::effects::OPEN_PR, ids_json(&threads)],
        |row| row.get(0),
    )?;
    if opens {
        reason("A pull request of this thread opens just now. Try again in a moment.");
    }
    let kept = rows_of_threads(conn, "kept", &threads)?;
    Ok(ThreadMovePlan {
        from,
        threads,
        runs,
        kept,
        reasons,
    })
}

/// The rows of a kind whose `thread` is one of these, with one scan.
fn rows_of_threads(
    conn: &Connection,
    kind: &str,
    threads: &[(String, Value)],
) -> rusqlite::Result<Vec<(String, Value)>> {
    let mut statement = conn.prepare(
        "SELECT id, data FROM obj WHERE kind = ?1
            AND json_extract(data, '$.thread') IN (SELECT value FROM json_each(?2)) ORDER BY id",
    )?;
    statement
        .query_map(params![kind, ids_json(threads)], |row| {
            let id: String = row.get(0)?;
            let data: String = row.get(1)?;
            Ok((id, serde_json::from_str(&data).unwrap_or(Value::Null)))
        })?
        .collect()
}

fn ids_json(rows: &[(String, Value)]) -> String {
    Value::from(rows.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>()).to_string()
}

fn thread_move_plan(conn: &Connection, id: &str, to: &str) -> rusqlite::Result<Value> {
    let plan = thread_move_plan_inner(conn, id, to)?;
    Ok(serde_json::json!({
        "from": plan.from,
        "to": to,
        "threads": plan.threads.iter().map(|(id, _)| id).collect::<Vec<_>>(),
        "subagents": plan.threads.len().saturating_sub(1),
        "runs": plan.runs.iter().map(|(id, _)| id).collect::<Vec<_>>(),
        "sandboxes": plan.kept.iter().map(|(id, _)| id).collect::<Vec<_>>(),
        "reasons": plan.reasons,
    }))
}

fn move_thread(
    tx: &Connection,
    id: &str,
    to: &str,
    person: &str,
    at: u64,
    event_id: &str,
) -> Result<Value, Refuse> {
    let plan = thread_move_plan_inner(tx, id, to)?;
    if !plan.reasons.is_empty() {
        return Ok(serde_json::json!({"moved": false, "reasons": plan.reasons}));
    }
    let from = plan.from.as_deref().expect("validated source project");
    let target = get_raw(tx, "project", to)?.expect("validated target project");
    let agent_works = |agent: &str| {
        get_raw(tx, "agent", agent)
            .ok()
            .flatten()
            .is_some_and(|agent| {
                agent["projects"]
                    .as_array()
                    .is_some_and(|projects| projects.iter().any(|p| p.as_str() == Some(to)))
            })
    };
    for (thread_id, mut thread) in plan.threads.iter().cloned() {
        thread["project"] = Value::String(to.to_string());
        if thread["agent"]
            .as_str()
            .is_some_and(|agent| !agent_works(agent))
        {
            thread["agent"] = Value::Null;
        }
        tx.execute(
            "UPDATE obj SET data = ?2 WHERE kind = 'thread' AND id = ?1",
            params![thread_id, thread.to_string()],
        )?;
    }
    let run_ids: Vec<String> = plan.runs.iter().map(|(id, _)| id.clone()).collect();
    for (run_id, mut run) in plan.runs.iter().cloned() {
        run["project"] = Value::String(to.to_string());
        run["number"] = Value::Null;
        tx.execute(
            "UPDATE obj SET data = ?2, parent = ?3 WHERE kind = 'run' AND id = ?1",
            params![run_id, run.to_string(), to],
        )?;
    }
    for (inbox_id, mut inbox) in rows_of_threads(tx, "inbox", &plan.threads)? {
        inbox["project"] = Value::String(to.to_string());
        set_data(tx, "inbox", &inbox_id, &inbox)?;
    }
    // A pull request that failed to open can start again later: what it says
    // then goes to the people of the new project.
    tx.execute(
        "UPDATE outbox SET payload = json_set(payload, '$.project', ?3)
          WHERE kind = ?1 AND state != 'done'
            AND json_extract(payload, '$.thread') IN (SELECT value FROM json_each(?2))",
        params![crate::effects::OPEN_PR, ids_json(&plan.threads), to],
    )?;
    for (sandbox, _) in &plan.kept {
        tx.execute("DELETE FROM obj WHERE kind = 'kept' AND id = ?1", [sandbox])?;
    }
    // These records derive their project from their parent thread or run.
    // Rewriting them fires the recall triggers in this same transaction.
    for (thread_id, _) in &plan.threads {
        tx.execute(
            "UPDATE obj SET data = data WHERE kind = 'message' AND parent = ?1",
            [thread_id],
        )?;
    }
    for run_id in &run_ids {
        tx.execute(
            "UPDATE obj SET data = data WHERE kind = 'step' AND parent = ?1",
            [run_id],
        )?;
    }
    let event = serde_json::json!({
        "id": event_id,
        "thread": id,
        "who": person,
        "at": at,
        "field": "project",
        "added": [to],
        "removed": [from],
    });
    put(
        tx,
        "threadevent",
        event_id,
        &Some(id.to_string()),
        at as i64,
        &event,
        true,
    )?;
    Ok(serde_json::json!({
        "moved": true,
        "reasons": [],
        "threads": plan.threads.iter().map(|(id, _)| id).collect::<Vec<_>>(),
        "sandboxes": plan.kept.iter().map(|(id, _)| id).collect::<Vec<_>>(),
        "project": target,
    }))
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
        Query::ThreadMove { id, to } => thread_move_plan(conn, id, to),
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

    fn object(c: &Connection, kind: &str, id: &str) -> Value {
        get_raw(c, kind, id)
            .unwrap_or_else(|_| panic!("could not read {kind} {id}"))
            .unwrap_or_else(|| panic!("missing {kind} {id}"))
    }

    fn put_object(c: &Connection, kind: &str, id: &str, parent: Option<&str>, data: Value) {
        put(c, kind, id, &parent.map(str::to_string), 1, &data, false).unwrap();
    }

    fn move_cmd(id: &str) -> Cmd {
        Cmd::ThreadMove {
            id: id.into(),
            to: "p-new".into(),
            person: "person-1".into(),
            at: 20,
            event_id: "move-event".into(),
        }
    }

    fn move_projects(c: &Connection) {
        put_object(
            c,
            "project",
            "p-old",
            None,
            serde_json::json!({"id":"p-old", "members":["person-1"], "repos":[]}),
        );
        put_object(
            c,
            "project",
            "p-new",
            None,
            serde_json::json!({"id":"p-new", "members":["person-2"], "repos":[]}),
        );
    }

    fn apply(c: &mut Connection, cmd: &Cmd) -> Out {
        let tx = c.transaction().unwrap();
        let result = Model::apply(&tx, cmd).unwrap();
        tx.commit().unwrap();
        result
    }

    #[test]
    fn thread_move_updates_the_tree_runs_inbox_kept_sandbox_and_recall_atomically() {
        let mut c = db();
        move_projects(&c);
        put_object(
            &c,
            "agent",
            "ag-old",
            None,
            serde_json::json!({"id":"ag-old", "projects":["p-old"]}),
        );
        let root = serde_json::json!({
            "id":"root", "space":"default", "project":"p-old", "title":"Moved session title",
            "created_by":"person-1", "worker":"Agent", "state":"done", "run":"run-root",
            "updated":77, "agent":"ag-old", "helper":null, "quick":false, "source":null, "work_item":null
        });
        let child = serde_json::json!({
            "id":"child", "space":"default", "project":"p-old", "title":"Child",
            "created_by":"person-1", "worker":"Agent", "state":"done", "updated":78,
            "helper":{"parent":"root", "parent_run":"run-root"}, "quick":false
        });
        let grandchild = serde_json::json!({
            "id":"grandchild", "space":"default", "project":"p-old", "title":"Grandchild",
            "created_by":"person-1", "worker":"Agent", "state":"done", "updated":79,
            "helper":{"parent":"child", "parent_run":"run-child"}, "quick":false
        });
        put_object(&c, "thread", "root", None, root);
        put_object(&c, "thread", "child", None, child);
        put_object(&c, "thread", "grandchild", None, grandchild);
        for (run_id, thread, number) in [
            ("run-root", "root", 3),
            ("run-child", "child", 4),
            ("run-grandchild", "grandchild", 5),
        ] {
            put_object(
                &c,
                "run",
                run_id,
                Some("p-old"),
                serde_json::json!({
                    "id":run_id,"thread":thread,"project":"p-old","state":"done","number":number,
                    "spent_cents":41,"tokens":99,"worker":"Agent","acts_as":{"kind":"agent","agent":"ag-old"},
                    "repos":[],"started":1,"updated":2,"kept":null
                }),
            );
        }
        put_object(
            &c,
            "runcount",
            "p-old",
            None,
            serde_json::json!({"id":"p-old","next":6}),
        );
        put_object(
            &c,
            "runcount",
            "p-new",
            None,
            serde_json::json!({"id":"p-new","next":10}),
        );
        put_object(
            &c,
            "message",
            "msg-root",
            Some("root"),
            serde_json::json!({
                "id":"msg-root","thread":"root","body":"movedmessageword","created":3,"author_name":"Ana"
            }),
        );
        put_object(
            &c,
            "step",
            "step-root",
            Some("run-root"),
            serde_json::json!({
                "id":"step-root","run":"run-root","kind":"question","title":"movedquestionword","created":4
            }),
        );
        put_object(
            &c,
            "inbox",
            "inbox-root",
            None,
            serde_json::json!({
                "id":"inbox-root","thread":"root","project":"p-old","title":"Question"
            }),
        );
        put_object(
            &c,
            "kept",
            "sandbox-child",
            Some("child"),
            serde_json::json!({
                "id":"sandbox-child","thread":"child","project":"p-old","origin":"run-child"
            }),
        );

        let preview = query(
            &c,
            &Query::ThreadMove {
                id: "root".into(),
                to: "p-new".into(),
            },
            0,
        )
        .unwrap();
        assert_eq!(preview["reasons"], serde_json::json!([]));
        assert_eq!(preview["subagents"], 2);
        let moved = apply(&mut c, &move_cmd("root"));
        assert_eq!(moved["moved"], true);
        assert_eq!(moved["sandboxes"], serde_json::json!(["sandbox-child"]));
        for id in ["root", "child", "grandchild"] {
            let thread = object(&c, "thread", id);
            assert_eq!(thread["project"], "p-new");
            assert_eq!(
                thread["updated"],
                if id == "root" {
                    77
                } else if id == "child" {
                    78
                } else {
                    79
                }
            );
            assert!(thread["agent"].is_null());
        }
        for id in ["run-root", "run-child", "run-grandchild"] {
            let run = object(&c, "run", id);
            assert_eq!(run["project"], "p-new");
            assert!(run["number"].is_null());
            assert_eq!(
                (run["spent_cents"].as_i64(), run["tokens"].as_u64()),
                (Some(41), Some(99))
            );
            assert_eq!(run["worker"], "Agent");
            assert_eq!(run["acts_as"]["agent"], "ag-old");
            let parent: String = c
                .query_row(
                    "SELECT parent FROM obj WHERE kind='run' AND id=?1",
                    [id],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(parent, "p-new");
        }
        assert_eq!(object(&c, "inbox", "inbox-root")["project"], "p-new");
        assert!(get_raw(&c, "kept", "sandbox-child").unwrap().is_none());
        assert_eq!(object(&c, "runcount", "p-old")["next"], 6);
        assert_eq!(object(&c, "runcount", "p-new")["next"], 10);
        let event = object(&c, "threadevent", "move-event");
        assert_eq!(event["field"], "project");
        assert_eq!(event["who"], "person-1");
        assert_eq!(event["removed"], serde_json::json!(["p-old"]));
        assert_eq!(event["added"], serde_json::json!(["p-new"]));

        let search = |project: &str, word: &str| {
            query(
                &c,
                &Query::Search {
                    expr: crate::recall::match_expr(word),
                    from: None,
                    to: None,
                    kinds: None,
                    projects: Some(vec![project.into()]),
                    tags: Vec::new(),
                    limit: 20,
                },
                0,
            )
            .unwrap()
        };
        assert_eq!(
            search("p-old", "movedmessageword")
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            search("p-old", "movedquestionword")
                .as_array()
                .unwrap()
                .len(),
            0
        );
        assert_eq!(
            search("p-new", "movedmessageword")
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            search("p-new", "movedquestionword")
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_run_start_and_thread_move_cannot_cross() {
        let mut c = db();
        move_projects(&c);
        put_object(
            &c,
            "thread",
            "root",
            None,
            serde_json::json!({"id":"root","project":"p-old","quick":false,"helper":null}),
        );
        apply(&mut c, &move_cmd("root"));
        let stale_start = Cmd::Batch {
            cmds: vec![
                Cmd::CheckThreadProject {
                    id: "root".into(),
                    project: Some("p-old".into()),
                },
                Cmd::Insert {
                    kind: "run".into(),
                    id: "stale-run".into(),
                    parent: Some("p-old".into()),
                    sort: 1,
                    data: serde_json::json!({"id":"stale-run","thread":"root","project":"p-old","state":"queued"}),
                },
            ],
            effects: Vec::new(),
        };
        let tx = c.transaction().unwrap();
        assert!(Model::apply(&tx, &stale_start).is_err());
        drop(tx);
        assert!(get_raw(&c, "run", "stale-run").unwrap().is_none());
        assert_eq!(object(&c, "thread", "root")["project"], "p-new");

        let mut c = db();
        move_projects(&c);
        put_object(
            &c,
            "thread",
            "root",
            None,
            serde_json::json!({"id":"root","project":"p-old","quick":false,"helper":null}),
        );
        apply(
            &mut c,
            &Cmd::Batch {
                cmds: vec![
                    Cmd::CheckThreadProject {
                        id: "root".into(),
                        project: Some("p-old".into()),
                    },
                    Cmd::Insert {
                        kind: "run".into(),
                        id: "run-first".into(),
                        parent: Some("p-old".into()),
                        sort: 1,
                        data: serde_json::json!({"id":"run-first","thread":"root","project":"p-old","state":"queued"}),
                    },
                ],
                effects: Vec::new(),
            },
        );
        let blocked = apply(&mut c, &move_cmd("root"));
        assert_eq!(blocked["moved"], false);
        assert!(
            blocked["reasons"][0]
                .as_str()
                .unwrap()
                .contains("every run and subagent")
        );
        assert_eq!(object(&c, "run", "run-first")["project"], "p-old");
    }

    #[test]
    fn marks_of_an_older_run_do_not_hold_a_thread() {
        let mut c = db();
        move_projects(&c);
        put_object(
            &c,
            "thread",
            "root",
            None,
            serde_json::json!({"id":"root","project":"p-old","run":"run-2","quick":false,
                "prs":[{"state":"merged"}]}),
        );
        for (id, kept, pr) in [
            ("run-1", serde_json::json!({"reason":null}), "open"),
            ("run-2", Value::Null, "merged"),
        ] {
            put_object(
                &c,
                "run",
                id,
                Some("p-old"),
                serde_json::json!({"id":id,"thread":"root","project":"p-old","state":"done",
                    "kept":kept,"repos":[{"kept":!kept.is_null(),"pr":{"state":pr}}]}),
            );
        }
        assert_eq!(apply(&mut c, &move_cmd("root"))["moved"], true);
    }

    #[test]
    fn a_pull_request_that_still_has_to_open_holds_the_thread() {
        let mut c = db();
        move_projects(&c);
        put_object(
            &c,
            "thread",
            "root",
            None,
            serde_json::json!({"id":"root","project":"p-old","quick":false}),
        );
        let row = |c: &Connection, state: &str| {
            c.execute("DELETE FROM outbox", []).unwrap();
            c.execute(
                "INSERT INTO outbox (key, kind, target, payload, state, created, updated)
                 VALUES ('k', 'open_pr', 't', '{\"thread\":\"root\",\"project\":\"p-old\"}', ?1, 1, 1)",
                [state],
            )
            .unwrap();
        };
        row(&c, "to_do");
        let held = apply(&mut c, &move_cmd("root"));
        assert_eq!(held["moved"], false);
        assert!(
            held["reasons"][0]
                .as_str()
                .unwrap()
                .contains("opens just now")
        );
        // One that failed does not hold it, and a later try is of the new project.
        row(&c, "failed");
        assert_eq!(apply(&mut c, &move_cmd("root"))["moved"], true);
        let project: String = c
            .query_row(
                "SELECT json_extract(payload, '$.project') FROM outbox",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(project, "p-new");
    }

    #[test]
    fn the_subagents_of_an_imported_thread_move_with_it() {
        let mut c = db();
        move_projects(&c);
        for (id, parent) in [
            ("root", Value::Null),
            ("sub", "root".into()),
            ("sub-2", "sub".into()),
        ] {
            put_object(
                &c,
                "thread",
                id,
                None,
                serde_json::json!({"id":id,"project":"p-old","quick":false,
                    "imported":{"kind":"Claude Code","source":id,"parent":parent}}),
            );
        }
        assert_eq!(apply(&mut c, &move_cmd("root"))["moved"], true);
        for id in ["root", "sub", "sub-2"] {
            assert_eq!(object(&c, "thread", id)["project"], "p-new");
        }
    }

    #[test]
    fn a_local_session_or_open_pull_request_in_a_nested_subagent_refuses_the_move() {
        for (field, child_patch, expected) in [
            (
                "local",
                serde_json::json!({"local":{"open":true}}),
                "End the local session",
            ),
            (
                "pull request",
                serde_json::json!({"prs":[{"state":"open"}]}),
                "Close or merge the open pull request",
            ),
        ] {
            let mut c = db();
            move_projects(&c);
            put_object(
                &c,
                "thread",
                "root",
                None,
                serde_json::json!({"id":"root","project":"p-old","helper":null,"quick":false}),
            );
            put_object(
                &c,
                "thread",
                "child",
                None,
                serde_json::json!({
                    "id":"child","project":"p-old","helper":{"parent":"root","parent_run":"run-root"},"quick":false
                }),
            );
            put_object(
                &c,
                "thread",
                "grandchild",
                None,
                serde_json::json!({
                    "id":"grandchild","project":"p-old","helper":{"parent":"child","parent_run":"run-child"},"quick":false
                }),
            );
            let child = object(&c, "thread", "child");
            let mut child = child;
            merge(&mut child, &child_patch);
            set_data(&c, "thread", "child", &child).unwrap();
            let preview = query(
                &c,
                &Query::ThreadMove {
                    id: "root".into(),
                    to: "p-new".into(),
                },
                0,
            )
            .unwrap();
            assert!(
                preview["reasons"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|reason| reason.as_str().unwrap().contains(expected)),
                "{field}: {preview}"
            );
            assert_eq!(apply(&mut c, &move_cmd("root"))["moved"], false);
            assert_eq!(object(&c, "thread", "grandchild")["project"], "p-old");
        }
    }

    #[test]
    fn thread_move_refuses_every_unsafe_state_without_writing() {
        let cases = [
            (
                "subagent",
                serde_json::json!({"helper":{"parent":"elsewhere"}}),
                Value::Null,
                None,
                None,
                "Only a root session",
            ),
            (
                "quick",
                serde_json::json!({"quick":true}),
                Value::Null,
                None,
                None,
                "quick chat",
            ),
            (
                "personal",
                serde_json::json!({"project":null}),
                Value::Null,
                None,
                None,
                "Only a session in a project",
            ),
            (
                "same",
                serde_json::json!({"project":"p-new"}),
                Value::Null,
                None,
                None,
                "different project",
            ),
            (
                "local",
                serde_json::json!({"local":{"open":true}}),
                Value::Null,
                None,
                None,
                "End the local session",
            ),
            (
                "work",
                serde_json::json!({"work_item":"work-1"}),
                Value::Null,
                None,
                None,
                "work item",
            ),
            (
                "source",
                serde_json::json!({"source":{"kind":"issue"}}),
                Value::Null,
                None,
                None,
                "issue or pull request",
            ),
            (
                "thread-pr",
                serde_json::json!({"prs":[{"state":"open"}]}),
                Value::Null,
                None,
                None,
                "open pull request",
            ),
            (
                "queued",
                Value::Null,
                serde_json::json!({"state":"queued"}),
                None,
                None,
                "every run and subagent",
            ),
            (
                "running",
                Value::Null,
                serde_json::json!({"state":"running"}),
                None,
                None,
                "every run and subagent",
            ),
            (
                "waiting",
                Value::Null,
                serde_json::json!({"state":"needs_input"}),
                None,
                None,
                "every run and subagent",
            ),
            (
                "paused",
                Value::Null,
                serde_json::json!({"state":"paused"}),
                None,
                None,
                "every run and subagent",
            ),
            (
                "run-pr",
                serde_json::json!({"run":"run"}),
                serde_json::json!({"state":"done","repos":[{"pr":{"state":"open"}}]}),
                None,
                None,
                "open pull request",
            ),
            (
                "kept",
                serde_json::json!({"run":"run"}),
                serde_json::json!({"state":"done","kept":{"reason":null}}),
                None,
                None,
                "not pushed",
            ),
            (
                "unpushed",
                serde_json::json!({"run":"run"}),
                serde_json::json!({"state":"stopped","repos":[{"unpushed":true}]}),
                None,
                None,
                "not pushed",
            ),
            (
                "imported-subagent",
                serde_json::json!({"imported":{"parent":"elsewhere"}}),
                Value::Null,
                None,
                None,
                "Only a root session",
            ),
            (
                "source-archived",
                Value::Null,
                Value::Null,
                Some(true),
                None,
                "Unarchive both projects",
            ),
            (
                "target-archived",
                Value::Null,
                Value::Null,
                None,
                Some(true),
                "Unarchive both projects",
            ),
        ];
        for (name, thread_patch, run_patch, archive_old, archive_new, expected) in cases {
            let mut c = db();
            move_projects(&c);
            if archive_old == Some(true) {
                set_data(&c, "project", "p-old", &serde_json::json!({"id":"p-old","members":["person-1"],"repos":[],"archived":1})).unwrap();
            }
            if archive_new == Some(true) {
                set_data(&c, "project", "p-new", &serde_json::json!({"id":"p-new","members":["person-2"],"repos":[],"archived":1})).unwrap();
            }
            let mut thread = serde_json::json!({"id":"root","project":"p-old","title":"T","quick":false,"helper":null,"local":null,"work_item":null,"source":null,"prs":[]});
            merge(&mut thread, &thread_patch);
            put_object(&c, "thread", "root", None, thread);
            if !run_patch.is_null() {
                let mut run = serde_json::json!({"id":"run","thread":"root","project":"p-old","state":"done","kept":null,"repos":[]});
                merge(&mut run, &run_patch);
                put_object(&c, "run", "run", Some("p-old"), run);
            }
            let preview = query(
                &c,
                &Query::ThreadMove {
                    id: "root".into(),
                    to: "p-new".into(),
                },
                0,
            )
            .unwrap();
            assert!(
                preview["reasons"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r.as_str().unwrap().contains(expected)),
                "{name}: {preview}"
            );
            let result = apply(&mut c, &move_cmd("root"));
            assert_eq!(result["moved"], false, "{name}: {result}");
            assert_eq!(
                object(&c, "thread", "root")["project"],
                if name == "personal" {
                    Value::Null
                } else if name == "same" {
                    "p-new".into()
                } else {
                    "p-old".into()
                }
            );
            assert!(get_raw(&c, "threadevent", "move-event").unwrap().is_none());
        }
    }

    #[test]
    fn thread_tags_are_atomic_and_a_removed_agent_tag_stays_rejected() {
        let mut c = db();
        apply(
            &mut c,
            &Cmd::Put {
                kind: "thread".into(),
                id: "th1".into(),
                parent: Some("space".into()),
                sort: 1,
                data: serde_json::json!({"id": "th1", "tags": []}),
            },
        );
        let agent =
            |expected: Vec<String>, tags: Vec<String>, at: u64, event_id: &str| Cmd::ThreadTags {
                id: "th1".into(),
                expected,
                tags,
                editor: ThreadTagEditor::Agent {
                    run: "run1".into(),
                    worker: "Rook".into(),
                },
                at,
                event_id: event_id.into(),
                patch: Value::Null,
                events: Vec::new(),
            };
        assert_eq!(
            apply(&mut c, &agent(vec![], vec!["Home".into()], 2, "ev1"))["state"],
            "added"
        );
        let saved = object(&c, "thread", "th1");
        assert_eq!(saved["tags"], serde_json::json!(["Home"]));
        assert_eq!(saved["agent_tags"], serde_json::json!(["Home"]));
        let event = object(&c, "threadevent", "ev1");
        assert_eq!(event["worker"], "Rook");
        assert_eq!(event["run"], "run1");

        let person = Cmd::ThreadTags {
            id: "th1".into(),
            expected: vec!["Home".into()],
            tags: vec![],
            editor: ThreadTagEditor::Person {
                person: "p1".into(),
                added: vec![],
            },
            at: 3,
            event_id: "ev2".into(),
            patch: Value::Null,
            events: Vec::new(),
        };
        apply(&mut c, &person);
        let saved = object(&c, "thread", "th1");
        assert_eq!(saved["tags"], serde_json::json!([]));
        assert_eq!(saved["agent_tags"], serde_json::json!([]));
        assert_eq!(saved["rejected_agent_tags"], serde_json::json!(["Home"]));
        assert_eq!(
            apply(&mut c, &agent(vec![], vec!["Home".into()], 4, "ev3"))["state"],
            "refused"
        );

        let person_adds_back = Cmd::ThreadTags {
            id: "th1".into(),
            expected: vec![],
            tags: vec!["Home".into()],
            editor: ThreadTagEditor::Person {
                person: "p1".into(),
                added: vec!["Home".into()],
            },
            at: 5,
            event_id: "ev4".into(),
            patch: Value::Null,
            events: Vec::new(),
        };
        apply(&mut c, &person_adds_back);
        assert_eq!(
            apply(
                &mut c,
                &agent(vec!["Home".into()], vec!["Home".into()], 6, "ev5")
            )["state"],
            "unchanged"
        );
        let saved = object(&c, "thread", "th1");
        assert_eq!(saved["agent_tags"], serde_json::json!([]));
        assert_eq!(saved["rejected_agent_tags"], serde_json::json!([]));
        assert_eq!(
            apply(&mut c, &agent(vec![], vec!["Other".into()], 7, "ev6"))["state"],
            "changed"
        );
    }

    #[test]
    fn removed_agent_tag_history_keeps_only_the_newest_twenty() {
        let mut c = db();
        let tags: Vec<String> = (0..21).map(|i| format!("tag-{i}")).collect();
        apply(
            &mut c,
            &Cmd::Put {
                kind: "thread".into(),
                id: "th2".into(),
                parent: Some("space".into()),
                sort: 1,
                data: serde_json::json!({"id": "th2", "tags": tags, "agent_tags": tags}),
            },
        );
        apply(
            &mut c,
            &Cmd::ThreadTags {
                id: "th2".into(),
                expected: (0..21).map(|i| format!("tag-{i}")).collect(),
                tags: Vec::new(),
                editor: ThreadTagEditor::Person {
                    person: "p1".into(),
                    added: Vec::new(),
                },
                at: 2,
                event_id: "ev-history".into(),
                patch: Value::Null,
                events: Vec::new(),
            },
        );
        let thread = object(&c, "thread", "th2");
        let rejected: Vec<String> =
            serde_json::from_value(thread["rejected_agent_tags"].clone()).unwrap();
        assert_eq!(rejected.len(), 20);
        assert_eq!(rejected.first().map(String::as_str), Some("tag-1"));
        assert_eq!(rejected.last().map(String::as_str), Some("tag-20"));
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
