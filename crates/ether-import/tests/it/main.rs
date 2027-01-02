//! The routes of the import: who may import, a request that comes again, and
//! what each route takes. No node starts; what `ether import apply` makes of a
//! whole bundle is in the tests of `ether-e2e`.

use axum::http::StatusCode;
use ether_data::model::DEFAULT_SPACE as TEAM;
use ether_data::saved_files::SavedFile;
use ether_data::types::*;
use ether_data::util::sha;
use ether_import::{Import, routes};
use ether_testkit::{Client, TestCore, core, gate, person};
use serde_json::{Value, json};

/// Ana made House and Garden; Ben is a member of House only.
struct World {
    core: TestCore,
    ana: Client,
    ben: Client,
    nobody: Client,
    ben_id: String,
}

const HOUSE: &str = "prj-house";
const GARDEN: &str = "prj-garden";

async fn world(name: &str) -> World {
    let core = core(name).await;
    let ana = person(&core, "Ana", true).await;
    let ben = person(&core, "Ben", false).await;
    for (id, name, members) in [
        (HOUSE, "House", vec![&ana.id, &ben.id]),
        (GARDEN, "Garden", vec![&ana.id]),
    ] {
        let pr: Project = serde_json::from_value(json!({
            "id": id, "space": TEAM, "name": name, "key": "IMP", "repos": [],
            "acts_as": {"kind": "agent", "agent": "ag-import"},
            "members": members, "next_item": 7, "created": 1,
        }))
        .unwrap();
        core.spaces.put(TEAM, &pr).await.unwrap();
    }
    let state = Import::new(core.clone(), gate(&core));
    let router = routes().with_state(state).split_for_parts().0;
    let client = || Client::direct(router.clone());
    World {
        ana: client().signed_in(&ana),
        ben: client().signed_in(&ben),
        nobody: client(),
        ben_id: ben.id.clone(),
        core,
    }
}

fn thread(messages: Value) -> Value {
    json!({"kind": "X", "id": "a", "title": "A", "created": 1, "updated": 1, "messages": messages})
}

/// `aGk=` is the text `hi`.
fn file(name: &str, content: &str, bytes: &[u8]) -> Value {
    json!({"kind": "X", "id": "f", "thread": "a", "name": name, "sha256": sha(bytes),
        "created": 1, "content": content})
}

fn at(project: &str, what: &str) -> String {
    format!("/projects/{project}/import/{what}")
}

fn counts(v: &Value) -> [u64; 3] {
    ["added", "changed", "same"].map(|k| v["counts"][k].as_u64().unwrap())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_import_keeps_a_moved_session_in_its_current_project() {
    let mut w = world("import-moved-thread").await;
    let request =
        thread(json!([{"id":"m","author":"person","name":"","text":"same history","at":2}]));
    let first = w
        .ben
        .ok("POST", &at(HOUSE, "threads"), Some(request.clone()))
        .await;
    let id = first["id"].as_str().unwrap();
    w.core
        .spaces
        .patch::<Thread>(TEAM, id, json!({"project": GARDEN}))
        .await
        .unwrap();

    let (status, _) = w
        .ben
        .send("POST", &at(HOUSE, "threads"), Some(request.clone()))
        .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "a person without access to the moved project cannot re-import into it"
    );
    let again = w.ana.ok("POST", &at(HOUSE, "threads"), Some(request)).await;
    assert_eq!(counts(&again), [0, 0, 1]);
    let saved = w
        .core
        .spaces
        .get::<Thread>(TEAM, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.project.as_deref(), Some(GARDEN));
    assert_eq!(
        w.core
            .spaces
            .every::<Thread>(TEAM, None)
            .await
            .unwrap()
            .iter()
            .filter(|thread| thread
                .imported
                .as_ref()
                .is_some_and(|imported| imported.source == "a"))
            .count(),
        1,
    );

    // A subagent that comes now goes where its parent is, and a file of the
    // thread needs the same access.
    let mut sub = thread(json!([]));
    sub["id"] = json!("sub");
    sub["parent"] = json!("a");
    let new_file = Some(file("notes.txt", "aGk=", b"hi"));
    for (what, body) in [("threads", Some(sub.clone())), ("files", new_file.clone())] {
        let (status, _) = w.ben.send("POST", &at(HOUSE, what), body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{what}");
    }
    let sub = w.ana.ok("POST", &at(HOUSE, "threads"), Some(sub)).await;
    let saved = w
        .core
        .spaces
        .get::<Thread>(TEAM, sub["id"].as_str().unwrap());
    let saved = saved.await.unwrap().unwrap();
    assert_eq!(saved.project.as_deref(), Some(GARDEN));
    let done = w.ana.ok("POST", &at(HOUSE, "files"), new_file).await;
    assert_eq!(counts(&done), [1, 0, 0]);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_people_of_an_open_project_import() {
    let mut w = world("import-people").await;
    let item =
        json!({"id": "i", "title": "I", "body": "", "state": "todo", "created": 1, "updated": 1});
    let bodies = [
        ("threads", thread(json!([]))),
        ("files", file("a.txt", "aGk=", b"hi")),
        ("work", item),
    ];
    for (what, body) in &bodies {
        let (st, _) = w
            .nobody
            .send("POST", &at(HOUSE, what), Some(body.clone()))
            .await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{what}");
        let (st, _) = w
            .ben
            .send("POST", &at(GARDEN, what), Some(body.clone()))
            .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{what}");
        w.ben.ok("POST", &at(HOUSE, what), Some(body.clone())).await;
    }
    let archived = json!({"archived": 5});
    let sp = &w.core.spaces;
    sp.patch::<Project>(TEAM, GARDEN, archived).await.unwrap();
    for (what, body) in bodies {
        let (st, v) = w.ana.send("POST", &at(GARDEN, what), Some(body)).await;
        assert_eq!(
            (st, v["code"].as_str()),
            (StatusCode::CONFLICT, Some("archived")),
            "{what}"
        );
    }

    // The bytes must be what the bundle says they are.
    let mut wrong = file("b.txt", "aGk=", b"other");
    let files = at(HOUSE, "files");
    let (st, _) = w.ben.send("POST", &files, Some(wrong.clone())).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Only an imported thread takes one.
    wrong["thread"] = "none".into();
    let (st, _) = w.ben.send("POST", &files, Some(wrong)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

/// The leader may do a request that it did already, when its answer was lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_comes_again_changes_nothing() {
    let mut w = world("import-again").await;
    let threads = at(HOUSE, "threads");
    let line =
        |text: &str| json!([{"id": "m", "author": "person", "name": "", "text": text, "at": 2}]);
    let mut dry = thread(line("one"));
    dry["dry_run"] = true.into();
    let v = w.ben.ok("POST", &threads, Some(dry)).await;
    assert_eq!(counts(&v), [1, 0, 0]);
    let id = v["id"].as_str().unwrap().to_string();
    let sp = &w.core.spaces;
    assert!(sp.get::<Thread>(TEAM, &id).await.unwrap().is_none());
    for (text, want) in [("one", [1, 0, 0]), ("one", [0, 0, 1]), ("two", [0, 1, 0])] {
        let v = w.ben.ok("POST", &threads, Some(thread(line(text)))).await;
        assert_eq!(counts(&v), want, "{text}");
    }
    let t = sp.get::<Thread>(TEAM, &id).await.unwrap().unwrap();
    assert_eq!((&t.created_by, t.run), (&w.ben_id, None));
    let all = sp.first::<Message>(TEAM, Some(&id)).await.unwrap();
    let all: Vec<_> = all.iter().map(|m| (&*m.body, &m.author_id)).collect();
    assert_eq!(all, [("two", &w.ben_id)]);

    // Import updates a thread without discarding Ether's agent-tag history.
    sp.patch::<Thread>(
        TEAM,
        &id,
        json!({"agent_tags": ["Review"], "rejected_agent_tags": ["No thanks"]}),
    )
    .await
    .unwrap();
    let v = w
        .ben
        .ok("POST", &threads, Some(thread(line("three"))))
        .await;
    assert_eq!(counts(&v), [0, 1, 0]);
    let imported = sp.get::<Thread>(TEAM, &id).await.unwrap().unwrap();
    assert_eq!(imported.agent_tags, ["Review"]);
    assert_eq!(imported.rejected_agent_tags, ["No thanks"]);

    let files = at(HOUSE, "files");
    let again = [file("a.txt", "aGk=", b"hi"), file("a.txt", "aG8=", b"ho")];
    for (body, want) in again.iter().flat_map(|b| [(b, [1, 0, 0]), (b, [0, 0, 1])]) {
        let v = w.ben.ok("POST", &files, Some(body.clone())).await;
        assert_eq!(counts(&v), want);
    }
    let saved = sp.first::<SavedFile>(TEAM, Some(&id)).await.unwrap();
    let mut versions: Vec<_> = saved.iter().map(|f| f.file.version).collect();
    versions.sort();
    assert_eq!(versions, [1, 2]);

    // People change an item in Ether, so an import never does.
    let work = at(HOUSE, "work");
    let item = |title: &str| json!({"id": "i", "title": title, "body": "", "state": "todo", "created": 1, "updated": 1});
    for (title, want) in [("First", [1, 0, 0]), ("Other", [0, 0, 1])] {
        let v = w.ben.ok("POST", &work, Some(item(title))).await;
        assert_eq!(counts(&v), want, "{title}");
    }
    let items = sp.first::<WorkItem>(TEAM, Some(HOUSE)).await.unwrap();
    let items: Vec<_> = items.iter().map(|i| (&*i.title, &*i.key)).collect();
    assert_eq!(items, [("First", "IMP-7")]);
}
