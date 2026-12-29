//! A fake of the work items of Azure DevOps, on loopback: the organization
//! `org` with the project `Web App`. It has one type of item for each of two
//! categories, and no category for bugs, as some processes there.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ether_data::util::iso_of;
use serde_json::{Value, json};

/// When each item was made, in ms.
pub const T: u64 = 1_700_000_000_000;

/// What it has, and what it was asked.
#[derive(Default)]
pub struct Fake {
    pub items: Vec<Item>,
    pub comments: Vec<Value>,
    /// The queries that it got.
    queries: Vec<String>,
    /// Refuses each call about work items.
    pub refuses: bool,
}

#[derive(Clone)]
pub struct Item {
    pub id: u64,
    pub kind: &'static str,
    pub title: String,
    pub text: String,
    pub state: &'static str,
    pub tags: &'static str,
    /// The time of the last change, in ms.
    pub changed: u64,
}

pub type F = Arc<Mutex<Fake>>;

/// An open item with the tag `ether`, changed [`T`] + `id`.
pub fn item(id: u64, kind: &'static str, title: &str, state: &'static str) -> Item {
    Item {
        id,
        kind,
        title: title.into(),
        text: format!("<div>Text of <b>{id}</b></div>"),
        state,
        tags: "ether",
        changed: T + id,
    }
}

fn no() -> Response {
    let why = json!({"message": "TF401349: the agent may not read this"});
    (StatusCode::FORBIDDEN, Json(why)).into_response()
}

fn router(state: F) -> Router {
    async fn connection() -> Json<Value> {
        Json(json!({"authenticatedUser": {"id": "id-ether", "providerDisplayName": "Ether Bot"}}))
    }
    async fn repo() -> Json<Value> {
        Json(json!({"id": "r1", "name": "app", "defaultBranch": "refs/heads/main"}))
    }
    async fn category(State(s): State<F>, UrlPath((p, c)): UrlPath<(String, String)>) -> Response {
        if s.lock().unwrap().refuses {
            return no();
        }
        let kinds: &[&str] = match (p.as_str(), c.as_str()) {
            ("Web App", "Microsoft.RequirementCategory") => &["User Story"],
            ("Web App", "Microsoft.TaskCategory") => &["Task"],
            // This process has no category for bugs.
            _ => return (StatusCode::NOT_FOUND, "no such category").into_response(),
        };
        let kinds: Vec<Value> = kinds.iter().map(|k| json!({"name": k})).collect();
        Json(json!({"workItemTypes": kinds})).into_response()
    }
    async fn states(UrlPath((_, _)): UrlPath<(String, String)>) -> Json<Value> {
        Json(json!({"value": [
            {"name": "New", "category": "Proposed"},
            {"name": "Active", "category": "InProgress"},
            {"name": "Ready for test", "category": "Resolved"},
            {"name": "Closed", "category": "Completed"},
        ]}))
    }
    async fn wiql(
        State(s): State<F>,
        Query(q): Query<HashMap<String, String>>,
        Json(b): Json<Value>,
    ) -> Json<Value> {
        let mut f = s.lock().unwrap();
        let query = b["query"].as_str().unwrap().to_string();
        assert!(query.contains("NOT IN ('Closed')"), "{query}");
        assert!(query.contains("CONTAINS 'ether'"), "{query}");
        f.queries.push(query);
        let mut open: Vec<Item> = f.items.clone();
        open.retain(|i| i.state != "Closed" && i.tags.contains("ether"));
        open.sort_by_key(|i| std::cmp::Reverse(i.changed));
        open.truncate(q["$top"].parse().unwrap());
        let ids: Vec<Value> = open.iter().map(|i| json!({"id": i.id})).collect();
        Json(json!({"workItems": ids}))
    }
    async fn items(State(s): State<F>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
        assert_eq!(q["errorPolicy"], "omit");
        let ids: Vec<u64> = q["ids"].split(',').map(|i| i.parse().unwrap()).collect();
        assert!(ids.len() <= 200);
        let f = s.lock().unwrap();
        let all: Vec<Value> = ids
            .iter()
            .map(|n| match f.items.iter().find(|i| i.id == *n) {
                None => Value::Null,
                Some(i) => json!({"id": i.id, "fields": {
                    "System.TeamProject": "Web App",
                    "System.WorkItemType": i.kind,
                    "System.Title": i.title,
                    "System.Description": i.text,
                    "System.State": i.state,
                    "System.AssignedTo": {"displayName": "Mia Chen"},
                    "System.CreatedDate": iso_of(T),
                    "System.ChangedDate": iso_of(i.changed),
                }}),
            })
            .collect();
        Json(json!({"count": all.len(), "value": all}))
    }
    async fn talk(State(s): State<F>) -> Json<Value> {
        Json(json!({"comments": s.lock().unwrap().comments}))
    }
    async fn say(State(s): State<F>, Json(b): Json<Value>) -> Json<Value> {
        let mut f = s.lock().unwrap();
        let c = json!({"id": f.comments.len() + 1, "text": b["text"],
            "createdDate": iso_of(T + 9000), "createdBy": {"id": "id-ether", "displayName": "Ether Bot"}});
        f.comments.push(c.clone());
        Json(c)
    }
    async fn none() -> Json<Value> {
        Json(json!({"count": 0, "value": []}))
    }
    Router::new()
        .route("/org/_apis/connectionData", get(connection))
        .route("/org/{p}/_apis/git/repositories/{r}", get(repo))
        .route("/org/{p}/_apis/policy/configurations", get(none))
        .route(
            "/org/{p}/_apis/wit/workitemtypecategories/{c}",
            get(category),
        )
        .route("/org/{p}/_apis/wit/workitemtypes/{t}/states", get(states))
        .route("/org/{p}/_apis/wit/wiql", post(wiql))
        .route("/org/{p}/_apis/wit/workitems", get(items))
        .route(
            "/org/{p}/_apis/wit/workItems/{id}/comments",
            get(talk).post(say),
        )
        .with_state(state)
}

/// Starts it. Gives what it has, and the address of its organization.
pub async fn start() -> (F, String) {
    let state = F::default();
    let base = crate::serve(router(state.clone())).await;
    (state, format!("{base}/org"))
}

/// Changes the item `id` there.
pub fn change(fake: &F, id: u64, f: impl FnOnce(&mut Item)) {
    let mut fake = fake.lock().unwrap();
    let i = fake
        .items
        .iter_mut()
        .find(|i| i.id == id)
        .expect("the item");
    i.changed += 1000;
    f(i);
}
