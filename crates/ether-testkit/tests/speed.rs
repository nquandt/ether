//! How long the parts of a feature test take. It checks nothing, so it is off:
//!
//! `cargo test -p ether-testkit --test speed -- --ignored --nocapture --test-threads 1`

use std::time::{Duration, Instant};

use axum::Router;
use axum::routing::get;
use ether_bucket::Bucket;
use ether_lease::FolderStore;
use ether_testkit::{Client, core, core_on, person, serve};
use tempfile::TempDir;

const TIMES: usize = 20;

fn show(what: &str, mut took: Vec<Duration>) {
    took.sort();
    let ms = |d: &Duration| d.as_secs_f64() * 1000.0;
    let (min, median, max) = (&took[0], &took[took.len() / 2], &took[took.len() - 1]);
    println!(
        "{what:<44} min {:>7.2}  median {:>7.2}  max {:>7.2} ms",
        ms(min),
        ms(median),
        ms(max)
    );
}

async fn time<T>(took: &mut Vec<Duration>, f: impl Future<Output = T>) -> T {
    let start = Instant::now();
    let out = f.await;
    took.push(start.elapsed());
    out
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measure, not a check"]
async fn a_core_a_write_and_a_call() {
    let (mut start, mut write, mut people) = (vec![], vec![], vec![]);
    let (mut start_f, mut write_f) = (vec![], vec![]);
    for _ in 0..TIMES {
        let c = time(&mut start, core("speed")).await;
        time(&mut write, async {
            c.set_secret("a", "b").await.unwrap();
            c.secret("a").await.unwrap().unwrap()
        })
        .await;
        time(&mut people, person(&c, "Ana", true)).await;

        let tmp = TempDir::new().unwrap();
        let folder = Bucket::Folder(FolderStore::new(tmp.path()).unwrap());
        let c = time(&mut start_f, core_on("speed-folder", folder)).await;
        time(&mut write_f, async {
            c.set_secret("a", "b").await.unwrap();
            c.secret("a").await.unwrap().unwrap()
        })
        .await;
    }
    show("core(), bucket in memory", start);
    show("a write and a read, memory", write);
    show("person(), the first one, memory", people);
    show("core_on(), bucket in a folder", start_f);
    show("a write and a read, folder", write_f);

    let router = Router::new().route("/", get(|| async { "hi" }));
    let mut direct = Client::direct(router.clone());
    let mut socket = Client::new(&serve(router).await);
    let (mut d, mut s) = (vec![], vec![]);
    for _ in 0..TIMES {
        time(&mut d, direct.ok("GET", "/", None)).await;
        time(&mut s, socket.ok("GET", "/", None)).await;
    }
    show("an HTTP call with no socket", d);
    show("an HTTP call through a socket", s);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 16)]
#[ignore = "a measure, not a check"]
async fn fifty_cores_at_once() {
    let mut took = vec![];
    for _ in 0..5 {
        time(&mut took, async {
            let all = (0..50).map(|n| tokio::spawn(async move { core(&format!("c{n}")).await }));
            for one in all.collect::<Vec<_>>() {
                one.await.unwrap();
            }
        })
        .await;
    }
    show("50 cores at once, 16 threads, wall time", took);
}
