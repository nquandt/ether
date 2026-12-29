//! What the tests here share: Ana (the owner), Ben and Cy, and an agent.

use axum::http::StatusCode;
use ether_data::model::{DEFAULT_SPACE as TEAM, DEPLOYMENT};
use ether_data::types::*;
use ether_git::hosts::GitHosts;
use ether_identity::Credentials;
use ether_projects::{Projects, routes};
use ether_testkit::{Client, TestCore, core, gate, person};
use serde_json::{Value, json};

pub struct World {
    pub core: TestCore,
    pub ana: Client,
    pub ben: Client,
    pub cy: Client,
    pub ana_id: String,
    pub ben_id: String,
    /// The agent, which works in no project yet.
    pub rook: String,
}

pub async fn world(name: &str) -> World {
    let core = core(name).await;
    let ana = person(&core, "Ana", true).await;
    let ben = person(&core, "Ben", false).await;
    let cy = person(&core, "Cy", false).await;
    let model = |id: &str, person: Option<&str>| -> Backend {
        serde_json::from_value(json!({
            "id": id, "name": "Echo", "kind": "echo", "base_url": null, "models": ["echo"],
            "default_model": "echo", "provider": null, "person": person, "account": null,
            "has_secret": false, "created": 1,
        }))
        .unwrap()
    };
    for m in [model("be-echo", None), model("be-ana", Some(&ana.id))] {
        core.spaces.put(DEPLOYMENT, &m).await.unwrap();
    }
    let credentials = Credentials::new(core.clone(), GitHosts::default(), None, true);
    let state = Projects::new(core.clone(), gate(&core), credentials);
    let router = routes().with_state(state).split_for_parts().0;
    let mut w = World {
        ana: Client::direct(router.clone()).signed_in(&ana),
        ben: Client::direct(router.clone()).signed_in(&ben),
        cy: Client::direct(router).signed_in(&cy),
        ana_id: ana.id.clone(),
        ben_id: ben.id.clone(),
        rook: String::new(),
        core,
    };
    let rook = json!({"name": "Rook", "backend": "be-echo", "projects": [], "budget_cents": 500});
    w.rook = s(&w.ana.ok("POST", "/agents", Some(rook)).await["id"]);
    w
}

impl World {
    /// A project of Ana with the agent.
    pub async fn project(&mut self, name: &str) -> String {
        let p = json!({"name": name, "host": "github", "repo": "acme/app", "agent": self.rook});
        s(&self.ana.ok("POST", "/projects", Some(p)).await["id"])
    }

    pub async fn stored(&self, project: &str) -> Project {
        let p = self.core.spaces.get::<Project>(TEAM, project).await;
        p.unwrap().unwrap()
    }

    pub async fn request(&self, id: &str) -> InboxItem {
        let i = self.core.spaces.get::<InboxItem>(TEAM, id).await;
        i.unwrap().unwrap()
    }

    /// A run of the agent in `project`.
    pub async fn run(&self, id: &str, project: &str, state: &str, helper: bool) {
        let mut v = json!({
            "id": id, "space": TEAM, "thread": format!("th-{id}"), "project": project,
            "acts_as": {"kind": "agent", "agent": self.rook}, "worker": "Rook",
            "backend": "be-echo", "model": "echo", "state": state, "step": 1, "plan": [],
            "holder": "", "holder_name": "", "lease_epoch": 0, "lease_until": 0, "repos": [],
            "spent_cents": 0, "tokens": 0, "question": null, "error": null, "activity": null,
            "started": 1, "updated": 2, "number": 1,
        });
        if helper {
            v["helper"] = json!("th-r1");
        }
        let run: Run = serde_json::from_value(v).unwrap();
        self.core.spaces.put(TEAM, &run).await.unwrap();
    }
}

pub fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("no text: {v}")).into()
}

pub fn ids(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|x| s(&x["id"])).collect()
}

/// Sends, and expects this answer.
pub async fn gets(c: &mut Client, want: StatusCode, method: &str, path: &str, body: Value) {
    let (s, v) = c.send(method, path, Some(body)).await;
    assert_eq!(s, want, "{method} {path}: {v}");
}
