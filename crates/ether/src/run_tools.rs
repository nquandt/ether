//! The Ether tools as the model gateway calls them.

use std::sync::Weak;

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use ether_model_gateway::RunTools;
use futures_util::future::BoxFuture;

use crate::app::App;

/// The tools of this node. It is weak, because the [`App`] holds the gateway,
/// and the gateway holds this.
pub struct Tools(pub Weak<App>);

impl RunTools for Tools {
    fn serve<'a>(
        &'a self,
        run: Option<&'a (String, String)>,
        name: &'a str,
        input: &'a [u8],
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            match self.0.upgrade() {
                Some(app) => crate::tools::serve(&app, run, name, input).await,
                None => (StatusCode::SERVICE_UNAVAILABLE, "this node stops").into_response(),
            }
        })
    }
}
