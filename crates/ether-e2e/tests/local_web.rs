//! A local session that starts from the web app: the person turns it on at
//! the computer, and only they can use it.
//!
//! In the first test this process is the starter. In the second it is the
//! real one, and each start fails there, because there is no Pi. The last one
//! starts the real Pi.

use futures_util::StreamExt;

use super::*;

/// The person's request that keeps a computer in the list.
async fn listens(p: &Person, id: &str, folders: Value) -> reqwest::Response {
    let url = format!("{}/api/v1/s/{}/computers/{id}/orders", p.base, p.space);
    let req = p.http.post(url).header(header::COOKIE, &p.cookie);
    let here = json!({"name": "STUDIO", "folders": folders});
    let r = req.json(&here).send().await.unwrap();
    assert!(r.status().is_success(), "{r:?}");
    r
}

fn start(id: &str, folder: &str, text: &str) -> Value {
    json!({"id": id, "folder": folder, "text": text})
}

/// The one computer of the person, when `good` says yes to the list.
async fn computers(p: &mut Person, what: &str, good: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let path = format!("/s/{}/computers", p.space);
    let begun = Instant::now();
    loop {
        let all = p.ok("GET", &path, Value::Null).await;
        let all = all.as_array().unwrap();
        if good(all) {
            return all.clone();
        }
        assert!(begun.elapsed() < GUARD, "{what}: {all:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The start when it is over, one way or the other.
async fn result(p: &mut Person, computer: &str, id: &str) -> Value {
    let path = format!("/s/{}/computers/{computer}/starts/{id}", p.space);
    let begun = Instant::now();
    loop {
        let v = p.ok("GET", &path, Value::Null).await;
        if v["stage"] == "started" || v["stage"] == "failed" {
            return v;
        }
        assert!(begun.elapsed() < GUARD, "{v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_person_starts_on_their_computer() {
    let mut w = world().await;
    let base = format!("/s/{}/computers", w.ben.space);
    let starts = format!("{base}/studio-1/starts");
    let one = start("start-01", "/work/shop", "Hello");
    // It has to say itself that it is there.
    let (s, _) = w.ben.send("POST", &starts, one.clone()).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    let mut lines = listens(&w.ben, "studio-1", json!(["/work/shop"]))
        .await
        .bytes_stream();
    lines.next().await.unwrap().unwrap();
    let there = json!([{"id": "studio-1", "name": "STUDIO", "folders": ["/work/shop"],
        "below": [], "connected": true}]);
    assert_eq!(w.ben.ok("GET", &base, Value::Null).await, there);

    // Not the owner of the deployment, and nobody without a sign-in.
    let own = format!("/s/{}/computers", w.ana.space);
    assert_eq!(w.ana.ok("GET", &own, Value::Null).await, json!([]));
    let here = json!({"name": "X", "folders": []});
    for (method, path, body) in [
        ("GET", base.clone(), Value::Null),
        ("POST", starts.clone(), one.clone()),
        ("GET", format!("{starts}/start-01"), Value::Null),
        ("POST", format!("{starts}/start-01/take"), Value::Null),
        (
            "POST",
            format!("{starts}/start-01/failed"),
            json!({"problem": "x"}),
        ),
        ("POST", format!("{base}/studio-1/orders"), here),
        ("DELETE", format!("{base}/studio-1"), Value::Null),
    ] {
        let (s, v) = w.ana.send(method, &path, body.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{method} {path}: {v}");
        let method = method.parse().unwrap();
        let r = w
            .ben
            .http
            .request(method, format!("{}/api/v1{path}", w.ben.base));
        let r = r.json(&body).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
    // Her own space has no such computer.
    let (s, _) = w
        .ana
        .send("POST", &format!("{own}/studio-1/starts"), one.clone())
        .await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    for bad in ["/work", "/work/shop/src"] {
        let (s, v) = w
            .ben
            .send("POST", &starts, start("start-00", bad, "Hello"))
            .await;
        assert_eq!(s, StatusCode::CONFLICT, "{v}");
    }
    let (s, _) = w
        .ben
        .send("POST", &starts, start("--auto-x", "/work/shop", "Hello"))
        .await;
    assert_eq!(s, StatusCode::BAD_REQUEST);

    // The same start twice is one line for the computer.
    for _ in 0..2 {
        let v = w.ben.ok("POST", &starts, one.clone()).await;
        assert_eq!(v["stage"], "waiting");
    }
    let mut got = Vec::new();
    while got.is_empty() {
        let c = lines.next().await.unwrap().unwrap();
        got.extend(c.iter().copied().filter(|b| *b != b'\n'));
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&got).unwrap(),
        json!({"start": "start-01"})
    );
    let take = format!("{starts}/start-01/take");
    let what = w.ben.ok("POST", &take, Value::Null).await;
    assert_eq!(
        (&what["folder"], &what["text"]),
        (&json!("/work/shop"), &json!("Hello"))
    );
    let v = w.ben.ok("POST", &starts, one.clone()).await;
    assert_eq!(v["stage"], "starting");

    let why = json!({"problem": "no Node"});
    w.ben
        .ok("POST", &format!("{starts}/start-01/failed"), why)
        .await;
    let v = result(&mut w.ben, "studio-1", "start-01").await;
    assert_eq!(
        (&v["stage"], &v["problem"]),
        (&json!("failed"), &json!("no Node"))
    );
    let (s, _) = w.ben.send("POST", &take, Value::Null).await;
    assert_eq!(s, StatusCode::CONFLICT);

    // Turned off: it goes from the list at once, and its request ends.
    w.ben
        .ok("DELETE", &format!("{base}/studio-1"), Value::Null)
        .await;
    assert_eq!(w.ben.ok("GET", &base, Value::Null).await, json!([]));
    let end = async { while lines.next().await.is_some() {} };
    tokio::time::timeout(GUARD, end).await.expect("it ends");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_list_on_the_computer_decides() {
    let mut w = world().await;
    // Too long for the path of a Unix socket.
    let home = w.tmp.path().join("a long name ".repeat(6).trim());
    let m = Machine::new(&w.ben, "one", &home);
    // With no Pi: the commands below find it and start no other one.
    let mut starter = m.starter();
    let begun = Instant::now();
    while !m.run(&["startup"]).contains("It runs now") {
        assert!(begun.elapsed() < GUARD, "no starter");
    }
    assert!(m.run(&["web"]).starts_with("Off:"));
    computers(&mut w.ben, "off", |c| c.is_empty()).await;

    let other = m.home.join("other");
    std::fs::create_dir_all(&other).unwrap();
    // With no Node.js and no mise it does not go on.
    for args in [&["chat"][..], &["chat", "web", "on", "."]] {
        let mut ether = m.program();
        let out = ether.args(args).env("PATH", &other).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            said.contains("or mise. This computer has neither"),
            "{said}"
        );
    }
    assert!(m.run(&["web"]).contains("Off"));
    let out = m.run(&["web", "on", "."]);
    assert!(out.contains("On:") && out.contains("work folder"), "{out}");
    assert!(!out.contains("Caution"), "{out}");
    let folder =
        |c: &[Value], n: usize| c.len() == 1 && c[0]["folders"].as_array().unwrap().len() == n;
    let c = computers(&mut w.ben, "on", |c| {
        folder(c, 1) && c[0]["connected"] == true
    })
    .await;
    assert_eq!(c[0]["name"], "one");
    let id = c[0]["id"].as_str().unwrap().to_string();
    let work = c[0]["folders"][0].as_str().unwrap().to_string();
    // A second folder comes to the first one.
    m.run(&["web", "on", other.to_str().unwrap()]);
    computers(&mut w.ben, "two folders", |c| folder(c, 2)).await;
    assert!(
        !m.program()
            .args(["chat", "web", "on", "no such folder"])
            .output()
            .unwrap()
            .status
            .success()
    );

    // Ether says that a third folder is permitted. The computer looks itself.
    let third = m.home.to_str().unwrap();
    let _more = listens(&w.ben, &id, json!([work, third])).await;
    let starts = format!("/s/{}/computers/{id}/starts", w.ben.space);
    w.ben
        .ok("POST", &starts, start("start-01", third, "Hello"))
        .await;
    let v = result(&mut w.ben, &id, "start-01").await;
    let why = v["problem"].as_str().unwrap();
    assert!(why.contains("does not permit a start in"), "{v}");
    assert!(m.records_in("running").is_empty());

    // One that is permitted: the web app hears why it did not start.
    w.ben
        .ok("POST", &starts, start("start-02", &work, "Hello"))
        .await;
    let v = result(&mut w.ben, &id, "start-02").await;
    assert_eq!(v["stage"], "failed", "{v}");
    let why = v["problem"].as_str().unwrap();
    assert!(!why.contains("permit") && !why.is_empty(), "{v}");
    assert!(w.ben.threads().await.is_empty());

    // Each folder below one, also a new one, and none next to it.
    let repos = m.home.join("repos");
    for d in ["shop", ".hidden"] {
        std::fs::create_dir_all(repos.join(d)).unwrap();
    }
    let out = m.run(&["web", "on", "--below", repos.to_str().unwrap()]);
    assert!(out.contains("each folder below"), "{out}");
    let found = |c: &[Value]| match c {
        [c] => c["below"][0]["found"].as_array().map_or(0, Vec::len),
        _ => 0,
    };
    let c = computers(&mut w.ben, "below", |c| found(c) == 1).await;
    let root = c[0]["below"][0]["folder"].as_str().unwrap().to_string();
    std::fs::create_dir(repos.join("new")).unwrap();
    for (n, (dir, permitted)) in [
        (format!("{root}/new"), true),
        (format!("{root}/.hidden"), false),
        (format!("{root}/../other"), false),
        (root.clone(), false),
    ]
    .into_iter()
    .enumerate()
    {
        let id_of = format!("below-{n:03}");
        w.ben
            .ok("POST", &starts, start(&id_of, &dir, "Hello"))
            .await;
        let v = result(&mut w.ben, &id, &id_of).await;
        let why = v["problem"].as_str().unwrap();
        assert_eq!(!why.contains("does not permit"), permitted, "{dir}: {v}");
    }

    let out = m.run(&["startup", "off"]);
    assert!(out.contains("from the web app"), "{out}");
    let out = m.run(&["web"]);
    assert!(
        out.contains("Caution") && out.contains("startup on"),
        "{out}"
    );

    assert!(m.run(&["web", "off"]).starts_with("Off:"));
    computers(&mut w.ben, "off again", |c| c.is_empty()).await;
    assert!(m.run(&["web"]).starts_with("Off:"));
    starter.kill().unwrap();
    starter.wait().unwrap();
}

// ---- With the real Pi ----

#[tokio::test(flavor = "multi_thread")]
async fn a_start_from_the_web_app_is_an_ordinary_session() {
    if !with_pi() {
        return;
    }
    let mut w = world().await;
    let m = Machine::new(&w.ben, "one", &w.tmp.path().join("one"));
    m.run(&["web", "on", "."]);
    let c = computers(&mut w.ben, "on", |c| {
        c.len() == 1 && c[0]["connected"] == true
    })
    .await;
    let id = c[0]["id"].as_str().unwrap().to_string();
    let starts = format!("/s/{}/computers/{id}/starts", w.ben.space);
    let folder = c[0]["folders"][0].as_str().unwrap();
    let mut one = start("start-01", folder, "RUN echo web > web.txt");
    one["model"] = json!("vendor/big");
    for _ in 0..2 {
        w.ben.ok("POST", &starts, one.clone()).await;
    }
    let v = result(&mut w.ben, &id, "start-01").await;
    assert_eq!(v["stage"], "started", "{v}");

    // It asks first, and the person answers in the web app.
    let t = w
        .ben
        .thread("the question", |t| {
            restart::question(t).contains("echo web > web.txt")
        })
        .await;
    assert_eq!(t["thread"]["id"], v["thread"]);
    assert!(!m.work.join("web.txt").exists());
    restart::answers(&mut w.ben, &t, "Yes").await;
    let t = w
        .ben
        .thread("the answer", |t| {
            bodies(t).last().is_some_and(|b| b.1.starts_with("I read:"))
                && t["thread"]["local"]["working"] == false
        })
        .await;
    assert!(m.work.join("web.txt").exists());
    assert_eq!(bodies(&t)[0], ("person", "RUN echo web > web.txt"));
    assert_eq!(w.asked.lock().unwrap()[0]["model"], "vendor/big");

    // Words that are a file, an option or a command for a terminal are text.
    let text = "/auto on @web.txt --auto";
    let mut two = start("start-02", folder, text);
    two["id"] = json!("start-02");
    w.ben.ok("POST", &starts, two).await;
    let v2 = result(&mut w.ben, &id, "start-02").await;
    assert_eq!(v2["stage"], "started", "{v2}");
    let path = format!(
        "/s/{}/threads/{}",
        w.ben.space,
        v2["thread"].as_str().unwrap()
    );
    let begun = Instant::now();
    loop {
        let t = w.ben.ok("GET", &path, Value::Null).await;
        if bodies(&t) == [("person", text), ("agent", &format!("I read: {text}"))] {
            break;
        }
        assert!(begun.elapsed() < GUARD, "{t:#}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // The same start once more, also when the session is over: no new one.
    let thread = v["thread"].as_str().unwrap();
    let mut tui = m.chat(&["attach", thread]);
    tui.see("RUN echo web > web.txt").await;
    tui.write("Hello from the terminal").await;
    tui.see("I read: Hello from the terminal").await;
    tui.leave().await;
    let again = w.ben.ok("POST", &starts, one).await;
    assert_eq!(again, v);
    assert_eq!(w.ben.threads().await.len(), 2);
    assert_eq!(m.records_in("running").len(), 1);
}
