//! What `ether-local-sessions` asks of the runs: a real node keeps the promises
//! of its traits. The fakes keep the same ones in the tests of that crate.

use ether::local_sessions::Runs;
use ether_data::types::{Run, Thread};
use ether_local_sessions::testing::{gateway_contract, helpers_contract, stored_run};

use super::*;

impl World {
    fn runs(&self) -> Runs {
        Runs(Arc::downgrade(self.node.app()))
    }

    async fn ben_is(&self) -> ether_data::types::Person {
        let all = self
            .node
            .app()
            .spaces
            .first(DEPLOYMENT, None)
            .await
            .unwrap();
        let mut all = all.into_iter();
        all.find(|p: &ether_data::types::Person| p.space == self.ben.space)
            .expect("Ben")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gateway_of_the_node_keeps_its_promises() {
    let w = world().await;
    let ben = w.ben_is().await;
    let core = &w.node.app().core;
    let run = stored_run(core, &ben, "run-local-seams").await;
    gateway_contract(core, &w.runs(), &ben, &run).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_helpers_of_the_node_keep_their_promises() {
    let mut w = world().await;
    let t = Terminal::open(&w.ben, "s-1").await;
    t.says("user", "Look at the tools").await;
    let v = w.ben.thread("the thread", |_| true).await;
    let id = v["thread"]["run"].as_str().unwrap();
    let app = w.node.app().clone();
    let space = w.ben.space.clone();
    let run = app.spaces.get::<Run>(&space, id).await.unwrap().unwrap();
    let working = async || {
        let threads = app.spaces.first::<Thread>(&space, None).await.unwrap();
        let mut n = 0;
        for t in threads.iter().filter(|t| t.helper.is_some()) {
            let r = app.spaces.get::<Run>(&space, t.run.as_ref().unwrap());
            n += r.await.unwrap().unwrap().state.active() as usize;
        }
        n
    };
    let runs = w.runs();
    let set_on = async |on| helpers::turn(&mut w.ben, on).await;
    helpers_contract(&runs, &run, set_on, working).await;
}
