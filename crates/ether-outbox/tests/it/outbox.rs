//! The outbox: outside effects are carried out once, even when the leader
//! stops between the call to the Git host and the record of its result.
//!
//! Each test keeps a space in a store over an in-memory bucket, like a
//! leader does, and a fake GitHub or Azure DevOps (a small HTTP server in
//! the test). A "crash" is a leader that made the call and then went away
//! without recording it: a new leader opens the space from the bucket at
//! the next epoch and drains the outbox. The clock is tokio's paused clock,
//! and the outbox gets its time as a number, so backoff is stepped exactly.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Json, Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use ether_data::effects::{self, AddComment, CommentOn, OpenPr, UpdatePr};
use ether_data::model::{Cmd, Model, NewEffect, Query as Q};
use ether_data::types::{ActsAs, EventKind, GitHost, SourceRef};
use ether_git::ado::Ado;
use ether_git::github::Github;
use ether_git::hosts::{GitHosts, Host};
use ether_lease::MemStore;
use ether_outbox::{self as outbox, Effect, Hosts, MAX_ATTEMPTS, SpaceIo, backoff};
use ether_store::SpaceStore;
use serde_json::{Value, json};
use tempfile::TempDir;

const SPACE: &str = "team-1";
const T: u64 = 1_800_000_000_000;

// ---- A space of a leader ----

struct Leader {
    /// Taken out only while it ships.
    store: Mutex<Option<SpaceStore<Model, MemStore>>>,
}

impl Leader {
    async fn open(bucket: &MemStore, epoch: u64, dir: &Path) -> Leader {
        let path = dir.join(format!("leader-{epoch}.db"));
        let store = SpaceStore::open(bucket.clone(), SPACE, epoch, &path)
            .await
            .unwrap();
        Leader {
            store: Mutex::new(Some(store)),
        }
    }

    /// Ships the log to the bucket, like a leader does before it answers.
    async fn ship(&self) {
        let mut s = self.store.lock().unwrap().take().unwrap();
        s.ship().await.unwrap();
        *self.store.lock().unwrap() = Some(s);
    }

    fn get(&self, kind: &str, id: &str) -> Value {
        self.read(Q::Get {
            kind: kind.into(),
            id: id.into(),
        })
    }

    fn list(&self, kind: &str) -> Vec<Value> {
        self.read(Q::List {
            kind: kind.into(),
            parent: None,
            after: None,
            after_id: None,
            limit: None,
            desc: false,
        })
        .as_array()
        .unwrap()
        .clone()
    }

    fn read(&self, q: Q) -> Value {
        let g = self.store.lock().unwrap();
        let s = g.as_ref().unwrap();
        let seq = s.seq();
        s.read(|c| Ok(ether_data::model::query(c, &q, seq)))
            .unwrap()
            .unwrap()
    }

    fn rows(&self) -> Vec<Effect> {
        let v = self.read(Q::Outbox {
            due: None,
            state: None,
            key: None,
            limit: None,
        });
        let mut rows: Vec<Effect> = serde_json::from_value(v).unwrap();
        rows.reverse();
        rows
    }

    fn write(&self, cmd: Cmd) -> Value {
        write_now(self, cmd).unwrap()
    }
}

fn write_now(l: &Leader, cmd: Cmd) -> Result<Value, String> {
    l.store
        .lock()
        .unwrap()
        .as_mut()
        .unwrap()
        .write(cmd)
        .map_err(|e| e.to_string())
}

impl SpaceIo for Leader {
    fn space(&self) -> &str {
        SPACE
    }

    async fn query(&self, q: Q) -> Result<Value, String> {
        Ok(self.read(q))
    }

    async fn write(&self, cmd: Cmd) -> Result<Value, String> {
        write_now(self, cmd)
    }

    async fn write_in(&self, space: &str, cmd: Cmd) -> Result<Value, String> {
        assert_eq!(space, SPACE);
        SpaceIo::write(self, cmd).await
    }
}

/// The Git host of the test.
enum Fake {
    Github(String),
    Ado(String),
}

impl Hosts for Fake {
    async fn host(&self, _: GitHost, _: &ActsAs, _: &str) -> Result<Host, String> {
        Ok(match self {
            Fake::Github(base) => Host::Github(Github::with_base("token", base)),
            Fake::Ado(base) => Host::Ado(Ado::new(
                &GitHosts::default(),
                &format!("{base}/org"),
                "token",
            )),
        })
    }
}

async fn serve(router: Router) -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    format!("http://{addr}")
}

// ---- A fake GitHub ----

#[derive(Default)]
struct Gh {
    /// (number, head branch, body)
    pulls: Vec<(u64, String, String)>,
    /// The repository of each of these.
    repos: Vec<String>,
    titles: HashMap<u64, String>,
    states: HashMap<u64, String>,
    /// Comments by issue or PR number: (id, body).
    comments: HashMap<u64, Vec<(u64, String)>>,
    /// Comments of a stranger, on every issue and PR.
    forged: Vec<String>,
    /// `GET /user` fails.
    user_down: bool,
    /// PR creations that fail (a 502) before one works.
    fail_creates: usize,
    fail_updates_after_write: usize,
    updates: usize,
    creates: usize,
    posts: usize,
}

type GhS = Arc<Mutex<Gh>>;

fn gh_pull(repo: &str, p: &(u64, String, String), title: &str, state: &str) -> Value {
    json!({"number": p.0, "html_url": format!("https://github.example/{repo}/pull/{}", p.0),
        "title": title, "state": state, "merged_at": null, "body": p.2,
        "head": {"sha": "abc", "ref": p.1}, "base": {"repo": {"private": true}}})
}

fn fake_github(state: GhS) -> Router {
    async fn user(State(s): State<GhS>) -> Response {
        if s.lock().unwrap().user_down {
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"message": "try later"})),
            )
                .into_response();
        }
        Json(json!({"login": "ether-bot"})).into_response()
    }
    async fn list(
        State(s): State<GhS>,
        UrlPath((o, r)): UrlPath<(String, String)>,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        let g = s.lock().unwrap();
        let repo = format!("{o}/{r}");
        assert_eq!(q["state"], "all");
        let head = q["head"].split_once(':').unwrap().1.to_string();
        let list: Vec<Value> = g
            .pulls
            .iter()
            .zip(&g.repos)
            .rev()
            .filter(|(p, of)| p.1 == head && **of == repo)
            .map(|(p, of)| {
                gh_pull(
                    of,
                    p,
                    g.titles.get(&p.0).map(String::as_str).unwrap_or("Notes"),
                    g.states.get(&p.0).map(String::as_str).unwrap_or("open"),
                )
            })
            .collect();
        Json(json!(list))
    }
    async fn create(
        State(s): State<GhS>,
        UrlPath((o, r)): UrlPath<(String, String)>,
        Json(b): Json<Value>,
    ) -> Response {
        let mut g = s.lock().unwrap();
        g.creates += 1;
        if g.fail_creates > 0 {
            g.fail_creates -= 1;
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"message": "try later"})),
            )
                .into_response();
        }
        let p = (
            g.pulls.len() as u64 + 1,
            b["head"].as_str().unwrap().to_string(),
            b["body"].as_str().unwrap().to_string(),
        );
        g.pulls.push(p.clone());
        let repo = format!("{o}/{r}");
        g.repos.push(repo.clone());
        let title = b["title"].as_str().unwrap_or("Notes").to_string();
        g.titles.insert(p.0, title.clone());
        g.states.insert(p.0, "open".into());
        (
            StatusCode::CREATED,
            Json(gh_pull(&repo, &p, &title, "open")),
        )
            .into_response()
    }
    async fn get_pull(
        State(s): State<GhS>,
        UrlPath((o, r, n)): UrlPath<(String, String, u64)>,
    ) -> Response {
        let g = s.lock().unwrap();
        let repo = format!("{o}/{r}");
        match g
            .pulls
            .iter()
            .find(|p| p.0 == n)
            .filter(|_| g.repos.iter().any(|x| x == &repo))
        {
            Some(p) => Json(gh_pull(
                &repo,
                p,
                g.titles.get(&n).map(String::as_str).unwrap_or("Notes"),
                g.states.get(&n).map(String::as_str).unwrap_or("open"),
            ))
            .into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }
    async fn update_pull(
        State(s): State<GhS>,
        UrlPath((o, r, n)): UrlPath<(String, String, u64)>,
        Json(b): Json<Value>,
    ) -> Response {
        let mut g = s.lock().unwrap();
        let repo = format!("{o}/{r}");
        let Some(i) = g
            .pulls
            .iter()
            .position(|p| p.0 == n)
            .filter(|_| g.repos.iter().any(|x| x == &repo))
        else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if let Some(title) = b["title"].as_str() {
            g.titles.insert(n, title.into());
        }
        if let Some(body) = b["body"].as_str() {
            g.pulls[i].2 = body.into();
        }
        g.updates += 1;
        if g.fail_updates_after_write > 0 {
            g.fail_updates_after_write -= 1;
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"message": "response lost"})),
            )
                .into_response();
        }
        let p = g.pulls[i].clone();
        Json(gh_pull(
            &repo,
            &p,
            g.titles.get(&n).map(String::as_str).unwrap_or("Notes"),
            g.states.get(&n).map(String::as_str).unwrap_or("open"),
        ))
        .into_response()
    }
    async fn comments(
        State(s): State<GhS>,
        UrlPath((_, _, n)): UrlPath<(String, String, u64)>,
    ) -> Json<Value> {
        let g = s.lock().unwrap();
        let list: Vec<Value> = g
            .comments
            .get(&n)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|(id, body)| json!({"id": id, "body": body, "user": {"login": "ether-bot"}}))
            .collect();
        let mut all: Vec<Value> = g
            .forged
            .iter()
            .map(|b| json!({"id": 1, "body": b, "user": {"login": "mallory"}}))
            .collect();
        all.extend(list);
        let list = all;
        Json(json!(list))
    }
    async fn comment(
        State(s): State<GhS>,
        UrlPath((_, _, n)): UrlPath<(String, String, u64)>,
        Json(b): Json<Value>,
    ) -> Response {
        let mut g = s.lock().unwrap();
        g.posts += 1;
        let id = 500 + g.posts as u64;
        let body = b["body"].as_str().unwrap().to_string();
        g.comments.entry(n).or_default().push((id, body.clone()));
        (StatusCode::CREATED, Json(json!({"id": id, "body": body}))).into_response()
    }
    Router::new()
        .route("/user", get(user))
        .route("/repos/{o}/{r}/pulls", get(list).post(create))
        .route("/repos/{o}/{r}/pulls/{n}", get(get_pull).patch(update_pull))
        .route(
            "/repos/{o}/{r}/issues/{n}/comments",
            get(comments).post(comment),
        )
        .with_state(state)
}

// ---- A fake Azure DevOps ----

#[derive(Default)]
struct AdoFake {
    /// (number, source branch, description)
    pulls: Vec<(u64, String, String)>,
    titles: HashMap<u64, String>,
    states: HashMap<u64, String>,
    /// PR threads as posted, with the content as the API keeps it.
    threads: Vec<Value>,
    /// Work item comments: (work item, id, text).
    wi_comments: Vec<(u64, u64, String)>,
    fail_updates_after_write: usize,
    updates: usize,
    creates: usize,
    posts: usize,
}

type AdoS = Arc<Mutex<AdoFake>>;

/// HTML comments go: the test does not count on Azure DevOps keeping them
/// in PR thread comments; the thread property finds the comment.
fn strip_html_comments(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("<!--") {
        out.push_str(&rest[..i]);
        match rest[i..].find("-->") {
            Some(j) => rest = &rest[i + j + 3..],
            None => {
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

fn ado_pull(p: &(u64, String, String), title: &str, state: &str) -> Value {
    json!({"pullRequestId": p.0, "title": title, "status": state, "description": p.2,
        "sourceRefName": format!("refs/heads/{}", p.1), "targetRefName": "refs/heads/main",
        "lastMergeSourceCommit": {"commitId": "abc"}})
}

fn fake_ado(state: AdoS) -> Router {
    async fn list(State(s): State<AdoS>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
        let a = s.lock().unwrap();
        assert_eq!(q["searchCriteria.status"], "all");
        let src = q["searchCriteria.sourceRefName"].clone();
        let list: Vec<Value> = a
            .pulls
            .iter()
            .rev()
            .filter(|p| format!("refs/heads/{}", p.1) == src)
            .map(|p| {
                ado_pull(
                    p,
                    a.titles.get(&p.0).map(String::as_str).unwrap_or("Notes"),
                    a.states.get(&p.0).map(String::as_str).unwrap_or("active"),
                )
            })
            .collect();
        // The PR of a fork, from a branch with the same name.
        let mut fork = ado_pull(
            &(99, src[11..].to_string(), "Not Ether's".into()),
            "Notes",
            "active",
        );
        fork["forkSource"] = json!({"name": src});
        let list: Vec<Value> = std::iter::once(fork).chain(list).collect();
        Json(json!({"count": list.len(), "value": list}))
    }
    async fn create(State(s): State<AdoS>, Json(b): Json<Value>) -> Json<Value> {
        let mut a = s.lock().unwrap();
        a.creates += 1;
        let branch = b["sourceRefName"]
            .as_str()
            .unwrap()
            .trim_start_matches("refs/heads/")
            .to_string();
        let p = (
            a.pulls.len() as u64 + 1,
            branch,
            b["description"].as_str().unwrap().to_string(),
        );
        a.pulls.push(p.clone());
        let title = b["title"].as_str().unwrap_or("Notes").to_string();
        a.titles.insert(p.0, title.clone());
        a.states.insert(p.0, "active".into());
        Json(ado_pull(&p, &title, "active"))
    }
    async fn get_pull(
        State(s): State<AdoS>,
        UrlPath((_, _, n)): UrlPath<(String, String, u64)>,
    ) -> Response {
        let a = s.lock().unwrap();
        match a.pulls.iter().find(|p| p.0 == n) {
            Some(p) => Json(ado_pull(
                p,
                a.titles.get(&n).map(String::as_str).unwrap_or("Notes"),
                a.states.get(&n).map(String::as_str).unwrap_or("active"),
            ))
            .into_response(),
            None => StatusCode::NOT_FOUND.into_response(),
        }
    }
    async fn update_pull(
        State(s): State<AdoS>,
        UrlPath((_, _, n)): UrlPath<(String, String, u64)>,
        Json(b): Json<Value>,
    ) -> Response {
        let mut a = s.lock().unwrap();
        let Some(i) = a.pulls.iter().position(|p| p.0 == n) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        if let Some(title) = b["title"].as_str() {
            a.titles.insert(n, title.into());
        }
        if let Some(body) = b["description"].as_str() {
            a.pulls[i].2 = body.into();
        }
        a.updates += 1;
        if a.fail_updates_after_write > 0 {
            a.fail_updates_after_write -= 1;
            return (
                StatusCode::BAD_GATEWAY,
                Json(json!({"message": "response lost"})),
            )
                .into_response();
        }
        let p = a.pulls[i].clone();
        Json(ado_pull(
            &p,
            a.titles.get(&n).map(String::as_str).unwrap_or("Notes"),
            a.states.get(&n).map(String::as_str).unwrap_or("active"),
        ))
        .into_response()
    }
    async fn threads(State(s): State<AdoS>) -> Json<Value> {
        let a = s.lock().unwrap();
        Json(json!({"count": a.threads.len(), "value": a.threads}))
    }
    async fn add_thread(State(s): State<AdoS>, Json(b): Json<Value>) -> Json<Value> {
        let mut a = s.lock().unwrap();
        a.posts += 1;
        let mut t = b.clone();
        t["id"] = json!(a.threads.len() + 1);
        let kept = strip_html_comments(t["comments"][0]["content"].as_str().unwrap());
        t["comments"][0]["content"] = json!(kept);
        t["comments"][0]["author"] = json!({"id": "id-ether", "displayName": "Ether"});
        a.threads.push(t.clone());
        Json(t)
    }
    async fn wi_list(
        State(s): State<AdoS>,
        UrlPath((_, id)): UrlPath<(String, u64)>,
        Query(q): Query<HashMap<String, String>>,
    ) -> Json<Value> {
        assert_eq!(q["api-version"], "7.1-preview.4");
        let a = s.lock().unwrap();
        let list: Vec<Value> = a
            .wi_comments
            .iter()
            .filter(|c| c.0 == id)
            .map(|c| {
                // The text says who wrote it, for a forged one.
                let by = if c.2.starts_with("forged") {
                    "id-mallory"
                } else {
                    "id-ether"
                };
                json!({"id": c.1, "text": c.2, "createdBy": {"id": by, "displayName": "Ether"}})
            })
            .collect();
        Json(json!({"count": list.len(), "comments": list}))
    }
    async fn wi_add(
        State(s): State<AdoS>,
        UrlPath((_, id)): UrlPath<(String, u64)>,
        Json(b): Json<Value>,
    ) -> Json<Value> {
        let mut a = s.lock().unwrap();
        a.posts += 1;
        let n = a.wi_comments.len() as u64 + 1;
        let text = b["text"].as_str().unwrap().to_string();
        a.wi_comments.push((id, n, text.clone()));
        Json(json!({"id": n, "text": text}))
    }
    async fn connection() -> Json<Value> {
        Json(json!({"authenticatedUser": {"id": "ID-ether", "providerDisplayName": "Ether"}}))
    }
    const PRS: &str = "/org/{p}/_apis/git/repositories/{r}/pullrequests";
    Router::new()
        .route("/org/_apis/connectionData", get(connection))
        .route(PRS, get(list).post(create))
        .route(&format!("{PRS}/{{n}}"), get(get_pull).patch(update_pull))
        .route(
            &format!("{PRS}/{{n}}/threads"),
            get(threads).post(add_thread),
        )
        .route(
            "/org/{p}/_apis/wit/workItems/{id}/comments",
            get(wi_list).post(wi_add),
        )
        .with_state(state)
}

// ---- What the space holds ----

fn acts() -> ActsAs {
    ActsAs::Owner {
        person: "per_ana".into(),
    }
}

/// A finished run and its thread, as a job leaves them before the PR.
fn seed(l: &Leader) {
    l.write(Cmd::Put {
        kind: "run".into(),
        id: "run_1".into(),
        parent: None,
        sort: 1,
        data: json!({"id": "run_1", "step": 2, "state": "done", "repo": "team/app",
            "base": "main", "branch": "ether/notes-abc123"}),
    });
    l.write(Cmd::Put {
        kind: "thread".into(),
        id: "th_1".into(),
        parent: None,
        sort: 1,
        data: json!({"id": "th_1", "title": "Notes"}),
    });
}

struct SeedPrDescription<'a> {
    host: GitHost,
    repo: &'a str,
    branch: &'a str,
    number: u64,
    old_body: &'a str,
    title: &'a str,
    text: &'a str,
    marker_key: &'a str,
}

fn seed_pr_description(l: &Leader, p: SeedPrDescription<'_>) {
    let SeedPrDescription {
        host,
        repo,
        branch,
        number,
        old_body,
        title,
        text,
        marker_key,
    } = p;
    let pr = json!({
        "host": serde_json::to_value(host).unwrap(), "repo": repo, "number": number,
        "url": format!("https://example.test/{repo}/pull/{number}"), "title": "Notes",
        "branch": branch, "state": "open", "checks": "pending", "failed_checks": [],
        "review_comments": 0, "outside_comments": 0, "review": "none", "auto_fix": true,
        "head": null, "outside_push": false, "branch_deleted": false, "private": true,
        "ci_fixed": null, "check_counts": null, "merged_at": null
    });
    let mut prs = l.get("thread", "th_1")["prs"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    prs.push(pr);
    l.write(Cmd::Patch {
        kind: "thread".into(),
        id: "th_1".into(),
        patch: json!({
            "space": SPACE, "project": "prj_1", "repos": [], "created_by": "per_ana",
            "worker": "Agent", "state": "done", "run": null, "work_item": null,
            "prs": prs, "created": T, "updated": T, "quick": false,
            "expires": null, "context": null, "agent": null, "imported": null,
            "local": null, "helper": null
        }),
    });
    l.write(Cmd::Put {
        kind: "prdescription".into(),
        id: ether_data::effects::pr_description_id("th_1", host, repo),
        parent: Some("th_1".into()),
        sort: T as i64,
        data: json!({
            "id": ether_data::effects::pr_description_id("th_1", host, repo),
            "thread": "th_1", "host": host, "repo": repo, "title": title, "text": text,
            "updated": T, "written_title": "Notes", "written_text": old_body,
            "footer": "Opened by Agent in Ether (run `run_1`).", "marker_key": marker_key
        }),
    });
}

fn update_effect(
    host: GitHost,
    repo: &str,
    branch: &str,
    number: u64,
    title: &str,
    text: &str,
) -> NewEffect {
    effects::update_pr(
        &ether_data::effects::UpdatePr {
            host,
            acts_as: acts(),
            repo: repo.into(),
            branch: branch.into(),
            number,
            thread: "th_1".into(),
            run: "run_1".into(),
            title: title.into(),
            text: text.into(),
            chosen: T,
        },
        SPACE,
        T,
    )
}

/// One choice is one effect, also when a later run sends it again. The same
/// words chosen again (A, then B, then A) are a new choice.
#[test]
fn each_choice_of_a_pr_text_is_one_effect() {
    let first = update_effect(
        GitHost::Github,
        "team/app",
        "ether/notes-abc123",
        1,
        "A title",
        "A description",
    );
    let mut next: UpdatePr = serde_json::from_value(first.payload.clone()).unwrap();
    next.run = "run_2".into();
    assert_eq!(first.key, effects::update_pr(&next, SPACE, T).key);
    next.chosen = T + 1;
    let later = effects::update_pr(&next, SPACE, T);
    assert_ne!(first.key, later.key);
    assert_ne!(first.target, later.target);
}

/// A PR that Ether opened with no text of an agent (also one from before the
/// tool): the text is Ether's, so the agent's text takes its place. The host
/// may change the line ends. A line that a person added makes it theirs.
#[tokio::test(start_paused = true)]
async fn the_first_text_of_an_agent_replaces_only_the_text_that_ether_made() {
    let made = outbox::with_marker(
        "Notes\n\n---\nOpened by Agent in Ether (run `run_1`).",
        "marker-id",
    );
    let crlf = made.replace('\n', "\r\n");
    let person = made.replace("---", "See the plan.\n\n---");
    for (body, ours) in [(&made, true), (&crlf, true), (&person, false)] {
        let tmp = TempDir::new().unwrap();
        let gh: GhS = Arc::default();
        let fake = Fake::Github(serve(fake_github(gh.clone())).await);
        let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
        seed(&l);
        seed_pr_description(
            &l,
            SeedPrDescription {
                host: GitHost::Github,
                repo: "team/app",
                branch: "ether/notes-abc123",
                number: 1,
                old_body: body,
                title: "Chosen title",
                text: "Chosen text",
                marker_key: "marker-id",
            },
        );
        // Nothing is remembered of what Ether wrote.
        l.write(Cmd::Patch {
            kind: "prdescription".into(),
            id: effects::pr_description_id("th_1", GitHost::Github, "team/app"),
            patch: json!({"written_title": null, "written_text": null, "footer": null}),
        });
        l.write(Cmd::Patch {
            kind: "thread".into(),
            id: "th_1".into(),
            patch: json!({"title": "Notes"}),
        });
        {
            let mut g = gh.lock().unwrap();
            g.pulls.push((1, "ether/notes-abc123".into(), body.clone()));
            g.repos.push("team/app".into());
        }
        let fx = update_effect(
            GitHost::Github,
            "team/app",
            "ether/notes-abc123",
            1,
            "Chosen title",
            "Chosen text",
        );
        enqueue(&l, vec![fx]).await;
        assert_eq!(outbox::drain(&l, &fake, T, "node-1").await.unwrap().done, 1);
        let g = gh.lock().unwrap();
        assert_eq!(g.titles[&1], "Chosen title");
        let want = effects::pr_body("Chosen text", "Agent", "run_1", "marker-id");
        assert_eq!(&g.pulls[0].2, if ours { &want } else { body });
        let kept = step_titles(&l).iter().any(|t| t.starts_with("Kept the PR"));
        assert_eq!(kept, !ours, "the thread says what stayed");
    }
}

fn open_pr(host: GitHost, repo: &str, source: Option<SourceRef>) -> NewEffect {
    let p = OpenPr {
        host,
        acts_as: acts(),
        repo: repo.into(),
        branch: "ether/notes-abc123".into(),
        base: "main".into(),
        title: "Notes".into(),
        body: "Notes\n\n---\nOpened by Ana in Ether.".into(),
        run: "run_1".into(),
        thread: "th_1".into(),
        worker: "Ana".into(),
        project: Some("prj_1".into()),
        agent: None,
        person: Some("per_ana".into()),
        team: None,
        work_item: None,
        source,
    };
    effects::open_pr(&p, SPACE, T)
}

/// The effect is in the space, shipped: the command that asked for it is
/// durable.
async fn enqueue(l: &Leader, effects: Vec<NewEffect>) {
    l.write(Cmd::Batch {
        cmds: Vec::new(),
        effects,
    });
    l.ship().await;
}

/// Leader 1 carries out the due effect and stops before it records it.
async fn call_then_crash(l: Leader, fake: &Fake) {
    let due = outbox::due(&l, T).await.unwrap();
    assert_eq!(due.len(), 1, "{due:?}");
    let host = fake.host(GitHost::Github, &acts(), "").await.unwrap();
    outbox::perform(&host, &due[0]).await.unwrap();
    drop(l);
}

fn step_titles(l: &Leader) -> Vec<String> {
    l.list("step")
        .iter()
        .map(|s| s["title"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test(start_paused = true)]
async fn a_crash_after_the_call_opens_one_pr_and_posts_one_comment_on_github() {
    let tmp = TempDir::new().unwrap();
    let gh: GhS = Arc::default();
    let fake = Fake::Github(serve(fake_github(gh.clone())).await);
    let bucket = MemStore::new();
    let source = SourceRef {
        host: GitHost::Github,
        repo: "team/app".into(),
        kind: EventKind::Issue,
        number: 7,
        url: "https://github.example/team/app/issues/7".into(),
    };

    let l1 = Leader::open(&bucket, 1, tmp.path()).await;
    seed(&l1);
    enqueue(
        &l1,
        vec![open_pr(GitHost::Github, "team/app", Some(source))],
    )
    .await;
    call_then_crash(l1, &fake).await;
    assert_eq!(gh.lock().unwrap().pulls.len(), 1);

    // A new leader goes on with the queue: it finds the PR by the marker in
    // its body and records it, with what follows from it.
    let l2 = Leader::open(&bucket, 2, tmp.path()).await;
    let d = outbox::drain(&l2, &fake, T, "node-2").await.unwrap();
    assert_eq!(d.done, 1);
    {
        let g = gh.lock().unwrap();
        assert_eq!(g.pulls.len(), 1, "no second PR");
        assert_eq!(g.creates, 1);
        let key = &l2.rows()[0].key;
        assert!(g.pulls[0].2.ends_with(&format!("<!-- ether:{key} -->")));
    }
    let rows = l2.rows();
    assert_eq!(rows[0].state, "done");
    assert_eq!(rows[0].result["number"], 1);
    assert_eq!(rows[0].result["created"], false);
    let run = l2.get("run", "run_1");
    assert_eq!(run["repos"][0]["pr"]["number"], 1);
    assert_eq!(run["repos"][0]["pr"]["state"], "open");
    assert_eq!(run["step"], 3);
    assert_eq!(step_titles(&l2), vec!["Opened PR #1"]);
    assert_eq!(l2.get("thread", "th_1")["prs"][0]["number"], 1);
    let inbox = l2.list("inbox");
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0]["kind"], "review");
    assert_eq!(inbox[0]["title"], "Review PR #1: Notes");
    assert_eq!(
        inbox[0]["id"],
        ether_data::util::review_pr_inbox_id(SPACE, "https://github.example/team/app/pull/1")
    );
    assert_eq!(inbox[0]["resolved_by_pr"], false);

    // The PR adds a comment on the issue that started the thread. Leader 2
    // posts it and stops too; leader 3 finds it by its marker.
    assert_eq!(rows[1].kind, "comment");
    assert_eq!(rows[1].state, "to_do");
    l2.ship().await;
    call_then_crash(l2, &fake).await;
    let l3 = Leader::open(&bucket, 3, tmp.path()).await;
    assert_eq!(
        outbox::drain(&l3, &fake, T, "node-3").await.unwrap().done,
        1
    );
    {
        let g = gh.lock().unwrap();
        assert_eq!(g.posts, 1, "no second comment");
        let c = &g.comments[&7];
        assert_eq!(c.len(), 1);
        assert!(
            c[0].1
                .starts_with("Ana opened a PR for this: https://github.example/team/app/pull/1")
        );
        assert!(
            c[0].1
                .ends_with(&format!("<!-- ether:{} -->", l3.rows()[1].key))
        );
        assert!(l3.rows().iter().all(|r| r.state == "done"));
        // A drain with nothing due does nothing.
    }
    assert_eq!(
        outbox::drain(&l3, &fake, T, "node-3").await.unwrap(),
        outbox::Drained::default()
    );
}

#[tokio::test(start_paused = true)]
async fn a_crash_after_the_call_opens_one_pr_and_posts_one_comment_on_azure_devops() {
    let tmp = TempDir::new().unwrap();
    let ado: AdoS = Arc::default();
    let fake = Fake::Ado(serve(fake_ado(ado.clone())).await);
    let bucket = MemStore::new();
    let source = SourceRef {
        host: GitHost::AzureDevops,
        repo: "proj/app".into(),
        kind: EventKind::Issue,
        number: 31,
        url: "https://ado.example/org/proj/_workitems/edit/31".into(),
    };

    let l1 = Leader::open(&bucket, 1, tmp.path()).await;
    seed(&l1);
    l1.write(Cmd::Patch {
        kind: "run".into(),
        id: "run_1".into(),
        patch: json!({"repos": [{"host": "azure_devops", "name": "proj/app", "folder": "app"}]}),
    });
    enqueue(
        &l1,
        vec![open_pr(GitHost::AzureDevops, "proj/app", Some(source))],
    )
    .await;
    call_then_crash(l1, &fake).await;
    let l2 = Leader::open(&bucket, 2, tmp.path()).await;
    outbox::drain(&l2, &fake, T, "node-2").await.unwrap();
    assert_eq!(ado.lock().unwrap().pulls.len(), 1, "no second PR");
    assert_eq!(ado.lock().unwrap().creates, 1);
    assert_eq!(l2.get("run", "run_1")["repos"][0]["pr"]["number"], 1);

    // The comment on the work item: posted, then a crash, then found.
    l2.ship().await;
    call_then_crash(l2, &fake).await;
    let l3 = Leader::open(&bucket, 3, tmp.path()).await;
    outbox::drain(&l3, &fake, T, "node-3").await.unwrap();
    assert_eq!(
        ado.lock().unwrap().wi_comments.len(),
        1,
        "no second comment"
    );

    // A comment on the PR (after a fix push) is a PR thread with the key as
    // a thread property: found by it even though the HTML comment is gone.
    let c = AddComment {
        host: GitHost::AzureDevops,
        acts_as: acts(),
        repo: "proj/app".into(),
        on: CommentOn::Pr { number: 1 },
        body: "Ana pushed `abc` to this PR.".into(),
    };
    let fx = effects::comment(&c, SPACE, "pr:proj/app:ether/notes-abc123".into(), "abc", T);
    let key = fx.key.clone();
    enqueue(&l3, vec![fx]).await;
    call_then_crash(l3, &fake).await;
    let l4 = Leader::open(&bucket, 4, tmp.path()).await;
    outbox::drain(&l4, &fake, T, "node-4").await.unwrap();
    let a = ado.lock().unwrap();
    assert_eq!(a.threads.len(), 1, "no second thread");
    assert_eq!(a.posts, 2);
    assert_eq!(a.threads[0]["properties"]["ether.key"]["$value"], key);
    assert_eq!(a.threads[0]["status"], "closed");
    assert!(
        !a.threads[0]["comments"][0]["content"]
            .as_str()
            .unwrap()
            .contains("<!--")
    );
    assert!(l4.rows().iter().all(|r| r.state == "done"));
}

#[tokio::test(start_paused = true)]
async fn a_failing_effect_backs_off_then_waits_for_retry_in_the_inbox() {
    let tmp = TempDir::new().unwrap();
    let gh: GhS = Arc::default();
    gh.lock().unwrap().fail_creates = 100;
    let fake = Fake::Github(serve(fake_github(gh.clone())).await);
    let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
    seed(&l);
    enqueue(&l, vec![open_pr(GitHost::Github, "team/app", None)]).await;

    let mut now = T;
    for attempt in 0..MAX_ATTEMPTS - 1 {
        let d = outbox::drain(&l, &fake, now, "node-1").await.unwrap();
        assert_eq!(d.failed, 1, "try {attempt}");
        let row = &l.rows()[0];
        assert_eq!(row.state, "to_do");
        assert_eq!(row.attempts, attempt + 1);
        assert_eq!(row.next_try, now + backoff(attempt));
        assert!(row.last_error.as_deref().unwrap().contains("try later"));
        // Not due a moment before the next try.
        let early = outbox::drain(&l, &fake, row.next_try - 1, "node-1")
            .await
            .unwrap();
        assert_eq!(early, outbox::Drained::default());
        now = row.next_try;
    }
    assert_eq!(backoff(0), 5_000);
    assert_eq!(backoff(1), 10_000);
    assert_eq!(backoff(20), 600_000);

    // The last try gives up: a problem in the Inbox, with Retry.
    let d = outbox::drain(&l, &fake, now, "node-1").await.unwrap();
    assert_eq!(d.gave_up, 1);
    let row = l.rows()[0].clone();
    assert_eq!(row.state, "failed");
    assert_eq!(row.attempts, MAX_ATTEMPTS);
    assert_eq!(gh.lock().unwrap().creates as u64, MAX_ATTEMPTS);
    let inbox = l.list("inbox");
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0]["kind"], "problem");
    assert_eq!(inbox[0]["options"], json!(["Retry"]));
    assert_eq!(inbox[0]["effect"], row.key);
    assert_eq!(inbox[0]["run"], "run_1");
    assert!(
        inbox[0]["title"]
            .as_str()
            .unwrap()
            .starts_with("Ether could not open the PR for ether/notes-abc123")
    );
    // A failed effect waits: no drain tries it.
    let later = outbox::drain(&l, &fake, now + 3_600_000, "node-1")
        .await
        .unwrap();
    assert_eq!(later, outbox::Drained::default());

    // Retry: due at once, and the host works again.
    gh.lock().unwrap().fail_creates = 0;
    let retried = l.write(Cmd::OutboxRetry {
        key: row.key.clone(),
        now: now + 10,
    });
    assert_eq!(retried, true);
    let d = outbox::drain(&l, &fake, now + 10, "node-1").await.unwrap();
    assert_eq!(d.done, 1);
    assert_eq!(gh.lock().unwrap().pulls.len(), 1);
    assert_eq!(l.rows()[0].state, "done");
    // A retry of a done effect changes nothing.
    assert_eq!(
        l.write(Cmd::OutboxRetry {
            key: row.key,
            now: now + 20,
        }),
        false
    );
}

#[tokio::test(start_paused = true)]
async fn effects_of_one_target_go_in_order_and_one_key_is_one_effect() {
    let tmp = TempDir::new().unwrap();
    let gh: GhS = Arc::default();
    gh.lock().unwrap().fail_creates = 1;
    let fake = Fake::Github(serve(fake_github(gh.clone())).await);
    let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
    seed(&l);
    let target = "pr:team/app:ether/notes-abc123".to_string();
    let c = AddComment {
        host: GitHost::Github,
        acts_as: acts(),
        repo: "team/app".into(),
        on: CommentOn::Pr { number: 1 },
        body: "Pushed a fix.".into(),
    };
    let other = AddComment {
        on: CommentOn::Issue { number: 9 },
        ..c.clone()
    };
    enqueue(
        &l,
        vec![
            open_pr(GitHost::Github, "team/app", None),
            effects::comment(&c, SPACE, target.clone(), "sha1", T),
            effects::comment(&other, SPACE, "src:issue-9".into(), "x", T),
        ],
    )
    .await;
    // The same effects again: the keys are there, nothing is added.
    enqueue(
        &l,
        vec![
            open_pr(GitHost::Github, "team/app", None),
            effects::comment(&c, SPACE, target, "sha1", T),
        ],
    )
    .await;
    assert_eq!(l.rows().len(), 3);

    // The PR fails once: the comment on it waits, the other target goes on.
    let d = outbox::drain(&l, &fake, T, "node-1").await.unwrap();
    assert_eq!((d.done, d.failed), (1, 1));
    assert!(!gh.lock().unwrap().comments.contains_key(&1));
    assert_eq!(gh.lock().unwrap().comments[&9].len(), 1);
    // Then the PR, then its comment, one at a time.
    let d = outbox::drain(&l, &fake, T + backoff(0), "node-1")
        .await
        .unwrap();
    assert_eq!(d.done, 1);
    assert!(!gh.lock().unwrap().comments.contains_key(&1));
    let d = outbox::drain(&l, &fake, T + backoff(0), "node-1")
        .await
        .unwrap();
    assert_eq!(d.done, 1);
    assert_eq!(gh.lock().unwrap().comments[&1].len(), 1);
    let order: Vec<i64> = l.rows().iter().map(|r| r.n).collect();
    assert_eq!(order, vec![1, 2, 3]);
    assert!(l.rows().iter().all(|r| r.state == "done"));
}

#[tokio::test(start_paused = true)]
async fn a_result_is_recorded_once_when_two_drains_race() {
    let tmp = TempDir::new().unwrap();
    let gh: GhS = Arc::default();
    let fake = Fake::Github(serve(fake_github(gh.clone())).await);
    let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
    seed(&l);
    enqueue(&l, vec![open_pr(GitHost::Github, "team/app", None)]).await;
    let e = outbox::due(&l, T).await.unwrap().remove(0);
    let host = fake.host(GitHost::Github, &acts(), "").await.unwrap();
    let r1 = outbox::perform(&host, &e).await.unwrap();
    let r2 = outbox::perform(&host, &e).await.unwrap();
    assert_eq!(r1["created"], true);
    assert_eq!(r2["created"], false);
    outbox::record(&l, &e, r1, T, "node-1").await.unwrap();
    outbox::record(&l, &e, r2, T, "node-1").await.unwrap();
    assert_eq!(gh.lock().unwrap().pulls.len(), 1);
    assert_eq!(step_titles(&l), vec!["Opened PR #1"]);
    assert_eq!(l.list("inbox").len(), 1);
}

#[tokio::test(start_paused = true)]
async fn an_edit_checks_the_version_and_a_batch_is_all_or_nothing() {
    let tmp = TempDir::new().unwrap();
    let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
    l.write(Cmd::Put {
        kind: "project".into(),
        id: "prj_1".into(),
        parent: None,
        sort: 1,
        data: json!({"id": "prj_1", "name": "App"}),
    });
    let edit = |name: &str, version: Option<u64>| Cmd::Edit {
        kind: "project".into(),
        id: "prj_1".into(),
        patch: json!({"name": name}),
        version,
    };
    // An object from before versions is at 0.
    let v = l.write(edit("App 1", Some(0)));
    assert_eq!(v["version"], 1);
    assert_eq!(v["name"], "App 1");
    // A stale version is refused and changes nothing.
    let err = write_now(&l, edit("Stale", Some(0))).unwrap_err();
    assert!(err.contains(ether_data::model::CHANGED), "{err}");
    assert!(err.contains("is at version 1, not 0"), "{err}");
    assert_eq!(l.get("project", "prj_1")["name"], "App 1");
    // No version (an older client): the last write wins.
    let v = l.write(edit("App 2", None));
    assert_eq!(v["version"], 2);

    // A whole object written from an older copy keeps the version.
    l.write(Cmd::Put {
        kind: "project".into(),
        id: "prj_1".into(),
        parent: None,
        sort: 1,
        data: json!({"id": "prj_1", "name": "Old copy", "version": 1}),
    });
    let p = l.get("project", "prj_1");
    assert_eq!(
        (p["name"].as_str(), p["version"].as_u64()),
        (Some("Old copy"), Some(2))
    );

    // A batch whose edit is refused writes nothing: not the other command,
    // not the effect.
    let err = write_now(
        &l,
        Cmd::Batch {
            cmds: vec![
                Cmd::Ensure {
                    kind: "inbox".into(),
                    id: "ib_1".into(),
                    parent: None,
                    sort: 1,
                    data: json!({"id": "ib_1"}),
                },
                edit("Stale", Some(1)),
            ],
            effects: vec![open_pr(GitHost::Github, "team/app", None)],
        },
    )
    .unwrap_err();
    assert!(err.contains(ether_data::model::CHANGED), "{err}");
    assert!(l.get("inbox", "ib_1").is_null());
    assert!(l.rows().is_empty());
    assert_eq!(l.get("project", "prj_1")["version"], 2);
}

fn a_comment(host: GitHost, repo: &str, on: CommentOn) -> NewEffect {
    let c = AddComment {
        host,
        acts_as: acts(),
        repo: repo.into(),
        on,
        body: "Ana pushed `abc` to this PR.".into(),
    };
    effects::comment(&c, SPACE, format!("pr:{repo}"), "abc", T)
}

/// The markers are public: a stranger can copy one into a comment. Only a
/// comment of Ether's own account is the comment of an earlier try.
#[tokio::test(start_paused = true)]
async fn a_forged_marker_does_not_stop_a_comment() {
    let tmp = TempDir::new().unwrap();
    let gh: GhS = Arc::default();
    let fake = Fake::Github(serve(fake_github(gh.clone())).await);
    let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
    let fx = a_comment(GitHost::Github, "team/app", CommentOn::Pr { number: 1 });
    {
        let mut g = gh.lock().unwrap();
        g.forged = vec![format!("Me <!-- ether:{} -->", fx.key)];
        g.user_down = true;
    }
    enqueue(&l, vec![fx]).await;
    // Ether cannot tell whose comment it is: it tries again later.
    let d = outbox::drain(&l, &fake, T, "node-1").await.unwrap();
    assert_eq!((d.done, d.failed), (0, 1));
    assert_eq!(gh.lock().unwrap().posts, 0);
    gh.lock().unwrap().user_down = false;
    let later = T + 24 * 3_600_000;
    let d = outbox::drain(&l, &fake, later, "node-1").await.unwrap();
    assert_eq!(d.done, 1);
    assert_eq!(gh.lock().unwrap().posts, 1);
    assert_eq!(l.rows()[0].result["created"], true);

    let ado: AdoS = Arc::default();
    let fake = Fake::Ado(serve(fake_ado(ado.clone())).await);
    let dir = TempDir::new().unwrap();
    let l = Leader::open(&MemStore::new(), 1, dir.path()).await;
    let host = GitHost::AzureDevops;
    let on_pr = a_comment(host, "proj/app", CommentOn::Pr { number: 1 });
    let on_item = a_comment(host, "proj/other", CommentOn::WorkItem { number: 31 });
    {
        let mut a = ado.lock().unwrap();
        a.threads.push(json!({"id": 9,
            "properties": {"ether.key": {"$value": on_pr.key}},
            "comments": [{"id": 1, "content": "Me", "author": {"id": "id-mallory", "displayName": "Ether"}}]}));
        a.wi_comments
            .push((31, 1, format!("forged <!-- ether:{} -->", on_item.key)));
    }
    enqueue(&l, vec![on_pr, on_item]).await;
    let d = outbox::drain(&l, &fake, T, "node-1").await.unwrap();
    assert_eq!(d.done, 2);
    assert_eq!(ado.lock().unwrap().posts, 2);
}

/// A run with two repositories: the last PR that opens brings one comment on
/// each PR that names the other, and a crash in between makes nothing twice.
#[tokio::test(start_paused = true)]
async fn the_prs_of_two_repositories_link_to_each_other_once() {
    let tmp = TempDir::new().unwrap();
    let gh: GhS = Arc::default();
    let fake = Fake::Github(serve(fake_github(gh.clone())).await);
    let bucket = MemStore::new();
    let l1 = Leader::open(&bucket, 1, tmp.path()).await;
    seed(&l1);
    let repo = |name: &str, folder: &str| {
        json!({"host": "github", "name": name, "folder": folder,
               "base": "main", "branch": "ether/notes-abc123"})
    };
    l1.write(Cmd::Patch {
        kind: "run".into(),
        id: "run_1".into(),
        patch: json!({"repos": [repo("team/app", "app"), repo("team/site", "site")]}),
    });
    let prs = || {
        vec![
            open_pr(GitHost::Github, "team/app", None),
            open_pr(GitHost::Github, "team/site", None),
        ]
    };
    enqueue(&l1, prs()).await;
    let due = outbox::due(&l1, T).await.unwrap();
    assert_eq!(due.len(), 2);
    let host = fake.host(GitHost::Github, &acts(), "").await.unwrap();
    for e in &due {
        outbox::perform(&host, e).await.unwrap();
    }
    drop(l1);

    let l2 = Leader::open(&bucket, 2, tmp.path()).await;
    assert_eq!(
        outbox::drain(&l2, &fake, T, "node-2").await.unwrap().done,
        2
    );
    assert_eq!(gh.lock().unwrap().creates, 2, "no second PR");
    // The replay of the run asks again: the keys are there.
    enqueue(&l2, prs()).await;
    outbox::drain(&l2, &fake, T, "node-2").await.unwrap();
    outbox::drain(&l2, &fake, T, "node-2").await.unwrap();
    let g = gh.lock().unwrap();
    assert_eq!((g.creates, g.posts), (2, 2));
    assert!(
        g.comments[&1][0]
            .1
            .contains("https://github.example/team/site/pull/2")
    );
    assert!(
        g.comments[&2][0]
            .1
            .contains("https://github.example/team/app/pull/1")
    );
    let run = l2.get("run", "run_1");
    assert_eq!(run["repos"][0]["pr"]["number"], 1);
    assert_eq!(run["repos"][1]["pr"]["number"], 2);
    assert_eq!(l2.get("thread", "th_1")["prs"].as_array().unwrap().len(), 2);
    let t = step_titles(&l2);
    assert_eq!(t, ["Opened PR #1 in team/app", "Opened PR #2 in team/site"]);
}

#[tokio::test(start_paused = true)]
async fn pr_descriptions_are_per_repository_and_retries_preserve_each_host_owned_field() {
    let tmp = TempDir::new().unwrap();
    let gh: GhS = Arc::default();
    let fake = Fake::Github(serve(fake_github(gh.clone())).await);
    let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
    seed(&l);
    let old1 = ether_data::effects::pr_body("Old app description", "Agent", "run_1", "marker-id");
    let old2 =
        ether_data::effects::pr_body("Old site description", "Agent", "run_1", "marker-site");
    seed_pr_description(
        &l,
        SeedPrDescription {
            host: GitHost::Github,
            repo: "team/app",
            branch: "ether/notes-abc123",
            number: 1,
            old_body: &old1,
            title: "Chosen app title",
            text: "New app description\n\n<!-- ether:marker-id -->",
            marker_key: "marker-id",
        },
    );
    seed_pr_description(
        &l,
        SeedPrDescription {
            host: GitHost::Github,
            repo: "team/site",
            branch: "ether/notes-abc123",
            number: 2,
            old_body: &old2,
            title: "Chosen site title",
            text: "New site description",
            marker_key: "marker-site",
        },
    );
    {
        let mut g = gh.lock().unwrap();
        g.pulls = vec![
            (1, "ether/notes-abc123".into(), old1),
            (2, "ether/notes-abc123".into(), old2),
        ];
        g.repos = vec!["team/app".into(), "team/site".into()];
        g.titles.insert(1, "A human-edited title".into());
        g.titles.insert(2, "Notes".into());
        g.fail_updates_after_write = 1;
    }
    let fx1 = update_effect(
        GitHost::Github,
        "team/app",
        "ether/notes-abc123",
        1,
        "stale app title",
        "stale app text",
    );
    let fx2 = update_effect(
        GitHost::Github,
        "team/site",
        "ether/notes-abc123",
        2,
        "stale site title",
        "stale site text",
    );
    enqueue(&l, vec![fx1, fx2]).await;

    let first = outbox::drain(&l, &fake, T, "node-1").await.unwrap();
    assert_eq!((first.done, first.failed), (1, 1));
    {
        let g = gh.lock().unwrap();
        assert_eq!(g.titles[&1], "A human-edited title");
        assert_eq!(
            g.pulls[0].2,
            ether_data::effects::pr_body(
                "New app description\n\n<!-- ether:marker-id -->",
                "Agent",
                "run_1",
                "marker-id"
            )
        );
        assert_eq!(g.titles[&2], "Chosen site title");
        assert_eq!(
            g.pulls[1].2,
            ether_data::effects::pr_body("New site description", "Agent", "run_1", "marker-site")
        );
    }
    let pending = l.rows().into_iter().find(|e| e.state == "to_do").unwrap();
    let retried = outbox::drain(&l, &fake, pending.next_try, "node-1")
        .await
        .unwrap();
    assert_eq!(retried.done, 1);
    let g = gh.lock().unwrap();
    assert_eq!(
        g.updates, 2,
        "retry sees the successful write and does not PATCH again"
    );
    drop(g);
    let app = l.get(
        "prdescription",
        &ether_data::effects::pr_description_id("th_1", GitHost::Github, "team/app"),
    );
    assert_eq!(
        app["written_title"], "Notes",
        "Ether did not claim the host-edited title"
    );
    assert_eq!(
        app["written_text"],
        ether_data::effects::pr_body(
            "New app description\n\n<!-- ether:marker-id -->",
            "Agent",
            "run_1",
            "marker-id"
        )
    );
    let site = l.get(
        "prdescription",
        &ether_data::effects::pr_description_id("th_1", GitHost::Github, "team/site"),
    );
    assert_eq!(site["written_title"], "Chosen site title");
}

#[tokio::test(start_paused = true)]
async fn azure_updates_only_the_title_when_the_host_owns_the_description() {
    let tmp = TempDir::new().unwrap();
    let ado: AdoS = Arc::default();
    let fake = Fake::Ado(serve(fake_ado(ado.clone())).await);
    let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
    seed(&l);
    let old = ether_data::effects::pr_body("Old text", "Agent", "run_1", "ado-marker");
    let human = "A description edited on Azure DevOps";
    seed_pr_description(
        &l,
        SeedPrDescription {
            host: GitHost::AzureDevops,
            repo: "proj/app",
            branch: "ether/notes-abc123",
            number: 1,
            old_body: &old,
            title: "Chosen title",
            text: "New text",
            marker_key: "ado-marker",
        },
    );
    {
        let mut a = ado.lock().unwrap();
        a.pulls.push((1, "ether/notes-abc123".into(), human.into()));
        a.titles.insert(1, "Notes".into());
        a.states.insert(1, "active".into());
    }
    enqueue(
        &l,
        vec![update_effect(
            GitHost::AzureDevops,
            "proj/app",
            "ether/notes-abc123",
            1,
            "stale",
            "stale",
        )],
    )
    .await;
    let done = outbox::drain(&l, &fake, T, "node-1").await.unwrap();
    assert_eq!(done.done, 1);
    let a = ado.lock().unwrap();
    assert_eq!(a.titles[&1], "Chosen title");
    assert_eq!(a.pulls[0].2, human);
    assert_eq!(a.updates, 1);
    drop(a);
    let description = l.get(
        "prdescription",
        &ether_data::effects::pr_description_id("th_1", GitHost::AzureDevops, "proj/app"),
    );
    assert_eq!(description["written_title"], "Chosen title");
    assert_eq!(
        description["written_text"], old,
        "the host-owned description is not claimed"
    );
}

#[tokio::test(start_paused = true)]
async fn a_new_leader_revives_an_update_that_an_old_leader_did_not_understand() {
    let tmp = TempDir::new().unwrap();
    let gh: GhS = Arc::default();
    let fake = Fake::Github(serve(fake_github(gh.clone())).await);
    let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
    seed(&l);
    let old = ether_data::effects::pr_body("Old", "Agent", "run_1", "marker-id");
    seed_pr_description(
        &l,
        SeedPrDescription {
            host: GitHost::Github,
            repo: "team/app",
            branch: "ether/notes-abc123",
            number: 1,
            old_body: &old,
            title: "New title",
            text: "New text",
            marker_key: "marker-id",
        },
    );
    {
        let mut g = gh.lock().unwrap();
        g.pulls.push((1, "ether/notes-abc123".into(), old));
        g.repos.push("team/app".into());
        g.titles.insert(1, "Notes".into());
    }
    let fx = update_effect(
        GitHost::Github,
        "team/app",
        "ether/notes-abc123",
        1,
        "New title",
        "New text",
    );
    enqueue(&l, vec![fx.clone()]).await;
    l.write(Cmd::OutboxFailed {
        key: fx.key.clone(),
        error: "unknown effect kind update_pr".into(),
        now: T,
        next_try: None,
    });
    assert_eq!(l.rows()[0].state, "failed");
    assert_eq!(
        outbox::drain(&l, &fake, T, "node-new").await.unwrap().done,
        1
    );
    assert_eq!(l.rows()[0].state, "done");
    assert_eq!(gh.lock().unwrap().titles[&1], "New title");
}

#[tokio::test(start_paused = true)]
async fn a_person_changed_thread_title_does_not_break_legacy_pr_updates() {
    // The pull request opened before the first change, between two changes, or
    // after the last one.
    for opened_as in ["Notes", "Second title", "Edited title"] {
        update_after_title_changes(opened_as).await;
    }
}

async fn update_after_title_changes(opened_as: &str) {
    let tmp = TempDir::new().unwrap();
    let gh: GhS = Arc::default();
    let fake = Fake::Github(serve(fake_github(gh.clone())).await);
    let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
    seed(&l);
    let body = format!("{opened_as}\n\n---\nOpened by Agent in Ether (run `run_1`).");
    let pr = json!({
        "host": "github", "repo": "team/app", "number": 1,
        "url": "https://example.test/team/app/pull/1", "title": opened_as,
        "branch": "ether/notes-abc123", "state": "open", "checks": "pending",
        "failed_checks": [], "review_comments": 0, "outside_comments": 0, "review": "none",
        "auto_fix": true, "head": null, "outside_push": false, "branch_deleted": false,
        "private": true, "ci_fixed": null, "check_counts": null, "merged_at": null
    });
    l.write(Cmd::Patch {
        kind: "thread".into(),
        id: "th_1".into(),
        patch: json!({
            "space": SPACE, "project": "prj_1", "repos": [], "title": "Edited title",
            "past_titles": ["Notes", "Second title"], "created_by": "per_ana", "worker": "Agent",
            "state": "done", "run": "run_1", "work_item": null, "prs": [pr],
            "created": T, "updated": T
        }),
    });
    {
        let mut g = gh.lock().unwrap();
        g.pulls.push((1, "ether/notes-abc123".into(), body));
        g.repos.push("team/app".into());
        g.titles.insert(1, opened_as.into());
    }
    enqueue(
        &l,
        vec![update_effect(
            GitHost::Github,
            "team/app",
            "ether/notes-abc123",
            1,
            "From the agent",
            "Updated text",
        )],
    )
    .await;
    assert_eq!(outbox::drain(&l, &fake, T, "node-1").await.unwrap().done, 1);
    let g = gh.lock().unwrap();
    assert_eq!(g.titles[&1], "From the agent");
    assert!(g.pulls[0].2.starts_with("Updated text\n\n---\n"));
}

#[tokio::test(start_paused = true)]
async fn a_closed_pr_is_never_updated() {
    let tmp = TempDir::new().unwrap();
    let gh: GhS = Arc::default();
    let fake = Fake::Github(serve(fake_github(gh.clone())).await);
    let l = Leader::open(&MemStore::new(), 1, tmp.path()).await;
    seed(&l);
    let old = ether_data::effects::pr_body("Old", "Agent", "run_1", "closed-marker");
    seed_pr_description(
        &l,
        SeedPrDescription {
            host: GitHost::Github,
            repo: "team/app",
            branch: "ether/notes-abc123",
            number: 1,
            old_body: &old,
            title: "New title",
            text: "New text",
            marker_key: "closed-marker",
        },
    );
    {
        let mut g = gh.lock().unwrap();
        g.pulls.push((1, "ether/notes-abc123".into(), old.clone()));
        g.repos.push("team/app".into());
        g.titles.insert(1, "Notes".into());
        g.states.insert(1, "closed".into());
    }
    enqueue(
        &l,
        vec![update_effect(
            GitHost::Github,
            "team/app",
            "ether/notes-abc123",
            1,
            "New title",
            "New text",
        )],
    )
    .await;
    assert_eq!(outbox::drain(&l, &fake, T, "node-1").await.unwrap().done, 1);
    let g = gh.lock().unwrap();
    assert_eq!(g.updates, 0);
    assert_eq!(g.pulls[0].2, old);
}
