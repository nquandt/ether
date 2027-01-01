//! What the tests here share: Ana and Ben, two projects, and a run for each of
//! them and for their agent.

use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::StatusCode;
use ether_core::Core;
use ether_data::model::{DEFAULT_SPACE as TEAM, DEPLOYMENT};
use ether_data::tool_types::ToolCall;
use ether_data::types::*;
use ether_data::util::new_id;
use ether_testkit::{Client, TestCore, core, gate, person};
use ether_tools::testing::{FakeComputers, FakeFiles};
use ether_tools::{Tools, routes, serve};
use serde_json::{Value, json};

pub struct World {
    pub core: TestCore,
    pub state: Arc<Tools>,
    pub files: Arc<FakeFiles>,
    pub ana: Client,
    pub ben: Client,
    pub ana_id: String,
    pub ben_id: String,
    /// Ana's own space, and the team space.
    pub ana_space: String,
    pub team: String,
    /// The project of Ana and Ben, and one of Ana alone. Rook works in both.
    pub house: String,
    pub garden: String,
    /// A run of Rook in House, and the runs of the Assistants.
    pub agent_run: Call,
    pub ana_run: Call,
    pub ben_run: Call,
}

/// A run that calls tools.
#[derive(Clone)]
pub struct Call {
    tools: Arc<Tools>,
    pub space: String,
    pub thread: String,
    pub run: String,
}

impl Call {
    pub async fn send(&self, tool: &str, input: Value) -> (StatusCode, String) {
        let run = (self.space.clone(), self.run.clone());
        let body = input.to_string();
        let r = serve(&self.tools, Some(&run), tool, body.as_bytes()).await;
        let (status, body) = (r.status(), to_bytes(r.into_body(), usize::MAX).await);
        (status, String::from_utf8(body.unwrap().into()).unwrap())
    }

    pub async fn ok(&self, tool: &str, input: Value) -> Value {
        let (s, t) = self.send(tool, input).await;
        assert_eq!(s, StatusCode::OK, "{tool}: {t}");
        serde_json::from_str(&t).unwrap_or(Value::String(t))
    }

    pub async fn refused(&self, tool: &str, input: Value) -> String {
        let (s, t) = self.send(tool, input).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{tool}: {t}");
        t
    }

    pub async fn unknown(&self, tool: &str, input: Value) {
        let (s, t) = self.send(tool, input).await;
        assert_eq!((s, t.as_str()), (StatusCode::NOT_FOUND, "no such tool"));
    }
}

pub fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("no text: {v}")).into()
}

pub fn names(v: &Value, list: &str) -> Vec<String> {
    let list = v[list].as_array().unwrap().iter();
    list.map(|p| s(&p["name"])).collect()
}

/// An agent of the deployment, with the ID that it gives back.
pub async fn agent(core: &Core, id: &str, name: &str, projects: &[&str]) -> String {
    let a: Agent = serde_json::from_value(json!({
        "id": id, "space": TEAM, "name": name, "persona": "", "backend": "be-echo",
        "model": "echo", "projects": projects, "budget_cents": 500, "spent_cents": 0,
        "month": "", "stopped": false, "created": 1,
    }))
    .unwrap();
    core.spaces.put(TEAM, &a).await.unwrap();
    id.into()
}

pub async fn world(name: &str) -> World {
    world_on(core(name).await).await
}

pub async fn world_on(core: TestCore) -> World {
    let ana = person(&core, "Ana", true).await;
    let ben = person(&core, "Ben", false).await;
    let model: Backend = serde_json::from_value(json!({
        "id": "be-echo", "name": "Echo", "kind": "echo", "base_url": null, "models": ["echo"],
        "default_model": "echo", "provider": null, "person": null, "account": null,
        "has_secret": false, "created": 1,
    }))
    .unwrap();
    core.spaces.put(DEPLOYMENT, &model).await.unwrap();
    let (house, garden) = ("prj-house", "prj-garden");
    let rook = agent(&core, "ag-rook", "Rook", &[house, garden]).await;
    for (id, name, key, repo, members) in [
        (house, "House", "HOU", "acme/house", vec![&ana.id, &ben.id]),
        (garden, "Garden", "GAR", "acme/garden", vec![&ana.id]),
    ] {
        let p: Project = serde_json::from_value(json!({
            "id": id, "space": TEAM, "name": name, "key": key,
            "repos": [{"host": "github", "name": repo, "default_branch": "main"}],
            "acts_as": {"kind": "agent", "agent": rook}, "members": members, "next_item": 1,
            "created": 1,
        }))
        .unwrap();
        core.spaces.put(TEAM, &p).await.unwrap();
    }
    let (gate, files) = (gate(&core), Arc::<FakeFiles>::default());
    let computers = FakeComputers::new(&[("node-1", true)]);
    let state = Tools::new(core.clone(), gate, files.clone(), computers);
    let router = routes().with_state(state.clone()).split_for_parts().0;
    let none = Call {
        tools: state.clone(),
        space: String::new(),
        thread: String::new(),
        run: String::new(),
    };
    let mut w = World {
        ana: Client::direct(router.clone()).signed_in(&ana),
        ben: Client::direct(router).signed_in(&ben),
        ana_id: ana.id.clone(),
        ben_id: ben.id.clone(),
        ana_space: ana.space.clone(),
        team: TEAM.into(),
        house: house.into(),
        garden: garden.into(),
        core,
        state,
        files,
        agent_run: none.clone(),
        ana_run: none.clone(),
        ben_run: none,
    };
    w.agent_run = w.thread(&ana.id, TEAM, Some(house), "Fix the roof").await;
    w.ana_run = w.thread(&ana.id, &ana.space, None, "My savings plan").await;
    w.ben_run = w.thread(&ben.id, &ben.space, None, "Ben asks").await;
    w
}

impl World {
    /// A thread that `who` starts with `text`, and its run, which waits: no
    /// node takes it.
    pub async fn thread(&self, who: &str, space: &str, project: Option<&str>, text: &str) -> Call {
        let sp = &self.core.spaces;
        let who = sp.get::<Person>(DEPLOYMENT, who).await.unwrap().unwrap();
        let id = new_id("th");
        let t: Thread = serde_json::from_value(json!({
            "id": id, "space": space, "project": project, "repos": [], "title": text,
            "created_by": who.id, "worker": "", "state": "idle", "run": null,
            "work_item": null, "prs": [], "created": 1, "updated": 1,
        }))
        .unwrap();
        sp.put(space, &t).await.unwrap();
        let m: Message = serde_json::from_value(json!({
            "id": new_id("msg"), "thread": id, "author": "person", "author_id": who.id,
            "author_name": who.name, "body": text, "created": 1,
        }))
        .unwrap();
        sp.put(space, &m).await.unwrap();
        let run = ether_runs::start_run(&self.core, &who, space, &id, None, None).await;
        Call {
            tools: self.state.clone(),
            space: space.into(),
            thread: id,
            run: run.unwrap().id,
        }
    }

    /// The work item that Ana makes, as the API shows it.
    pub async fn item(&self, project: &str, title: &str) -> Value {
        let sp = &self.core.spaces;
        let pr = sp.get::<Project>(TEAM, project).await.unwrap().unwrap();
        let new = ether_work::ItemText {
            title: title.into(),
            body: String::new(),
            assignee: None,
            by: Some(self.ana_id.clone()),
        };
        let made = ether_work::make_item(&self.core, TEAM, pr, new, new_id("wi")).await;
        json!(made.unwrap_or_else(|_| panic!("{title} is no item")))
    }

    /// From now on these people are the members of the project.
    pub async fn members(&self, project: &str, ids: &[&str]) {
        let sp = &self.core.spaces;
        let patch = json!({"members": ids});
        sp.patch::<Project>(TEAM, project, patch).await.unwrap();
    }

    /// A thread of the team with its run and its messages, as the API shows it.
    pub async fn view(&self, thread: &str) -> Value {
        let sp = &self.core.spaces;
        let t = sp.get::<Thread>(TEAM, thread).await.unwrap().unwrap();
        let run = sp.get::<Run>(TEAM, t.run.as_ref().unwrap()).await.unwrap();
        let said = sp.first::<Message>(TEAM, Some(thread)).await.unwrap();
        json!({"thread": t, "run": run, "messages": said})
    }

    pub async fn items(&self, project: &str) -> Vec<WorkItem> {
        let sp = &self.core.spaces;
        sp.first::<WorkItem>(TEAM, Some(project)).await.unwrap()
    }

    pub async fn threads(&self) -> Vec<Thread> {
        self.core.spaces.first::<Thread>(TEAM, None).await.unwrap()
    }

    pub async fn calls(&self, c: &Call) -> Vec<ToolCall> {
        let sp = &self.core.spaces;
        sp.first::<ToolCall>(&c.space, Some(&c.run)).await.unwrap()
    }

    pub async fn lines(&self, c: &Call) -> Vec<String> {
        let sp = &self.core.spaces;
        let all = sp
            .first::<Message>(&c.space, Some(&c.thread))
            .await
            .unwrap();
        let all = all.into_iter().filter(|m| m.author_id == "ether");
        all.map(|m| m.body).collect()
    }
}
