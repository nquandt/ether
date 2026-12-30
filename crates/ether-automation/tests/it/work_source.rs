//! Work items from Azure DevOps ([`ether_automation::work_source`]), against a
//! fake one: the open items come in, the outside title, text and state are
//! correct, and an item that goes away there takes no work of Ether with it.

use axum::http::StatusCode;
use ether_automation::triggers::GitHosts;
use ether_automation::work_source::{EVERY_MS, tick_with};
use ether_data::model::{DEFAULT_SPACE as TEAM, DEPLOYMENT};
use ether_data::tool_types::WorkComment;
use ether_data::types::{GitConn, ItemState, WorkItem};
use ether_data::util::{iso_of, now_ms};
use ether_testkit::fake_work_items::{self, F, Item, T, item};
use serde_json::{Value, json};

use crate::world::{self, repo};

struct World {
    w: world::World,
    fake: F,
    /// The time of the next read.
    now: u64,
}

impl std::ops::Deref for World {
    type Target = world::World;
    fn deref(&self) -> &world::World {
        &self.w
    }
}

impl World {
    /// A project on the fake Azure DevOps, with a connection of the team.
    async fn new(name: &str) -> World {
        let (fake, org) = fake_work_items::start().await;
        let w = world::world(name, repo("azure_devops", "Web App/app")).await;
        let conn: GitConn = serde_json::from_value(json!({
            "id": "git-ado", "host": "azure_devops", "auth": "pat", "login": "Ether Bot",
            "org": org, "person": null, "account": "id-ether", "owners": null, "created": 1,
        }))
        .unwrap();
        w.core
            .set_secret("git-ado", "ado-test-token")
            .await
            .unwrap();
        w.put(DEPLOYMENT, &conn).await;
        World {
            w,
            fake,
            now: now_ms() + EVERY_MS,
        }
    }

    fn path(&self) -> String {
        format!("/projects/{}/work-source", self.pid)
    }

    async fn turn_on(&mut self) -> Value {
        let b = json!({"host": "azure_devops", "project": "web app", "tag": " ether "});
        let path = self.path();
        self.w.c.ok("PUT", &path, Some(b)).await
    }

    async fn setting(&mut self) -> Value {
        let path = self.path();
        self.w.c.ok("GET", &path, None).await
    }

    /// The next read of the leader.
    async fn read(&mut self) -> Value {
        self.now += EVERY_MS;
        tick_with(&self.w.state, self.now, &GitHosts).await.unwrap();
        self.setting().await
    }

    fn change(&self, id: u64, f: impl FnOnce(&mut Item)) {
        fake_work_items::change(&self.fake, id, f);
    }

    /// The item `AB#<n>`, or null.
    async fn item(&self, n: u64) -> Value {
        let all = self.all::<WorkItem>().await;
        json!(all.iter().find(|i| i.key == format!("AB#{n}")))
    }

    async fn count(&self) -> usize {
        self.all::<WorkItem>().await.len()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_items_of_azure_devops_come_in_and_azure_devops_is_correct() {
    let mut w = World::new("auto-items").await;
    w.fake.lock().unwrap().items = vec![
        item(11, "User Story", "Show the total", "New"),
        item(12, "Task", "Fix the cart", "Active"),
        item(13, "Task", "Old one", "Closed"),
    ];
    let v = w.setting().await;
    assert_eq!(v["choices"], json!(["Web App"]));
    assert_eq!(v["source"], Value::Null);

    let v = w.turn_on().await;
    // The name as the repository has it.
    assert_eq!(v["source"]["project"], "Web App");
    assert_eq!(v["source"]["tag"], "ether");
    assert_eq!(v["sync"]["items"], 2, "{v}");
    assert_eq!(v["sync"]["error"], Value::Null);

    let a = w.item(11).await;
    assert_eq!(a["title"], "Show the total");
    assert_eq!(a["body"], "Text of **11**");
    assert_eq!(a["state"], "todo");
    assert_eq!(a["source"]["kind"], "User Story");
    assert_eq!(a["source"]["state"], "New");
    assert_eq!(a["source"]["assigned_to"], "Mia Chen");
    let url = a["source"]["url"].as_str().unwrap();
    assert!(url.ends_with("/org/Web%20App/_workitems/edit/11"), "{url}");
    assert_eq!(w.item(12).await["state"], "doing");
    assert_eq!(w.item(13).await, Value::Null);

    // The same read again changes nothing, and makes no second copy.
    w.read().await;
    assert_eq!(w.count().await, 2);
    assert_eq!(w.item(11).await, a);

    // A person starts it: the board shows that it goes on, and what Azure
    // DevOps says does not take that away.
    let id = a["id"].as_str().unwrap();
    w.patch::<WorkItem>(id, json!({"thread": "th-total", "state": "doing"}))
        .await;
    w.change(11, |i| i.title = "Show the total with tax".into());
    w.read().await;
    let a = w.item(11).await;
    assert_eq!(a["title"], "Show the total with tax");
    assert_eq!(a["state"], "doing");
    assert_eq!(a["thread"], "th-total");

    w.change(11, |i| i.state = "Ready for test");
    w.change(12, |i| i.state = "Closed");
    w.read().await;
    assert_eq!(w.item(11).await["state"], "review");
    let b = w.item(12).await;
    assert_eq!(
        (&b["state"], &b["source"]["state"]),
        (&json!("done"), &json!("Closed"))
    );
    // Open again there: open again here.
    w.change(12, |i| i.state = "New");
    w.read().await;
    assert_eq!(w.item(12).await["state"], "todo");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_item_that_goes_away_takes_no_work_with_it() {
    let mut w = World::new("auto-gone").await;
    w.fake.lock().unwrap().items = (1..=6)
        .map(|n| item(n, "Task", &format!("Item {n}"), "New"))
        .collect();
    w.turn_on().await;
    let id = |v: &Value| v["id"].as_str().unwrap().to_string();
    let (two, four) = (id(&w.item(2).await), id(&w.item(4).await));
    w.patch::<WorkItem>(&two, json!({"thread": "th-two"})).await;
    let said: WorkComment = serde_json::from_value(json!({
        "id": "wc-four", "item": four, "project": w.pid, "author": "person", "author_id": w.ana.id,
        "author_name": "Ana", "body": "Wait for the design", "created": 1,
    }))
    .unwrap();
    w.put(TEAM, &said).await;

    // A read that is refused changes nothing, and says why.
    w.fake.lock().unwrap().refuses = true;
    let v = w.read().await;
    assert!(
        v["sync"]["error"].as_str().unwrap().contains("TF401349"),
        "{v}"
    );
    assert_eq!(v["sync"]["items"], 6);
    assert_eq!(w.count().await, 6);
    w.fake.lock().unwrap().refuses = false;

    // 1 and 2 are deleted there; 3 and 4 lose the tag.
    w.fake.lock().unwrap().items.retain(|i| i.id > 2);
    w.change(3, |i| i.tags = "");
    w.change(4, |i| i.tags = "");
    let v = w.read().await;
    assert_eq!(v["sync"]["error"], Value::Null);
    assert_eq!(v["sync"]["items"], 2);
    // Nobody did anything with 1 and 3. The others are items of Ether now.
    assert_eq!(w.item(1).await, Value::Null);
    assert_eq!(w.item(3).await, Value::Null);
    assert_eq!(w.item(2).await["source"]["live"], false);
    assert_eq!(w.item(4).await["source"]["live"], false);
    // A person can change it now: no read writes over that.
    w.patch::<WorkItem>(&two, json!({"state": ItemState::Done}))
        .await;
    // The tag comes back, and the copy with it.
    w.change(4, |i| i.tags = "ether");
    w.read().await;
    assert_eq!(w.item(4).await["source"]["live"], true);
    assert_eq!(w.item(2).await["state"], "done");

    // The project takes no more items: only the used ones stay.
    let path = w.path();
    let v = w.w.c.ok("DELETE", &path, None).await;
    assert_eq!((&v["source"], &v["sync"]), (&Value::Null, &Value::Null));
    let left = w.all::<WorkItem>().await;
    let mut keys: Vec<&str> = left.iter().map(|i| i.key.as_str()).collect();
    keys.sort();
    assert_eq!(keys, ["AB#2", "AB#4"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_source_that_ether_cannot_read_is_not_saved() {
    let mut w = World::new("auto-refused").await;
    let path = w.path();
    for (b, why) in [
        (
            json!({"host": "github", "project": "a/b"}),
            "Azure DevOps only",
        ),
        (
            json!({"host": "azure_devops", "project": "a/b/c"}),
            "as project",
        ),
        (
            json!({"host": "azure_devops", "project": "Nothing"}),
            "no project Nothing",
        ),
    ] {
        let (s, v) = w.w.c.send("PUT", &path, Some(b)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
        assert!(v["message"].as_str().unwrap().contains(why), "{v}");
    }
    let v = w.setting().await;
    assert_eq!(v["source"], Value::Null);
    let (s, _) = w.w.c.send("POST", &format!("{path}/sync"), None).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_of_more_items_than_ether_takes_says_so() {
    let mut w = World::new("auto-board").await;
    w.fake.lock().unwrap().items = (1..=230)
        .map(|n| item(n, "Task", &format!("Item {n}"), "New"))
        .collect();
    let v = w.turn_on().await;
    assert_eq!(
        (&v["sync"]["items"], &v["sync"]["more"]),
        (&json!(200), &json!(true))
    );
    // An old item changes: it comes in, and the one that it pushes out of the
    // list stays.
    w.change(1, |i| i.title = "New again".into());
    w.read().await;
    assert_eq!(w.item(1).await["title"], "New again");
    assert_eq!(w.item(31).await["title"], "Item 31");
    assert_eq!(w.count().await, 201);
}

/// The outbox puts the comments of Ether there. Azure DevOps can drop their
/// hidden mark: they are Ether's own also then, and show one time.
#[tokio::test]
async fn the_comments_there_show_without_the_ones_of_ether() {
    let mut w = World::new("auto-comments").await;
    let by = |id: u64, text: &str, who: &str| {
        json!({"id": id, "text": text, "createdDate": iso_of(T + 5000),
               "createdBy": {"id": who, "displayName": "Mia Chen"}})
    };
    {
        let mut f = w.fake.lock().unwrap();
        f.items = vec![item(5, "Task", "Fix it", "New")];
        f.comments = vec![
            by(1, "<div>Please use <b>UTC</b></div>", "mia"),
            by(
                2,
                "Ana in Ether:<br><br>Use Vec&lt;String&gt;<br>and no more",
                "id-ether",
            ),
        ];
    }
    w.turn_on().await;
    let id = w.item(5).await["id"].as_str().unwrap().to_string();
    let said: WorkComment = serde_json::from_value(json!({
        "id": "wc-five", "item": id, "project": w.pid, "author": "person", "author_id": w.ana.id,
        "author_name": "Ana", "body": "Use Vec<String>\nand no more", "created": 1,
    }))
    .unwrap();
    w.put(TEAM, &said).await;
    let path = format!("/work/{id}/source-comments");
    let there = w.w.c.ok("GET", &path, None).await;
    assert_eq!(
        there,
        json!([{"id": 1, "author_name": "Mia Chen", "body": "Please use **UTC**", "created": T + 5000}])
    );
}
