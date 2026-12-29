//! The routes of the people on a port of this computer.

use std::sync::Arc;

use axum::Router;
use ether_core::Core;
use ether_git::hosts::GitHosts;
use ether_http::SignIn;
use ether_identity::Credentials;
use ether_people::testing::FakeLeaving;
use ether_people::{EntraGroups, People, routes};
use ether_sign_in::entra_sign_in::{Entra, EntraConfig, from_config};
use ether_testkit::{Client, TestCore, core_with, gate_of, serve_on};
use tokio::net::TcpListener;

/// A deployment that nobody claimed yet, with its routes under `/api/v1`.
pub struct Site {
    pub core: TestCore,
    pub people: Arc<People>,
    pub leaving: Arc<FakeLeaving>,
    /// The address of the web app: `http://127.0.0.1:<port>`.
    pub base: String,
}

impl Site {
    /// `name` is the name of its node: use one that no other test has.
    pub async fn new(name: &str) -> Site {
        Site::start(name, None, |_| ()).await
    }

    /// [`Site::new`] whose links have a different address than its port.
    pub async fn behind(name: &str, address: &str) -> Site {
        Site::start(name, None, |c| c.base_url = address.into()).await
    }

    /// The people of a company: they sign in with the Entra of `cfg`.
    pub async fn of_company(name: &str, cfg: &EntraConfig) -> Site {
        let entra = from_config(Some(cfg), &|_: &str| None);
        let entra = entra.expect("the settings of Entra");
        Site::start(name, entra, |_| ()).await
    }

    async fn start(name: &str, entra: Option<Arc<Entra>>, change: impl FnOnce(&mut Core)) -> Site {
        let port = TcpListener::bind("127.0.0.1:0").await.expect("a free port");
        let base = format!("http://{}", port.local_addr().expect("the port"));
        let core = core_with(name, |c| {
            c.base_url = base.clone();
            c.company = entra.is_some();
            change(c);
        })
        .await;
        let sign_in = match &entra {
            Some(entra) => SignIn::Company(Arc::new(EntraGroups {
                core: core.clone(),
                entra: entra.clone(),
            })),
            None => SignIn::Personal,
        };
        let gate = gate_of(&core, sign_in);
        let leaving = FakeLeaving::new(core.clone());
        let credentials = Credentials::new(
            core.clone(),
            GitHosts::default(),
            entra,
            Arc::default(),
            false,
        );
        let people = People::new(core.clone(), gate, credentials, leaving.clone());
        let (api, _) = routes().split_for_parts();
        let router = Router::new().nest("/api/v1", api.with_state(people.clone()));
        serve_on(port, router);
        Site {
            core,
            people,
            leaving,
            base,
        }
    }

    /// A browser with no session.
    pub fn client(&self) -> Client {
        Client::new(&format!("{}/api/v1", self.base))
    }
}
