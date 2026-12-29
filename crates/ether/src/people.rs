//! What a removal of a person needs of the other features (see
//! [`ether_people::Leaving`]).

use std::sync::{Arc, Weak};

use ether_core::spaces::{Res, SpaceError};
use ether_people::Leaving;
use futures_util::future::BoxFuture;

use crate::app::App;

/// The [`Leaving`] of a node. The app holds it, so it holds the app only
/// weakly.
pub struct Leavers(pub Weak<App>);

impl Leavers {
    /// The app is gone only while the node stops: a removal then goes on at
    /// the next start.
    fn app(&self) -> Res<Arc<App>> {
        let stops = || SpaceError::Unavailable("this node stops".into());
        self.0.upgrade().ok_or_else(stops)
    }
}

impl Leaving for Leavers {
    fn forget_model_sign_in(&self, person: &str) {
        if let Ok(app) = self.app() {
            app.models.sign_ins.cancel(person);
            app.model_hosts.copilot.forget(person);
        }
    }

    fn stop_run<'a>(&'a self, space: &'a str, run: &'a str) -> BoxFuture<'a, Res<()>> {
        Box::pin(async move {
            let app = self.app()?;
            ether_runs::request_stop(&app, &app.wake_runs, space, run).await
        })
    }

    fn close_join_request<'a>(
        &'a self,
        space: &'a str,
        project: &'a str,
        person: &'a str,
    ) -> BoxFuture<'a, Res<()>> {
        Box::pin(async move {
            crate::directory::close(&self.app()?.core, space, project, person, false).await
        })
    }
}
