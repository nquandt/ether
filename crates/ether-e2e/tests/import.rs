//! The import of a project from another tool, on a running node: a second
//! import changes only what is new, and the threads are history. Who may import,
//! and what each route takes, is in the tests of `ether-import`.

use ether::Node;
use ether_api::import::{Counts, ImportMessage};
use ether_client::client::Api;
use ether_client::import::apply::{Options, apply};
use ether_client::import::{
    Bundle, BundleItem, BundleThread, FORMAT, Head, Note, ProjectInfo, ThreadHead,
};
use ether_data::parts::ToolLine;
use ether_data::types::{AuthorKind, GitHost, ItemState, WorkItem};
use ether_testkit::{Client, membership};
use ether_trust::{ManualWall, OwnerKey};
use reqwest::StatusCode;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::test_node;

const DAY: u64 = 1_700_000_000_000;

/// A node, Ana who owns the deployment, and her project House with Ben. Rook is
/// an agent.
pub struct World {
    /// The key that lets more nodes into the deployment.
    pub owner: OwnerKey,
    pub node: Node,
    pub ana: Client,
    pub ben: Client,
    /// The cookie of Ana's session.
    pub session: String,
    /// What `ether import` of Ana asks with.
    api: Api,
    team: String,
    pub house: String,
}

pub async fn world(tmp: &TempDir) -> World {
    world_with(tmp, None).await
}

/// A node of the deployment of `owner`; `seal` as in the config.
pub async fn start(tmp: &TempDir, name: &str, owner: &OwnerKey, seal: Option<bool>) -> Node {
    let dir = tmp.path().join(name);
    let member = membership(owner, &dir, "dep-1", name);
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    cfg.seal_store = seal;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(1_800_000_000))
        .await
        .expect("node starts")
}

pub async fn world_with(tmp: &TempDir, seal: Option<bool>) -> World {
    let owner = OwnerKey::generate();
    let node = start(tmp, "node-1", &owner, seal).await;
    let base = format!("http://{}", node.http());
    let client = || Client::new(&format!("{base}/api/v1"));
    let (mut ana, mut ben) = (client(), client());
    let (code, _) = node.app().new_claim(true).await.unwrap();
    let claim = json!({"code": code, "name": "Ana"});
    ana.ok("POST", "/claim", Some(claim)).await;
    let session = ana.header("set-cookie").unwrap();
    let session = session.split(';').next().unwrap().to_string();
    let token = session.split_once('=').unwrap().1;
    let api = Api::new(&base, "test", Some(token.into())).unwrap();
    let inv = ana.ok("POST", "/invites", None).await;
    let claim = json!({"code": inv["code"], "name": "Ben"});
    let b = ben.ok("POST", "/claim", Some(claim)).await;
    node.sync_people().await.unwrap();
    ana.ok("PATCH", "/deployment", Some(json!({"mode": "team"})))
        .await;
    let echo = json!({"name": "Echo", "kind": "echo", "models": ["echo"], "default_model": "echo"});
    let be = ana.ok("POST", "/backends", Some(echo)).await;
    let rook = json!({"name": "Rook", "backend": be["id"], "projects": [], "budget_cents": 500});
    let rook = ana.ok("POST", "/agents", Some(rook)).await;
    let house =
        json!({"name": "House", "host": "github", "repo": "acme/house", "agent": rook["id"]});
    let house = ana.ok("POST", "/projects", Some(house)).await;
    let add = json!({"add_member": b["id"]});
    let path = format!("/projects/{}", s(&house["id"]));
    ana.ok("PATCH", &path, Some(add)).await;
    World {
        owner,
        node,
        ana,
        ben,
        session,
        api,
        team: s(&house["space"]),
        house: s(&house["id"]),
    }
}

pub fn s(v: &Value) -> String {
    v.as_str().unwrap_or_else(|| panic!("no text: {v}")).into()
}

fn message(id: &str, author: AuthorKind, text: &str, at: u64) -> ImportMessage {
    ImportMessage {
        id: id.into(),
        author,
        name: "Claude Code".into(),
        text: text.into(),
        at: DAY + at,
        tools: Vec::new(),
    }
}

fn thread(id: &str, parent: Option<&str>, messages: Vec<ImportMessage>) -> BundleThread {
    BundleThread {
        head: ThreadHead {
            id: id.into(),
            title: format!("Session {id}"),
            created: DAY,
            updated: DAY + 9_000,
            parent: parent.map(String::from),
        },
        messages,
    }
}

fn bundle() -> Bundle {
    let mut agent = message("m2", AuthorKind::Agent, "I ask a helper about MOSSGREEN", 2);
    agent.tools.push(ToolLine {
        title: "Started a helper: look".into(),
        command: None,
        failed: false,
        size: 7,
        output: None,
        thread: Some("helper".into()),
    });
    let first = message("m1", AuthorKind::Person, "Choose a color", 1);
    let mut b = Bundle {
        head: Head {
            format: FORMAT,
            source: "Claude Code".into(),
            made: DAY,
            ..Head::default()
        },
        project: ProjectInfo {
            name: "Palette".into(),
            repo: Some("acme/palette".into()),
            host: Some(GitHost::Github),
            ..ProjectInfo::default()
        },
        threads: vec![
            thread("main", None, vec![first, agent]),
            thread(
                "helper",
                Some("main"),
                vec![message("h1", AuthorKind::Agent, "Green is good", 3)],
            ),
        ],
        items: vec![BundleItem {
            id: "issue-1".into(),
            title: "Dark mode".into(),
            body: "Add it".into(),
            state: ItemState::Doing,
            labels: vec!["ui".into()],
            comments: Vec::new(),
            links: Vec::new(),
            created: DAY,
            updated: DAY,
        }],
        notes: vec![Note {
            name: "MEMORY.md".into(),
            text: "The owner likes green".into(),
        }],
        ..Bundle::default()
    };
    b.add_file("f1", "main", "plan.html", DAY, b"<h1>one</h1>".to_vec());
    b
}

fn into(project: &str) -> Options {
    Options {
        project: Some(project.into()),
        ..Options::default()
    }
}

fn counts(added: u64, changed: u64, same: u64) -> Counts {
    Counts {
        added,
        changed,
        same,
    }
}

async fn listed(c: &mut Client) -> Vec<Value> {
    let v = c.ok("GET", "/threads", None).await;
    let all = v.as_array().unwrap().iter();
    all.filter(|t| t["imported"].is_object()).cloned().collect()
}

async fn view(c: &mut Client, t: &Value) -> Value {
    let path = format!("/s/{}/threads/{}", s(&t["space"]), s(&t["id"]));
    c.ok("GET", &path, None).await
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_import_changes_only_what_is_new() {
    let tmp = TempDir::new().unwrap();
    let mut w: World = world(&tmp).await;
    let quiet = &mut |_: &str| {};
    let mut b = bundle();

    // A dry run counts, and writes nothing.
    let dry = Options {
        dry_run: true,
        ..into("house")
    };
    let r = apply(&w.api, &b, &dry, quiet).await.unwrap();
    assert_eq!(r.messages, counts(4, 0, 0));
    assert_eq!((r.files, r.items), (counts(1, 0, 0), counts(1, 0, 0)));
    assert!(listed(&mut w.ana).await.is_empty());

    let r = apply(&w.api, &b, &into("house"), quiet).await.unwrap();
    assert_eq!((r.project.as_str(), r.new_project), ("House", false));
    assert_eq!((r.threads, r.messages), (3, counts(4, 0, 0)));
    assert_eq!((r.files, r.items), (counts(1, 0, 0), counts(1, 0, 0)));
    assert!(r.skipped.is_empty(), "{:?}", r.skipped);
    let r = apply(&w.api, &b, &into("house"), quiet).await.unwrap();
    assert_eq!(r.messages, counts(0, 0, 4));
    assert_eq!((r.files, r.items), (counts(0, 0, 1), counts(0, 0, 1)));

    // The session went on: one more message, one other text, a new version
    // of the page. What the source lost stays.
    b.threads[0].messages.remove(0);
    b.threads[0].messages[0].text = "I chose MOSSGREEN".into();
    let last = message("m3", AuthorKind::Person, "Good", 5);
    b.threads[0].messages.push(last);
    b.files.clear();
    b.add_file("f2", "main", "plan.html", DAY + 5, b"<h1>two</h1>".to_vec());
    let r = apply(&w.api, &b, &into("house"), quiet).await.unwrap();
    assert_eq!(r.messages, counts(1, 1, 2));
    assert_eq!(r.files, counts(1, 0, 0));

    // The helper is not in the list; the tool line links to it.
    let list = listed(&mut w.ana).await;
    let titles: Vec<String> = list.iter().map(|t| s(&t["title"])).collect();
    assert_eq!(titles, ["Session main", "Notes from Claude Code"]);
    let v = view(&mut w.ana, &list[0]).await;
    let m = v["messages"].as_array().unwrap();
    let texts: Vec<String> = m.iter().map(|m| s(&m["body"])).collect();
    assert_eq!(texts, ["Choose a color", "I chose MOSSGREEN", "Good"]);
    assert_eq!(m[0]["author_name"], "Ana");
    assert_eq!(m[0]["created"], DAY + 1);
    let helper = json!({"space": list[0]["space"], "id": m[1]["tools"][0]["thread"]});
    let h = view(&mut w.ana, &helper).await;
    assert_eq!(h["messages"][0]["body"], "Green is good");
    assert_eq!(h["thread"]["imported"]["parent"], list[0]["id"]);
    let files = format!("/s/{}/threads/{}/files", w.team, s(&list[0]["id"]));
    let f = w.ana.ok("GET", &files, None).await;
    let versions: Vec<u64> = f
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["version"].as_u64().unwrap())
        .collect();
    assert_eq!(versions, [1, 2]);
    let sp = &w.node.app().spaces;
    let items = sp.first::<WorkItem>(&w.team, Some(&w.house));
    let items = items.await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].body, "Add it\n\nLabels: ui");
    assert_eq!(items[0].state, ItemState::Doing);

    // The other people of the project find it.
    assert_eq!(listed(&mut w.ben).await.len(), 2);
    let hits = w.ben.ok("GET", "/search?q=MOSSGREEN", None).await;
    assert!(hits.to_string().contains("MOSSGREEN"), "{hits}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_import_keeps_personal_thread_details() {
    let tmp = TempDir::new().unwrap();
    let mut w: World = world(&tmp).await;
    let mut bundle = bundle();
    apply(&w.api, &bundle, &into(&w.house), &mut |_| {})
        .await
        .unwrap();
    let thread = &listed(&mut w.ana).await[0];
    let path = format!("/s/{}/threads/{}", s(&thread["space"]), s(&thread["id"]));
    w.ana
        .ok(
            "PATCH",
            &path,
            Some(json!({
                "title": "Person's title",
                "note": "Keep this note",
                "tags": ["Review"],
                "links": [{"url": "https://example.com/change", "text": "Change"}]
            })),
        )
        .await;
    bundle.threads[0].head.title = "Title from source changed".into();
    apply(&w.api, &bundle, &into(&w.house), &mut |_| {})
        .await
        .unwrap();
    let thread = &listed(&mut w.ana).await[0];
    let view = view(&mut w.ana, thread).await;
    assert_eq!(view["thread"]["title"], "Person's title");
    assert_eq!(view["thread"]["past_titles"], json!(["Session main"]));
    assert_eq!(view["thread"]["note"], "Keep this note");
    assert_eq!(view["thread"]["tags"], json!(["Review"]));
    assert_eq!(
        view["thread"]["links"][0]["url"],
        "https://example.com/change"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_imported_thread_is_history() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    apply(&w.api, &bundle(), &into(&w.house), &mut |_| {})
        .await
        .unwrap();
    let t = &listed(&mut w.ana).await[0];
    assert_eq!(t["state"], "done");
    let at = format!("/s/{}/threads/{}", s(&t["space"]), s(&t["id"]));
    let text = json!({"text": "Go on"});
    for (path, body) in [("messages", Some(text)), ("pr", None)] {
        let (st, v) = w.ana.send("POST", &format!("{at}/{path}"), body).await;
        assert_eq!(st, StatusCode::CONFLICT, "{path}: {v}");
        assert!(s(&v["message"]).contains("start a new thread"), "{v}");
    }
    let v = w.ana.ok("GET", &at, None).await;
    assert_eq!(v["messages"].as_array().unwrap().len(), 2);
    assert!(v["run"].is_null());
}

/// Over the limit of one request, and over the default limit of a body.
#[tokio::test(flavor = "multi_thread")]
async fn a_long_session_and_a_large_file_come_whole() {
    let tmp = TempDir::new().unwrap();
    let mut w = world_with(&tmp, Some(true)).await;
    let mut b = bundle();
    b.threads.truncate(1);
    b.threads[0].messages = (0..1_050)
        .map(|n| message(&n.to_string(), AuthorKind::Agent, &format!("text {n}"), n))
        .collect();
    let big: Vec<u8> = (0..4_000_000u32).map(|n| (n % 251) as u8).collect();
    b.add_file("big", "main", "big.bin", DAY, big);
    let r = apply(&w.api, &b, &into("House"), &mut |_| {})
        .await
        .unwrap();
    assert_eq!(r.messages, counts(1_051, 0, 0));
    assert_eq!((r.files, r.skipped.len()), (counts(2, 0, 0), 0));
    let t = &listed(&mut w.ana).await[0];
    let v = view(&mut w.ana, t).await;
    let m = v["messages"].as_array().unwrap();
    assert_eq!(m.len(), 1_050);
    assert_eq!(m[1_049]["body"], "text 1049");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_makes_the_project_that_is_not_there() {
    let tmp = TempDir::new().unwrap();
    let w = world(&tmp).await;
    let quiet = &mut |_: &str| {};
    let mut b = bundle();
    // A team project acts as an agent.
    let o = Options::default();
    let e = apply(&w.api, &b, &o, quiet).await.unwrap_err();
    assert!(e.contains("acts as an agent"), "{e}");
    let o = Options {
        agent: Some("rook".into()),
        ..o
    };
    let r = apply(&w.api, &b, &o, quiet).await.unwrap();
    assert_eq!((r.project.as_str(), r.new_project), ("Palette", true));
    let r = apply(&w.api, &b, &o, quiet).await.unwrap();
    assert!(!r.new_project);
    assert_eq!(r.messages.added, 0);
    b.project.repo = None;
    let e = apply(&w.api, &b, &into("Other"), quiet).await.unwrap_err();
    assert!(e.contains("does not say its repository"), "{e}");
}
