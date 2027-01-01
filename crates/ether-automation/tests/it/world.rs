//! What the tests here share: a `Core`, the state of the slice, a person who
//! is signed in, and what the store has.

use std::sync::Arc;

use axum::Router;
use ether_automation::testing::FakeStarters;
use ether_automation::{Automation, routes};
use ether_data::model::{DEFAULT_SPACE as TEAM, DEPLOYMENT, Obj};
use ether_data::types::*;
use ether_git::hosts::GitHosts;
use ether_identity::Credentials;
use ether_testkit::{Client, Someone, TestCore, core, gate, person};
use serde_json::{Value, json};
use tokio::sync::Notify;

pub struct World {
    pub core: TestCore,
    pub state: Arc<Automation>,
    pub starters: Arc<FakeStarters>,
    /// Told about each event of a PR.
    pub wake_prs: Arc<Notify>,
    pub router: Router,
    pub ana: Someone,
    /// A client with the session of Ana, who owns the deployment.
    pub c: Client,
    /// Her project.
    pub pid: String,
}

/// A repository in the list of a project.
pub fn repo(host: &str, name: &str) -> Value {
    json!({"host": host, "name": name, "default_branch": "main"})
}

/// A deployment of Ana with one model and a project that acts as her, with
/// this repository.
pub async fn world(name: &str, repo: Value) -> World {
    let core = core(name).await;
    let ana = person(&core, "Ana", true).await;
    let gate = gate(&core);
    let credentials = Credentials::new(core.clone(), GitHosts::default(), None, true);
    let (starters, wake_prs) = (FakeStarters::new(core.clone()), Arc::<Notify>::default());
    let state = Automation::new(
        core.clone(),
        gate,
        credentials,
        starters.clone(),
        wake_prs.clone(),
    );
    let router = routes().with_state(state.clone()).split_for_parts().0;
    let w = World {
        c: Client::direct(router.clone()).signed_in(&ana),
        pid: "prj-app".into(),
        core,
        state,
        starters,
        wake_prs,
        router,
        ana,
    };
    let model: Backend = serde_json::from_value(json!({
        "id": "be-echo", "name": "Echo", "kind": "echo", "base_url": null, "models": ["echo"],
        "default_model": "echo", "provider": null, "person": null, "account": null,
        "has_secret": false, "created": 1,
    }))
    .unwrap();
    w.put(DEPLOYMENT, &model).await;
    let me = json!({"kind": "owner", "person": w.ana.id});
    w.project(&w.pid, "App", me, repo).await;
    w
}

impl World {
    pub async fn put<O: Obj>(&self, space: &str, o: &O) {
        self.core.spaces.put(space, o).await.unwrap();
    }

    /// A project of Ana.
    pub async fn project(&self, id: &str, name: &str, acts_as: Value, repo: Value) {
        let p: Project = serde_json::from_value(json!({
            "id": id, "space": TEAM, "name": name, "key": "APP", "repos": [repo],
            "acts_as": acts_as, "members": [self.ana.id], "next_item": 1, "created": 1,
        }))
        .unwrap();
        self.put(TEAM, &p).await;
    }

    pub async fn patch<O: Obj>(&self, id: &str, patch: Value) {
        self.core.spaces.patch::<O>(TEAM, id, patch).await.unwrap();
    }

    pub async fn all<O: Obj>(&self) -> Vec<O> {
        self.core.spaces.first::<O>(TEAM, None).await.unwrap()
    }

    /// A thread with its run and its messages, as the API shows it.
    pub async fn view(&self, thread: &str) -> Value {
        let spaces = &self.core.spaces;
        let t = spaces.get::<Thread>(TEAM, thread).await.unwrap();
        let t = t.expect("the thread is there");
        let run = match &t.run {
            Some(r) => spaces.get::<Run>(TEAM, r).await.unwrap(),
            None => None,
        };
        let said = spaces.first::<Message>(TEAM, Some(thread)).await.unwrap();
        json!({"thread": t, "run": run, "messages": said})
    }

    /// The lines of the Inbox that wait.
    pub async fn lines(&self) -> Vec<Value> {
        let mut all = self.all::<InboxItem>().await;
        all.retain(|i| i.resolved.is_none());
        all.iter().map(|i| json!(i)).collect()
    }
}
