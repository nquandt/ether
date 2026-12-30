//! The tests of the operations of a deployment, as one program. They start no
//! node: the router has a `Core` of `ether-testkit`, and the sandboxes and the
//! updater are fakes. A renewal, a move of the store and an update need whole
//! nodes: they are in `crates/ether-e2e/tests` (`certs`, `storage`, `updates`,
//! `system`, `reach`).

mod federation;
mod owner;

use std::sync::{Arc, Mutex};

use axum::Router;
use ether_bucket::{Bucket, Location};
use ether_http::{Fail, Groups, Recheck, SignIn};
use ether_lease::MemStore;
use ether_operations::testing::FakeSandboxes;
use ether_operations::updates::ServiceKind;
use ether_operations::{Operations, Parts, Updater, issuer, issuer_documents, routes};
use ether_testkit::{Client, Someone, TestCore, core_with, gate, gate_of, person};
use ether_trust::ManualWall;
use futures_util::future::BoxFuture;
use tokio::sync::Notify;

/// When the certificates of the test nodes start (seconds).
const T0: u64 = 1_800_000_000;

/// What a node gives the routes, an owner and a member.
struct World {
    core: TestCore,
    ops: Arc<Operations>,
    referee: Bucket,
    wall: ManualWall,
    sandboxes: Arc<FakeSandboxes>,
    /// The updater was woken.
    woken: Arc<Notify>,
    /// The times of the checks that the updater was asked for.
    checks: Arc<Mutex<Vec<u64>>>,
    router: Router,
    ana: Someone,
    ben: Someone,
}

/// The company still has each person in its groups.
struct InTheGroups;

impl Recheck for InTheGroups {
    fn recheck<'a>(&'a self, _: &'a str, _: u64) -> BoxFuture<'a, Result<Groups, Fail>> {
        Box::pin(async { Ok(Groups::In) })
    }
}

impl World {
    async fn new(name: &str) -> World {
        World::at(name, "http://127.0.0.1", false).await
    }

    /// `base` is the address of the deployment.
    async fn at(name: &str, base: &str, company: bool) -> World {
        let core = core_with(name, |c| {
            c.base_url = base.into();
            c.company = company;
        })
        .await;
        let gate = match company {
            true => gate_of(&core, SignIn::Company(Arc::new(InTheGroups))),
            false => gate(&core),
        };
        let issuer =
            issuer::Issuer::load(&core.data_dir, base, &core.deployment_id, &core.node_id).unwrap();
        let referee = Bucket::Memory(MemStore::new());
        let wall = ManualWall::new(T0);
        let sandboxes = Arc::new(FakeSandboxes::default());
        let (woken, checks) = (Arc::new(Notify::new()), Arc::<Mutex<Vec<u64>>>::default());
        let asked = checks.clone();
        let at = Location::Folder(core.data_dir.join("referee"));
        let ops = Operations::new(
            core.clone(),
            gate,
            Parts {
                locations: (at.clone(), at),
                referee: Arc::new(Mutex::new(referee.clone())),
                issuer: Arc::new(issuer),
                wall: Arc::new(wall.clone()),
                sandboxes: sandboxes.clone(),
                updater: Updater {
                    wake: woken.clone(),
                    check: Box::new(move |now| {
                        asked.lock().unwrap().push(now);
                        Box::pin(async {})
                    }),
                },
                service: ServiceKind::WebAndGateway,
                slots: 2,
            },
        );
        let api = routes().with_state(ops.clone()).split_for_parts().0;
        World {
            router: Router::new()
                .nest("/api/v1", api)
                .merge(issuer_documents().with_state(ops.clone())),
            ana: person(&core, "Ana", true).await,
            ben: person(&core, "Ben", false).await,
            core,
            ops,
            referee,
            wall,
            sandboxes,
            woken,
            checks,
        }
    }

    fn client(&self, who: &Someone) -> Client {
        Client::direct(self.router.clone()).signed_in(who)
    }
}

/// The path of a route of the API.
fn api(path: &str) -> String {
    format!("/api/v1{path}")
}
