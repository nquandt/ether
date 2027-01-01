//! Two people with a browser each, and the notifications of a node that leads
//! their spaces. No clock runs: a test says when the leader looks.

use std::sync::Arc;

use ether_data::model::Obj;
use ether_data::notice::Notice;
use ether_data::types::InboxItem;
use ether_notifications::testing::{FakeInbox, FakeService, item};
use ether_notifications::{Notifications, routes};
use ether_testkit::{Client, Someone, TestCore, core, gate, person};
use serde_json::{Value, json};

pub struct World {
    pub core: TestCore,
    pub notifications: Arc<Notifications>,
    pub inbox: Arc<FakeInbox>,
    pub service: FakeService,
    pub ana: Client,
    pub ben: Client,
    pub ana_is: Someone,
    pub ben_is: Someone,
    pub team: String,
    pub now: u64,
}

impl World {
    /// `name`: one that no other test has.
    pub async fn new(name: &str) -> World {
        let core = core(name).await;
        let now = 1_800_000_000_000;
        core.set_clock(move || now);
        let ana_is = person(&core, "Ana", true).await;
        let ben_is = person(&core, "Ben", false).await;
        let team = core.deployment().await.unwrap().unwrap().team_space;
        let inbox = Arc::new(FakeInbox::default());
        let notifications = Notifications::new(core.clone(), gate(&core), inbox.clone());
        let router = routes().with_state(notifications.clone());
        let router = router.split_for_parts().0;
        let client = |who| Client::direct(router.clone()).signed_in(who);
        World {
            ana: client(&ana_is),
            ben: client(&ben_is),
            service: FakeService::start().await,
            core,
            notifications,
            inbox,
            ana_is,
            ben_is,
            team,
            now,
        }
    }

    /// Both people turn the notifications on.
    pub async fn on(&mut self) {
        self.notifications.allow_any_service();
        let (a, b) = (self.service.phone("ana"), self.service.phone("ben"));
        self.ana.ok("PUT", "/me/push", Some(a)).await;
        self.ben.ok("PUT", "/me/push", Some(b)).await;
    }

    /// Ana's and Ben's device tell them when an agent finishes.
    pub async fn on_with_ends(&mut self) {
        self.on().await;
        let yes = json!({"finished": true});
        self.ana.ok("PATCH", "/me/push", Some(yes.clone())).await;
        self.ben.ok("PATCH", "/me/push", Some(yes)).await;
    }

    /// A question in the thread `t1` of the team.
    pub async fn item(&self, id: &str, person: Option<&str>, created: u64) {
        let i = InboxItem {
            thread: Some("t1".into()),
            ..item(&self.team, id, person, created)
        };
        self.core.inbox(i).await.unwrap();
    }

    pub async fn patch(&self, id: &str, patch: Value) {
        let sp = &self.core.spaces;
        sp.patch::<InboxItem>(&self.team, id, patch).await.unwrap();
    }

    pub async fn put<T: Obj>(&self, o: &T) {
        self.core.spaces.put(&self.team, o).await.unwrap();
    }

    /// The leader looks `ms` after the start.
    pub async fn tick(&self, ms: u64) {
        self.notifications.tick(self.now + ms).await.unwrap();
    }

    pub fn got(&self, name: &str) -> Vec<String> {
        self.service.tags(name)
    }

    /// The notices that wait in the team space.
    pub async fn waiting(&self) -> Vec<Notice> {
        self.core.spaces.first(&self.team, None).await.unwrap()
    }
}

pub async fn is_on(c: &mut Client) -> bool {
    !c.ok("GET", "/me/push", None).await["endpoint"].is_null()
}
