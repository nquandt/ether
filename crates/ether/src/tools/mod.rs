//! How a run works with Ether: one registry of tools in the node.
//!
//! A run calls a tool on its own connection (`ether/<tool name>` with the
//! input as JSON); the gateway gives the call to [`serve`] with the run that
//! the connection belongs to. For each call the node reads again who the run
//! is and what that person or agent may see ([`access`]), so a person who
//! leaves a project loses it in the middle of a run. Then it finds the row in
//! the registry ([`registry`]), runs it ([`read`], [`act`]) or makes a card
//! that waits for the person ([`cards`]), and records the call.
//!
//! A tool that the run may not use and a tool that does not exist give the
//! same answer.

pub use ether_data::tool_types as types;
use std::time::Instant;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::app::{App, key_id, now_ms, sha256_hex};
use crate::spaces::SpaceError;

pub mod access;
pub mod act;
pub mod api;
pub mod cards;
pub mod read;
pub mod registry;

use access::Caller;
use registry::{CALL, PROPOSE, Row, SAVE, SEARCH};
use types::*;

/// Why a tool did not do it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum No {
    /// No such tool, or not for this run.
    Unknown,
    /// The run may not do it, or the input does not fit. The text says why.
    Refused(String),
    /// Ether cannot do it now.
    Error(String),
}

pub type Out<T> = Result<T, No>;

pub fn no(why: impl Into<String>) -> No {
    No::Refused(why.into())
}

impl From<SpaceError> for No {
    fn from(e: SpaceError) -> Self {
        match e {
            SpaceError::Refused(w) => No::Refused(w),
            SpaceError::Unavailable(w) => No::Error(w),
        }
    }
}

impl From<crate::api::Fail> for No {
    fn from(f: crate::api::Fail) -> Self {
        match f.parts() {
            (s, w) if s.is_server_error() => No::Error(w),
            (_, w) => No::Refused(w),
        }
    }
}

impl No {
    pub(crate) fn parts(self) -> (StatusCode, ToolResult, String) {
        match self {
            No::Unknown => (
                StatusCode::NOT_FOUND,
                ToolResult::Refused,
                "no such tool".into(),
            ),
            No::Refused(w) => (StatusCode::BAD_REQUEST, ToolResult::Refused, w),
            No::Error(w) => (StatusCode::SERVICE_UNAVAILABLE, ToolResult::Error, w),
        }
    }
}

/// The input of a tool as its type.
pub fn input<T: DeserializeOwned>(v: &Value) -> Out<T> {
    serde_json::from_value(v.clone()).map_err(|e| no(format!("the input does not fit: {e}")))
}

/// The answer of a write.
pub fn done(result: ToolResult, text: impl Into<String>, link: Option<String>) -> Value {
    json!(WriteOut {
        result,
        text: text.into(),
        link,
    })
}

/// The most bytes of an answer: more does not fit well in the context of a
/// model.
const MAX_ANSWER: usize = 60_000;

/// Runs one tool call of a run. `run` is the space and the ID of the run
/// that the connection belongs to, never something that the call says.
pub async fn serve(app: &App, run: Option<&(String, String)>, name: &str, body: &[u8]) -> Response {
    let Some((space, run)) = run else {
        return (StatusCode::NOT_FOUND, "no such tool").into_response();
    };
    match call(app, space, run, name, body).await {
        Ok(v) => {
            let text = match v {
                Value::String(s) => s,
                v => v.to_string(),
            };
            (StatusCode::OK, cut(text)).into_response()
        }
        Err(e) => {
            let (status, _, why) = e.parts();
            (status, why).into_response()
        }
    }
}

fn cut(mut s: String) -> String {
    if s.len() > MAX_ANSWER {
        let mut i = MAX_ANSWER;
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        s.truncate(i);
        s.push_str("\n… (cut: ask for less)");
    }
    s
}

async fn call(app: &App, space: &str, run: &str, name: &str, body: &[u8]) -> Out<Value> {
    let begun = Instant::now();
    let args: Value = match body.iter().all(u8::is_ascii_whitespace) {
        true => json!({}),
        false => serde_json::from_slice(body).map_err(|_| no("the input is not JSON"))?,
    };
    let caller = access::caller(app, space, run).await?;
    // A call through `ether_tool_call` is a call of the tool that it names.
    let (name, args) = match name {
        CALL => {
            let c: CallIn = input(&args)?;
            let row = registry::find(&c.name, caller.who);
            if let (Some(r), Some(v)) = (row, c.version)
                && r.version != v
            {
                let why = format!("{} has version {} now: search again", r.name, r.version);
                return Err(no(why));
            }
            let inner = if c.input.is_null() {
                json!({})
            } else {
                c.input
            };
            (c.name, inner)
        }
        _ => (name.to_string(), args),
    };
    // The keys of a JSON object are sorted, so the same input is the same
    // text, whatever the order was in the call.
    let sha = sha256_hex(&args.to_string());
    let row = registry::find(&name, caller.who).filter(|r| r.name != CALL);
    let key = key_id("tc", &[run, &name, &sha]);
    // A file can come back to an earlier content: the versions say what is
    // there already, not the first answer.
    let saves = row.is_some_and(|r| r.name == SAVE);
    if caller.refused.is_none()
        && !saves
        && row.is_some_and(|r| r.write)
        && let Some(first) = app.spaces.get::<ToolCall>(space, &key).await?
        && let Some(answer) = first.answer
    {
        let patch = json!({"again": first.again + 1});
        app.spaces.patch::<ToolCall>(space, &key, patch).await?;
        return cards::answer_now(app, &caller, &key, answer).await;
    }
    let out = match &caller.refused {
        Some(why) => Err(no(why.clone())),
        None => match row {
            Some(row) => go(app, &caller, row, &args, &key).await,
            None => Err(No::Unknown),
        },
    };
    let write = row.is_some_and(|r| r.write);
    let (result, reason) = match &out {
        Ok(v) if write && v["result"] == json!(ToolResult::Waiting) => (ToolResult::Waiting, None),
        Ok(_) => (ToolResult::Ok, None),
        Err(e) => {
            let (_, r, why) = e.clone().parts();
            (r, Some(why))
        }
    };
    let record = ToolCall {
        // One record for a write that worked; each other call has its own.
        id: match write && !saves && out.is_ok() {
            true => key,
            false => crate::app::new_id("tc"),
        },
        run: run.into(),
        thread: caller.run.thread.clone(),
        worker: caller.run.worker.clone(),
        agent: caller.agent_id(),
        person: caller.person.as_ref().map(|p| p.id.clone()),
        // The name of a tool that does not exist is text of the model.
        tool: name.chars().take(80).collect(),
        version: row.map_or(0, |r| r.version),
        input_sha256: sha,
        result,
        answer: out.as_ref().ok().filter(|_| write).cloned(),
        reason: reason.map(|r| r.chars().take(300).collect()),
        again: 0,
        ms: begun.elapsed().as_millis() as u64,
        created: now_ms(),
    };
    app.spaces.put(space, &record).await?;
    out
}

async fn go(app: &App, c: &Caller, row: &'static Row, args: &Value, key: &str) -> Out<Value> {
    if row.name == SEARCH {
        let i: SearchIn = input(args)?;
        return Ok(json!(registry::search(&i.words, c.who)));
    }
    if row.name == PROPOSE {
        return cards::propose(app, c, args).await;
    }
    if row.name == SAVE {
        return crate::files::save(app, c, args).await;
    }
    if !row.write {
        return read::run(app, c, row.name, args).await;
    }
    let plan = act::plan(app, c, row.name, args).await?;
    if row.confirm || (c.who != registry::Who::Project && !plan.private) {
        return cards::wait(app, c, row, plan, key).await;
    }
    let did = act::run(app, &c.actor()?, &plan.action, key).await?;
    // The folded line in the thread: what was made, with a link.
    act::say(app, &c.run.space, &c.run.thread, key, &did).await?;
    Ok(done(ToolResult::Ok, did.text, Some(did.link)))
}

/// What a step of a run says about a tool call.
pub fn title(name: &str, args: &Value, done: bool) -> Option<String> {
    let of = |k: &str| {
        let s = args[k].as_str().unwrap_or_default();
        let s: String = s.chars().take(60).collect();
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let (now, was, what) = match name {
        CALL => return title(args["name"].as_str()?, &args["input"], done),
        SEARCH => ("Looking for a tool", "Looked for a tool", of("words")),
        PROPOSE => (
            "Showing the next steps",
            "Showed the next steps",
            String::new(),
        ),
        SAVE => {
            let name = args["name"].as_str().filter(|n| !n.trim().is_empty());
            let name = name.or(args["path"].as_str()).unwrap_or_default();
            let name: String = match name.is_empty() {
                true => String::new(),
                false => crate::files::clean_name(name),
            };
            (
                "Saving the file",
                "Saved the file",
                name.chars().take(60).collect(),
            )
        }
        crate::helpers::START => ("Starting a helper", "Started a helper", of("title")),
        crate::helpers::WAIT => ("Waiting for a helper", "Waited for a helper", String::new()),
        crate::helpers::MESSAGE => ("Writing to a helper", "Wrote to a helper", String::new()),
        crate::helpers::TAKE => (
            "Taking the change of a helper",
            "Took the change of a helper",
            String::new(),
        ),
        crate::helpers::STOP => ("Stopping a helper", "Stopped a helper", String::new()),
        "ether_project_list" => (
            "Looking at the projects",
            "Looked at the projects",
            String::new(),
        ),
        "ether_project_read" => ("Reading the project", "Read the project", of("project")),
        "ether_project_create" => (
            "Asking to make a project",
            "Asked to make a project",
            of("name"),
        ),
        "ether_project_archive" => (
            "Asking to archive a project",
            "Asked to archive a project",
            of("project"),
        ),
        "ether_work_list" => (
            "Looking at the work items",
            "Looked at the work items",
            of("project"),
        ),
        "ether_work_read" => ("Reading work item", "Read work item", of("item")),
        "ether_work_create" => ("Adding a work item", "Added a work item", of("title")),
        "ether_work_comment" => ("Commenting on", "Commented on", of("item")),
        "ether_thread_list" => (
            "Looking at the threads",
            "Looked at the threads",
            of("project"),
        ),
        "ether_thread_read" | "recall_read_thread" => {
            ("Reading a thread", "Read a thread", String::new())
        }
        "ether_run_status" => (
            "Looking how a thread goes",
            "Looked how a thread goes",
            String::new(),
        ),
        "ether_recall_search" | "recall_search" => (
            "Searching the history for",
            "Searched the history for",
            of("q"),
        ),
        "ether_handover" => (
            "Asking to hand over work to",
            "Asked to hand over work to",
            of("project"),
        ),
        "ether_schedule_list" => (
            "Looking at the schedules",
            "Looked at the schedules",
            of("project"),
        ),
        "ether_schedule_create" => (
            "Asking to add a schedule",
            "Asked to add a schedule",
            of("name"),
        ),
        "ether_schedule_delete" => (
            "Asking to delete a schedule",
            "Asked to delete a schedule",
            String::new(),
        ),
        "ether_trigger_list" => (
            "Looking at the triggers",
            "Looked at the triggers",
            of("project"),
        ),
        "ether_trigger_create" => (
            "Asking to add a trigger",
            "Asked to add a trigger",
            of("name"),
        ),
        "ether_trigger_delete" => (
            "Asking to delete a trigger",
            "Asked to delete a trigger",
            String::new(),
        ),
        "ether_deployment_read" => (
            "Looking at this Ether",
            "Looked at this Ether",
            String::new(),
        ),
        _ => return None,
    };
    let verb = if done { was } else { now };
    Some(format!("{verb} {what}").trim_end().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_tool_has_words_for_its_step() {
        for r in registry::ROWS.iter().filter(|r| r.name != CALL) {
            assert!(title(r.name, &json!({}), true).is_some(), "{}", r.name);
        }
        let inner = json!({"name": "ether_work_read", "input": {"item": "BIL-3"}});
        assert_eq!(title(CALL, &inner, true).unwrap(), "Read work item BIL-3");
        assert_eq!(title("bash", &json!({}), true), None);
    }

    #[test]
    fn a_long_answer_is_cut_at_a_character() {
        let s = cut("é".repeat(MAX_ANSWER));
        assert!(s.len() < MAX_ANSWER + 60);
        assert!(s.ends_with("ask for less)"));
        assert_eq!(cut("short".into()), "short");
    }
}
