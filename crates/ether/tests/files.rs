//! The files that a run saves for people, on a running node: versions,
//! limits, who can read them, how the browser gets them, and their end with
//! the thread. The calls come as the runner sends them, with the bytes.

use data_encoding::BASE64;
use ether_data::saved_files::{self as files, SavedFile};
use ether_data::types::{Person, Run, Thread};
use reqwest::StatusCode;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use tempfile::TempDir;

use crate::test_node;
use crate::tools::{Call, Client, World, s, start, world_with};

const TOOL: &str = "ether_file_save";
const PAGE: &str = "<!doctype html><h1>PLAIN-TEXT-MARK</h1><script>1</script>";

fn input(name: &str, data: impl AsRef<[u8]>) -> Value {
    json!({"path": format!("out/{name}"), "name": null, "data": BASE64.encode(data.as_ref())})
}

async fn world(tmp: &TempDir) -> World {
    world_with(tmp, None).await
}

/// The path of the files of the thread of `c`.
fn list(c: &Call) -> String {
    format!("/s/{}/threads/{}/files", c.space, c.thread)
}

/// Name and version of each file that `who` sees in the thread of `c`.
async fn seen(who: &mut Client, c: &Call) -> Vec<(String, u64)> {
    let v = who.ok("GET", &list(c), None).await;
    let each = |f: &Value| (s(&f["name"]), f["version"].as_u64().unwrap());
    v.as_array().unwrap().iter().map(each).collect()
}

/// Saves a file: its ID, from the link of the answer.
async fn save(c: &Call, name: &str, data: impl AsRef<[u8]>) -> String {
    let v = c.ok(TOOL, input(name, data)).await;
    let link = s(&v["link"]);
    let at = format!("/threads/{}/{}/files/", c.space, c.thread);
    link.strip_prefix(&at).expect("a link").to_string()
}

/// Opens a file as a browser does, for a place on a page (`dest`).
async fn get(who: &Client, path: &str, dest: Option<&str>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut r = who.http.get(format!("{}/api/v1{path}", who.base));
    if let Some(c) = &who.cookie {
        r = r.header("cookie", c);
    }
    if let Some(d) = dest {
        r = r.header("sec-fetch-dest", d);
    }
    let r = r.send().await.unwrap();
    let (st, h) = (r.status(), r.headers().clone());
    (st, h, r.bytes().await.unwrap().to_vec())
}

fn text<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).map_or("", |v| v.to_str().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_same_name_is_a_new_version() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = w.agent_run.clone();
    let one = save(&run, "report.html", PAGE).await;
    // The same content again, and the same call again: nothing new.
    assert_eq!(save(&run, "report.html", PAGE).await, one);
    let v = run.ok(TOOL, input("report.html", PAGE)).await;
    assert!(s(&v["text"]).contains("has this content already"), "{v}");
    let two = save(&run, "report.html", "<p>two").await;
    assert_ne!(one, two);
    // Back to the first content is a new version too.
    let three = save(&run, "report.html", PAGE).await;
    assert!(three != one && three != two);
    save(&run, "notes.md", "# Hi").await;

    // A call that comes again late, after a newer version.
    let mut late = input("data.json", "[1]");
    late["call"] = json!("c-1");
    let first = run.ok(TOOL, late.clone()).await;
    save(&run, "data.json", "[2]").await;
    assert_eq!(run.ok(TOOL, late).await["link"], first["link"]);

    let want = [
        ("report.html", 1),
        ("report.html", 2),
        ("report.html", 3),
        ("notes.md", 1),
        ("data.json", 1),
        ("data.json", 2),
    ];
    let want: Vec<(String, u64)> = want.iter().map(|(n, v)| (n.to_string(), *v)).collect();
    assert_eq!(seen(&mut w.ana, &run).await, want);
    // Ben is in the project, so he sees them and opens an old version.
    assert_eq!(seen(&mut w.ben, &run).await, want);
    let (st, _, data) = get(&w.ben, &format!("{}/{one}/content", list(&run)), None).await;
    assert_eq!((st, data.as_slice()), (StatusCode::OK, PAGE.as_bytes()));

    let v = w.ana.ok("GET", &list(&run), None).await;
    assert_eq!(v[0]["worker"], "Rook");
    assert_eq!(v[0]["kind"], "html");
    assert_eq!(v[0]["size"], PAGE.len());
    assert!(
        v[0].get("pieces").is_none() && v[0].get("call").is_none(),
        "{v}"
    );

    // The record of the calls says who and when, not what is in the file.
    let calls = w.calls(&run).await;
    assert_eq!(calls.len(), 9);
    let log = serde_json::to_string(&calls).unwrap();
    assert!(!log.contains("PLAIN-TEXT-MARK") && !log.contains(&BASE64.encode(PAGE.as_bytes())));
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn files_at_the_same_time_do_not_replace_each_other() {
    let _grouped = test_node::grouped();
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = &w.agent_run;
    let texts: Vec<String> = (0..5).map(|n| format!("text {n}")).collect();
    futures_util::future::join_all(texts.iter().map(|t| save(run, "a.txt", t))).await;
    let same = futures_util::future::join_all((0..5).map(|_| save(run, "b.txt", "same"))).await;
    assert!(same.iter().all(|id| *id == same[0]), "{same:?}");
    let all = seen(&mut w.ana, &w.agent_run).await;
    let mut a: Vec<u64> = all.iter().filter(|f| f.0 == "a.txt").map(|f| f.1).collect();
    a.sort();
    assert_eq!(a, [1, 2, 3, 4, 5]);
    assert_eq!(all.len(), 6);
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_who_reads_the_thread_reads_its_files() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    // Ana's own thread, a thread of a project of Ana alone, and one of both.
    let task = json!({"text": "Cut the grass", "project": w.garden});
    let v = w.ana.ok("POST", "/threads", Some(task)).await;
    let garden = crate::tools::open(&w.node, &v);
    let (mine, house) = (w.ana_run.clone(), w.agent_run.clone());
    let nobody = Client::new(&w.ana.base);
    for (c, ben) in [
        (&mine, StatusCode::FORBIDDEN),
        (&garden, StatusCode::FORBIDDEN),
        (&house, StatusCode::OK),
    ] {
        let id = save(c, "a.html", PAGE).await;
        for path in [list(c), format!("{}/{id}/content", list(c))] {
            for dest in [None, Some("iframe"), Some("image")] {
                assert_eq!(get(&w.ana, &path, dest).await.0, StatusCode::OK);
                let (st, _, data) = get(&w.ben, &path, dest).await;
                assert_eq!(st, ben, "{path}");
                assert!(st.is_success() || !String::from_utf8_lossy(&data).contains("MARK"));
                let (st, _, _) = get(&nobody, &path, dest).await;
                assert_eq!(st, StatusCode::UNAUTHORIZED, "{path}");
            }
        }
        // Not through another thread that the person can read, and not by a
        // path.
        let other = if c.thread == house.thread {
            &mine
        } else {
            &house
        };
        for no in [
            format!("{}/{id}/content", list(other)),
            format!("{}/..%2F..%2Fsecret/content", list(c)),
            format!("{}/sf_none/content", list(c)),
            format!("/s/{}/threads/none/files", c.space),
        ] {
            assert_eq!(
                get(&w.ana, &no, None).await.0,
                StatusCode::NOT_FOUND,
                "{no}"
            );
        }
    }

    // Ben leaves the project: the next open is refused.
    let path = list(&house);
    let leave = json!({"remove_member": w.ben_id});
    let project = format!("/projects/{}", w.house);
    w.ana.ok("PATCH", &project, Some(leave)).await;
    assert_eq!(get(&w.ben, &path, None).await.0, StatusCode::FORBIDDEN);
    let own = save(&w.ben_run, "own.txt", "mine").await;
    let own = format!("{}/{own}/content", list(&w.ben_run));
    assert_eq!(get(&w.ben, &own, None).await.0, StatusCode::OK);
    // An owner does not see the files of another person's own space.
    assert_eq!(get(&w.ana, &own, None).await.0, StatusCode::FORBIDDEN);

    // Ben is removed: he reads nothing, and his run saves nothing.
    let sp = &w.node.app().spaces;
    let gone = json!({"removed": true});
    sp.patch::<Person>("deployment", &w.ben_id, gone)
        .await
        .unwrap();
    w.node.sync_people().await.unwrap();
    assert_eq!(get(&w.ben, &own, None).await.0, StatusCode::UNAUTHORIZED);
    let why = w.ben_run.refused(TOOL, input("b.txt", "x")).await;
    assert!(why.contains("no access to Ether any more"), "{why}");
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_browser_gets_nothing_that_runs_as_ether() {
    let tmp = TempDir::new().unwrap();
    let w = world(&tmp).await;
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
        let id = save(run, name, data).await;
        let path = format!("{}/{id}/content", list(run));
        for dest in [None, Some("document"), Some("iframe"), Some("image")] {
            let (st, h, got) = get(&w.ana, &path, dest).await;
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
            let (_, h, _) = get(&w.ana, &format!("{path}?scripts=1"), dest).await;
            let csp = text(&h, "content-security-policy");
            let page = media.starts_with("text/html") && dest == Some("iframe");
            assert!(csp.starts_with("default-src 'none'; ") && !csp.contains("allow-same-origin"));
            assert_eq!(csp.ends_with("; sandbox allow-scripts"), page, "{name}");
            assert_eq!(csp.contains("script-src"), page, "{name} {dest:?}");
        }
        let (_, h, _) = get(&w.ana, &format!("{path}?download=1"), Some("iframe")).await;
        assert!(text(&h, "content-disposition").starts_with("attachment; "));
    }
    // The page of the app takes only its own pages in a frame.
    let r = w.ana.http.get(format!("{}/", w.ana.base)).send().await;
    let r = r.unwrap();
    if r.status().is_success() {
        assert!(text(r.headers(), "content-security-policy").contains("frame-src 'self'"));
    }
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_name_cannot_leave_its_place() {
    let tmp = TempDir::new().unwrap();
    let w = world(&tmp).await;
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
        let v = run.ok(TOOL, i).await;
        let id = s(&v["link"]).rsplit('/').next().unwrap().to_string();
        let (_, h, _) = get(&w.ana, &format!("{}/{id}/content", list(run)), None).await;
        assert_eq!(text(&h, "content-disposition"), header);
        let f = w.node.app().spaces.get::<SavedFile>(&run.space, &id).await;
        assert_eq!(f.unwrap().unwrap().file.name, clean);
    }
    w.node.stop().await;
}

/// A record of a file with this size, with no bytes in the store.
fn record(c: &Call, name: &str, version: u32, size: u64) -> SavedFile {
    serde_json::from_value(json!({
        "id": format!("sf-{name}-{version}"), "thread": c.thread, "run": c.run, "worker": "Rook",
        "name": name, "version": version, "kind": "text", "content_type": "text/plain",
        "size": size, "sha256": format!("{version}"), "created": u64::from(version)
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_does_not_fit_is_refused() {
    let tmp = TempDir::new().unwrap();
    let mut w = world(&tmp).await;
    let run = w.agent_run.clone();
    let why = run.refused(TOOL, input("a.txt", "")).await;
    assert_eq!(why, "the file is empty");
    let why = run
        .refused(TOOL, input("a.txt", vec![b'a'; files::MAX_FILE + 1]))
        .await;
    assert!(why.contains("at most 10.0 MB"), "{why}");
    let bad = json!({"path": "a.txt", "data": "no base64!"});
    run.refused(TOOL, bad).await;
    // An older runner sends only the path, and so does a model that calls the
    // tool through the other one.
    let only = json!({"path": "/etc/passwd"});
    let why = run.refused(TOOL, only.clone()).await;
    assert!(why.contains("the file did not come with the call"), "{why}");
    let call = json!({"name": TOOL, "input": only});
    let why = run.refused("ether_tool_call", call).await;
    assert!(why.contains("the file did not come with the call"), "{why}");
    assert!(seen(&mut w.ana, &run).await.is_empty());
    // The largest one fits.
    save(&run, "large.txt", vec![b'a'; files::MAX_FILE]).await;

    // Only the newest versions stay, and the bytes of the old one go.
    for n in 0..=files::MAX_VERSIONS {
        save(&run, "v.txt", format!("text {n}")).await;
    }
    let all = seen(&mut w.ana, &run).await;
    let v: Vec<u64> = all.iter().filter(|f| f.0 == "v.txt").map(|f| f.1).collect();
    let max = files::MAX_VERSIONS as u64;
    assert_eq!(v, (2..=max + 1).collect::<Vec<_>>());
    let bucket = w.node.app().spaces.bucket();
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
    let sp = &w.node.app().spaces;
    let full = record(&run, "full.txt", 1, files::MAX_THREAD - (12 << 20));
    sp.put(&run.space, &full).await.unwrap();
    let why = run.refused(TOOL, input("more.bin", vec![1; 5 << 20])).await;
    assert!(why.contains("there is no room for 5.0 MB more"), "{why}");
    assert_eq!(stored().await, files::MAX_VERSIONS + 10);

    // Not one name more, but a new version of a name that is there.
    let more: Vec<SavedFile> = (0..files::MAX_NAMES - 3)
        .map(|n| record(&run, &format!("n{n}"), 1, 1))
        .collect();
    let puts = more.iter().map(|r| sp.put(&run.space, r));
    futures_util::future::try_join_all(puts).await.unwrap();
    let why = run.refused(TOOL, input("one-more.txt", "x")).await;
    assert!(why.contains("this thread has 100 files"), "{why}");
    save(&run, "n0", "new text").await;
    w.node.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_files_go_with_the_thread() {
    let tmp = TempDir::new().unwrap();
    // This store is sealed: the bytes are not there in the clear.
    let mut w = world_with(&tmp, Some(true)).await;
    let run = w.ana_run.clone();
    let id = save(&run, "page.html", PAGE).await;
    let path = format!("{}/{id}/content", list(&run));
    let (_, _, data) = get(&w.ana, &path, None).await;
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
    let closed = ether::quick::sweep(app, late).await.unwrap();
    assert_eq!(closed, std::slice::from_ref(&run.thread));
    let keys = ether_lease::ObjectStore::list(&bucket, &at).await.unwrap();
    assert!(keys.is_empty(), "{keys:?}");
    let left = sp.list::<SavedFile>(&run.space, Some(&run.thread)).await;
    assert!(left.unwrap().is_empty());
    for p in [list(&run), path] {
        let (st, _) = w.ana.send("GET", &p, None).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{p}");
    }
    w.node.stop().await;
}

/// The leader answers for the other node, with all headers.
#[tokio::test(flavor = "multi_thread")]
async fn another_node_gives_the_same_answer() {
    let tmp = TempDir::new().unwrap();
    let w = world(&tmp).await;
    let id = save(&w.agent_run, "a.html", PAGE).await;
    let two = start(&tmp, "node-2", &w.owner, None).await;
    let mut ana = Client::new(&format!("http://{}", two.http()));
    ana.cookie = w.ana.cookie.clone();
    let path = format!("{}/{id}/content?scripts=1", list(&w.agent_run));
    let (st, h, data) = get(&ana, &path, Some("iframe")).await;
    assert_eq!((st, data.as_slice()), (StatusCode::OK, PAGE.as_bytes()));
    assert_eq!(text(&h, "ether-forwarded"), "1");
    let (_, here, _) = get(&w.ana, &path, Some("iframe")).await;
    for k in [
        "content-security-policy",
        "content-disposition",
        "content-type",
        "x-content-type-options",
        "cache-control",
    ] {
        assert!(!text(&h, k).is_empty() && h.get(k) == here.get(k), "{k}");
    }
    ana.cookie = None;
    let (st, _, _) = get(&ana, &path, None).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    two.stop().await;
    w.node.stop().await;
}
