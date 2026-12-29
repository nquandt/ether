//! What voice to text needs from the other nodes. This crate declares it;
//! `ether` has the way to the other nodes, and implements it.

use axum::http::Method;
use futures_util::future::BoxFuture;

/// The way to the other nodes of the deployment.
///
/// Each implementation keeps these promises. `testing::nodes_contract` checks
/// them, for the fake in the tests of this crate and for the one of `ether`.
///
/// - A node that is not there, or that does not answer, is no error: `can` is
///   false and `ask` gives `None`. Both give up after a time.
/// - A node that does not say [`CAP_SPEECH`](crate::CAP_SPEECH) gets no request.
pub trait Nodes: Send + Sync {
    /// Whether `node` answers and can run the engine. Text that is no ID of a
    /// node is false too.
    fn can<'a>(&'a self, node: &'a str) -> BoxFuture<'a, bool>;

    /// Runs one request of this crate on `node`, and gives the body of its
    /// answer, or `None` if the status is not 200.
    ///
    /// - `path` is as in the routes, with no `/api/v1`. `body` is JSON.
    /// - It runs as the person of `proof`, the session credential. `node`
    ///   checks it, as it checks a cookie.
    /// - It runs there, whoever leads the deployment space, with the mark
    ///   [`ForwardedFor`](ether_http::ForwardedFor). So that node does not send
    ///   it on, and does not save the setting.
    /// - Only a GET is sent again by itself. After `None`, another request may
    ///   have run.
    fn ask<'a>(
        &'a self,
        node: &'a str,
        method: Method,
        path: &'a str,
        body: Vec<u8>,
        proof: String,
    ) -> BoxFuture<'a, Option<Vec<u8>>>;
}
