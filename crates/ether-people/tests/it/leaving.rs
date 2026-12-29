//! The fake of `Leaving` keeps the same promises as the real one: `ether` runs
//! these checks with a node, in `crates/ether/tests/api.rs`.

use ether_core::Core;
use ether_data::model::DEFAULT_SPACE;
use ether_data::types::{InboxItem, InboxKind};
use ether_people::testing::{FakeLeaving, LeavingWorld, leaving_contract};
use ether_testkit::{core, person};
use serde_json::json;

/// Stores the open request of `person` to join `project`.
pub async fn ask_to_join(core: &Core, project: &str, person: &str) -> String {
    let item: InboxItem = serde_json::from_value(json!({
        "id": format!("join-{project}-{person}"), "space": DEFAULT_SPACE,
        "kind": InboxKind::Join, "project": project, "thread": null, "run": null,
        "agent": null, "person": null, "title": "Asks to join", "body": "",
        "options": [], "answer": null, "resolved": null, "snoozed_until": null,
        "created": 1, "effect": null, "asker": person,
    }))
    .expect("an item");
    core.spaces.insert(DEFAULT_SPACE, &item).await.unwrap();
    item.id
}

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    let core = core("leaving-fake").await;
    let ana = person(&core, "Ana", true).await;
    let ben = person(&core, "Ben", false).await;
    let fake = FakeLeaving::new(core.clone());
    let world = LeavingWorld {
        core: &core,
        space: DEFAULT_SPACE,
        people: [&ana.id, &ben.id],
        project: "pr-leaving",
        sign_in: &|p| Box::pin(async { fake.sign_in(p) }),
        signs_in: &|p| fake.signs_in(p),
        ask_to_join: &|p| Box::pin(ask_to_join(&core, "pr-leaving", p)),
    };
    leaving_contract(&*fake, world).await;
}
