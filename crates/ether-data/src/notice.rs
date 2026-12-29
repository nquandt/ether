//! The notices: news for a person about a thread that make no Inbox item. That
//! is "the agent finished", a question in a local session (`ether chat`), and a
//! command that gives no output for a long time.
//!
//! A [`Notice`] is a small object in the space. What ends the turn, or asks the
//! question, writes it in the same write: a run or a local session. The leader
//! reads it, sends it to the devices of the person, and deletes it
//! (`ether-notifications`). They share only this object, so it is here.

use serde::{Deserialize, Serialize};

use crate::obj;
use crate::types::{Run, Thread};
use crate::util::key_id;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub id: String,
    pub thread: String,
    /// Who gets it.
    pub person: String,
    pub at: u64,
    pub about: About,
}
obj!(Notice, "notice", parent: thread, sort: at);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum About {
    /// The agent finished a turn. Only for a device that wants it.
    Finished {
        /// None: the turn was in a local session.
        run: Option<String>,
    },
    /// The agent of a local session asks.
    Asks { question: String },
    /// A command of the run gives no output for a long time.
    Quiet { run: String, call: String },
}

impl Notice {
    /// The notice for the end of a run: only for the person whose own
    /// message started it.
    pub fn of_run(run: &Run, at: u64) -> Option<Notice> {
        let person = run.starter.clone().filter(|_| run.helper.is_none())?;
        Some(Notice {
            id: key_id("nt", &[&run.id, "finished"]),
            thread: run.thread.clone(),
            person,
            at,
            about: About::Finished {
                run: Some(run.id.clone()),
            },
        })
    }

    /// The notice for the command of the tool call `call`, which gives no
    /// output.
    pub fn of_quiet(run: &Run, person: String, call: &str, at: u64) -> Notice {
        Notice {
            id: key_id("nt", &[&run.id, "quiet", call]),
            thread: run.thread.clone(),
            person,
            at,
            about: About::Quiet {
                run: run.id.clone(),
                call: call.into(),
            },
        }
    }

    /// The notice for the question `question` of a local session.
    pub fn of_question(thread: &Thread, question: &str, at: u64) -> Notice {
        Notice {
            id: key_id("nt", &[&thread.id, "asks", question]),
            thread: thread.id.clone(),
            person: thread.created_by.clone(),
            at,
            about: About::Asks {
                question: question.into(),
            },
        }
    }

    /// The notice for the end of the turn `turn` of a local session.
    pub fn of_local_turn(thread: &Thread, turn: &str, at: u64) -> Notice {
        Notice {
            id: key_id("nt", &[&thread.id, "finished", turn]),
            thread: thread.id.clone(),
            person: thread.created_by.clone(),
            at,
            about: About::Finished { run: None },
        }
    }
}
