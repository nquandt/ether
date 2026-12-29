//! What the routes of every feature share: the check of the person who asks,
//! and the errors.
//!
//! This crate knows no feature, no provider of a sign-in and no other node.
//! `ether` makes the one [`Gate`] of a node, and the router of a feature gets
//! it with its state.

mod edit;
mod fail;
mod gate;

pub use edit::save_edit;
pub use fail::{ARCHIVED, ChangedError, Fail, R, bad, changed, forbidden, not_found, writable};
pub use gate::{
    ForwardedFor, Gate, Groups, HasGate, Me, Recheck, SessionToken, SignIn, WrongGate,
    me_and_session, session_ended, session_id, session_of, session_over, session_token,
};
