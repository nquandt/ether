//! What the routes of every feature share: the check of the person who asks,
//! the errors, where the requests of a feature run, the way to ask another
//! node, and who may read and change a project ([`projects`]) or a thread
//! ([`threads`]).
//!
//! This crate knows no feature and no provider of a sign-in.
//! `ether` makes the one [`Gate`] of a node, and the router of a feature gets
//! it with its state.

mod edit;
mod fail;
mod gate;
mod nodes;
pub mod projects;
mod rules;
pub mod threads;

pub use edit::save_edit;
pub use fail::{ARCHIVED, ChangedError, Fail, R, bad, changed, forbidden, not_found, writable};
pub use gate::{
    ForwardedFor, Gate, Groups, HasGate, Me, Recheck, SessionToken, SignIn, WrongGate,
    me_and_session, session_ended, session_id, session_of, session_over, session_token, visible_to,
};
pub use nodes::{Envelope, Head, MeshNodes, NodeRequest, Nodes, caps, send};
pub use rules::{Chosen, Rule, Runs, rule};
