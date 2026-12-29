//! The directory of the projects: what there is in this Ether, and how a
//! person asks to join a project that they are not a member of.
//!
//! **Who sees what.** Each person sees the name, the key, the description,
//! the number of members and the person who made it of each active project
//! that acts as an agent. Not in the directory of a person who is not a
//! member: a project that acts as a person (it takes no other members), an
//! archived one, and one that its admin hides ([`Project::hidden`]). Nothing
//! of the content of a project is here, also not its repositories.
//!
//! **A request** is an Inbox item of the team space for the members of the
//! project, with an ID made of the project and the person, so there is one
//! for each. Every member can add a person to a project, so every member can
//! answer it. The answer goes to the person as an update in their Inbox.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::api::S;
use crate::app::App;
use ether_api::setup::ApiError;
use ether_core::facts::Core;
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, InboxItem, InboxKind, Person, Project};
use ether_data::util::now_ms;
use ether_http::projects::team;
use ether_http::{Fail, Me, R, bad, not_found, save_edit};

/// The capability of a node that knows the routes of this module.
pub const CAP_DIRECTORY: &str = "directory/1";

/// The answers to a request.
pub const ADD: &str = "Add to the project";
pub const DECLINE: &str = "Decline";

/// After a member declined, the person can ask again after this time.
const AGAIN_MS: u64 = 24 * 60 * 60 * 1000;

const MAX_NOTE: usize = 500;

/// How a person stands to a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// They can open it: a member, or an owner of the deployment.
    Open,
    /// They can ask to join.
    Closed,
    /// They asked, and nobody answered yet.
    Asked,
    /// A member declined less than a day ago.
    Declined,
}

/// A project as the directory shows it to a person.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct DirectoryEntry {
    pub id: String,
    pub name: String,
    pub key: String,
    pub description: String,
    /// The number of its members.
    pub members: usize,
    /// The name of the person who made it.
    pub admin: Option<String>,
    pub standing: Standing,
}

fn request_id(project: &str, person: &str) -> String {
    format!("join-{project}-{person}")
}

/// Whether a person who is not a member finds the project.
fn listed(pr: &Project) -> bool {
    pr.archived.is_none() && !pr.hidden && matches!(pr.acts_as, ActsAs::Agent { .. })
}

fn standing_of(request: Option<&InboxItem>, now: u64) -> Standing {
    match request {
        None => Standing::Closed,
        Some(i) => match i.resolved {
            None => Standing::Asked,
            Some(at) if i.answer.as_deref() != Some(ADD) && now < at + AGAIN_MS => {
                Standing::Declined
            }
            // Declined some time ago, or added and since then removed.
            Some(_) => Standing::Closed,
        },
    }
}

/// The active projects of this Ether, by name: those that the person can
/// open, and those that they can ask to join.
#[utoipa::path(get, path = "/projects/directory", tag = "projects",
    responses((status = 200, body = Vec<DirectoryEntry>)))]
async fn project_directory(State(app): S, p: Me) -> R<Vec<DirectoryEntry>> {
    let t = team(&app).await?;
    let people = app.spaces.every::<Person>(DEPLOYMENT, None).await?;
    let now = now_ms();
    let mut out = Vec::new();
    for pr in app.spaces.every::<Project>(&t, None).await? {
        let open = pr.readable_by(&p);
        if pr.archived.is_some() || !(open || listed(&pr)) {
            continue;
        }
        let standing = if open {
            Standing::Open
        } else {
            let id = request_id(&pr.id, &p.id);
            standing_of(app.spaces.get::<InboxItem>(&t, &id).await?.as_ref(), now)
        };
        let admin = pr
            .admin()
            .and_then(|a| people.iter().find(|x| x.id == a))
            .map(|x| x.name.clone());
        out.push(DirectoryEntry {
            members: pr.members.len(),
            admin,
            standing,
            id: pr.id,
            name: pr.name,
            key: pr.key,
            description: pr.description,
        });
    }
    out.sort_by_cached_key(|e| (e.name.to_lowercase(), e.id.clone()));
    Ok(Json(out))
}

#[derive(Deserialize, ToSchema)]
pub struct JoinAsk {
    /// Why, for the members. At most 500 characters.
    #[serde(default)]
    pub note: String,
}

/// Asks the members of a project to add the signed-in person. Asked before
/// and not answered: nothing changes.
#[utoipa::path(post, path = "/projects/{id}/join", tag = "projects", params(("id" = String, Path)),
    request_body = JoinAsk,
    responses((status = 200, body = InboxItem), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
async fn ask_to_join(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
    Json(b): Json<JoinAsk>,
) -> R<InboxItem> {
    let t = team(&app).await?;
    // The same answer for a hidden project and for one that does not exist.
    let pr = app
        .spaces
        .get::<Project>(&t, &id)
        .await?
        .filter(|pr| pr.readable_by(&p) || listed(pr))
        .ok_or_else(|| not_found("project"))?;
    if pr.readable_by(&p) {
        return Err(bad("you can open this project already"));
    }
    let note = b.note.trim();
    if note.chars().count() > MAX_NOTE {
        return Err(bad(format!("give at most {MAX_NOTE} characters")));
    }
    let id = request_id(&pr.id, &p.id);
    let now = now_ms();
    if let Some(before) = app.spaces.get::<InboxItem>(&t, &id).await? {
        match standing_of(Some(&before), now) {
            Standing::Asked => return Ok(Json(before)),
            Standing::Declined => {
                return Err(bad(
                    "a member declined your request: you can ask again after a day",
                ));
            }
            _ => {}
        }
    }
    let item = InboxItem {
        title: format!("{} asks to join {}", p.name, pr.name),
        body: note.into(),
        options: vec![ADD.into(), DECLINE.into()],
        asker: Some(p.id.clone()),
        pushed: None,
        ..blank(id, &t, &pr.id, now)
    };
    app.spaces.put(&t, &item).await?;
    Ok(Json(item))
}

/// Takes back the request of the signed-in person.
#[utoipa::path(delete, path = "/projects/{id}/join", tag = "projects", params(("id" = String, Path)),
    responses((status = 204), (status = 404, body = ApiError)))]
async fn take_back_join(
    State(app): S,
    p: Me,
    Path(id): Path<String>,
) -> Result<axum::http::StatusCode, Fail> {
    let t = team(&app).await?;
    let id = request_id(&id, &p.id);
    app.spaces
        .get::<InboxItem>(&t, &id)
        .await?
        .filter(|i| i.resolved.is_none())
        .ok_or_else(|| not_found("request"))?;
    app.spaces.delete::<InboxItem>(&t, &id).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

fn blank(id: String, space: &str, project: &str, now: u64) -> InboxItem {
    InboxItem {
        id,
        space: space.into(),
        kind: InboxKind::Join,
        project: Some(project.into()),
        thread: None,
        run: None,
        agent: None,
        person: None,
        title: String::new(),
        body: String::new(),
        options: Vec::new(),
        answer: None,
        resolved: None,
        snoozed_until: None,
        created: now,
        effect: None,
        about: None,
        asker: None,
        pushed: None,
    }
}

/// Does what a member answered to a request: adds the person, or not. A
/// dismissed request is declined. The caller checked that the member may
/// change the project, and closes the item after this.
pub(crate) async fn answered(
    app: &Core,
    item: &InboxItem,
    answer: Option<&str>,
) -> Result<(), Fail> {
    let (Some(project), Some(asker)) = (&item.project, &item.asker) else {
        return Ok(());
    };
    let add = match answer {
        Some(ADD) => true,
        Some(DECLINE) | None => false,
        Some(_) => return Err(bad(format!("answer with \"{ADD}\" or \"{DECLINE}\""))),
    };
    let t = &item.space;
    let mut pr = app
        .spaces
        .get::<Project>(t, project)
        .await?
        .ok_or_else(|| not_found("project"))?;
    let person = app
        .spaces
        .get::<Person>(DEPLOYMENT, asker)
        .await?
        .filter(|x| !x.removed);
    if add {
        if person.is_none() {
            return Err(bad("this person is not in this Ether any more"));
        }
        if matches!(pr.acts_as, ActsAs::Owner { .. }) {
            return Err(bad(
                "the project acts as a person now, so it takes no other members: set an agent first",
            ));
        }
        if !pr.members.contains(asker) {
            let before = pr.clone();
            pr.members.push(asker.clone());
            // Only on the list as it was read: no change of another member
            // is lost.
            save_edit(app, t, &before, &pr, Some(before.version)).await?;
        }
    }
    if person.is_none() {
        return Ok(());
    }
    let now = now_ms();
    let mut news = InboxItem {
        person: Some(asker.clone()),
        title: match add {
            true => format!("You are now a member of {}", pr.name),
            false => format!("Your request to join {} was declined", pr.name),
        },
        resolved: Some(now),
        ..blank(format!("joined-{project}-{asker}"), t, project, now)
    };
    if !add {
        // They cannot read an item that belongs to the project.
        news.project = None;
    }
    app.spaces.put(t, &news).await?;
    Ok(())
}

/// Closes the open request of a person who is a member now, or who was
/// removed from this Ether.
pub(crate) async fn close(
    app: &Core,
    team: &str,
    project: &str,
    person: &str,
    added: bool,
) -> Res<()> {
    let id = request_id(project, person);
    let open = app
        .spaces
        .get::<InboxItem>(team, &id)
        .await?
        .is_some_and(|i| i.resolved.is_none());
    if open {
        let patch = json!({"resolved": now_ms(), "answer": added.then_some(ADD)});
        app.spaces.patch::<InboxItem>(team, &id, patch).await?;
    }
    Ok(())
}

/// Where the requests run.
pub const FORWARD: &[ether_http::Rule] = &[ether_http::Rule {
    paths: &["/projects/*/join"],
    runs: ether_http::Runs::Leader {
        cap: Some(CAP_DIRECTORY),
    },
}];

pub(crate) fn routes() -> OpenApiRouter<Arc<App>> {
    OpenApiRouter::new()
        .routes(routes!(project_directory))
        .routes(routes!(ask_to_join, take_back_join))
}
