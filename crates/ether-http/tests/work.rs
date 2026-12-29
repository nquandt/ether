//! Who may read and change a project, a thread and a work item, and what the
//! Inbox of a person shows: the rules that each feature of the work uses.

use axum::http::StatusCode;
use ether_data::model::Obj;
use ether_data::parts::ARCHIVED;
use ether_data::types::{ArchivedThread, InboxItem, Message, Person, Project, Thread, ThreadRepo};
use ether_http::Fail;
use ether_http::projects::*;
use ether_http::threads::{place_of, readable_thread, thread_view};
use ether_testkit::{Someone, TestCore, core, person};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const FORBIDDEN: StatusCode = StatusCode::FORBIDDEN;
const NOT_FOUND: StatusCode = StatusCode::NOT_FOUND;
const CONFLICT: StatusCode = StatusCode::CONFLICT;

/// An owner, a member of the project `mine`, and the team space.
struct World {
    core: TestCore,
    owner: Someone,
    member: Someone,
    team: String,
}

async fn world(name: &str) -> World {
    let core = core(name).await;
    let owner = person(&core, "Ana", true).await;
    let member = person(&core, "Ben", false).await;
    let team = team(&core).await.unwrap();
    let w = World {
        core,
        owner,
        member,
        team,
    };
    w.put(&w.project("mine", &[&w.member])).await;
    w.put(&w.project("theirs", &[&w.owner])).await;
    w
}

impl World {
    fn project(&self, id: &str, members: &[&Person]) -> Project {
        let members: Vec<_> = members.iter().map(|p| &p.id).collect();
        of(json!({
            "id": id, "space": self.team, "name": id, "key": "WRK", "repos": [],
            "acts_as": {"kind": "agent", "agent": "ag-work"},
            "members": members, "next_item": 1, "created": 1,
        }))
    }

    async fn put<T: Obj>(&self, o: &T) {
        self.core.spaces.put(&self.team, o).await.unwrap();
    }

    async fn thread(&self, space: &str, id: &str, project: Option<&str>) -> Thread {
        let t = thread(space, id, project);
        self.core.spaces.put(space, &t).await.unwrap();
        t
    }
}

fn of<T: DeserializeOwned>(v: Value) -> T {
    serde_json::from_value(v).unwrap()
}

fn thread(space: &str, id: &str, project: Option<&str>) -> Thread {
    of(json!({
        "id": id, "space": space, "project": project, "repos": [], "title": id,
        "created_by": "p-work", "worker": "", "state": "idle", "run": null,
        "work_item": null, "prs": [], "created": 1, "updated": 5,
    }))
}

/// The status and the words of a refusal.
fn no<T>(r: Result<T, Fail>) -> (StatusCode, String) {
    match r {
        Ok(_) => panic!("it is allowed"),
        Err(f) => f.parts(),
    }
}

#[tokio::test]
async fn a_project_opens_for_its_members_and_the_owner() {
    let w = world("work-projects").await;
    let (c, ana, ben) = (&w.core, &w.owner, &w.member);
    for id in ["mine", "theirs"] {
        let (t, pr) = readable_project(c, ana, id).await.unwrap();
        assert_eq!((t.as_str(), pr.id.as_str()), (w.team.as_str(), id));
        may_read(c, ana, Some(id)).await.unwrap();
    }
    readable_project(c, ben, "mine").await.unwrap();
    may_read(c, ben, Some("mine")).await.unwrap();
    let refused = (FORBIDDEN, NOT_A_MEMBER.to_string());
    assert_eq!(no(readable_project(c, ben, "theirs").await), refused);
    assert_eq!(no(member_project(c, ben, "theirs").await), refused);
    assert_eq!(no(may_read(c, ben, Some("theirs")).await), refused);
    for who in [ana, ben] {
        assert_eq!(no(readable_project(c, who, "gone").await).0, NOT_FOUND);
        // What belongs to no project is for everyone in the team.
        may_read(c, who, None).await.unwrap();
    }

    let ids = readable_ids(c, ben).await.unwrap();
    assert_eq!(ids.iter().collect::<Vec<_>>(), ["mine"]);
    assert_eq!(readable_ids(c, ana).await.unwrap().len(), 2);
    assert!(in_readable(None, &ids) && in_readable(Some("mine"), &ids));
    assert!(!in_readable(Some("theirs"), &ids));

    // The owner, and the person who made it, administer a project.
    let mut mine = w.project("mine", &[ben]);
    assert!(admin_of(ana, &mine) && admin_of(ben, &mine));
    mine.members = vec![ana.id.clone(), ben.id.clone()];
    assert!(!admin_of(ben, &mine));
}

#[tokio::test]
async fn an_archived_project_takes_no_write() {
    let w = world("work-archived").await;
    let (c, ben) = (&w.core, &w.member);
    member_project(c, ben, "mine").await.unwrap();
    writable_thread(c, Some("mine")).await.unwrap();
    writable_thread(c, None).await.unwrap();
    let mut pr = w.project("mine", &[ben]);
    pr.archived = Some(2);
    w.put(&pr).await;
    readable_project(c, ben, "mine").await.unwrap();
    let archived = (CONFLICT, ARCHIVED.to_string());
    assert_eq!(no(member_project(c, ben, "mine").await), archived);
    assert_eq!(no(writable_thread(c, Some("mine")).await), archived);
    assert_eq!(
        no(place_of(c, ben, Some("mine"), None, &[]).await),
        archived
    );
}

#[tokio::test]
async fn a_thread_opens_for_who_reads_its_project_or_its_space() {
    let w = world("work-threads").await;
    let (c, ana, ben) = (&w.core, &w.owner, &w.member);
    w.thread(&w.team, "th-mine", Some("mine")).await;
    w.thread(&w.team, "th-theirs", Some("theirs")).await;
    w.thread(&w.team, "th-all", None).await;
    for id in ["th-mine", "th-all"] {
        readable_thread(c, ben, &w.team, id).await.unwrap();
    }
    let refused = (FORBIDDEN, NOT_A_MEMBER.to_string());
    for r in [
        no(readable_thread(c, ben, &w.team, "th-theirs").await),
        no(thread_view(c, ben, &w.team, "th-theirs").await),
    ] {
        assert_eq!(r, refused);
    }
    readable_thread(c, ana, &w.team, "th-theirs").await.unwrap();
    assert_eq!(
        no(readable_thread(c, ana, &w.team, "th-gone").await).0,
        NOT_FOUND
    );
    // The space of a person is closed to the owner too, before anything of it
    // is read.
    let private = no(readable_thread(c, ana, &ben.space, "th-own").await);
    assert_eq!(private, (FORBIDDEN, "this space is private".into()));

    let item = of::<ether_data::types::WorkItem>(json!({
        "id": "wi-theirs", "project": "theirs", "key": "WRK-1", "title": "t", "body": "",
        "state": "todo", "thread": null, "prs": [], "created": 1, "updated": 1,
    }));
    w.put(&item).await;
    readable_item(c, ana, "wi-theirs").await.unwrap();
    assert_eq!(no(readable_item(c, ben, "wi-theirs").await), refused);
    assert_eq!(no(readable_item(c, ben, "wi-gone").await).0, NOT_FOUND);
}

#[tokio::test]
async fn the_view_of_a_thread_has_all_that_its_page_shows() {
    let w = world("work-view").await;
    let (c, ben) = (&w.core, &w.member);
    w.thread(&w.team, "th-view", Some("mine")).await;
    let said: Message = of(json!({
        "id": "msg-view", "thread": "th-view", "author": "person", "author_id": ben.id,
        "author_name": "Ben", "body": "Hello", "created": 2,
    }));
    w.put(&said).await;
    let mut helper = thread(&w.team, "th-helper", Some("mine"));
    helper.helper = Some(of(json!({"parent": "th-view", "parent_run": "run-view"})));
    w.put(&helper).await;

    let v = thread_view(c, ben, &w.team, "th-view").await.unwrap();
    assert_eq!(v.thread.id, "th-view");
    assert_eq!(v.messages.len(), 1);
    assert_eq!(v.project.unwrap().id, "mine");
    assert_eq!(v.helpers[0].id, "th-helper");
    assert!(!v.archived && v.parent.is_none() && v.run.is_none());
    let v = thread_view(c, ben, &w.team, "th-helper").await.unwrap();
    assert_eq!(v.parent.unwrap().id, "th-view");
}

#[tokio::test]
async fn a_new_thread_goes_only_where_the_person_may_start_one() {
    let w = world("work-place").await;
    let (c, ana, ben) = (&w.core, &w.owner, &w.member);
    let (space, pr, _) = place_of(c, ben, Some("mine"), None, &[]).await.unwrap();
    assert_eq!((space, pr.unwrap().id), (w.team.clone(), "mine".into()));
    let refused = (FORBIDDEN, NOT_A_MEMBER.to_string());
    assert_eq!(
        no(place_of(c, ben, Some("theirs"), None, &[]).await),
        refused
    );
    // An agent that no owner gave the project to does not work there.
    let r = place_of(c, ben, Some("mine"), Some("ag-none"), &[]).await;
    assert_eq!(no(r).0, StatusCode::BAD_REQUEST);

    let repo: ThreadRepo = of(json!({"host": "github", "name": " acme/app.git "}));
    let mut own = (**ana).clone();
    own.space_nodes = None;
    let r = place_of(c, &own, None, Some("ag-none"), &[]).await;
    assert_eq!(no(r).0, StatusCode::BAD_REQUEST);
    let (space, pr, repos) = place_of(c, &own, None, None, &[repo]).await.unwrap();
    assert_eq!((space, pr.is_none()), (ana.space.clone(), true));
    assert_eq!(repos[0].name, "acme/app");
    own.space_nodes = Some(Vec::new());
    assert_eq!(no(place_of(c, &own, None, None, &[]).await).0, CONFLICT);
}

#[tokio::test]
async fn the_inbox_shows_what_is_for_the_person() {
    let w = world("work-inbox").await;
    let (owner, member) = (&w.owner, &w.member);
    let projects = [w.project("mine", &[member]), w.project("theirs", &[owner])];
    let item = |project: Option<&str>, person: Option<&str>, asker: Option<&str>| -> InboxItem {
        of(json!({
            "id": "inbox-work", "space": w.team, "kind": "question", "project": project,
            "thread": null, "run": null, "agent": null, "person": person, "title": "?",
            "body": "", "options": [], "answer": null, "resolved": null,
            "snoozed_until": null, "created": 1, "asker": asker,
        }))
    };
    let sees = |i: &InboxItem| [owner, member].map(|p| in_inbox(i, p, &projects));
    let me = Some(member.id.as_str());
    for (i, want, what) in [
        (item(None, None, None), [true, true], "for everybody"),
        (
            item(None, me, None),
            [false, true],
            "for one, not the owner",
        ),
        (
            item(Some("mine"), None, None),
            [true, true],
            "a member reads it",
        ),
        (
            item(Some("theirs"), None, None),
            [true, false],
            "not a member",
        ),
        (
            item(Some("theirs"), me, None),
            [false, false],
            "they left the project",
        ),
        (
            item(Some("gone"), None, None),
            [false, false],
            "no such project",
        ),
        (
            item(Some("mine"), None, me),
            [true, false],
            "their own request to join",
        ),
    ] {
        assert_eq!(sees(&i), want, "{what}");
    }
}

#[tokio::test]
async fn a_thread_is_archived_for_its_person_until_something_happens() {
    let w = world("work-mark").await;
    let (c, ana) = (&w.core, &w.owner);
    let mut t = w.thread(&w.team, "th-mark", Some("mine")).await;
    let mark = ArchivedThread {
        id: t.id.clone(),
        space: w.team.clone(),
        seen: t.updated,
        at: 6,
    };
    let own = &c.spaces;
    if let Err(e) = own.put(&ana.space, &mark).await {
        panic!("the space of the person is open: {e}");
    }
    assert!(
        thread_view(c, ana, &w.team, "th-mark")
            .await
            .unwrap()
            .archived
    );
    assert!(
        !thread_view(c, &w.member, &w.team, "th-mark")
            .await
            .unwrap()
            .archived
    );
    t.updated += 1;
    w.put(&t).await;
    assert!(
        !thread_view(c, ana, &w.team, "th-mark")
            .await
            .unwrap()
            .archived
    );
}
