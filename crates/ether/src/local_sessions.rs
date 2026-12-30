//! What `ether-local-sessions` needs from the runs: the model gateway and the
//! helpers.

use std::sync::{Arc, Weak};
use std::time::Duration;

use axum::extract::Request;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use ether_api::helpers::TAKE;
use ether_api::local::LocalModel;
use ether_core::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::parts::GatewayLimits;
use ether_data::types::{ActsAs, Backend, Run};
use ether_http::{Fail, Gate};
use ether_local_sessions::{Calls, Limits, LocalSessions, Tools, Used};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::app::App;
use ether_data::tool_types::Who;
use ether_helpers as helpers;
use ether_model_gateway as gateway;
use ether_recall::No;
use ether_run_tokens as run_tokens;
use ether_tools::registry;

/// The sessions of the node of `app`, with the Ether tools of the Assistant in a
/// sandbox.
pub fn new(
    app: &Weak<App>,
    core: &Arc<Core>,
    gate: &Arc<Gate>,
    limits: GatewayLimits,
) -> Arc<LocalSessions> {
    let runs = Arc::new(Runs(app.clone()));
    let tools = Tools {
        list: registry::core(Who::Assistant),
        rules: registry::rules(Who::Assistant).into(),
    };
    let limits = Limits {
        calls: limits.max_calls,
        request_bytes: limits.max_request_bytes,
    };
    LocalSessions::new(
        core.clone(),
        gate.clone(),
        runs.clone(),
        runs,
        tools,
        limits,
    )
}

/// The runs of this node. It is weak, because the [`App`] holds the sessions,
/// and they hold this.
pub struct Runs(pub Weak<App>);

impl Runs {
    fn app(&self) -> Result<Arc<App>, SpaceError> {
        let stops = || SpaceError::Unavailable("this node stops".into());
        self.0.upgrade().ok_or_else(stops)
    }
}

impl ether_local_sessions::Gateway for Runs {
    fn model(&self, be: &Backend, acts_as: &ActsAs, model: &str) -> Result<LocalModel, String> {
        let (api, route) = gateway::route_for(be, acts_as, model, None)?;
        Ok(LocalModel {
            backend: be.id.clone(),
            backend_name: be.name.clone(),
            model: model.into(),
            entry: ether_model_hosts::pi_models::entry(
                route.kind,
                route.provider.as_deref(),
                api,
                model,
                be.catalog_name(model),
            ),
            api: api.into(),
        })
    }

    fn open(&self, c: Calls<'_>) -> Result<(), String> {
        let app = self.app().map_err(|e| e.to_string())?;
        let (_, mut route) = gateway::route_for(c.backend, &c.run.acts_as, &c.run.model, c.secret)?;
        route.recall = Some(c.person.into());
        let mut limits = app.gateway_limits;
        limits.max_calls = c.most;
        let audit = run_tokens::RunAudit {
            core: app.core.clone(),
            space: c.run.space.clone(),
            run: c.run.id.clone(),
            calls: c.earlier.last().map_or(0, |e| e.seq),
        };
        run_tokens::open_run(c.token, route, limits, audit);
        run_tokens::meter(c.token).start(gateway::prices(c.backend), c.run.counted, c.earlier);
        Ok(())
    }

    fn call<'a>(
        &'a self,
        token: &'a str,
        mut req: Request,
        gone: BoxFuture<'a, ()>,
    ) -> BoxFuture<'a, Response> {
        Box::pin(async move {
            let app = match self.app() {
                Ok(app) => app,
                Err(e) => return Fail::from(e).into_response(),
            };
            let Ok(uri) = format!("/gw/{token}{}", req.uri()).parse::<Uri>() else {
                return StatusCode::NOT_FOUND.into_response();
            };
            *req.uri_mut() = uri;
            app.model_gateway
                .serve(run_tokens::Caller::Http, req, gone)
                .await
        })
    }

    fn used(&self, token: &str, run: &Run) -> Used {
        let b = run_tokens::meter(token).book(run.tokens, run.counted, None);
        Used {
            tokens: b.tokens,
            cents: b.cents,
            counted: b.counted,
        }
    }

    fn close<'a>(&'a self, token: &'a str) -> BoxFuture<'a, ()> {
        Box::pin(run_tokens::finish(token))
    }
}

/// A refusal of a helper tool as the terminal gets it.
fn refusal(no: No) -> Fail {
    let (status, _, why) = no.parts();
    Fail::new(status, "refused", why)
}

impl ether_local_sessions::Helpers for Runs {
    fn offer<'a>(&'a self, acts_as: &'a ActsAs) -> BoxFuture<'a, Res<Option<Tools>>> {
        Box::pin(async move {
            let app = self.app()?;
            let at_once = helpers::allowed(&app, None, acts_as).await?;
            Ok(at_once.ok().map(|n| Tools {
                list: helpers::local_tools(),
                rules: helpers::local_rules(n),
            }))
        })
    }

    fn wait<'a>(
        &'a self,
        run: &'a Run,
        call: &'a str,
        args: &'a Value,
        most: Duration,
    ) -> BoxFuture<'a, Result<String, Fail>> {
        Box::pin(async move {
            let app = self.app()?;
            let said = helpers::wait_here(&app, run, call, args, most).await;
            said.map_err(refusal)
        })
    }

    fn call<'a>(
        &'a self,
        run: &'a Run,
        call: &'a str,
        tool: &'a str,
        args: &'a Value,
    ) -> BoxFuture<'a, Result<String, Fail>> {
        Box::pin(async move {
            let app = self.app()?;
            let here = app.deployment_id.as_str();
            if tool == TAKE {
                let take = helpers::take_here(&app.helpers, here, run, call, args).await;
                return take.map(|t| json!(t).to_string()).map_err(refusal);
            }
            // The session has no saved files on the node: no state.
            let none = Some(Value::Null);
            let said = helpers::answer(&app.helpers, here, run, call, tool, args, none).await;
            said.map_err(refusal)
        })
    }

    fn ended<'a>(&'a self, run: &'a Run) -> BoxFuture<'a, Res<()>> {
        Box::pin(async move {
            let app = self.app()?;
            ether_runs::parent_ended(&app, &app.wake_runs, run).await
        })
    }
}
