//! Helpers (docs/design/helpers.md), over the whole run path: this is a part
//! of runpath.rs. The Echo model makes the calls that a task lists in its
//! `then tool` lines, in order, and then says what the tools said; the task
//! of a helper is such a list too.
//!
//! A helper that must still work while the test looks does not end its turn
//! by itself ([`endless`]), so no test depends on who is faster.

use super::*;

use ether_helpers as helpers;

use crate::test_node;

/// One line of a task: a call of `tool`.
fn then(tool: &str, args: Value) -> String {
    // The fake Pi looks for its own words in the text of a task. Those of a
    // helper are in the arguments here: they must not work for the parent.
    let args = args.to_string().replace("keep the", "keep \\u0074he");
    format!("then tool {tool} {args}\n")
}

fn task(calls: &[String]) -> String {
    format!("Do this:\n{}", calls.concat())
}

fn start(title: &str, calls: &[String]) -> String {
    then(
        ether_api::helpers::START,
        json!({"title": title, "task": task(calls)}),
    )
}

/// A helper that writes one file and then never ends its turn, as long as
/// its sandbox lives.
fn endless(title: &str) -> String {
    let task = "Write the notes, keep the state";
    then(
        ether_api::helpers::START,
        json!({"title": title, "task": task}),
    )
}

fn wait() -> String {
    then(ether_api::helpers::WAIT, json!({}))
}

fn write(path: &str, content: &str) -> String {
    then("write", json!({"path": path, "content": content}))
}

fn take(helper: &str) -> String {
    then(ether_api::helpers::TAKE, json!({"helper": helper}))
}

fn read(path: &str) -> String {
    then("read", json!({"path": path}))
}

async fn on(slots: usize, at_once: u32) -> World {
    let mut w = world_with(On::Github, |c| c.slots = slots).await;
    let path = format!("/projects/{}", w.project);
    let set = json!({"helpers": {"on": true, "at_once": at_once}});
    let p = w.c.ok("PATCH", &path, set).await;
    assert_eq!(p["helpers"], json!({"on": true, "at_once": at_once}));
    w
}

impl World {
    async fn ends(&mut self, path: &str) -> Value {
        self.ends_and(path, |_| true).await
    }

    /// The outbox opens the PR, often after the end of the run.
    async fn ends_with_pr(&mut self, path: &str) -> Value {
        self.ends_and(path, |v| v["thread"]["prs"][0].is_object())
            .await
    }

    async fn ends_and(&mut self, path: &str, and: impl Fn(&Value) -> bool) -> Value {
        let v = self
            .c
            .wait("the end of the parent", path, |v| {
                v["run"]["state"] == "done" && v["thread"]["state"] != "running" && and(v)
            })
            .await;
        // A refused call is an error step too, so not `in_one_go`.
        let tries = v["steps"].as_array().unwrap().iter();
        let failed: Vec<&Value> = tries
            .filter(|s| s["title"].as_str().unwrap().starts_with("Failed"))
            .collect();
        assert!(failed.is_empty(), "a try failed: {failed:#?}");
        v
    }

    /// The parent waits, and `n` helpers work.
    async fn waits(&mut self, path: &str, n: usize) -> Value {
        self.c
            .wait("the wait", path, |v| {
                let works = |h: &&Value| h["state"] == "running";
                let at_work = v["helpers"].as_array().unwrap().iter().filter(works);
                v["run"]["state"] == "needs_input" && at_work.count() == n
            })
            .await
    }

    fn helper(&self, v: &Value, i: usize) -> String {
        let id = v["helpers"][i]["id"].as_str().expect("a helper");
        format!("/s/{}/threads/{id}", self.space)
    }

    /// The first tool step of the helper is saved.
    async fn works(&mut self, helper: &str) {
        self.c
            .wait("the step of the helper", helper, |v| {
                let steps = v["steps"].as_array();
                steps.is_some_and(|s| s.iter().any(|s| s["kind"] == "tool"))
            })
            .await;
    }

    async fn stopped(&mut self, helper: &str) {
        self.c
            .wait("the stop of the helper", helper, |v| {
                v["run"]["state"] == "stopped"
            })
            .await;
    }
}

/// The helper reads the change of its parent that is in no commit, but no
/// secret file, and its report is in the answer of the wait. It is in no
/// list, and nothing of it is pushed.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_reads_the_change_of_its_parent_and_reports() {
    if !enabled() {
        return;
    }
    let mut w = on(2, 3).await;
    let secret = format!("TOKEN={ENV_SECRET}");
    let path = w
        .thread(&task(&[
            then(
                "write",
                json!({"path": "app/plan.txt", "content": "the plan"}),
            ),
            then("write", json!({"path": "app/.env", "content": secret})),
            start(
                "Read the plan",
                &[
                    read("app/README.md"),
                    read("app/plan.txt"),
                    read("app/.env"),
                    then("write", json!({"path": "app/mine.txt", "content": "x"})),
                    then("push", json!({"folder": "app", "branch": "ether/helper"})),
                    // A second level.
                    start("Deeper", &[read("app/plan.txt")]),
                ],
            ),
            wait(),
        ]))
        .await;
    let v = w.ends_with_pr(&path).await;
    let said = last_agent_message(&v);
    assert!(said.contains("\"Read the plan\""), "{said}");
    assert!(said.contains("finished. It changed "), "{said}");
    assert!(said.contains("Its report:"), "{said}");
    assert!(said.contains("app/README.md: # App"), "{said}");
    assert!(said.contains("app/plan.txt: the plan"), "{said}");
    assert!(said.contains("app/.env: no such file"), "{said}");
    assert!(said.contains("No push: "), "{said}");
    assert!(said.contains("no tool ether_subagent_start"), "{said}");

    // The page of the parent.
    let all = v["helpers"].as_array().unwrap();
    assert_eq!(all.len(), 1, "{all:#?}");
    assert_eq!(all[0]["title"], "Read the plan");
    assert_eq!(all[0]["state"], "done");
    assert!(all[0]["ended"].is_u64(), "{all:#?}");
    assert!(v["thread"]["state"] != "needs_you", "{v:#}");

    // The page of the helper.
    let at = w.helper(&v, 0);
    let (st, h) = w.c.send("GET", &at, None).await;
    assert_eq!(st, StatusCode::OK, "{h}");
    assert_eq!(h["parent"]["id"], v["thread"]["id"]);
    assert_eq!(h["thread"]["prs"], json!([]));
    assert!(!h.to_string().contains(ENV_SECRET), "{h:#}");

    // Only the PR of the parent, with none of the helper's files.
    let pulls: Vec<Pull> = w.gh.lock().unwrap().pulls.clone();
    assert_eq!(pulls.len(), 1, "{pulls:?}");
    let mut branches = w.branches();
    branches.sort();
    let mut want = vec![pulls[0].1.clone(), "main".to_string()];
    want.sort();
    assert_eq!(branches, want);
    let files = git(&w.bare, &["ls-tree", "--name-only", &pulls[0].1]);
    assert!(files.contains("plan.txt"), "{files}");
    assert!(!files.contains("mine.txt"), "{files}");

    // In no list, but a search finds it and says whose it is.
    let id = h["thread"]["id"].as_str().unwrap().to_string();
    for list in ["/threads", "/inbox"] {
        let (st, l) = w.c.send("GET", list, None).await;
        assert_eq!(st, StatusCode::OK, "{list}: {l}");
        assert!(!l.to_string().contains(&id), "{list}: {l:#}");
    }
    let (st, found) = w.c.send("GET", "/search?q=plan.txt", None).await;
    assert_eq!(st, StatusCode::OK, "{found}");
    let hits = found["hits"].as_array().unwrap();
    let hit = hits
        .iter()
        .find(|h| h["thread"] == id.as_str())
        .unwrap_or_else(|| panic!("no hit: {found:#}"));
    assert_eq!(hit["parent"]["id"], v["thread"]["id"], "{hit:#}");
    // A person writes to the parent, not to it.
    let (st, r) =
        w.c.send(
            "POST",
            &format!("{at}/messages"),
            Some(json!({"text": "Hi"})),
        )
        .await;
    assert!(st.is_client_error(), "{st} {r}");
    assert!(r.to_string().contains("works for another agent"), "{r}");
    // The node refuses the second level, whatever the tools say.
    let run = h["run"]["id"].as_str().unwrap();
    let app = w.node.app();
    let run = app.spaces.get::<Run>(&w.space, run).await.unwrap().unwrap();
    assert_eq!(
        helpers::limit(app, &run).await.unwrap(),
        Err("a subagent cannot start another subagent".to_string())
    );
    w.node.stop().await;
}

/// One slot: the parent gives its place to its helpers, and comes back.
#[tokio::test(flavor = "multi_thread")]
async fn a_parent_and_its_helpers_share_one_slot() {
    if !enabled() {
        return;
    }
    let mut w = on(1, 2).await;
    let path = w
        .thread(&task(&[
            start("First", &[read("app/README.md")]),
            start("Second", &[read("app/none.txt")]),
            then(ether_api::helpers::WAIT, json!({"all": true})),
        ]))
        .await;
    let v = w.ends(&path).await;
    let said = last_agent_message(&v);
    assert!(said.contains("app/README.md: # App"), "{said}");
    assert!(said.contains("app/none.txt: no such file"), "{said}");
    let steps = v["steps"].to_string();
    assert!(steps.contains("Waited for 2 subagents"), "{steps}");
    w.node.stop().await;
}

/// Two helpers work at the same time, a third one has no place. A question
/// goes to the parent, not to a person, and its answer brings the helper to
/// its report.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_asks_its_parent_and_a_third_one_has_no_place() {
    if !enabled() {
        return;
    }
    let mut w = on(3, 2).await;
    let ask = then("ask_person", json!({"question": "Which branch?"}));
    let path = w
        .thread(&task(&[
            start("Asks", &[ask]),
            endless("Works on"),
            start("Third", &[read("app/README.md")]),
            wait(),
            then(
                ether_api::helpers::MESSAGE,
                json!({"helper": "$2", "message": "Faster"}),
            ),
            then(
                ether_api::helpers::MESSAGE,
                json!({"helper": "$1", "message": "The main one"}),
            ),
            then(ether_api::helpers::WAIT, json!({"helpers": ["$1"]})),
            then(ether_api::helpers::STOP, json!({"helper": "$2"})),
        ]))
        .await;
    let v = w.ends(&path).await;
    let said = last_agent_message(&v);
    assert!(said.contains("2 subagents work already"), "{said}");
    assert!(said.contains("asks you:\n\nWhich branch?"), "{said}");
    assert!(said.contains("so it takes no message"), "{said}");
    assert!(
        said.contains("finished. Its report:\n\nThe tools said:\n\nThe main one"),
        "{said}"
    );
    assert_eq!(v["helpers"].as_array().unwrap().len(), 2, "{v:#}");
    let second = w.helper(&v, 1);
    w.stopped(&second).await;
    // No person was asked.
    let (st, inbox) = w.c.send("GET", "/inbox", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!inbox.to_string().contains("Which branch?"), "{inbox:#}");
    w.node.stop().await;
}

/// More work for a helper that finished: it goes on in its own thread.
#[tokio::test(flavor = "multi_thread")]
async fn a_finished_helper_takes_more_work() {
    if !enabled() {
        return;
    }
    let mut w = on(2, 1).await;
    let more = task(&[read("app/README.md"), read("app/mine.txt")]);
    let path = w
        .thread(&task(&[
            start(
                "Reader",
                &[then(
                    "write",
                    json!({"path": "app/mine.txt", "content": "my note"}),
                )],
            ),
            wait(),
            then(
                ether_api::helpers::MESSAGE,
                json!({"helper": "$1", "message": more}),
            ),
            wait(),
        ]))
        .await;
    let v = w.ends(&path).await;
    let said = last_agent_message(&v);
    assert!(said.contains("Wrote app/mine.txt"), "{said}");
    assert!(said.contains("app/README.md: # App"), "{said}");
    assert!(said.contains("app/mine.txt: my note"), "{said}");
    assert_eq!(v["helpers"].as_array().unwrap().len(), 1, "{v:#}");
    w.node.stop().await;
}

/// New projects allow subagents; a stored off setting and deployment limits still apply.
#[tokio::test(flavor = "multi_thread")]
async fn new_projects_allow_subagents_and_stored_off_stays_off() {
    if !enabled() {
        return;
    }
    let mut w = world().await;
    let text = task(&[start("One", &[read("app/README.md")]), wait()]);
    let path = w.thread(&text).await;
    let v = w.ends(&path).await;
    let said = last_agent_message(&v);
    assert!(!said.contains("no tool ether_subagent_start"), "{said}");
    assert_eq!(v["helpers"].as_array().unwrap().len(), 1, "{v:#}");
    let id = v["run"]["id"].as_str().unwrap();
    let app = w.node.app();
    let run = app.spaces.get::<Run>(&w.space, id).await.unwrap().unwrap();
    assert_eq!(helpers::limit(app, &run).await.unwrap(), Ok(3));

    // An explicit stored off remains off, and the deployment limit still wins.
    let project = format!("/projects/{}", w.project);
    w.c.ok(
        "PATCH",
        &project,
        json!({"helpers": {"on": false, "at_once": 3}}),
    )
    .await;
    assert!(helpers::limit(app, &run).await.unwrap().is_err());
    w.c.ok(
        "PATCH",
        &project,
        json!({"helpers": {"on": true, "at_once": 3}}),
    )
    .await;
    assert_eq!(helpers::limit(app, &run).await.unwrap(), Ok(3));
    w.c.ok("PATCH", "/deployment", json!({"helpers_max": 2}))
        .await;
    assert_eq!(helpers::limit(app, &run).await.unwrap(), Ok(2));
    w.c.ok("PATCH", "/deployment", json!({"helpers_max": 0}))
        .await;
    assert!(helpers::limit(app, &run).await.unwrap().is_err());
    w.node.stop().await;
}

/// Starts at the same moment do not both take the last place, and a call
/// that comes again starts nothing more.
#[tokio::test(flavor = "multi_thread")]
async fn starts_at_the_same_moment_keep_the_limit() {
    let _grouped = test_node::grouped();
    if !enabled() {
        return;
    }
    let mut w = on(2, 2).await;
    let path = w.thread(&task(&[endless("One"), wait()])).await;
    let v = w.waits(&path, 1).await;
    let id = v["run"]["id"].as_str().unwrap();
    let app = w.node.app();
    let run = app.spaces.get::<Run>(&w.space, id).await.unwrap().unwrap();
    let args = json!({"title": "Two", "task": "Read"});
    let call = |id: &'static str| {
        helpers::on_call(
            &app.helpers,
            "dep-1",
            &run,
            id,
            ether_api::helpers::START,
            &args,
            None,
        )
    };
    let (a, b, c) = tokio::join!(call("call-a"), call("call-b"), call("call-c"));
    let all = [("call-a", a), ("call-b", b), ("call-c", c)];
    let mut good = all.iter().filter(|(_, r)| r.is_ok());
    let (first, said) = good.next().expect("one start");
    assert!(good.next().is_none(), "{all:?}");
    assert_eq!(&call(first).await, said);
    let of = ether_core::work::helpers_of(app, &w.space, &run.thread).await;
    assert_eq!(of.unwrap().len(), 2);
    w.c.ok("POST", &format!("{path}/stop"), json!({})).await;
    let (one, two) = (w.helper(&v, 0), {
        let v = w.c.send("GET", &path, None).await.1;
        w.helper(&v, 1)
    });
    w.stopped(&one).await;
    w.stopped(&two).await;
    w.node.stop().await;
}

/// The files that go along, of a run with several repositories: the change of
/// the ones that the helper gets, in pieces of its own. No ignored or secret
/// file, and no commits that hold one.
#[tokio::test(flavor = "multi_thread")]
async fn only_the_change_of_the_parent_goes_along() {
    use data_encoding::BASE64;
    use ether_checkpoints::{Scope, for_helper, from_helper};
    use ether_runner_protocol::Down;

    async fn put(node: &Node, s: &Scope, data: &str) -> String {
        let data = BASE64.encode(data.as_bytes());
        match s
            .on_put(&node.app().step_files, "c".into(), false, &data)
            .await
        {
            Down::FileRef { r#ref, .. } => r#ref.unwrap(),
            other => panic!("{other:?}"),
        }
    }
    async fn get(node: &Node, s: &Scope, r: &str) -> String {
        match s.on_get(&node.app().step_files, "c".into(), r).await {
            Down::FileData { data, .. } => {
                String::from_utf8(BASE64.decode(data.unwrap().as_bytes()).unwrap()).unwrap()
            }
            other => panic!("{other:?}"),
        }
    }
    let w = world().await;
    let node = &w.node;
    let scope = |thread: &str| Scope {
        deployment: "dep-1".into(),
        space: "default".into(),
        thread: thread.into(),
        owner: "person:ana".into(),
        meter: Default::default(),
    };
    let (from, to) = (scope("th-a"), scope("th-b"));
    let blob = |r: &str| json!({"size": 1, "pieces": [{"ref": r}]});
    let (one, two, three) = (
        put(node, &from, "change one").await,
        put(node, &from, "change two").await,
        put(node, &from, "change three").await,
    );
    let pack = put(node, &from, "commits").await;
    // A sealed piece has another kind of ref.
    let sealed = format!("s{}", "0a".repeat(16));
    let repo = |folder: &str, patch: &str, pack: &str| {
        json!({
            "folder": folder, "patch": blob(patch), "git": {"pack": blob(pack)}, "git_lost": null,
            "files": [{"path": ".env", "mode": 384, "size": 1, "pieces": [{"ref": sealed}]}],
        })
    };
    let m = json!({
        "v": 1, "clones": [{"path": "x"}], "skipped": [{"path": "y"}], "more": 2,
        "files": [{"path": "keep.txt", "pieces": [{"ref": one}]}],
        "repos": [repo("api", &one, &pack), repo("web", &two, &sealed), repo("ops", &three, &pack)],
    });
    let m = put(node, &from, &m.to_string()).await;
    let state = json!({"files": {"manifest": [m], "change": true}});
    // The helper gets two of the three.
    let folders = ["api".to_string(), "web".to_string()];
    let got = for_helper(&node.app().step_files, &from, &to, &state, &folders).await;
    let got = got.unwrap().expect("a change");
    assert_eq!(got["change"], true);
    let copy = get(node, &to, got["manifest"][0].as_str().unwrap()).await;
    assert!(!copy.contains(&sealed) && !copy.contains(".env"), "{copy}");
    assert!(!copy.contains("keep.txt"), "{copy}");
    let copy: Value = serde_json::from_str(&copy).unwrap();
    let r = |p: &str| {
        let r = copy.pointer(p).and_then(Value::as_str);
        r.unwrap_or_else(|| panic!("no {p}: {copy:#}")).to_string()
    };
    let api = r("/repos/0/patch/pieces/0/ref");
    assert_ne!(api, one);
    assert_eq!(get(node, &to, &api).await, "change one");
    let commits = r("/repos/0/git/pack/pieces/0/ref");
    assert_eq!(get(node, &to, &commits).await, "commits");
    let web = r("/repos/1/patch/pieces/0/ref");
    assert_eq!(get(node, &to, &web).await, "change two");
    assert_eq!(copy["repos"][1]["git"], Value::Null);
    assert!(r("/repos/1/git_lost").contains("secret file"));
    assert_eq!(copy["repos"][2]["patch"], Value::Null);
    assert_eq!(copy["repos"][2]["git"], Value::Null);

    // The way back. A new helper has no change of its own yet.
    let folder = |r: &Value| r["folder"].as_str().map(|f| format!("my-{f}"));
    let mut m = copy.clone();
    for r in m["repos"].as_array_mut().unwrap() {
        r["start"] = json!("abc");
        r["name"] = json!("o/r");
    }
    let state = |m: String| json!({"files": {"manifest": [m], "change": true}});
    let none = put(node, &to, &m.to_string()).await;
    let none = from_helper(&node.app().step_files, &to, &from, &state(none), folder).await;
    assert_eq!(none, Ok(Some(Vec::new())));
    let new = put(node, &to, "change one and more").await;
    m["repos"][0]["patch"] = blob(&new);
    m["repos"][2]["patch"] = blob(&new);
    let some = put(node, &to, &m.to_string()).await;
    let some = from_helper(&node.app().step_files, &to, &from, &state(some), folder).await;
    let some = some.unwrap().unwrap();
    assert_eq!(some.len(), 2, "{some:?}");
    assert_eq!((&*some[0].folder, &*some[0].start), ("my-api", "abc"));
    // In pieces of the parent's thread.
    assert_ne!(some[0].after[0], new);
    assert_eq!(get(node, &from, &some[0].before[0]).await, "change one");
    let after = get(node, &from, &some[0].after[0]).await;
    assert_eq!(after, "change one and more");
    assert_eq!((&*some[1].folder, some[1].before.len()), ("my-ops", 0));
    // From a runner that does not keep what the helper started with.
    m["repos"][0].as_object_mut().unwrap().remove("given");
    let old = put(node, &to, &m.to_string()).await;
    let old = from_helper(&node.app().step_files, &to, &from, &state(old), folder).await;
    assert!(old.unwrap_err().contains("it is not known"));
    let files = from_helper(&node.app().step_files, &to, &from, &json!({}), folder).await;
    assert_eq!(files, Ok(None));

    // The parent has its own pieces as before.
    assert_eq!(get(node, &from, &one).await, "change one");
    // No change yet: a plain clone.
    let none = for_helper(&node.app().step_files, &from, &to, &json!({}), &folders).await;
    assert_eq!(none, Ok(None));
    w.node.stop().await;
}

/// The change of a helper, a commit of it too, goes into the files of its
/// parent and into the parent's PR. Its ignored and secret files do not. A
/// second take changes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_parent_takes_the_change_of_its_helper() {
    if !enabled() {
        return;
    }
    let mut w = on(2, 2).await;
    let secret = format!("TOKEN={ENV_SECRET}");
    let path = w
        .thread(&task(&[
            write("app/plan.txt", "the plan"),
            start(
                "Writer",
                &[
                    write("app/new.txt", "one\ntwo\n"),
                    then("commit", json!({"folder": "app", "message": "A step"})),
                    write("app/late.txt", "late\n"),
                    write("app/.env", &secret),
                    write("app/local/x.txt", "ignored"),
                    then("push", json!({"folder": "app", "branch": "ether/helper"})),
                ],
            ),
            start("Reader", &[read("app/plan.txt")]),
            then(ether_api::helpers::WAIT, json!({"all": true})),
            read("app/new.txt"),
            take("$1"),
            read("app/new.txt"),
            read("app/local/x.txt"),
            take("$1"),
            take("$2"),
        ]))
        .await;
    let v = w.ends_with_pr(&path).await;
    let said = last_agent_message(&v);
    let wait = "It changed 2 files (+3 -0). They are not in your files until you take them with \
                ether_subagent_take:\n- app/late.txt +1 -0\n- app/new.txt +2 -0\n\nIts report:";
    assert!(said.contains(wait), "{said}");
    assert_eq!(said.matches("It changed").count(), 1, "{said}");
    assert!(said.contains("No push: "), "{said}");
    let (before, after) = said.split_once("is in your files now").expect(&said);
    assert!(before.contains("app/new.txt: no such file"), "{said}");
    assert!(
        after.contains(":\n- app/late.txt +1 -0\n- app/new.txt +2 -0\n\n"),
        "{said}"
    );
    assert!(after.contains("app/new.txt: one\ntwo"), "{said}");
    assert!(after.contains("app/local/x.txt: no such file"), "{said}");
    assert!(
        after.contains("You have the whole change of this subagent already"),
        "{said}"
    );
    assert!(
        after.contains("The subagent \"Reader\" changed no file."),
        "{said}"
    );

    // The page of the parent says what each one changed.
    assert_eq!(v["helpers"][0]["changes"]["additions"], 3, "{v:#}");
    let files = v["helpers"][0]["changes"]["files"].to_string();
    assert!(
        files.contains("app/new.txt") && !files.contains("plan"),
        "{files}"
    );
    assert!(v["helpers"][1]["changes"].is_null(), "{v:#}");

    // Its work is a local branch too, which never goes to the Git host.
    assert!(
        after.contains("on a local branch, as its last commit: ether/helper-writer-"),
        "{said}"
    );

    // One PR, of the parent, with all of it.
    let pulls: Vec<Pull> = w.gh.lock().unwrap().pulls.clone();
    assert_eq!(pulls.len(), 1, "{pulls:?}");
    assert_eq!(w.branches().len(), 2, "{:?}", w.branches());
    let files = git(&w.bare, &["ls-tree", "-r", "--name-only", &pulls[0].1]);
    for f in ["plan.txt", "new.txt", "late.txt"] {
        assert!(files.lines().any(|l| l == f), "{f}: {files}");
    }
    assert!(
        !files.contains(".env") && !files.contains("local"),
        "{files}"
    );
    w.node.stop().await;
}

/// The same lines changed on both sides: the take changes nothing and names
/// the file, and the parent's work goes on. After more work of the helper
/// that fits, a take brings it.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_does_not_fit_changes_nothing() {
    if !enabled() {
        return;
    }
    let mut w = on(2, 1).await;
    let fits = task(&[write("app/plan.txt", "the plan\n")]);
    let path = w
        .thread(&task(&[
            write("app/plan.txt", "the plan\n"),
            start(
                "Writer",
                &[
                    write("app/plan.txt", "of the helper\n"),
                    write("app/fits.txt", "fits\n"),
                ],
            ),
            wait(),
            write("app/plan.txt", "of the parent\n"),
            take("$1"),
            read("app/fits.txt"),
            read("app/plan.txt"),
            then(
                ether_api::helpers::MESSAGE,
                json!({"helper": "$1", "message": fits}),
            ),
            wait(),
            take("$1"),
        ]))
        .await;
    let v = w.ends_with_pr(&path).await;
    let said = last_agent_message(&v);
    let (no, yes) = said.split_once("is in your files now").expect(&said);
    assert!(no.contains("Nothing was taken"), "{said}");
    assert!(no.contains("in these files:\n- app/plan.txt\n\n"), "{said}");
    assert!(
        no.contains(".ether/keep/subagent-change-app.patch"),
        "{said}"
    );
    assert!(no.contains("app/fits.txt: no such file"), "{said}");
    assert!(no.contains("app/plan.txt: of the parent"), "{said}");
    assert!(yes.contains(":\n- app/fits.txt +1 -0\n\n"), "{said}");
    let branch = w.gh.lock().unwrap().pulls[0].1.clone();
    let show = |f: &str| git(&w.bare, &["show", &format!("{branch}:{f}")]);
    assert_eq!(show("plan.txt").trim(), "of the parent");
    assert_eq!(show("fits.txt").trim(), "fits");
    w.node.stop().await;
}

/// The change of a helper is in the store: the parent takes it on another
/// node, after the one where the helper finished died. A helper that works
/// gives nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_outlives_the_node_of_the_helper() {
    if !enabled() {
        return;
    }
    let mut w = on(3, 2).await;
    let path = w
        .thread(&task(&[
            write("app/plan.txt", "the plan"),
            start("Writer", &[write("app/new.txt", "one\ntwo\n")]),
            endless("Works on"),
            then(ether_api::helpers::WAIT, json!({"all": true})),
            take("$1"),
            read("app/new.txt"),
        ]))
        .await;
    // The writer is done, and the other one has saved a step.
    let v =
        w.c.wait("the end of the writer", &path, |v| {
            v["run"]["state"] == "needs_input" && v["helpers"][0]["state"] == "done"
        })
        .await;
    let works = w.helper(&v, 1);
    w.c.wait("the step of the other one", &works, |v| {
        let steps = v["steps"].as_array();
        steps.is_some_and(|s| s.iter().any(|s| s["kind"] == "tool"))
    })
    .await;
    let id = v["run"]["id"].as_str().unwrap();
    let app = w.node.app();
    let run = app.spaces.get::<Run>(&w.space, id).await.unwrap().unwrap();
    let args = json!({"helper": v["helpers"][1]["id"]});
    for (can, why) in [(true, "still works"), (false, "too old")] {
        let no = helpers::take(&app.helpers, "dep-1", &run, "call-x", &args, can).await;
        assert!(no.unwrap_err().contains(why), "{why}");
    }
    move_to_node_b(&mut w).await;
    let v = w.ends(&path).await;
    let said = last_agent_message(&v);
    assert!(said.contains("is in your files now"), "{said}");
    assert!(said.contains("app/new.txt: one\ntwo"), "{said}");
    let files = v["helpers"][0]["changes"]["files"].to_string();
    assert!(
        files.contains("new.txt") && !files.contains("plan.txt"),
        "{files}"
    );
    w.node.stop().await;
}

/// A helper whose parent run is gone stops, also when no node saw the end of
/// the parent.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_with_no_parent_at_work_is_found_and_stops() {
    if !enabled() {
        return;
    }
    let w = world().await;
    let (app, space) = (w.node.app(), "default");
    let t: Thread = serde_json::from_value(json!({
        "id": "th-left", "space": space, "repos": [], "title": "Left", "created_by": w.ana.0,
        "worker": "Rook", "state": "running", "run": "run-left", "prs": [], "created": 1, "updated": 1,
        "helper": {"parent": "th-gone", "parent_run": "run-gone", "spent_before": 0}
    }))
    .unwrap();
    let by = ether_data::types::ActsAs::Owner {
        person: w.ana.0.clone(),
    };
    let mut run = Run::queued(
        "run-left".into(),
        &t,
        by,
        "Rook".into(),
        w.backend.clone(),
        "echo".into(),
        1,
    );
    // No node takes it.
    run.needs.labels = vec!["nowhere".into()];
    app.spaces.put(space, &t).await.unwrap();
    app.spaces.put(space, &run).await.unwrap();
    for _ in 0..2 {
        helpers::tick(&app.helpers, &[space.to_string()])
            .await
            .unwrap();
        let r = app.spaces.get::<Run>(space, "run-left").await.unwrap();
        assert_eq!(r.unwrap().state, ether_data::types::RunState::Stopped);
    }
    w.node.stop().await;
}

/// Stop of the parent, while it waits: its helper stops too.
#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_parent_stops_its_helpers() {
    if !enabled() {
        return;
    }
    let mut w = on(3, 2).await;
    let path = w
        .thread(&task(&[endless("One"), endless("Two"), wait()]))
        .await;
    let v = w.waits(&path, 2).await;
    // It waits, and it asks nobody.
    assert_eq!(v["run"]["activity"], "Waits for 2 subagents", "{v:#}");
    assert_eq!(v["thread"]["state"], "running", "{v:#}");
    assert!(v["run"]["question"].is_null(), "{v:#}");
    let (one, two) = (w.helper(&v, 0), w.helper(&v, 1));
    w.c.ok("POST", &format!("{path}/stop"), json!({})).await;
    w.stopped(&one).await;
    w.stopped(&two).await;
    w.c.wait("the stop", &path, |v| v["run"]["state"] == "stopped")
        .await;
    w.node.stop().await;
}

/// A message of the person ends the wait. The parent then ends, and with it
/// the helper that still works.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_of_the_person_ends_the_wait() {
    if !enabled() {
        return;
    }
    let mut w = on(2, 1).await;
    let path = w.thread(&task(&[endless("One"), wait()])).await;
    let v = w.waits(&path, 1).await;
    let run = v["run"]["id"].clone();
    let helper = w.helper(&v, 0);
    let to = format!("{path}/messages");
    w.c.ok("POST", &to, json!({"text": "Never mind the notes"}))
        .await;
    let v = w.ends(&path).await;
    assert_eq!(v["run"]["id"], run, "the same run goes on");
    let said = last_agent_message(&v);
    assert!(said.contains("The person wrote in this thread"), "{said}");
    assert!(said.contains("Never mind the notes"), "{said}");
    assert!(said.contains("still works."), "{said}");
    w.stopped(&helper).await;
    w.node.stop().await;
}

/// A command of the helper gives no output: its parent hears of it, and
/// nobody else.
#[tokio::test(flavor = "multi_thread")]
async fn a_command_with_no_output_of_a_helper_ends_the_wait() {
    if !enabled() {
        return;
    }
    let mut w = on(2, 1).await;
    let path = w.thread(&task(&[endless("One"), wait()])).await;
    let v = w.waits(&path, 1).await;
    let helper = w.helper(&v, 0);
    // Its first writes are done: the set-up of a run clears `quiet`.
    w.works(&helper).await;
    let h = w.c.ok("GET", &helper, Value::Null).await;
    let id = h["run"]["id"].as_str().unwrap();
    let since = ether_data::util::now_ms() - 600_000;
    let quiet = json!({"quiet": {"call": "c1", "command": "npm run dev", "since": since}});
    let spaces = w.node.app().spaces.clone();
    spaces.patch::<Run>(&w.space, id, quiet).await.unwrap();
    let v = w.ends(&path).await;
    let said = last_agent_message(&v);
    assert!(said.contains("still works, but its command"), "{said}");
    assert!(said.contains("npm run dev"), "{said}");
    w.stopped(&helper).await;
    w.node.stop().await;
}

/// The node dies while the parent waits and the helper works: both go on on
/// another node, and the report arrives.
#[tokio::test(flavor = "multi_thread")]
async fn a_wait_outlives_its_node() {
    if !enabled() {
        return;
    }
    let mut w = on(2, 1).await;
    let path = w.thread(&task(&[endless("One"), wait()])).await;
    let v = w.waits(&path, 1).await;
    let helper = w.helper(&v, 0);
    // Its next turn ends.
    w.works(&helper).await;
    move_to_node_b(&mut w).await;
    let v = w.ends(&path).await;
    let said = last_agent_message(&v);
    assert!(said.contains("finished. It changed "), "{said}");
    assert!(said.contains("Its report:"), "{said}");
    assert_eq!(v["helpers"].as_array().unwrap().len(), 1, "{v:#}");
    assert_eq!(v["helpers"][0]["state"], "done", "{v:#}");
    w.node.stop().await;
}

/// The Assistant has helpers when its person wants them; another person does
/// not see them.
#[tokio::test(flavor = "multi_thread")]
async fn a_helper_of_the_assistant_is_only_for_its_person() {
    if !enabled() {
        return;
    }
    let mut w = world_with(On::Github, |c| c.slots = 2).await;
    w.c.ok("PATCH", "/me", json!({"helpers": true})).await;
    let text = task(&[start("Looks", &[read("none.txt")]), wait()]);
    let t =
        w.c.ok(
            "POST",
            "/threads",
            json!({"text": text, "backend": w.backend}),
        )
        .await;
    w.space = t["thread"]["space"].as_str().unwrap().into();
    let id = t["thread"]["id"].as_str().unwrap();
    let path = format!("/s/{}/threads/{id}", w.space);
    let v = w.ends(&path).await;
    let said = last_agent_message(&v);
    assert!(said.contains("none.txt: no such file"), "{said}");
    let helper = w.helper(&v, 0);

    let (st, inv) = w.c.send("POST", "/invites", None).await;
    assert_eq!(st, StatusCode::OK, "{inv}");
    let mut ben = Client {
        http: reqwest::Client::new(),
        base: w.c.base.clone(),
        cookie: None,
    };
    let claim = json!({"code": inv["code"], "name": "Ben"});
    ben.ok("POST", "/claim", claim).await;
    for p in [&path, &helper] {
        let (st, v) = ben.send("GET", p, None).await;
        assert!(st.is_client_error(), "{p}: {st} {v}");
        let (st, v) = ben
            .send("POST", &format!("{p}/stop"), Some(json!({})))
            .await;
        assert!(st.is_client_error(), "{p}: {st} {v}");
    }
    w.node.stop().await;
}

/// A helper of a local session (`ether chat`; this test is its extension):
/// it works in a clone of the default branch, and its change comes as a patch
/// file outside the project, which `git apply` takes.
#[tokio::test(flavor = "multi_thread")]
async fn a_local_session_takes_the_change_of_its_helper() {
    use ether_client::chat::{Chat, Options, Place, listen};
    use ether_client::client::{Api, Login};
    if !enabled() {
        return;
    }
    let mut w = world_with(On::Github, |c| c.slots = 1).await;
    w.c.ok("PATCH", "/me", json!({"helpers": true})).await;
    let mine = json!({"host": "github", "token": "gh-test-token", "personal": true});
    w.c.ok("POST", "/git", mine).await;
    let login = Login {
        url: w.c.base.clone(),
        token: w
            .c
            .cookie
            .as_ref()
            .unwrap()
            .split_once('=')
            .unwrap()
            .1
            .into(),
        person_id: String::new(),
        person: String::new(),
        owner: false,
        label: "CLI on test-box".into(),
    };
    let work = w._tmp.path().join("work");
    let files = w._tmp.path().join("start of chat");
    std::fs::create_dir_all(&files).unwrap();
    git(
        w._tmp.path(),
        &["clone", "-q", &w.bare.to_string_lossy(), "work"],
    );
    // Work of the person that is in no commit, in another file.
    std::fs::write(work.join("own.txt"), "own").unwrap();
    let place = Place {
        computer: "test-box".into(),
        folder: work.to_string_lossy().into_owned(),
        files: Some(files.clone()),
        ..Place::default()
    };
    // The terminal has a model service of a kind that it can use; the Echo
    // model of the run is for its helpers.
    let be = json!({"name": "Fake", "kind": "openai", "personal": true, "secret": "k-1",
        "models": ["small"], "default_model": "small"});
    let be = w.c.ok("POST", "/backends", be).await;
    let o = Options {
        backend: be["id"].as_str().map(String::from),
        ..Options::default()
    };
    let chat = Chat::open(Api::of(&login, "test-box").unwrap(), place, &o, None)
        .await
        .unwrap();
    let url = listen(chat.clone()).await.unwrap();
    let http = reqwest::Client::new();
    let post = |path: String, body: Value| {
        let r = http.post(format!("{url}/{path}")).json(&body).send();
        async move { r.await.unwrap().json::<Value>().await.unwrap() }
    };
    post("event".into(), json!({"type": "session", "id": "s-1"})).await;
    let hello = json!({"type": "message", "role": "user", "text": "Change the app"});
    post("event".into(), hello).await;
    let begun = Instant::now();
    let t = loop {
        let l = w.c.send("GET", "/threads", None).await.1;
        if let Some(t) = l
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["local"].is_object())
        {
            break t.clone();
        }
        assert!(begun.elapsed() < GUARD);
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    w.space = t["space"].as_str().unwrap().into();
    let echo = json!({"backend": w.backend, "model": "echo"});
    let app = w.node.app();
    let run = t["run"].as_str().unwrap();
    app.spaces.patch::<Run>(&w.space, run, echo).await.unwrap();
    let tool = async |name: &str, args: Value| {
        let r = post(format!("tool/{name}"), json!({"id": "c", "args": args})).await;
        assert_eq!(r["is_error"], false, "{r}");
        r["text"].as_str().unwrap().to_string()
    };

    let does = task(&[
        write("app/README.md", "# App, by a helper\n"),
        write("app/new/note.txt", "new\n"),
        read("app/own.txt"),
    ]);
    let args = json!({"title": "Writer", "task": does, "repository": "team/app"});
    let said = tool(ether_api::helpers::START, args).await;
    let id = said.split_once("Its ID is ").unwrap().1;
    let id = id.split_once('.').unwrap().0;
    let said = tool(ether_api::helpers::WAIT, json!({})).await;
    assert!(said.contains("finished. It changed 2 files"), "{said}");
    // It does not see the computer.
    assert!(said.contains("app/own.txt: no such file"), "{said}");

    let said = tool(ether_api::helpers::TAKE, json!({"helper": id})).await;
    let start = git(&w.bare, &["rev-parse", "main"]);
    assert!(said.contains(&start), "{said}");
    assert!(said.contains("README.md +1 -1"), "{said}");
    assert!(said.contains("new/note.txt +1 -0"), "{said}");
    let patch = files.join(format!("subagent-{id}.patch"));
    assert!(said.contains(&*patch.to_string_lossy()), "{said}");
    // Nothing changed until the agent applies it.
    assert_eq!(git(&work, &["status", "--porcelain"]), "?? own.txt");
    git(&work, &["apply", "--3way", &patch.to_string_lossy()]);
    let now = |f: &str| {
        std::fs::read_to_string(work.join(f))
            .unwrap()
            .replace("\r\n", "\n")
    };
    assert_eq!(now("README.md"), "# App, by a helper\n");
    assert_eq!(now("new/note.txt"), "new\n");
    assert_eq!(now("own.txt"), "own");
    // The same again gives the same.
    assert_eq!(
        tool(ether_api::helpers::TAKE, json!({"helper": id})).await,
        said
    );

    // Nothing of it is on the Git host.
    assert_eq!(w.branches(), ["main"]);
    assert!(w.gh.lock().unwrap().pulls.is_empty());
    chat.close(false).await;
    w.node.stop().await;
}
