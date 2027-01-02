//! What the tests here share: Ana (the owner), Ben and Cy, the agent Rook, and
//! the projects that a test makes.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::http::StatusCode;
use ether_data::model::{DEFAULT_SPACE as TEAM, DEPLOYMENT};
use ether_data::types::*;
use ether_testkit::{Client, TestCore, core, gate, person};
use ether_threads::testing::FakeTerminals;
use ether_threads::{
    MovedSandboxDestroyer, RefusedHostStatus, RefusedHostStatusProvider, Threads, routes,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

#[derive(Default)]
pub struct RefusedHosts {
    pub calls: std::sync::Mutex<Vec<Vec<String>>>,
    pub ineligible: std::sync::Mutex<Vec<String>>,
    pub fail: AtomicBool,
}

impl RefusedHostStatusProvider for RefusedHosts {
    fn status<'a>(
        &'a self,
        hosts: &'a [String],
        _project: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<RefusedHostStatus>, ether_http::Fail>> + Send + 'a>>
    {
        Box::pin(async move {
            self.calls.lock().unwrap().push(hosts.to_vec());
            if self.fail.load(Ordering::SeqCst) {
                return Err(ether_http::bad("settings are unavailable"));
            }
            let ineligible = self.ineligible.lock().unwrap();
            Ok(hosts
                .iter()
                .map(|host| {
                    let eligible = !ineligible.contains(host);
                    RefusedHostStatus {
                        locked: false,
                        open: false,
                        eligible,
                        can_allow: eligible,
                        preset: None,
                    }
                })
                .collect())
        })
    }
}

#[derive(Default)]
pub struct MovedSandboxes {
    pub destroyed: std::sync::Mutex<Vec<String>>,
}

impl MovedSandboxDestroyer for MovedSandboxes {
    fn destroy<'a>(&'a self, id: &'a str) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move { self.destroyed.lock().unwrap().push(id.to_string()) })
    }
}

pub struct World {
    pub core: TestCore,
    pub terminals: Arc<FakeTerminals>,
    pub refused_hosts: Arc<RefusedHosts>,
    pub moved_sandboxes: Arc<MovedSandboxes>,
    pub wake_runs: Arc<Notify>,
    pub wake_outbox: Arc<Notify>,
    pub ana: Client,
    pub ben: Client,
    pub cy: Client,
    pub ana_id: String,
    pub ben_id: String,
    pub cy_id: String,
    pub ana_space: String,
    /// The agent, which works in each project that a test makes.
    pub rook: String,
}

pub async fn world(name: &str) -> World {
    world_on(core(name).await).await
}

pub async fn world_on(core: TestCore) -> World {
    let ana = person(&core, "Ana", true).await;
    let ben = person(&core, "Ben", false).await;
    let cy = person(&core, "Cy", false).await;
    // Invited people opt a node in to hold their personal spaces.
    for p in [&ben, &cy] {
        let here = json!({"space_nodes": [core.node_id]});
        let sp = &core.spaces;
        sp.patch::<Person>(DEPLOYMENT, &p.id, here).await.unwrap();
    }
    let model: Backend = serde_json::from_value(json!({
        "id": "be-echo", "name": "Echo", "kind": "echo", "base_url": null,
        "models": ["echo"], "default_model": "echo", "provider": null, "person": null,
        "account": null, "has_secret": false, "created": 1,
    }))
    .unwrap();
    core.spaces.put(DEPLOYMENT, &model).await.unwrap();
    let terminals = Arc::new(FakeTerminals::default());
    let refused_hosts = Arc::new(RefusedHosts::default());
    let moved_sandboxes = Arc::new(MovedSandboxes::default());
    let (wake_runs, wake_outbox) = (Arc::<Notify>::default(), Arc::<Notify>::default());
    let state = Threads::new(
        core.clone(),
        gate(&core),
        terminals.clone(),
        refused_hosts.clone(),
        moved_sandboxes.clone(),
        wake_runs.clone(),
        wake_outbox.clone(),
    );
    let router = routes().with_state(state).split_for_parts().0;
    let w = World {
        ana: Client::direct(router.clone()).signed_in(&ana),
        ben: Client::direct(router.clone()).signed_in(&ben),
        cy: Client::direct(router).signed_in(&cy),
        ana_id: ana.id.clone(),
        ben_id: ben.id.clone(),
        cy_id: cy.id.clone(),
        ana_space: ana.space.clone(),
        rook: "ag-rook".into(),
        core,
        terminals,
        refused_hosts,
        moved_sandboxes,
        wake_runs,
        wake_outbox,
    };
    w.agent("Rook").await;
    w
}

impl World {
    /// An agent that works in no project yet: `ag-<name>`.
    pub async fn agent(&self, name: &str) -> String {
        let id = format!("ag-{}", name.to_lowercase());
        let agent: Agent = serde_json::from_value(json!({
            "id": id, "space": TEAM, "name": name, "persona": "", "backend": "be-echo",
            "model": "echo", "projects": [], "budget_cents": 500, "spent_cents": 0,
            "month": "2027-01", "stopped": false, "created": 1,
        }))
        .unwrap();
        self.core.spaces.put(TEAM, &agent).await.unwrap();
        id
    }

    /// `agent` works in these projects and in no other.
    pub async fn assign(&self, agent: &str, projects: &[&str]) {
        let all = json!({"projects": projects});
        let sp = &self.core.spaces;
        sp.patch::<Agent>(TEAM, agent, all).await.unwrap();
    }

    /// A project of Ana and `members`: `pr-<name>`. Rook is its agent, and has
    /// only this one project then.
    pub async fn project(&self, name: &str, members: &[&str]) -> String {
        let id = format!("pr-{}", name.to_lowercase());
        let mut all = vec![self.ana_id.as_str()];
        all.extend(members);
        let project: Project = serde_json::from_value(json!({
            "id": id, "space": TEAM, "name": name, "key": name[..3].to_uppercase(),
            "repos": [{"host": "github", "name": format!("acme/{name}"), "default_branch": "main"}],
            "acts_as": {"kind": "agent", "agent": self.rook}, "members": all,
            "next_item": 1, "created": 1,
        }))
        .unwrap();
        self.core.spaces.put(TEAM, &project).await.unwrap();
        self.assign(&self.rook, &[&id]).await;
        id
    }

    pub async fn members(&self, project: &str, members: &[&str]) {
        let all = json!({"members": members});
        let sp = &self.core.spaces;
        sp.patch::<Project>(TEAM, project, all).await.unwrap();
    }

    pub async fn archive(&self, project: &str) {
        let at = json!({"archived": 5});
        let sp = &self.core.spaces;
        sp.patch::<Project>(TEAM, project, at).await.unwrap();
    }

    /// Ends the newest run of a thread, so that the next message starts one.
    pub async fn end_run(&self, view: &Value, spent_cents: i64) {
        let sp = &self.core.spaces;
        let run = json!({"state": "done", "spent_cents": spent_cents});
        let id = s(&view["run"]["id"]);
        sp.patch::<Run>(TEAM, &id, run).await.unwrap();
        let id = s(&view["thread"]["id"]);
        let thread = json!({"state": "done"});
        sp.patch::<Thread>(TEAM, &id, thread).await.unwrap();
    }

    pub async fn messages(&self, space: &str, thread: &str) -> Vec<String> {
        let all = self.core.spaces.first::<Message>(space, Some(thread)).await;
        all.unwrap().into_iter().map(|m| m.body).collect()
    }

    /// Ana's thread in `project`, or in her own space: its path and its view.
    pub async fn thread(&mut self, project: Option<&str>, text: &str) -> (String, Value) {
        let b = json!({"text": text, "project": project});
        let v = self.ana.ok("POST", "/threads", Some(b)).await;
        let t = &v["thread"];
        (format!("/s/{}/threads/{}", s(&t["space"]), s(&t["id"])), v)
    }
}

pub fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("no text: {v}")).into()
}

pub fn ids(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| s(&x["id"])).collect()
}

/// The row `id` of a list.
pub fn row<'a>(all: &'a Value, id: &Value) -> &'a Value {
    let found = all.as_array().unwrap().iter().find(|x| x["id"] == *id);
    found.unwrap_or_else(|| panic!("no {id} in {all}"))
}

/// Sends, and expects this answer.
pub async fn gets(
    c: &mut Client,
    want: StatusCode,
    method: &str,
    path: &str,
    body: Value,
) -> Value {
    let (s, v) = c.send(method, path, Some(body)).await;
    assert_eq!(s, want, "{method} {path}: {v}");
    v
}
