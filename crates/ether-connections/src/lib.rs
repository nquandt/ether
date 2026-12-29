//! How a person or an owner connects a Git host, and how they remove the
//! connection.
//!
//! - A token, a GitHub App that exists, or Azure DevOps with Microsoft Entra:
//!   `api.rs`, with the list of the connections and their repositories.
//! - A person signs in to GitHub with the deployment's GitHub App:
//!   `sign_in.rs`.
//! - An owner makes that GitHub App with one click: `github_app.rs`.
//!
//! A connection is a [`GitConn`](ether_data::types::GitConn) in the deployment
//! space. Which one a run uses, and its token, is in `ether-identity`: many
//! features need that, and none of them needs this crate.
//!
//! `ether` makes one [`Connections`] and gives it to the router of [`routes`].

mod api;
mod github_app;
mod sign_in;

use std::sync::Arc;

use axum::extract::State;
use ether_http::{Gate, HasGate, Rule, Runs};
use ether_identity::Credentials;
use utoipa_axum::router::OpenApiRouter;

/// The state of the routes.
pub struct Connections {
    gate: Arc<Gate>,
    creds: Arc<Credentials>,
}

type S = State<Arc<Connections>>;

impl Connections {
    /// `gate` is the one of the node.
    pub fn new(gate: Arc<Gate>, creds: Arc<Credentials>) -> Arc<Connections> {
        Arc::new(Connections { gate, creds })
    }
}

impl HasGate for Connections {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

/// Where the requests run.
pub const FORWARD: &[Rule] = &[
    // The return addresses are of this node's base URL, and the way back needs
    // the cookie.
    Rule {
        paths: &["/git/github-app/**"],
        runs: Runs::Here,
    },
    Rule {
        paths: &["/git/**"],
        runs: Runs::Leader { cap: None },
    },
];

/// The routes, with their part of the API document.
pub fn routes() -> OpenApiRouter<Arc<Connections>> {
    api::routes().merge(github_app::routes())
}
