//! The fake of the Inbox does what the real one does. That one passes the same
//! checks in `crates/ether/tests/api.rs`.

use ether_notifications::testing::{FakeInbox, InboxWorld, inbox_contract};
use ether_testkit::{core, person};

#[tokio::test]
async fn the_fake_inbox_keeps_the_contract() {
    let core = core("notifications-inbox").await;
    let owner = person(&core, "Ana", true).await;
    let member = person(&core, "Ben", false).await;
    let inbox = FakeInbox::default();
    let world = InboxWorld {
        space: "default",
        owner: &owner,
        member: &member,
        ask_pr: &|run, person| {
            inbox.ask_pr("default", run, person);
            Box::pin(async {})
        },
        open_pr: &|run| {
            inbox.open_pr("default", run);
            Box::pin(async {})
        },
    };
    inbox_contract(&inbox, world).await;
}
