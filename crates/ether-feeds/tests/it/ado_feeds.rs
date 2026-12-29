//! The feeds of Azure Artifacts, with a fake of Azure.
//!
//! - **What is open:** the feeds of the setting, by names and by the IDs of
//!   their own service index, on both hosts, for reads. Another feed, another
//!   organization, another API and a write get no credential and no call.
//! - **The credential:** the one of the run's identity, only to the feed. The
//!   signed URL of a package file is read with none. What the sandbox sent as a
//!   credential goes nowhere, and Azure's challenge and cookies do not come
//!   back.

use axum::http::{Method, response::Parts};
use ether_feeds::testing::{
    FEED_ID, FakeAzure, FakeIdentity, OLD, PROJECT_ID, SECRET_ID, STORE, identity_contract, nupkg,
};
use ether_feeds::{AdoFeeds, refuse};
use ether_git::ado_feeds::{PKGS, parse};

use crate::{answer, from_sandbox, reason};

const TOKEN: &str = "Bearer run-token-5e1f";

/// The feeds of a node whose setting is `list`.
fn open(up: &FakeAzure, list: &str) -> AdoFeeds {
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    AdoFeeds::new(parse(list).unwrap(), up.hosts(), http)
}

/// One call of the sandbox `sb-1`, as the gateway passes it on.
async fn send(
    feeds: &AdoFeeds,
    ids: &FakeIdentity,
    method: &str,
    host: &str,
    path: &str,
) -> (Parts, Vec<u8>) {
    let req = from_sandbox(method, path);
    let r = match feeds.check(host, &method.parse::<Method>().unwrap(), path) {
        Ok(names) => feeds.read(ids, "sb-1", host, names, req).await,
        Err((status, why)) => refuse(host, status, &why),
    };
    // Nothing of Azure's session or challenge, and never a token.
    let secrets = [
        "set-cookie",
        "www-authenticate",
        "x-vss-userdata",
        "x-tfs-fedauthredirect",
        "run-token",
        "eyJ",
        "sig=s1",
        "token=t1",
    ];
    answer(r, &secrets).await
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_allowed_feed_is_read_with_the_runs_credential() {
    let up = FakeAzure::start(|a| a == TOKEN).await;
    let feeds = open(&up, "acme/web/packages");
    let ids = FakeIdentity::new([("sb-1", TOKEN)]);
    let call =
        async |method: &str, host: &str, path: &str| send(&feeds, &ids, method, host, path).await;
    let own = |calls: Vec<(String, String)>| {
        for (what, creds) in &calls {
            let want = if what.contains(STORE) { "" } else { TOKEN };
            assert_eq!(creds, want, "{what}");
        }
        calls.into_iter().map(|c| c.0).collect::<Vec<_>>()
    };

    // By name, on both hosts, in any case and with a view.
    let index = "/acme/web/_packaging/packages/nuget/v3/index.json";
    for (host, path) in [
        (PKGS, index),
        (PKGS, "/Acme/Web/_packaging/Packages/nuget/v3/index.json"),
        (OLD, "/web/_packaging/packages/nuget/v3/index.json"),
        (
            PKGS,
            "/acme/web/_packaging/packages/npm/registry/@acme%2fui",
        ),
    ] {
        let (h, body) = call("GET", host, path).await;
        assert_eq!(h.status, 200, "{path}: {}", String::from_utf8_lossy(&body));
        assert_eq!(h.headers["content-type"], "application/json");
        assert_eq!(own(up.take()).len(), 1);
    }

    // By ID: one lookup in the allowed feed's own index, then none.
    let flat = format!("/acme/{PROJECT_ID}/_packaging/{FEED_ID}/nuget/v3/flat2/demo.lib");
    let (h, _) = call("GET", PKGS, &format!("{flat}/index.json")).await;
    assert_eq!(h.status, 200);
    assert_eq!(
        own(up.take()),
        [
            format!("GET {PKGS} {index}"),
            format!("GET {PKGS} {flat}/index.json"),
        ]
    );

    // A package file: the gateway follows the redirect to the storage, with
    // no credential, and the sandbox gets the file.
    let file = format!("{flat}/1.0.0/demo.lib.1.0.0.nupkg");
    let (h, body) = call("GET", PKGS, &file).await;
    assert_eq!((h.status.as_u16(), body), (200, nupkg()));
    assert_eq!(
        own(up.take()),
        [format!("GET {PKGS} {file}"), format!("GET {STORE} /nupkg")]
    );
    // The IDs hold on the older host too.
    let (h, _) = call(
        "GET",
        OLD,
        &format!("/{PROJECT_ID}/_packaging/{FEED_ID}/nuget/v3/flat2/demo.lib/index.json"),
    )
    .await;
    assert_eq!(h.status, 200);
    assert_eq!(own(up.take()).len(), 1);

    // What no setting opens: refused with the reason, and nothing goes out.
    for (host, path) in [
        (PKGS, "/acme/web/_packaging/secret/nuget/v3/index.json"),
        (PKGS, "/acme/_packaging/packages/nuget/v3/index.json"),
        (PKGS, "/other/web/_packaging/packages/nuget/v3/index.json"),
        (
            PKGS,
            "/acme/web/_packaging/packages/nuget/%2e%2e/%2e%2e/secret/nuget/v3/index.json",
        ),
        (PKGS, "/acme/_apis/packaging/feeds"),
        (
            "other.pkgs.visualstudio.com",
            "/web/_packaging/packages/nuget/v3/index.json",
        ),
    ] {
        let (h, body) = call("GET", host, path).await;
        assert_eq!(h.status, 403, "{host}{path}");
        reason(&h, &body);
        assert_eq!(up.take(), vec![], "{host}{path}");
    }
    // An ID of another feed: the lookup finds that it is not the allowed
    // one. The feed itself gets no call.
    let other = format!("/acme/{PROJECT_ID}/_packaging/{SECRET_ID}/nuget/v3/index.json");
    let (h, body) = call("GET", PKGS, &other).await;
    assert_eq!(h.status, 403);
    assert!(reason(&h, &body).contains("acme/web/packages"));
    assert_eq!(own(up.take()), [format!("GET {PKGS} {index}")]);

    // Writes.
    for m in ["POST", "PUT", "PATCH", "DELETE", "OPTIONS"] {
        let (h, body) = call(m, PKGS, "/acme/web/_packaging/packages/npm/registry/x").await;
        assert_eq!(
            (h.status.as_u16(), &h.headers["allow"]),
            (405, &"GET, HEAD".parse().unwrap())
        );
        assert!(reason(&h, &body).contains("read only"));
        assert_eq!(up.take(), vec![], "{m}");
    }

    // Redirects: only the storage is followed; one to another feed goes back
    // to the sandbox, where the rules refuse it; a sign-in page is neither.
    let npm = "/acme/web/_packaging/packages/npm/registry";
    let (h, _) = call("GET", PKGS, &format!("{npm}/moved")).await;
    assert_eq!(h.status, 303);
    let to = h.headers["location"].to_str().unwrap().to_string();
    let (h, _) = call(
        "GET",
        PKGS,
        to.strip_prefix(&format!("https://{PKGS}")).unwrap(),
    )
    .await;
    assert_eq!(h.status, 403);
    for p in ["signin", "expired"] {
        let (h, body) = call("GET", PKGS, &format!("{npm}/{p}")).await;
        assert_eq!(h.status, 502, "{p}");
        reason(&h, &body);
    }
    own(up.take());
    // What the feed does not have is the feed's own answer.
    let (h, _) = call("GET", PKGS, &format!("{npm}/none")).await;
    assert_eq!(h.status, 404);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_may_not_read_the_feed_gets_the_reason() {
    let up = FakeAzure::start(|a| a == TOKEN).await;
    let path = "/acme/web/_packaging/packages/npm/registry/x";
    let by_id =
        format!("/acme/{PROJECT_ID}/_packaging/{FEED_ID}/nuget/v3/flat2/demo.lib/index.json");

    // Azure does not take the token: no challenge for the client, which
    // would ask for a password, but the role that is missing.
    let feeds = open(&up, "acme/web/packages");
    let other = FakeIdentity::new([("sb-1", "Bearer other")]);
    for p in [path, by_id.as_str()] {
        let (h, body) = send(&feeds, &other, "GET", PKGS, p).await;
        assert_eq!(h.status, 403);
        let why = reason(&h, &body);
        assert!(
            why.contains("401") && why.contains("acme/web/packages"),
            "{why}"
        );
    }
    up.take();
    // No identity: no call.
    let (h, body) = send(&feeds, &FakeIdentity::new([]), "GET", PKGS, path).await;
    assert_eq!(h.status, 403);
    assert!(reason(&h, &body).contains("set up the agent"));
    assert_eq!(up.take(), vec![]);

    // A whole organization needs no lookup for an ID.
    let feeds = open(&up, "acme");
    let ids = FakeIdentity::new([("sb-1", TOKEN)]);
    let (h, _) = send(&feeds, &ids, "GET", PKGS, &by_id).await;
    assert_eq!(h.status, 200);
    assert_eq!(
        up.take(),
        [(format!("GET {PKGS} {by_id}"), TOKEN.to_string())]
    );
}

#[tokio::test]
async fn the_fake_identity_keeps_the_promises() {
    let ids = FakeIdentity::new([("sb-1", TOKEN)]);
    identity_contract(&ids, "sb-1", "sb-2", "acme").await;
}
