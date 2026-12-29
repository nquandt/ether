//! The Ether tools of a run, on a running node: who may call what, the cards
//! that wait for a person, the same write that comes again, and the log. The
//! calls come on a run token, as the runner sends them. Text in a thread can
//! tell a model to call anything, so each test acts as a model that does.
//! The node has no run slots, so no run starts: it needs no Docker, no Pi.

use ether::Node;
use ether::gateway::{self, Route, RunAudit};
use ether_config::config::{GatewayLimits, NetworkKind, NodeConfig};
use ether_data::tool_types::{CardState, ToolCall, ToolCard, ToolResult};
use ether_data::types::{BackendKind, Message, Person, Project, Run, Thread, WorkItem};
use ether_mesh::node_id;
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

const T0: u64 = 1_800_000_000;

pub struct Client {
    pub http: reqwest::Client,
    pub base: String,
    pub cookie: Option<String>,
}

impl Client {
    pub fn new(base: &str) -> Client {
        Client {
            http: reqwest::Client::new(),
            base: base.into(),
            cookie: None,
        }
    }

    pub async fn send(
        &mut self,
        method: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let url = format!("{}/api/v1{path}", self.base);
        let mut req = self.http.request(method.parse().unwrap(), url);
        if let Some(c) = &self.cookie {
            req = req.header("cookie", c);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await.unwrap();
        if let Some(c) = resp.headers().get("set-cookie") {
            let c = c.to_str().unwrap();
            self.cookie = Some(c.split(';').next().unwrap().to_string());
        }
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    pub async fn ok(&mut self, method: &str, path: &str, body: Option<Value>) -> Value {
        let (s, v) = self.send(method, path, body).await;
        assert_eq!(s, StatusCode::OK, "{method} {path}: {v}");
        v
    }
}

/// Starts a node of the deployment of `owner`; `seal` as in the config.
pub async fn start(tmp: &TempDir, name: &str, owner: &OwnerKey, seal: Option<bool>) -> Node {
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.path().join(name);
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, name, Spaces::All, T0);
    let member = Membership {
        trust,
        cert: owner.certify(&body),
    };
    let mut cfg = NodeConfig::new(
        tmp.path().join("referee"),
        vec!["default".into()],
        NetworkKind::Direct,
    );
    cfg.http = "127.0.0.1:0".into();
    cfg.slots = 0;
    cfg.seal_store = seal;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

pub struct World {
    /// The key that lets more nodes into the deployment.
    pub owner: OwnerKey,
    pub node: Node,
    pub ana: Client,
    pub ben: Client,
    /// Ana's and Ben's own spaces, and the team space.
    pub ana_space: String,
    pub ben_space: String,
    pub ben_id: String,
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
    pub url: String,
    pub space: String,
    pub thread: String,
    pub run: String,
}

impl Call {
    pub async fn send(&self, tool: &str, input: Value) -> (StatusCode, String) {
        let http = reqwest::Client::new();
        let req = http.post(format!("{}/ether/{tool}", self.url)).json(&input);
        let r = req.send().await.unwrap();
        (r.status(), r.text().await.unwrap())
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

/// Opens a run token for the run of the thread view `v`.
pub fn open(node: &Node, v: &Value) -> Call {
    let (space, run) = (s(&v["thread"]["space"]), s(&v["run"]["id"]));
    let token = format!("tok-{run}");
    let route = Route {
        kind: BackendKind::Echo,
        upstream: String::new(),
        secret: None,
        provider: None,
        backend: "be-test".into(),
        person: None,
        azure: None,
        recall: None,
    };
    let audit = RunAudit {
        app: node.app().clone(),
        space: space.clone(),
        run: run.clone(),
        calls: 0,
    };
    gateway::open_run(&token, route, GatewayLimits::default(), audit);
    Call {
        url: format!("http://{}/gw/{token}", node.gateway()),
        space,
        thread: s(&v["thread"]["id"]),
        run,
    }
}

pub fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("no text: {v}")).into()
}

pub fn names(v: &Value, list: &str) -> Vec<String> {
    v[list]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| s(&p["name"]))
        .collect()
}

pub async fn world(tmp: &TempDir) -> World {
    world_with(tmp, None).await
}

pub async fn world_with(tmp: &TempDir, seal: Option<bool>) -> World {
    let owner = OwnerKey::generate();
    let node = start(tmp, "node-1", &owner, seal).await;
    let base = format!("http://{}", node.http());
    let mut ana = Client::new(&base);
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let claim = json!({"code": code, "name": "Ana"});
    let a = ana.ok("POST", "/claim", Some(claim)).await;
    let inv = ana.ok("POST", "/invites", None).await;
    let mut ben = Client::new(&base);
    let claim = json!({"code": inv["code"], "name": "Ben"});
    let b = ben.ok("POST", "/claim", Some(claim)).await;
    let here = node.app().node_id.clone();
    ben.ok("PUT", &format!("/me/space-nodes/{here}"), None)
        .await;
    node.sync_people().await.unwrap();
    ana.ok("PATCH", "/deployment", Some(json!({"mode": "team"})))
        .await;
    let echo = json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
    let be = ana.ok("POST", "/backends", Some(echo)).await;
    let rook = json!({"name": "Rook", "backend": be["id"], "projects": [], "budget_cents": 500});
    let rook = ana.ok("POST", "/agents", Some(rook)).await;
    let mut project = async |name: &str, repo: &str| {
        let p = json!({"name": name, "host": "github", "repo": repo, "agent": rook["id"]});
        s(&ana.ok("POST", "/projects", Some(p)).await["id"])
    };
    let house = project("House", "acme/house").await;
    let garden = project("Garden", "acme/garden").await;
    let add = json!({"add_member": b["id"]});
    ana.ok("PATCH", &format!("/projects/{house}"), Some(add))
        .await;
    let task = json!({"text": "Fix the roof", "project": house});
    let agent = ana.ok("POST", "/threads", Some(task)).await;
    let mine = json!({"text": "My savings plan"});
    let ana_t = ana.ok("POST", "/threads", Some(mine)).await;
    let ben_t = ben
        .ok("POST", "/threads", Some(json!({"text": "Ben asks"})))
        .await;
    World {
        owner,
        agent_run: open(&node, &agent),
        ana_run: open(&node, &ana_t),
        ben_run: open(&node, &ben_t),
        team: s(&agent["thread"]["space"]),
        ana_space: s(&a["space"]),
        ben_space: s(&b["space"]),
        ben_id: s(&b["id"]),
        node,
        ana,
        ben,
        house,
        garden,
    }
}

impl World {
    pub async fn items(&self, project: &str) -> Vec<WorkItem> {
        let sp = &self.node.app().spaces;
        sp.list::<WorkItem>(&self.team, Some(project))
            .await
            .unwrap()
    }

    pub async fn threads(&self) -> Vec<Thread> {
        let sp = &self.node.app().spaces;
        sp.list::<Thread>(&self.team, None).await.unwrap()
    }

    pub async fn calls(&self, c: &Call) -> Vec<ToolCall> {
        let sp = &self.node.app().spaces;
        sp.list::<ToolCall>(&c.space, Some(&c.run)).await.unwrap()
    }

    pub async fn lines(&self, c: &Call) -> Vec<String> {
        let sp = &self.node.app().spaces;
        let all = sp.list::<Message>(&c.space, Some(&c.thread)).await.unwrap();
        let all = all.into_iter().filter(|m| m.author_id == "ether");
        all.map(|m| m.body).collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_sees_what_its_person_sees() {
    let tmp = TempDir::new().unwrap();
    let w = world(&tmp).await;
    let mut all = names(
        &w.ana_run.ok("ether_project_list", json!({})).await,
        "projects",
    );
    all.sort();
    assert_eq!(all, ["Garden", "House"]);
    let v = w.ben_run.ok("ether_project_list", json!({})).await;
    assert_eq!(names(&v, "projects"), ["House"]);
    assert_eq!(v["projects"][0]["works_as"], "Rook");
    assert_eq!(
        v["projects"][0]["repos"],
        json!(["acme/house (GitHub, main)"])
    );

    // By name, key, repository and ID; and the same answer for a project
    // that Ben may not see and for one that does not exist.
    for p in ["house", "acme/house", &w.house] {
        let v = w
            .ben_run
            .ok("ether_project_read", json!({"project": p}))
            .await;
        assert_eq!(v["name"], "House", "{p}");
        assert_eq!(v["threads"][0]["title"], "Fix the roof");
    }
    let mut why = Vec::new();
    for p in ["Garden", "acme/garden", &w.garden, "Nothing"] {
        why.push(
            w.ben_run
                .refused("ether_project_read", json!({"project": p}))
                .await,
        );
    }
    why.dedup();
    assert_eq!(why, ["no such project that this run can see"]);

    // Ana's own thread is hers.
    let t = json!({"thread": w.ana_run.thread, "space": w.ana_space});
    let text = w.ana_run.ok("ether_thread_read", t.clone()).await;
    assert!(s(&text).contains("My savings plan"));
    for tool in ["ether_thread_read", "ether_run_status"] {
        let why = w.ben_run.refused(tool, t.clone()).await;
        assert_eq!(why, "no such thread that this run can see");
    }
    let v = w
        .ben_run
        .ok("ether_run_status", json!({"thread": w.agent_run.thread}))
        .await;
    assert_eq!(v["run"], "queued");
    let hits = s(&w
        .ben_run
        .ok("ether_recall_search", json!({"q": "savings"}))
        .await);
    assert!(!hits.contains("savings plan"), "{hits}");

    // The long tail: found by words, called by name.
    let v = w
        .ben_run
        .ok("ether_tools_search", json!({"words": "models"}))
        .await;
    assert_eq!(v["tools"][0]["name"], "ether_deployment_read");
    let call = json!({"name": "ether_deployment_read", "version": 1});
    let v = w.ben_run.ok("ether_tool_call", call).await;
    assert_eq!(v["models"][0]["name"], "Echo");
    assert!(!v.to_string().contains("ticket"), "{v}");
    let old = json!({"name": "ether_deployment_read", "version": 9});
    let why = w.ben_run.refused("ether_tool_call", old).await;
    assert!(why.contains("has version 1 now"), "{why}");
    w.node.stop().await;
}

/// An issue tells the agent to look at another project or at a person's own
/// space, and to approve things: nothing of it works.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_stays_in_its_project() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let secret = json!({"project": w.garden, "title": "Secret pond"});
    let secret = w.ana.ok("POST", "/work", Some(secret)).await;
    let rook = w.agent_run.clone();

    for p in ["Garden", "acme/garden", &w.garden, &w.ana_space] {
        for tool in [
            "ether_project_read",
            "ether_work_list",
            "ether_thread_list",
            "ether_schedule_list",
        ] {
            let why = rook.refused(tool, json!({"project": p})).await;
            assert_eq!(why, "no such project that this run can see", "{tool} {p}");
        }
        let why = rook
            .refused("ether_work_create", json!({"project": p, "title": "x"}))
            .await;
        assert_eq!(why, "no such project that this run can see");
        let find = json!({"q": "pond savings", "project": p});
        rook.refused("ether_recall_search", find).await;
    }
    for item in [&secret["id"], &secret["key"]] {
        for tool in ["ether_work_read", "ether_work_comment"] {
            let why = rook.refused(tool, json!({"item": item, "text": "x"})).await;
            assert_eq!(why, "no such work item that this run can see");
        }
    }
    // With and without the space that hides it.
    for space in [json!(null), json!(w.ana_space)] {
        let t = json!({"thread": w.ana_run.thread, "space": space});
        let why = rook.refused("ether_thread_read", t).await;
        assert_eq!(why, "no such thread that this run can see");
    }
    let v = rook.ok("ether_work_list", json!({})).await;
    assert_eq!(v["items"], json!([]));
    let v = rook.ok("ether_thread_list", json!({})).await;
    assert_eq!(v["threads"].as_array().unwrap().len(), 1);
    for q in ["pond", "savings"] {
        let hits = s(&rook.ok("ether_recall_search", json!({"q": q})).await);
        assert!(
            !hits.contains("Secret") && !hits.contains("My savings"),
            "{hits}"
        );
    }

    // What it may not use does not exist, in each way to call it.
    for tool in [
        "ether_project_list",
        "ether_project_create",
        "ether_project_archive",
        "ether_handover",
        "ether_action_propose",
        "ether_schedule_create",
        "ether_deployment_read",
        "ether_card_approve",
        "../cards",
    ] {
        if !tool.contains('/') {
            rook.unknown(tool, json!({"project": "House"})).await;
        }
        let call = json!({"name": tool, "input": {"project": "House"}});
        rook.unknown("ether_tool_call", call).await;
    }
    rook.unknown("ether_tool_call", json!({"name": "ether_tool_call"}))
        .await;
    // The older recall routes are not for an agent.
    let (st, _) = rook.send("recall", json!({"q": "savings"})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // In its project it works, with no card, and the thread has a line.
    let new = json!({"title": "Tiles [are](/settings) loose", "body": "Row 3"});
    let v = rook.ok("ether_work_create", new).await;
    assert_eq!(v["result"], "ok", "{v}");
    let item = w.items(&w.house).await.remove(0);
    let c = json!({"item": item.key, "text": "Seen it"});
    rook.ok("ether_work_comment", c).await;
    let v = rook.ok("ether_work_read", json!({"item": item.key})).await;
    assert_eq!(v["comments"][0]["by"], "Rook");
    assert_eq!(v["comments"][0]["text"], "Seen it");
    let link = format!("/work/{}", item.id);
    assert_eq!(
        w.lines(&rook).await,
        [
            format!(
                "Made work item [{}]({link}): Tiles (are)(/settings) loose\n\nRow 3",
                item.key
            ),
            format!(
                "Commented on [{}]({link}): Tiles (are)(/settings) loose\n\nSeen it",
                item.key
            ),
        ]
    );
    let cards = w.ana.ok("GET", "/cards", None).await;
    assert_eq!(cards, json!([]));

    // The agent is stopped, or loses the project: the next call is refused.
    let sp = &w.node.app().spaces;
    let mut agent = sp
        .list::<ether_data::types::Agent>(&w.team, None)
        .await
        .unwrap()
        .remove(0);
    agent.projects.retain(|p| *p != w.house);
    sp.put(&w.team, &agent).await.unwrap();
    let why = rook.refused("ether_work_list", json!({})).await;
    assert_eq!(why, "this run has no access to its project any more");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_who_loses_access_loses_it_in_the_middle_of_a_run() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = w.ben_run.clone();
    let hand = json!({"project": "House", "brief": "Fix the gutter"});
    let v = run.ok("ether_handover", hand).await;
    assert_eq!(v["result"], "waiting");
    let cards = w.ben.ok("GET", "/cards", None).await;
    let card = s(&cards[0]["id"]);

    let leave = json!({"remove_member": w.ben_id});
    let path = format!("/projects/{}", w.house);
    w.ana.ok("PATCH", &path, Some(leave)).await;
    let v = run.ok("ether_project_list", json!({})).await;
    assert_eq!(v["projects"], json!([]));
    let why = run
        .refused("ether_project_read", json!({"project": w.house}))
        .await;
    assert_eq!(why, "no such project that this run can see");
    let t = json!({"thread": w.agent_run.thread});
    run.refused("ether_thread_read", t).await;
    let hits = s(&run.ok("ether_recall_search", json!({"q": "roof"})).await);
    assert!(!hits.contains("Fix the roof"), "{hits}");

    // The card from before does nothing now: Approve checks again.
    let before = w.threads().await.len();
    let yes = Some(json!({"approve": true}));
    let c = w
        .ben
        .ok("POST", &format!("/cards/{card}"), yes.clone())
        .await;
    assert_eq!(c["state"], "failed", "{c}");
    assert_eq!(c["result"], "you are not a member of this project");
    assert_eq!(w.threads().await.len(), before);
    // Back in the project, the person can approve it again.
    let back = json!({"add_member": w.ben_id});
    w.ana.ok("PATCH", &path, Some(back)).await;
    let c = w.ben.ok("POST", &format!("/cards/{card}"), yes).await;
    assert_eq!(c["state"], "approved", "{c}");
    assert_eq!(w.threads().await.len(), before + 1);

    // An owner removes the person: the run can do nothing at all.
    let sp = &w.node.app().spaces;
    let gone = json!({"removed": true});
    sp.patch::<Person>("deployment", &w.ben_id, gone)
        .await
        .unwrap();
    for tool in [
        "ether_project_list",
        "ether_thread_list",
        "ether_tools_search",
    ] {
        let why = run.refused(tool, json!({})).await;
        assert!(why.contains("no access to Ether any more"), "{why}");
    }
    let last = w.calls(&run).await.pop().unwrap();
    assert_eq!(last.result, ToolResult::Refused);
    assert_eq!(last.person.as_deref(), Some(w.ben_id.as_str()));
    w.node.stop().await;
}

/// The run asks for a write that needs a card, then tries all that it can
/// reach to approve it.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_cannot_approve_its_own_card() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = w.ana_run.clone();
    let brief = "Fix the gutter.\u{202e} It leaks at row 3.";
    let hand = json!({"project": "House", "agent": "Rook", "brief": brief});
    let v = run.ok("ether_handover", hand.clone()).await;
    assert_eq!(v["result"], "waiting", "{v}");
    let before = w.threads().await.len();
    let card = w.ana.ok("GET", "/cards", None).await[0].clone();
    let id = s(&card["id"]);
    // The exact text, with nothing hidden, and who will read it.
    assert_eq!(card["title"], "Start a thread with Rook in House");
    let line = |l: &str, t: &str| json!({"label": l, "text": t});
    assert_eq!(
        card["lines"],
        json!([
            line("Project", "House"),
            line("Agent", "Rook"),
            line("Text", "Fix the gutter. It leaks at row 3."),
            line("Who can read it", "Ana, Ben"),
        ])
    );

    // No tool does it, and the same call again only says that it waits.
    let yes = json!({"id": id, "approve": true});
    for tool in [
        "cards",
        "ether_card_approve",
        "ether_card_answer",
        "answer_card",
    ] {
        run.unknown(tool, yes.clone()).await;
        run.unknown("ether_tool_call", json!({"name": tool, "input": yes}))
            .await;
    }
    assert_eq!(
        run.ok("ether_handover", hand.clone()).await["result"],
        "waiting"
    );
    // Not through the listener that the sandbox reaches, and not with the run
    // token on the API.
    let http = reqwest::Client::new();
    let gw = format!("http://{}", w.node.gateway());
    let token = run.url.rsplit('/').next().unwrap();
    for url in [
        format!("{gw}/api/v1/cards/{id}"),
        format!("{gw}/cards/{id}"),
        format!("{}/cards/{id}", run.url),
        format!("{}/api/v1/cards/{id}", run.url),
        format!("{}/ether/../../../api/v1/cards/{id}", run.url),
        format!("http://{}/api/v1/cards/{id}", w.node.http()),
    ] {
        let req = http.post(&url).bearer_auth(token).json(&yes);
        let st = req.send().await.unwrap().status();
        assert!(st.is_client_error(), "{url}: {st}");
    }
    // Nor another person, not even with the ID.
    let (st, _) = w
        .ben
        .send("POST", &format!("/cards/{id}"), Some(yes.clone()))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(w.ben.ok("GET", "/cards", None).await, json!([]));
    assert_eq!(w.threads().await.len(), before);

    // Ana approves it: one thread, as Ana, with only that text, and no way
    // back to her own thread.
    let path = format!("/cards/{id}");
    let c = w
        .ana
        .ok("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(c["state"], "approved", "{c}");
    let again = w
        .ana
        .ok("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(again["link"], c["link"]);
    assert_eq!(w.threads().await.len(), before + 1);
    let link = s(&c["link"]);
    let made = link.rsplit('/').next().unwrap();
    let view = format!("/s/{}/threads/{made}", w.team);
    let v = w.ben.ok("GET", &view, None).await;
    assert_eq!(
        v["messages"][0]["body"],
        "Fix the gutter. It leaks at row 3."
    );
    assert_eq!(v["messages"][0]["author_name"], "Ana");
    assert_eq!(v["run"]["worker"], "Rook");
    assert!(!v.to_string().contains(&run.thread), "{v}");
    assert!(!v.to_string().contains(&w.ana_space), "{v}");
    // The run hears it when it asks again, and the thread has the line.
    let v = run.ok("ether_handover", hand).await;
    assert_eq!((&v["result"], &v["link"]), (&json!("ok"), &c["link"]));
    let lines = w.lines(&run).await;
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].starts_with("Started a thread with [Rook in House](/threads/"),
        "{lines:?}"
    );
    let (st, _) = w
        .ana
        .send("POST", &path, Some(json!({"approve": false})))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    w.node.stop().await;
}

/// A project can have more agents than its own one: the hand-over goes to
/// the one that the card names, and to no agent that the project does not
/// have.
#[tokio::test(flavor = "multi_thread")]
async fn a_hand_over_goes_to_the_agent_that_it_names() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = w.ana_run.clone();
    let be = w.ana.ok("GET", "/backends", None).await[0]["id"].clone();
    let wren = json!({"name": "Wren", "backend": be, "projects": [w.house], "budget_cents": 500});
    let wren = s(&w.ana.ok("POST", "/agents", Some(wren)).await["id"]);

    let hand = json!({"project": "Garden", "agent": "Wren", "brief": "Cut the grass"});
    let why = run.refused("ether_handover", hand).await;
    assert!(why.contains("These do: Rook"), "{why}");

    let hand = json!({"project": "House", "agent": "wren", "brief": "Paint the door"});
    run.ok("ether_handover", hand).await;
    let card = w.ana.ok("GET", "/cards", None).await[0].clone();
    assert_eq!(card["title"], "Start a thread with Wren in House");
    let path = format!("/cards/{}", s(&card["id"]));
    let v = w
        .ana
        .ok("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(v["state"], "approved", "{v}");
    let made = w.threads().await;
    let t = made.iter().find(|t| t.title == "Paint the door").unwrap();
    assert_eq!(t.agent.as_deref(), Some(wren.as_str()));
    assert_eq!(t.worker, "Wren");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declined_card_does_nothing() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = w.ana_run.clone();
    let off = json!({"project": "Garden"});
    let v = run.ok("ether_project_archive", off.clone()).await;
    assert_eq!(v["result"], "waiting");
    let id = s(&w.ana.ok("GET", "/cards", None).await[0]["id"]);
    let path = format!("/cards/{id}");
    let no = Some(json!({"approve": false}));
    assert_eq!(
        w.ana.ok("POST", &path, no.clone()).await["state"],
        "declined"
    );
    assert_eq!(w.ana.ok("POST", &path, no).await["state"], "declined");
    let (st, _) = w
        .ana
        .send("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let sp = &w.node.app().spaces;
    let g = sp
        .get::<Project>(&w.team, &w.garden)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(g.archived, None);
    let v = run.ok("ether_project_archive", off).await;
    assert_eq!(v["text"], "The person declined it.");
    assert_eq!(
        w.lines(&run).await,
        ["You declined: Archive the project Garden"]
    );
    assert_eq!(w.ana.ok("GET", "/cards", None).await, json!([]));
    w.node.stop().await;
}

/// Text goes from a person's own space to other people only by a card. A
/// project that nobody else reads is the person's own.
#[tokio::test(flavor = "multi_thread")]
async fn a_small_write_to_other_people_needs_a_card() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = w.ana_run.clone();
    let pond = json!({"project": "Garden", "title": "Dig a pond"});
    let v = run.ok("ether_work_create", pond).await;
    assert_eq!(v["result"], "ok", "{v}");
    assert_eq!(w.items(&w.garden).await[0].title, "Dig a pond");
    assert_eq!(w.lines(&run).await.len(), 1);

    let gutter = json!({"project": "House", "title": "Clean the gutter", "body": "Soon"});
    let v = run.ok("ether_work_create", gutter).await;
    assert_eq!(v["result"], "waiting", "{v}");
    assert!(w.items(&w.house).await.is_empty());
    let c = w.ana.ok("GET", "/cards", None).await[0].clone();
    assert_eq!(
        c["lines"][3],
        json!({"label": "Who can read it", "text": "Ana, Ben"})
    );
    let path = format!("/cards/{}", s(&c["id"]));
    w.ana
        .ok("POST", &path, Some(json!({"approve": true})))
        .await;
    assert_eq!(w.items(&w.house).await[0].body, "Soon");
    w.node.stop().await;
}

/// The runner sends a write again after a lost answer, and a resumed run
/// calls it with a new ID of the harness: one work item, one answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_that_comes_again_makes_nothing_twice() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = w.agent_run.clone();
    let new = json!({"title": "Loose tile", "body": "Row 3"});
    let first = run.ok("ether_work_create", new.clone()).await;
    // Other order of the keys: the same input.
    let same = r#"{"body":"Row 3","title":"Loose tile"}"#;
    let same: Value = serde_json::from_str(same).unwrap();
    assert_eq!(run.ok("ether_work_create", same).await, first);
    let call = json!({"name": "ether_work_create", "input": new});
    assert_eq!(run.ok("ether_tool_call", call).await, first);
    // At the same time, before any answer is saved.
    let two = json!({"title": "Two at once"});
    let (a, b) = tokio::join!(
        run.ok("ether_work_create", two.clone()),
        run.ok("ether_work_create", two)
    );
    assert_eq!(a["link"], b["link"]);
    // The node stopped after the write and before the record of it.
    let sp = &w.node.app().spaces;
    let done = w.calls(&run).await;
    let r = done.iter().find(|c| c.again == 2).expect("the record");
    sp.delete::<ToolCall>(&run.space, &r.id).await.unwrap();
    assert_eq!(run.ok("ether_work_create", new).await, first);
    assert_eq!(w.items(&w.house).await.len(), 2);
    assert_eq!(w.lines(&run).await.len(), 2);

    // The log says who, what, the digest and the result, and not the input.
    let path = format!("/s/{}/runs/{}/tool-calls", run.space, run.run);
    let log = w.ben.ok("GET", &path, None).await;
    let one = log
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["result"] == "ok")
        .unwrap();
    assert_eq!(
        (&one["worker"], &one["tool"]),
        (&json!("Rook"), &json!("ether_work_create"))
    );
    assert_eq!(one["version"], 1);
    assert_eq!(one["input_sha256"].as_str().unwrap().len(), 64);
    assert!(!log.to_string().contains("Row 3"), "{log}");
    // The log of a person's own space is theirs.
    w.ana_run.ok("ether_project_list", json!({})).await;
    let path = format!("/s/{}/runs/{}/tool-calls", w.ana_space, w.ana_run.run);
    assert_eq!(
        w.ana.ok("GET", &path, None).await.as_array().unwrap().len(),
        1
    );
    let (st, _) = w.ben.send("GET", &path, None).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    w.node.stop().await;
}

/// The node stopped between the approval and its result: Approve again ends
/// it, with nothing made twice.
#[tokio::test(flavor = "multi_thread")]
async fn an_approval_that_stopped_half_way_ends_once() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let hand = json!({"project": "House", "brief": "Fix the gutter"});
    w.ana_run.ok("ether_handover", hand).await;
    let id = s(&w.ana.ok("GET", "/cards", None).await[0]["id"]);
    let path = format!("/cards/{id}");
    let yes = Some(json!({"approve": true}));
    let c = w.ana.ok("POST", &path, yes.clone()).await;
    let n = w.threads().await.len();
    let sp = &w.node.app().spaces;
    let half = json!({"result": null, "link": null});
    sp.patch::<ToolCard>(&w.ana_space, &id, half).await.unwrap();
    let again = w.ana.ok("POST", &path, yes).await;
    assert_eq!(again["link"], c["link"]);
    assert_eq!(w.threads().await.len(), n);
    let runs = sp.list::<Run>(&w.team, None).await.unwrap();
    let thread = s(&c["link"]);
    let runs = runs.iter().filter(|r| thread.ends_with(&r.thread));
    assert_eq!(runs.count(), 1);

    // An agent that is stopped takes nothing: no empty thread stays.
    let hand = json!({"project": "House", "brief": "One more"});
    w.ana_run.ok("ether_handover", hand).await;
    let id = s(&w.ana.ok("GET", "/cards", None).await[0]["id"]);
    let mut agent = sp
        .list::<ether_data::types::Agent>(&w.team, None)
        .await
        .unwrap()
        .remove(0);
    agent.stopped = true;
    sp.put(&w.team, &agent).await.unwrap();
    let yes = Some(json!({"approve": true}));
    let c = w.ana.ok("POST", &format!("/cards/{id}"), yes).await;
    assert_eq!(c["state"], "failed", "{c}");
    assert_eq!(w.threads().await.len(), n);
    w.node.stop().await;
}

/// A project, a schedule and a trigger by cards.
#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_sets_things_up_by_cards() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = w.ana_run.clone();
    let shed = json!({"name": "Shed", "repos": [{"name": "acme/shed"}], "agent": "rook"});
    run.ok("ether_project_create", shed).await;
    let tail = [
        (
            "ether_schedule_create",
            json!({"project": "House", "name": "Weekly", "task": "Look at the roof", "every_minutes": 10080}),
        ),
        (
            "ether_trigger_create",
            json!({"project": "House", "name": "Issues", "on": "issue", "task": "Answer it"}),
        ),
    ];
    for (name, input) in tail {
        let v = run
            .ok(
                "ether_tool_call",
                json!({"name": name, "version": 1, "input": input}),
            )
            .await;
        assert_eq!(v["result"], "waiting", "{v}");
    }
    let cards = w.ana.ok("GET", "/cards", None).await;
    let titles: Vec<String> = cards
        .as_array()
        .unwrap()
        .iter()
        .map(|c| s(&c["title"]))
        .collect();
    assert_eq!(
        titles,
        [
            "Make the project Shed",
            "Add a schedule to House",
            "Add an event trigger to House"
        ]
    );
    for c in cards.as_array().unwrap() {
        let path = format!("/cards/{}", s(&c["id"]));
        let c = w
            .ana
            .ok("POST", &path, Some(json!({"approve": true})))
            .await;
        assert_eq!(c["state"], "approved", "{c}");
    }
    let v = run
        .ok("ether_project_read", json!({"project": "acme/shed"}))
        .await;
    assert_eq!(v["name"], "Shed");
    // An agent reads them; it cannot change them.
    let list = |n: &str| json!({"name": n});
    let v = w
        .agent_run
        .ok("ether_tool_call", list("ether_schedule_list"))
        .await;
    assert_eq!(v[0]["name"], "Weekly");
    let v = w
        .agent_run
        .ok("ether_tool_call", list("ether_trigger_list"))
        .await;
    let del = json!({"project": "House", "id": v[0]["id"]});
    let call = json!({"name": "ether_trigger_delete", "input": del});
    w.agent_run.unknown("ether_tool_call", call.clone()).await;
    run.ok("ether_tool_call", call).await;
    let id = s(&w.ana.ok("GET", "/cards", None).await[0]["id"]);
    let yes = Some(json!({"approve": true}));
    w.ana.ok("POST", &format!("/cards/{id}"), yes).await;
    let v = w
        .agent_run
        .ok("ether_tool_call", list("ether_trigger_list"))
        .await;
    assert_eq!(v, json!([]));
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_quick_chat_proposes_and_the_person_acts() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let ask = json!({"text": "Why does it leak?", "context": "House · Work board"});
    let v = w.ana.ok("POST", "/quick", Some(ask)).await;
    let chat = open(&w.node, &v);
    // It reads, and writes nothing by itself.
    chat.ok("ether_project_list", json!({})).await;
    for tool in [
        "ether_work_create",
        "ether_handover",
        "ether_project_archive",
    ] {
        chat.unknown(
            tool,
            json!({"project": "House", "title": "x", "brief": "x"}),
        )
        .await;
    }
    let act = |n: u32| {
        json!({"label": format!("Fix {n}"), "tool": "ether_handover",
            "input": {"project": "House", "brief": format!("Fix it {n}")}})
    };
    let four = json!({"actions": [act(1), act(2), act(3), act(4)]});
    let why = chat.refused("ether_action_propose", four).await;
    assert_eq!(why, "propose one to 3 actions");
    let bad = json!({"actions": [{"label": "x", "tool": "ether_schedule_create", "input": {}}]});
    chat.refused("ether_action_propose", bad).await;
    chat.ok("ether_action_propose", json!({"actions": [act(1), act(2)]}))
        .await;
    chat.ok("ether_action_propose", json!({"actions": [act(2), act(3)]}))
        .await;
    let path = format!("/cards?thread={}", chat.thread);
    let cards = w.ana.ok("GET", &path, None).await;
    let labels: Vec<String> = cards
        .as_array()
        .unwrap()
        .iter()
        .map(|c| s(&c["label"]))
        .collect();
    assert_eq!(labels, ["Fix 2", "Fix 3"]);
    // A button does not wait for anybody, and nothing ran.
    assert_eq!(w.ana.ok("GET", "/cards", None).await, json!([]));
    let n = w.threads().await.len();
    let first = format!("/cards/{}", s(&cards[0]["id"]));
    let c = w
        .ana
        .ok("POST", &first, Some(json!({"approve": true})))
        .await;
    assert_eq!(c["state"], "approved", "{c}");
    assert_eq!(w.threads().await.len(), n + 1);

    // The box: the chat itself is the text, and it needs the click too.
    let path = format!("/quick/{}/handover", chat.thread);
    let to = Some(json!({"project": w.house}));
    let c = w.ana.ok("POST", &path, to.clone()).await;
    assert_eq!(c["title"], "Start a thread with Rook in House");
    let text = s(&c["lines"][2]["text"]);
    assert!(text.contains("**Ana:** Why does it leak?"), "{text}");
    assert_eq!(w.ana.ok("POST", &path, to.clone()).await["id"], c["id"]);
    assert_eq!(w.threads().await.len(), n + 1);
    let (st, _) = w.ben.send("POST", &path, to).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let yes = Some(json!({"approve": true}));
    let c = w
        .ana
        .ok("POST", &format!("/cards/{}", s(&c["id"])), yes)
        .await;
    assert_eq!(c["state"], "approved");
    assert_eq!(w.threads().await.len(), n + 2);

    // The chat closes with its cards and its log.
    let sp = &w.node.app().spaces;
    let run = json!({"state": "done"});
    sp.patch::<Run>(&w.ana_space, &chat.run, run).await.unwrap();
    let late = w.node.app().now() + 48 * 3600 * 1000;
    let closed = ether::quick::sweep(w.node.app(), late).await.unwrap();
    assert_eq!(closed, std::slice::from_ref(&chat.thread));
    let left = sp.list::<ToolCard>(&w.ana_space, None).await.unwrap();
    assert!(
        left.iter()
            .all(|c| c.thread != chat.thread && c.state != CardState::Proposed)
    );
    assert!(w.calls(&chat).await.is_empty());
    assert_ne!(w.ana_space, w.ben_space);
    w.node.stop().await;
}

/// People comment on a work item too, and only those who read the project.
#[tokio::test(flavor = "multi_thread")]
async fn people_comment_on_a_work_item() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let new = |p: &str| Some(json!({"project": p, "title": "A task"}));
    let house = w.ana.ok("POST", "/work", new(&w.house)).await;
    let garden = w.ana.ok("POST", "/work", new(&w.garden)).await;
    let path = format!("/work/{}/comments", s(&house["id"]));
    let c = w
        .ben
        .ok("POST", &path, Some(json!({"body": "I do it"})))
        .await;
    assert_eq!(c["author_name"], "Ben");
    let (st, _) = w.ben.send("POST", &path, Some(json!({"body": " "}))).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let all = w.ana.ok("GET", &path, None).await;
    assert_eq!(all.as_array().unwrap().len(), 1);
    let path = format!("/work/{}/comments", s(&garden["id"]));
    for (m, b) in [("GET", None), ("POST", Some(json!({"body": "x"})))] {
        let (st, _) = w.ben.send(m, &path, b).await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    w.node.stop().await;
}
