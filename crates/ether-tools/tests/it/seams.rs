//! The fakes keep the promises of the traits. The real ones: `seams.rs` of
//! `ether`, and `tools.rs` of `ether-e2e`.

use ether_data::types::Run;
use ether_tools::SaveFile;
use ether_tools::testing::*;
use futures_util::future::BoxFuture;

use crate::world::world;

struct Fake(FakeFiles, Run);

impl FilesWorld for Fake {
    fn files(&self) -> &dyn SaveFile {
        &self.0
    }

    fn run(&self) -> &Run {
        &self.1
    }

    fn stored(&self) -> BoxFuture<'_, usize> {
        Box::pin(async move { self.0.stored(&self.1) })
    }
}

#[tokio::test]
async fn the_fake_files_keep_the_promises() {
    let w = world("tools-seams").await;
    let c = &w.agent_run;
    let run = w.core.spaces.get::<Run>(&c.space, &c.run).await;
    save_file_contract(&Fake(FakeFiles::default(), run.unwrap().unwrap())).await;
}

#[tokio::test]
async fn the_fake_computers_keep_the_promises() {
    let two = FakeComputers::new(&[("desk", true), ("attic", false)]);
    computers_contract(&*two, Some("desk")).await;
    computers_contract(&*FakeComputers::new(&[]), None).await;
}
