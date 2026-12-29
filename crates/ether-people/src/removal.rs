//! An owner removes a person in one step.
//!
//! The first write says that the person is removed. From then on nobody signs
//! in as them ([`ether_http::Me`]), and no new work starts for them
//! (the runs and the triggers look at [`Person::removed`]). The other steps take away what
//! the person has: sessions, waiting sign-ins, running work, memberships,
//! model logins and Git accounts, with their secrets. What only a different
//! feature can do goes through [`Leaving`](crate::Leaving).
//!
//! Each step can run again and changes nothing the second time. The person
//! has [`Person::cleared`] only after a pass that found nothing left to do.
//! Until then the node that leads the deployment space tries again
//! ([`resume`]), so a removal is complete also when a node stops in the
//! middle or when a space has no node for a while.
//!
//! What stays: the threads, the work items and who did what, with the
//! person's name; and their personal space, which nobody else can read.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use ether_api::setup::ApiError;
use ether_core::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{CHANGED, Cmd, DEPLOYMENT, Obj};
use ether_data::types::{
    ActsAs, Backend, Deployment, GitConn, GithubSignIn, MsAccount, PairState, Pairing, Person,
    Project, Run, Schedule, Secret, Session, Thread, Trigger,
};
use ether_data::util::is_seed;
use ether_http::{Fail, Me, R, bad, forbidden, not_found};
use serde::Serialize;
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use crate::oidc::OidcLogin;
use crate::{People, S};
use ether_identity::microsoft;

/// One removal (or one return) at a time on the leader of the deployment
/// space: so two owners cannot remove each other, and a return does not
/// cross a removal.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// How often the leader looks for removals that are not complete.
pub const RESUME_EVERY: Duration = Duration::from_secs(10);

/// Why a removal does not start.
#[derive(Debug)]
pub enum No {
    /// The caller is not an owner (any more).
    NotOwner,
    Yourself,
    LastOwner,
    NotFound,
    Space(SpaceError),
}

impl From<SpaceError> for No {
    fn from(e: SpaceError) -> Self {
        No::Space(e)
    }
}

/// What a removal does, for the dialog before it. Only counts: the names of
/// a person's accounts are their own.
#[derive(Debug, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct RemovalPlan {
    /// The devices that are signed in as the person.
    pub sessions: usize,
    /// Sign-ins that the person approved and that no device used yet.
    pub waiting_sign_ins: usize,
    /// Runs that work, wait or queue for the person.
    pub runs: usize,
    /// The projects that the person is a member of.
    pub projects: usize,
    /// The projects where they are the only member: the owner who removes
    /// them takes their place.
    pub only_member: Vec<String>,
    /// Their own models (keys and logins).
    pub models: usize,
    /// Their own Git accounts.
    pub git_accounts: usize,
    /// Ether keeps a Microsoft account of the person.
    pub microsoft: bool,
    /// Schedules and triggers of projects that act as the person: they stop.
    pub schedules_stop: usize,
    /// Schedules and triggers that the person added to projects that act as
    /// an agent: they go on.
    pub schedules_stay: usize,
    /// People sign in through the deployment's Microsoft Entra groups: take
    /// the person out of the group too.
    pub entra: bool,
    /// The person is the last owner: they cannot be removed.
    pub last_owner: bool,
}

fn is_owner(p: &Person) -> bool {
    p.owner && !p.removed && !p.inactive
}

fn last_owner(people: &[Person], id: &str) -> bool {
    people.iter().any(|p| p.id == id && is_owner(p))
        && !people.iter().any(|p| p.id != id && is_owner(p))
}

/// What the removal of `person` would do now.
pub async fn plan(app: &Core, person: &str) -> Result<RemovalPlan, No> {
    let people = app.spaces.every::<Person>(DEPLOYMENT, None).await?;
    let p = people.iter().find(|p| p.id == person).ok_or(No::NotFound)?;
    let has = Has::read(app, p).await?;
    let team = team(app).await?;
    let mut runs = active_runs(app, &team, p).await?.len();
    // The person's own space can have no node now: the rest still counts.
    if has_space(app, p) {
        runs += active_runs(app, &p.space, p).await.map_or(0, |r| r.len());
    }
    let projects = app.spaces.every::<Project>(&team, None).await?;
    let acts = |id: &str| {
        projects
            .iter()
            .find(|x| x.id == id)
            .map(|x| acts_as(x, person))
    };
    let added = app
        .spaces
        .every::<Schedule>(&team, None)
        .await?
        .into_iter()
        .map(|s| (s.project, s.created_by))
        .chain(
            app.spaces
                .every::<Trigger>(&team, None)
                .await?
                .into_iter()
                .map(|t| (t.project, t.created_by)),
        )
        .collect::<Vec<_>>();
    let mine = |x: &&Project| x.members.iter().any(|m| m == person);
    Ok(RemovalPlan {
        sessions: has.sessions.len(),
        waiting_sign_ins: has.pairings.len(),
        runs,
        projects: projects.iter().filter(mine).count(),
        only_member: projects
            .iter()
            .filter(mine)
            .filter(|x| x.members.len() == 1)
            .map(|x| x.name.clone())
            .collect(),
        models: has.backends.len(),
        git_accounts: has.gits.len(),
        microsoft: has.microsoft,
        schedules_stop: added.iter().filter(|(x, _)| acts(x) == Some(true)).count(),
        schedules_stay: added
            .iter()
            .filter(|(x, by)| by == person && acts(x) == Some(false))
            .count(),
        entra: app.company(),
        last_owner: last_owner(&people, person),
    })
}

/// A node may hold the person's own space. If they let none do it, no run is
/// in it, and there is no leader to ask.
fn has_space(app: &Core, p: &Person) -> bool {
    app.company() || p.space_nodes.as_ref().is_none_or(|l| !l.is_empty())
}

fn acts_as(p: &Project, person: &str) -> bool {
    matches!(&p.acts_as, ActsAs::Owner { person: x } if x == person)
}

async fn team(app: &Core) -> Res<String> {
    Ok(app
        .deployment()
        .await?
        .map(|d: Deployment| d.team_space)
        .unwrap_or_default())
}

/// Removes `person`: `by` is the owner who asks. The answer comes after one
/// whole pass; what that pass could not do goes on in [`resume`].
pub async fn remove(app: &People, by: &Person, person: &str) -> Result<Person, No> {
    let _one = ONE.lock().await;
    let people = app.spaces.every::<Person>(DEPLOYMENT, None).await?;
    // Read again: another owner can have removed them a moment ago.
    if !people.iter().any(|p| p.id == by.id && is_owner(p)) {
        return Err(No::NotOwner);
    }
    if by.id == person {
        return Err(No::Yourself);
    }
    let p = people.iter().find(|p| p.id == person).ok_or(No::NotFound)?;
    if last_owner(&people, person) {
        return Err(No::LastOwner);
    }
    app.spaces
        .write(
            DEPLOYMENT,
            touch(
                &p.id,
                json!({
                    "removed": true, "inactive": true, "owner": false,
                    "removed_at": app.now(), "removed_by": by.id, "cleared": null,
                }),
            ),
        )
        .await?;
    // The sessions go now, or the owner hears that they did not. The refusal
    // of the sessions of a removed person holds in any case.
    let p = read(app, person).await?.ok_or(No::NotFound)?;
    end_sign_ins(app, &p).await?;
    finish(app, &p).await;
    Ok(read(app, person).await?.unwrap_or(p))
}

/// Lets a removed person back in. They get no membership and no account
/// back. With Entra they stay inactive until a sign-in finds them in a group.
pub async fn restore(app: &People, person: &str) -> Result<Person, No> {
    let _one = ONE.lock().await;
    let p = read(app, person).await?.ok_or(No::NotFound)?;
    if !p.removed {
        return Ok(p);
    }
    app.spaces
        .write(
            DEPLOYMENT,
            touch(
                &p.id,
                json!({
                    "removed": false, "inactive": app.credentials.entra.is_some(),
                    "removed_at": null, "removed_by": null, "cleared": null,
                }),
            ),
        )
        .await?;
    Ok(read(app, person).await?.unwrap_or(p))
}

/// Goes on with the removals that are not complete, on the node that leads
/// the deployment space.
pub async fn resume(app: &People) {
    if !app.spaces.leads(DEPLOYMENT) {
        return;
    }
    let people = match app.spaces.every::<Person>(DEPLOYMENT, None).await {
        Ok(p) => p,
        Err(SpaceError::Unavailable(_)) => return,
        Err(e) => {
            eprintln!("removed people: {e}");
            return;
        }
    };
    for p in people.into_iter().filter(waits) {
        let _one = ONE.lock().await;
        // An owner can have let them back in meanwhile.
        match read(app, &p.id).await {
            Ok(Some(p)) if waits(&p) => finish(app, &p).await,
            _ => {}
        }
    }
}

/// [`resume`] in the background until the node stops.
pub async fn run(app: Arc<People>, mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(RESUME_EVERY);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = stop.changed() => return,
        }
        tokio::select! {
            // Boxed: the node's start holds this future on its stack.
            _ = Box::pin(resume(&app)) => {}
            _ = stop.changed() => return,
        }
    }
}

/// The removal is not complete. A person whom an earlier version removed has
/// no time of it: an owner removes them again to complete it.
fn waits(p: &Person) -> bool {
    p.removed && p.removed_at.is_some() && p.cleared.is_none()
}

async fn read(app: &Core, person: &str) -> Res<Option<Person>> {
    app.spaces.get::<Person>(DEPLOYMENT, person).await
}

fn touch(person: &str, patch: serde_json::Value) -> Cmd {
    Cmd::Touch {
        kind: Person::KIND.into(),
        id: person.into(),
        parent: None,
        patch,
    }
}

/// Passes until one finds nothing left to do; at most two here, since a run
/// that works needs some time to stop.
async fn finish(app: &People, p: &Person) {
    for _ in 0..2 {
        match pass(app, p).await {
            Ok(false) => {}
            Ok(true) => {
                let done = touch(&p.id, json!({ "cleared": app.now() }));
                if let Err(e) = app.spaces.write(DEPLOYMENT, done).await {
                    eprintln!("the removal of {}: {e}", p.id);
                }
                return;
            }
            // A space has no node now: the next look tries again.
            Err(SpaceError::Unavailable(_)) => return,
            Err(e) => {
                eprintln!("the removal of {} goes on later: {e}", p.id);
                return;
            }
        }
    }
}

/// One pass over all the steps. A step that fails does not hold up the
/// others. True if nothing was left to do.
async fn pass(app: &People, p: &Person) -> Res<bool> {
    let mut clean = true;
    let mut failed = None;
    let mut note = |r: Res<bool>| match r {
        Ok(c) => clean &= c,
        Err(e) => {
            clean = false;
            failed.get_or_insert(e);
        }
    };
    note(end_sign_ins(app, p).await);
    note(drop_accounts(app, p).await);
    match team(app).await {
        Ok(t) => {
            note(stop_runs(app, &t, p).await);
            note(leave_projects(app, &t, p).await);
        }
        Err(e) => note(Err(e)),
    }
    if has_space(app, p) {
        note(stop_runs(app, &p.space, p).await);
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(clean),
    }
}

/// What the deployment space has of a person.
struct Has {
    sessions: Vec<Session>,
    pairings: Vec<Pairing>,
    logins: Vec<OidcLogin>,
    backends: Vec<Backend>,
    gits: Vec<GitConn>,
    microsoft: bool,
    github_sign_in: bool,
}

impl Has {
    async fn read(app: &Core, p: &Person) -> Res<Has> {
        let mine = |x: &Option<String>| x.as_deref() == Some(p.id.as_str());
        Ok(Has {
            sessions: app
                .spaces
                .every::<Session>(DEPLOYMENT, None)
                .await?
                .into_iter()
                .filter(|s| s.person == p.id)
                .collect(),
            pairings: app
                .spaces
                .every::<Pairing>(DEPLOYMENT, None)
                .await?
                .into_iter()
                .filter(|x| mine(&x.person) && x.state == PairState::Approved && !x.used)
                .collect(),
            logins: app
                .spaces
                .every::<OidcLogin>(DEPLOYMENT, None)
                .await?
                .into_iter()
                .filter(|x| mine(&x.link_person) && !x.used)
                .collect(),
            backends: app
                .spaces
                .every::<Backend>(DEPLOYMENT, None)
                .await?
                .into_iter()
                .filter(|b| mine(&b.person))
                .collect(),
            gits: app
                .spaces
                .every::<GitConn>(DEPLOYMENT, None)
                .await?
                .into_iter()
                .filter(|g| mine(&g.person))
                .collect(),
            microsoft: app
                .spaces
                .get::<MsAccount>(DEPLOYMENT, &p.id)
                .await?
                .is_some(),
            github_sign_in: app
                .spaces
                .get::<GithubSignIn>(DEPLOYMENT, &p.id)
                .await?
                .is_some(),
        })
    }
}

fn delete<T: Obj>(id: &str) -> Cmd {
    Cmd::Delete {
        kind: T::KIND.into(),
        id: id.into(),
    }
}

/// All of `cmds` in one write. True if there was nothing to do.
async fn all(app: &Core, cmds: Vec<Cmd>) -> Res<bool> {
    if cmds.is_empty() {
        return Ok(true);
    }
    let cmd = Cmd::Batch {
        cmds,
        effects: Vec::new(),
    };
    app.spaces.write(DEPLOYMENT, cmd).await.map(|_| false)
}

/// Ends the sessions of the person and the sign-ins that wait.
async fn end_sign_ins(app: &Core, p: &Person) -> Res<bool> {
    let has = Has::read(app, p).await?;
    let cmds = has
        .sessions
        .iter()
        .map(|s| delete::<Session>(&s.id))
        .chain(has.pairings.iter().map(|x| delete::<Pairing>(&x.id)))
        .chain(has.logins.iter().map(|x| delete::<OidcLogin>(&x.id)))
        .collect();
    all(app, cmds).await
}

/// Deletes the person's own models, Git accounts and Microsoft account, each
/// with its secret in the same write.
async fn drop_accounts(app: &People, p: &Person) -> Res<bool> {
    app.leaving.forget_model_sign_in(&p.id);
    let has = Has::read(app, p).await?;
    let mut cmds = Vec::new();
    for b in &has.backends {
        cmds.extend([delete::<Backend>(&b.id), delete::<Secret>(&b.id)]);
    }
    for g in &has.gits {
        cmds.extend([delete::<GitConn>(&g.id), delete::<Secret>(&g.id)]);
    }
    if has.github_sign_in {
        cmds.push(delete::<GithubSignIn>(&p.id));
    }
    let clean = all(app, cmds).await?;
    microsoft::forget_all(&app.credentials, p).await?;
    Ok(clean && !has.microsoft)
}

/// The runs of `space` that work, wait or queue for the person: those that
/// act as them, and those in a thread that they started.
async fn active_runs(app: &Core, space: &str, p: &Person) -> Res<Vec<Run>> {
    let mut out = Vec::new();
    for r in app.spaces.every::<Run>(space, None).await? {
        if !r.state.active() || is_seed(&r.id) {
            continue;
        }
        let theirs = match &r.acts_as {
            ActsAs::Owner { person } => *person == p.id,
            ActsAs::Agent { .. } => app
                .spaces
                .get::<Thread>(space, &r.thread)
                .await?
                .is_some_and(|t| t.created_by == p.id),
        };
        if theirs {
            out.push(r);
        }
    }
    Ok(out)
}

/// Asks the person's runs to stop. True once none of them is left. It asks
/// again in each pass: a node can have died before it did the request.
async fn stop_runs(app: &People, space: &str, p: &Person) -> Res<bool> {
    let runs = active_runs(app, space, p).await?;
    let clean = runs.is_empty();
    for r in runs {
        match app.leaving.stop_run(space, &r.id).await {
            // It ended just now.
            Ok(()) | Err(SpaceError::Refused(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(clean)
}

/// Takes the person out of all projects. A project keeps at least one
/// member: where they are the only one, the owner who removed them comes in.
async fn leave_projects(app: &People, team: &str, p: &Person) -> Res<bool> {
    let mut clean = true;
    for pr in app.spaces.every::<Project>(team, None).await? {
        app.leaving.close_join_request(team, &pr.id, &p.id).await?;
        if !pr.members.contains(&p.id) {
            continue;
        }
        clean = false;
        let mut members = pr.members.clone();
        members.retain(|m| *m != p.id);
        if members.is_empty() {
            members.extend(p.removed_by.clone());
        }
        // Only from the list as it was read: a member who comes in at the
        // same moment stays, and the next pass takes the person out.
        let edit = Cmd::Edit {
            kind: Project::KIND.into(),
            id: pr.id.clone(),
            patch: json!({ "members": members }),
            version: Some(pr.version),
        };
        match app.spaces.write(team, edit).await {
            Ok(_) => {}
            Err(SpaceError::Refused(w)) if w.contains(CHANGED) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(clean)
}

// ---- The routes ----

impl From<No> for Fail {
    fn from(n: No) -> Self {
        match n {
            No::NotOwner => forbidden("only an owner can remove people"),
            No::Yourself => bad("you cannot remove yourself: another owner does it"),
            No::LastOwner => bad(
                "this person is the last owner, and an Ether keeps at least one: make another person an owner first",
            ),
            No::NotFound => not_found("person"),
            No::Space(e) => e.into(),
        }
    }
}

/// What the removal of a person would do now (owners only), for the dialog
/// before it.
#[utoipa::path(get, path = "/people/{id}/removal", tag = "setup",
    params(("id" = String, Path, description = "The person's ID")),
    responses((status = 200, body = RemovalPlan), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn removal_plan(State(app): S, me: Me, Path(id): Path<String>) -> R<RemovalPlan> {
    if !me.owner {
        return Err(forbidden("only an owner can remove people"));
    }
    Ok(Json(plan(&app, &id).await?))
}

/// Removes a person in one step (owners only). All their sessions and
/// waiting sign-ins end, their work stops, they leave every project, and
/// Ether deletes their own models, Git accounts and Microsoft account with
/// the secrets. They cannot sign in, whatever their Entra groups say, until
/// an owner lets them back in. What they made stays, with their name.
/// `cleared` in the answer says that nothing is left to do; without it Ether
/// goes on by itself. The same call again is safe.
#[utoipa::path(delete, path = "/people/{id}/access", tag = "setup",
    params(("id" = String, Path, description = "The person's ID")),
    responses((status = 200, body = Person), (status = 400, body = ApiError), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn remove_person(State(app): S, me: Me, Path(id): Path<String>) -> R<Person> {
    Ok(Json(remove(&app, &me, &id).await?))
}

/// Lets a removed person back in (owners only): they can sign in again. With
/// Entra sign-in their groups still decide. Memberships and accounts do not
/// come back.
#[utoipa::path(put, path = "/people/{id}/access", tag = "setup",
    params(("id" = String, Path, description = "The person's ID")),
    responses((status = 200, body = Person), (status = 403, body = ApiError), (status = 404, body = ApiError)))]
async fn restore_person(State(app): S, me: Me, Path(id): Path<String>) -> R<Person> {
    if !me.owner {
        return Err(forbidden("only an owner can let people back in"));
    }
    Ok(Json(restore(&app, &id).await?))
}

pub(crate) fn routes() -> OpenApiRouter<Arc<People>> {
    OpenApiRouter::new()
        .routes(routes!(remove_person, restore_person))
        .routes(routes!(removal_plan))
}
