//! The files that a run saves for people: versions, limits, who can read them
//! and how the browser gets them. No node starts: the tests save with the
//! function that the tool of a run calls. What needs the tools, a quick chat or
//! a second node is in the tests of `ether-e2e`.

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use data_encoding::BASE64;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{DEFAULT_SPACE as TEAM, DEPLOYMENT};
use ether_data::saved_files::{self as files, SavedFile};
use ether_data::types::{Person, Project, Run, Thread};
use ether_files::{Files, Saved, routes};
use ether_testkit::{Someone, TestCore, core, core_grouped, gate, person};
use serde_json::{Value, json};
use tower::ServiceExt;

const PAGE: &str = "<!doctype html><h1>PLAIN-TEXT-MARK</h1><script>1</script>";
const HOUSE: &str = "prj-house";
const GARDEN: &str = "prj-garden";

/// Ana made House and Garden; Ben is a member of House only.
struct World {
    core: TestCore,
    router: Router,
    ana: Someone,
    ben: Someone,
    /// A run of Rook in House and in Garden, and the runs of the Assistants.
    agent_run: Run,
    garden_run: Run,
    ana_run: Run,
    ben_run: Run,
}

async fn world(name: &str) -> World {
    world_on(core(name).await).await
}

async fn world_on(core: TestCore) -> World {
    let ana = person(&core, "Ana", true).await;
    let ben = person(&core, "Ben", false).await;
    let rook = json!({"kind": "agent", "agent": "ag-files"});
    for (id, name, members) in [
        (HOUSE, "House", vec![&ana.id, &ben.id]),
        (GARDEN, "Garden", vec![&ana.id]),
    ] {
        let pr: Project = serde_json::from_value(json!({
            "id": id, "space": TEAM, "name": name, "key": "FIL", "repos": [],
            "acts_as": rook, "members": members, "next_item": 1, "created": 1,
        }))
        .unwrap();
        core.spaces.put(TEAM, &pr).await.unwrap();
    }
    let state = Files::new(core.clone(), gate(&core));
    let own = |p: &Someone| json!({"kind": "owner", "person": p.id});
    World {
        router: routes().with_state(state).split_for_parts().0,
        agent_run: a_run(&core, TEAM, "house", Some(HOUSE), rook.clone()).await,
        garden_run: a_run(&core, TEAM, "garden", Some(GARDEN), rook).await,
        ana_run: a_run(&core, &ana.space, "ana", None, own(&ana)).await,
        ben_run: a_run(&core, &ben.space, "ben", None, own(&ben)).await,
        core,
        ana,
        ben,
    }
}

/// A run with its thread, as they are in the store.
async fn a_run(core: &TestCore, space: &str, id: &str, project: Option<&str>, acts: Value) -> Run {
    let th: Thread = serde_json::from_value(json!({
        "id": format!("th-{id}"), "space": space, "project": project, "repos": [],
        "title": "A thread", "created_by": "", "worker": "Rook", "state": "running",
        "run": format!("run-{id}"), "work_item": null, "prs": [], "created": 1, "updated": 1,
    }))
    .unwrap();
    core.spaces.insert(space, &th).await.unwrap();
    let run: Run = serde_json::from_value(json!({
        "id": format!("run-{id}"), "space": space, "thread": th.id, "project": project,
        "acts_as": acts, "worker": "Rook", "backend": "be", "model": "m", "state": "running",
        "step": 0, "plan": [], "holder": "", "holder_name": "", "lease_epoch": 0,
        "lease_until": 0, "repos": [], "spent_cents": 0, "tokens": 0, "question": null,
        "error": null, "activity": null, "started": 1, "updated": 1,
    }))
    .unwrap();
    core.spaces.insert(space, &run).await.unwrap();
    run
}

/// What the runner sends with a call of `ether_file_save`.
fn input(name: &str, data: impl AsRef<[u8]>) -> Value {
    json!({"path": format!("out/{name}"), "name": null, "data": BASE64.encode(data.as_ref())})
}

/// The path of the files of the thread of `c`.
fn list(c: &Run) -> String {
    format!("/s/{}/threads/{}/files", c.space, c.thread)
}

impl World {
    async fn call(&self, c: &Run, input: Value) -> Res<Saved> {
        ether_files::save(&self.core, c, &input).await
    }

    async fn saved(&self, c: &Run, input: Value) -> Saved {
        self.call(c, input).await.unwrap()
    }

    /// Saves a file: its ID, from the link of the answer.
    async fn save(&self, c: &Run, name: &str, data: impl AsRef<[u8]>) -> String {
        let link = self.saved(c, input(name, data)).await.link;
        let at = format!("/threads/{}/{}/files/", c.space, c.thread);
        link.strip_prefix(&at).expect("a link").to_string()
    }

    async fn refused(&self, c: &Run, input: Value) -> String {
        match self.call(c, input).await {
            Err(SpaceError::Refused(why)) => why,
            Err(e) => panic!("not refused, but {e:?}"),
            Ok(s) => panic!("not refused: {}", s.text),
        }
    }

    /// Name and version of each file that `who` sees in the thread of `c`.
    async fn seen(&self, who: &Someone, c: &Run) -> Vec<(String, u64)> {
        let (st, _, data) = self.get(Some(who), &list(c), None).await;
        assert_eq!(st, StatusCode::OK);
        let v: Vec<Value> = serde_json::from_slice(&data).unwrap();
        let each = |f: &Value| {
            let name = f["name"].as_str().unwrap().to_string();
            (name, f["version"].as_u64().unwrap())
        };
        v.iter().map(each).collect()
    }

    /// Opens a file as a browser does, for a place on a page (`dest`).
    async fn get(
        &self,
        who: Option<&Someone>,
        path: &str,
        dest: Option<&str>,
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut r = Request::get(path);
        if let Some(p) = who {
            r = r.header("cookie", &p.cookie);
        }
        if let Some(d) = dest {
            r = r.header("sec-fetch-dest", d);
        }
        let r = r.body(Body::empty()).unwrap();
        let r = self.router.clone().oneshot(r).await.unwrap();
        let (parts, body) = r.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        (parts.status, parts.headers, body.to_vec())
    }
}

fn text<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).map_or("", |v| v.to_str().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_name_is_a_new_version() {
    let w = world("files-version").await;
    let run = w.agent_run.clone();
    let one = w.save(&run, "report.html", PAGE).await;
    // The same content again, and the same call again: nothing new.
    assert_eq!(w.save(&run, "report.html", PAGE).await, one);
    let v = w.saved(&run, input("report.html", PAGE)).await;
    assert!(v.text.contains("has this content already"), "{}", v.text);
    let two = w.save(&run, "report.html", "<p>two").await;
    assert_ne!(one, two);
    // Back to the first content is a new version too.
    let three = w.save(&run, "report.html", PAGE).await;
    assert!(three != one && three != two);
    w.save(&run, "notes.md", "# Hi").await;

    // A call that comes again late, after a newer version.
    let mut late = input("data.json", "[1]");
    late["call"] = json!("c-1");
    let first = w.saved(&run, late.clone()).await;
    w.save(&run, "data.json", "[2]").await;
    assert_eq!(w.saved(&run, late).await.link, first.link);

    let want = [
        ("report.html", 1),
        ("report.html", 2),
        ("report.html", 3),
        ("notes.md", 1),
        ("data.json", 1),
        ("data.json", 2),
    ];
    let want: Vec<(String, u64)> = want.iter().map(|(n, v)| (n.to_string(), *v)).collect();
    assert_eq!(w.seen(&w.ana, &run).await, want);
    // Ben is in the project, so he sees them and opens an old version.
    assert_eq!(w.seen(&w.ben, &run).await, want);
    let (st, _, data) = w
        .get(Some(&w.ben), &format!("{}/{one}/content", list(&run)), None)
        .await;
    assert_eq!((st, data.as_slice()), (StatusCode::OK, PAGE.as_bytes()));

    let (_, _, v) = w.get(Some(&w.ana), &list(&run), None).await;
    let v: Value = serde_json::from_slice(&v).unwrap();
    assert_eq!(v[0]["worker"], "Rook");
    assert_eq!(v[0]["kind"], "html");
    assert_eq!(v[0]["size"], PAGE.len());
    assert!(
        v[0].get("pieces").is_none() && v[0].get("call").is_none(),
        "{v}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn files_at_the_same_time_do_not_replace_each_other() {
    let w = world_on(core_grouped("files-together").await).await;
    let run = &w.agent_run;
    let texts: Vec<String> = (0..5).map(|n| format!("text {n}")).collect();
    futures_util::future::join_all(texts.iter().map(|t| w.save(run, "a.txt", t))).await;
    let same = futures_util::future::join_all((0..5).map(|_| w.save(run, "b.txt", "same"))).await;
    assert!(same.iter().all(|id| *id == same[0]), "{same:?}");
    let all = w.seen(&w.ana, &w.agent_run).await;
    let mut a: Vec<u64> = all.iter().filter(|f| f.0 == "a.txt").map(|f| f.1).collect();
    a.sort();
    assert_eq!(a, [1, 2, 3, 4, 5]);
    assert_eq!(all.len(), 6);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_who_reads_the_thread_reads_its_files() {
    let w = world("files-readers").await;
    // Ana's own thread, a thread of a project of Ana alone, and one of both.
    let (mine, garden, house) = (&w.ana_run, &w.garden_run, &w.agent_run);
    for (c, ben) in [
        (mine, StatusCode::FORBIDDEN),
        (garden, StatusCode::FORBIDDEN),
        (house, StatusCode::OK),
    ] {
        let id = w.save(c, "a.html", PAGE).await;
        for path in [list(c), format!("{}/{id}/content", list(c))] {
            for dest in [None, Some("iframe"), Some("image")] {
                assert_eq!(w.get(Some(&w.ana), &path, dest).await.0, StatusCode::OK);
                let (st, _, data) = w.get(Some(&w.ben), &path, dest).await;
                assert_eq!(st, ben, "{path}");
                assert!(st.is_success() || !String::from_utf8_lossy(&data).contains("MARK"));
                let (st, _, _) = w.get(None, &path, dest).await;
                assert_eq!(st, StatusCode::UNAUTHORIZED, "{path}");
            }
        }
        // Not through another thread that the person can read, and not by a
        // path.
        let other = if c.thread == house.thread {
            mine
        } else {
            house
        };
        for no in [
            format!("{}/{id}/content", list(other)),
            format!("{}/..%2F..%2Fsecret/content", list(c)),
            format!("{}/sf_none/content", list(c)),
            format!("/s/{}/threads/none/files", c.space),
        ] {
            assert_eq!(
                w.get(Some(&w.ana), &no, None).await.0,
                StatusCode::NOT_FOUND,
                "{no}"
            );
        }
    }

    // Ben leaves the project: the next open is refused.
    let path = list(house);
    let sp = &w.core.spaces;
    let left = json!({"members": [w.ana.id]});
    sp.patch::<Project>(TEAM, HOUSE, left).await.unwrap();
    assert_eq!(
        w.get(Some(&w.ben), &path, None).await.0,
        StatusCode::FORBIDDEN
    );
    let own = w.save(&w.ben_run, "own.txt", "mine").await;
    let own = format!("{}/{own}/content", list(&w.ben_run));
    assert_eq!(w.get(Some(&w.ben), &own, None).await.0, StatusCode::OK);
    // An owner does not see the files of another person's own space.
    assert_eq!(
        w.get(Some(&w.ana), &own, None).await.0,
        StatusCode::FORBIDDEN
    );

    // Ben is removed: he reads nothing.
    let gone = json!({"removed": true});
    sp.patch::<Person>(DEPLOYMENT, &w.ben.id, gone)
        .await
        .unwrap();
    assert_eq!(
        w.get(Some(&w.ben), &own, None).await.0,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_browser_gets_nothing_that_runs_as_ether() {
    let w = world("files-browser").await;
    let run = &w.agent_run;
    let png = b"\x89PNG\r\n\x1a\nrest".as_slice();
    let svg = b"<svg xmlns='http://www.w3.org/2000/svg'><script>1</script></svg>".as_slice();
    // Name, bytes, and what shows in place of a download.
    for (name, data, media, inline) in [
        ("a.html", PAGE.as_bytes(), "text/html; charset=utf-8", true),
        // A page with the name of a picture is a page, never a picture.
        ("b.png", PAGE.as_bytes(), "text/html; charset=utf-8", true),
        ("c.svg", svg, "image/svg+xml", true),
        ("d.bin", png, "image/png", true),
        (
            "e.md",
            b"# <script>1</script>",
            "text/markdown; charset=utf-8",
            false,
        ),
        ("f.json", b"{}", "application/json", false),
        ("g.pdf", b"%PDF-1.7", "application/pdf", false),
        ("h.js", b"alert(1)", "text/plain; charset=utf-8", false),
        (
            "i.zip",
            b"PK\x03\x04\xff\x00",
            "application/octet-stream",
            false,
        ),
    ] {
        let id = w.save(run, name, data).await;
        let path = format!("{}/{id}/content", list(run));
        for dest in [None, Some("document"), Some("iframe"), Some("image")] {
            let (st, h, got) = w.get(Some(&w.ana), &path, dest).await;
            assert_eq!((st, got.as_slice()), (StatusCode::OK, data), "{name}");
            assert_eq!(text(&h, "content-type"), media, "{name}");
            assert_eq!(text(&h, "x-content-type-options"), "nosniff");
            assert_eq!(text(&h, "cache-control"), "no-store");
            assert_eq!(text(&h, "cross-origin-resource-policy"), "same-origin");
            assert_eq!(text(&h, "referrer-policy"), "no-referrer");
            assert!(h.get("set-cookie").is_none());
            let how = if inline { "inline; " } else { "attachment; " };
            assert!(text(&h, "content-disposition").starts_with(how), "{name}");
            // One policy, and it always closes the page.
            assert_eq!(h.get_all("content-security-policy").iter().count(), 1);
            let csp = text(&h, "content-security-policy");
            assert!(csp.starts_with("default-src 'none'; "), "{csp}");
            assert!(csp.contains("frame-ancestors 'self'"), "{csp}");
            assert!(!csp.contains("allow-same-origin") && !csp.contains("http"));
            // No script runs until the person chooses it.
            assert!(csp.ends_with("; sandbox"), "{name} {dest:?}: {csp}");
            assert!(!csp.contains("script-src"), "{name} {dest:?}: {csp}");
            // Then only those of a page, in the frame of the app.
            let (_, h, _) = w
                .get(Some(&w.ana), &format!("{path}?scripts=1"), dest)
                .await;
            let csp = text(&h, "content-security-policy");
            let page = media.starts_with("text/html") && dest == Some("iframe");
            assert!(csp.starts_with("default-src 'none'; ") && !csp.contains("allow-same-origin"));
            assert_eq!(csp.ends_with("; sandbox allow-scripts"), page, "{name}");
            assert_eq!(csp.contains("script-src"), page, "{name} {dest:?}");
        }
        let (_, h, _) = w
            .get(Some(&w.ana), &format!("{path}?download=1"), Some("iframe"))
            .await;
        assert!(text(&h, "content-disposition").starts_with("attachment; "));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_cannot_leave_its_place() {
    let w = world("files-name").await;
    let run = &w.agent_run;
    for (name, clean, header) in [
        (
            "../../x/passwd",
            "passwd",
            "attachment; filename=\"passwd\"; filename*=UTF-8''passwd",
        ),
        (
            "a\r\nSet-Cookie: x=1\".txt",
            "a Set-Cookie x=1.txt",
            "attachment; filename=\"a Set-Cookie x=1.txt\"; filename*=UTF-8''a%20Set-Cookie%20x%3D1.txt",
        ),
    ] {
        let data = BASE64.encode(b"text");
        let i = json!({"path": "a.txt", "name": name, "data": data});
        let v = w.saved(run, i).await;
        let id = v.link.rsplit('/').next().unwrap().to_string();
        let (_, h, _) = w
            .get(Some(&w.ana), &format!("{}/{id}/content", list(run)), None)
            .await;
        assert_eq!(text(&h, "content-disposition"), header);
        let f = w.core.spaces.get::<SavedFile>(&run.space, &id).await;
        assert_eq!(f.unwrap().unwrap().file.name, clean);
    }
}

/// A record of a file with this size, with no bytes in the store.
fn record(c: &Run, name: &str, version: u32, size: u64) -> SavedFile {
    serde_json::from_value(json!({
        "id": format!("sf-{name}-{version}"), "thread": c.thread, "run": c.id, "worker": "Rook",
        "name": name, "version": version, "kind": "text", "content_type": "text/plain",
        "size": size, "sha256": format!("{version}"), "created": u64::from(version)
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_does_not_fit_is_refused() {
    let w = world("files-limits").await;
    let run = w.agent_run.clone();
    let why = w.refused(&run, input("a.txt", "")).await;
    assert_eq!(why, "the file is empty");
    let why = w
        .refused(&run, input("a.txt", vec![b'a'; files::MAX_FILE + 1]))
        .await;
    assert!(why.contains("at most 10.0 MB"), "{why}");
    let bad = json!({"path": "a.txt", "data": "no base64!"});
    w.refused(&run, bad).await;
    // An older runner sends only the path.
    let only = json!({"path": "/etc/passwd"});
    let why = w.refused(&run, only).await;
    assert!(why.contains("the file did not come with the call"), "{why}");
    assert!(w.seen(&w.ana, &run).await.is_empty());
    // The largest one fits.
    w.save(&run, "large.txt", vec![b'a'; files::MAX_FILE]).await;

    // Only the newest versions stay, and the bytes of the old one go.
    for n in 0..=files::MAX_VERSIONS {
        w.save(&run, "v.txt", format!("text {n}")).await;
    }
    let all = w.seen(&w.ana, &run).await;
    let mut v: Vec<u64> = all.iter().filter(|f| f.0 == "v.txt").map(|f| f.1).collect();
    // Two versions of the same millisecond come in any order.
    v.sort_unstable();
    let max = files::MAX_VERSIONS as u64;
    assert_eq!(v, (2..=max + 1).collect::<Vec<_>>());
    let bucket = w.core.spaces.bucket();
    let stored = async || {
        let at = format!("files/{}/{}/", run.space, run.thread);
        ether_lease::ObjectStore::list(&bucket, &at)
            .await
            .unwrap()
            .len()
    };
    // The large file has 10 pieces.
    assert_eq!(stored().await, files::MAX_VERSIONS + 10);

    // No room in the thread; a refused file leaves nothing.
    let sp = &w.core.spaces;
    let full = record(&run, "full.txt", 1, files::MAX_THREAD - (12 << 20));
    sp.put(&run.space, &full).await.unwrap();
    let why = w.refused(&run, input("more.bin", vec![1; 5 << 20])).await;
    assert!(why.contains("there is no room for 5.0 MB more"), "{why}");
    assert_eq!(stored().await, files::MAX_VERSIONS + 10);

    // Not one name more, but a new version of a name that is there.
    let more: Vec<SavedFile> = (0..files::MAX_NAMES - 3)
        .map(|n| record(&run, &format!("n{n}"), 1, 1))
        .collect();
    let puts = more.iter().map(|r| sp.put(&run.space, r));
    futures_util::future::try_join_all(puts).await.unwrap();
    let why = w.refused(&run, input("one-more.txt", "x")).await;
    assert!(why.contains("this thread has 100 files"), "{why}");
    w.save(&run, "n0", "new text").await;
}
