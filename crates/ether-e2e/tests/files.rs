//! The files that a run saves for people, on a running node: the call of the
//! tool with a run token, the end of the files with a quick chat, and the
//! answer of another node. The versions, the limits, who can read a file and
//! how a browser gets it are in the tests of `ether-files`.

use data_encoding::BASE64;
use ether::Node;
use ether_data::model::DEPLOYMENT;
use ether_data::parts::GatewayLimits;
use ether_data::saved_files::SavedFile;
use ether_data::tool_types::ToolCall;
use ether_data::types::{BackendKind, Person, Run, Thread};
use ether_run_tokens::{self as run_tokens, Route, RunAudit};
use reqwest::StatusCode;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::import::{World, s, start, world, world_with};

const TOOL: &str = "ether_file_save";
const PAGE: &str = "<!doctype html><h1>PLAIN-TEXT-MARK</h1><script>1</script>";

/// A run that calls tools, as its runner does.
pub struct Call {
    pub url: String,
    pub space: String,
    pub thread: String,
    pub run: String,
}

impl Call {
    /// A thread of Ana with a run, and a token for the run. The node has no
    /// run slots, so the run waits.
    pub async fn new(w: &mut World, thread: Value) -> Call {
        let v = w.ana.ok("POST", "/threads", Some(thread)).await;
        Call::open(w, &v)
    }

    /// The same for a thread of Ben.
    pub async fn of_ben(w: &mut World, thread: Value) -> Call {
        let v = w.ben.ok("POST", "/threads", Some(thread)).await;
        Call::open(w, &v)
    }

    /// A token for the run of the thread view `v`.
    pub fn open(w: &World, v: &Value) -> Call {
        let (space, run) = (s(&v["thread"]["space"]), s(&v["run"]["id"]));
        let token = format!("tok-files-{run}");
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
            core: w.node.app().core.clone(),
            space: space.clone(),
            run: run.clone(),
            calls: 0,
        };
        run_tokens::open_run(&token, route, GatewayLimits::default(), audit);
        Call {
            url: format!("http://{}/gw/{token}", w.node.gateway()),
            space,
            thread: s(&v["thread"]["id"]),
            run,
        }
    }

    pub async fn send(&self, tool: &str, input: Value) -> (StatusCode, String) {
        let http = reqwest::Client::new();
        let req = http.post(format!("{}/ether/{tool}", self.url)).json(&input);
        let r = req.send().await.unwrap();
        (r.status(), r.text().await.unwrap())
    }

    /// Saves a file: its ID, from the link of the answer.
    pub async fn save(&self, name: &str) -> String {
        let (st, t) = self.send(TOOL, input(name)).await;
        assert_eq!(st, StatusCode::OK, "{t}");
        let v: Value = serde_json::from_str(&t).unwrap();
        assert_eq!(v["result"], "ok", "{v}");
        let at = format!("/threads/{}/{}/files/", self.space, self.thread);
        s(&v["link"]).strip_prefix(&at).expect("a link").to_string()
    }

    async fn refused(&self, tool: &str, input: Value) -> String {
        let (st, t) = self.send(tool, input).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{t}");
        t
    }

    /// The path of the files of the thread.
    pub fn list(&self) -> String {
        format!("/s/{}/threads/{}/files", self.space, self.thread)
    }
}

fn input(name: &str) -> Value {
    json!({"path": format!("out/{name}"), "name": null, "data": BASE64.encode(PAGE.as_bytes())})
}

/// Opens a file in a frame, as a browser does, with the session `cookie`.
async fn get(node: &Node, cookie: &str, path: &str) -> (StatusCode, HeaderMap, Vec<u8>) {
    let url = format!("http://{}/api/v1{path}", node.http());
    let r = reqwest::Client::new().get(url).header("cookie", cookie);
    let r = r.header("sec-fetch-dest", "iframe").send().await.unwrap();
    let (st, h) = (r.status(), r.headers().clone());
    (st, h, r.bytes().await.unwrap().to_vec())
}

fn text<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).map_or("", |v| v.to_str().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_of_the_tool_saves_a_file_and_is_in_the_log() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = Call::new(&mut w, json!({"text": "Draw a page"})).await;
    let one = run.save("report.html").await;
    // The versions say what is there already, so each call has its record.
    assert_eq!(run.save("report.html").await, one);
    // A model that calls the tool through the other one has no bytes.
    let call = json!({"name": TOOL, "input": {"path": "/etc/passwd"}});
    let why = run.refused("ether_tool_call", call).await;
    assert!(why.contains("the file did not come with the call"), "{why}");
    let why = run.refused(TOOL, json!({"path": 1})).await;
    assert!(why.starts_with("the input does not fit: "), "{why}");

    // The record of the calls says who and when, not what is in the file.
    let sp = &w.node.app().spaces;
    let calls = sp.first::<ToolCall>(&run.space, Some(&run.run)).await;
    let calls = calls.unwrap();
    assert_eq!(calls.len(), 4);
    let log = serde_json::to_string(&calls).unwrap();
    assert!(!log.contains("PLAIN-TEXT-MARK") && !log.contains(&BASE64.encode(PAGE.as_bytes())));

    // Ana is removed: her run saves nothing.
    let me = w.ana.ok("GET", "/me", None).await;
    let gone = json!({"removed": true});
    sp.patch::<Person>(DEPLOYMENT, &s(&me["person"]["id"]), gone)
        .await
        .unwrap();
    w.node.sync_people().await.unwrap();
    let why = run.refused(TOOL, input("b.html")).await;
    assert!(why.contains("no access to Ether any more"), "{why}");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_files_go_with_the_thread() {
    let tmp = TempDir::new().unwrap();
    // This store is sealed: the bytes are not there in the clear.
    let mut w = world_with(&tmp, Some(true)).await;
    let run = Call::new(&mut w, json!({"text": "Draw a page"})).await;
    let id = run.save("page.html").await;
    let path = format!("{}/{id}/content", run.list());
    let (_, _, data) = get(&w.node, &w.session, &path).await;
    assert_eq!(data, PAGE.as_bytes());
    let app = w.node.app();
    let bucket = app.spaces.bucket();
    let at = format!("files/{}/{}/", run.space, run.thread);
    let keys = ether_lease::ObjectStore::list(&bucket, &at).await.unwrap();
    assert_eq!(keys.len(), 1, "{keys:?}");
    let got = ether_lease::ObjectStore::get(&bucket, &keys[0]).await;
    let (raw, _) = got.unwrap().unwrap();
    assert!(!raw.windows(5).any(|b| b == b"PLAIN"));

    // The only thread that goes is a quick chat that closes.
    let sp = &app.spaces;
    let mut t = sp.get::<Thread>(&run.space, &run.thread).await;
    let t = t.as_mut().unwrap().as_mut().unwrap();
    t.quick = true;
    t.expires = Some(app.now());
    sp.put(&run.space, t).await.unwrap();
    let done = json!({"state": "done"});
    sp.patch::<Run>(&run.space, &run.run, done).await.unwrap();
    let late = app.now() + 48 * 3600 * 1000;
    let closed = ether_threads::quick::sweep(app, late).await.unwrap();
    assert_eq!(closed, std::slice::from_ref(&run.thread));
    let keys = ether_lease::ObjectStore::list(&bucket, &at).await.unwrap();
    assert!(keys.is_empty(), "{keys:?}");
    let left = sp.first::<SavedFile>(&run.space, Some(&run.thread)).await;
    assert!(left.unwrap().is_empty());
    for p in [run.list(), path] {
        let (st, _) = w.ana.send("GET", &p, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{p}");
    }
    w.node.stop().await;
}

/// The leader answers for the other node, with all headers.
#[tokio::test(flavor = "multi_thread")]
async fn another_node_gives_the_same_answer() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let task = json!({"text": "Fix the roof", "project": w.house});
    let run = Call::new(&mut w, task).await;
    let id = run.save("a.html").await;
    let two = start(&tmp, "node-2", &w.owner, None).await;
    let path = format!("{}/{id}/content?scripts=1", run.list());
    let (st, h, data) = get(&two, &w.session, &path).await;
    assert_eq!((st, data.as_slice()), (StatusCode::OK, PAGE.as_bytes()));
    assert_eq!(text(&h, "ether-forwarded"), "1");
    let (_, here, _) = get(&w.node, &w.session, &path).await;
    for k in [
        "content-security-policy",
        "content-disposition",
        "content-type",
        "x-content-type-options",
        "cache-control",
    ] {
        assert!(!text(&h, k).is_empty() && h.get(k) == here.get(k), "{k}");
    }
    let (st, _, _) = get(&two, "", &path).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    two.stop().await;
    w.node.stop().await;
}
