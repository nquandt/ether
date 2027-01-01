//! Who may read and change a project, and what belongs to one: every feature
//! of the work asks this. A project is for its members and for the owners of
//! the deployment.

use std::collections::HashSet;

use ether_core::Core;
use ether_data::types::{InboxItem, Person, Project, WorkItem};

use crate::fail::{Fail, forbidden, not_found, writable};

/// The ID of the team space. 404 before somebody claimed the deployment.
pub async fn team(app: &Core) -> Result<String, Fail> {
    Ok(app
        .deployment()
        .await?
        .ok_or_else(|| not_found("deployment"))?
        .team_space)
}

/// The answer to a person who is not a member of a project.
pub const NOT_A_MEMBER: &str = "you are not a member of this project";

/// A project that `p` may read and change: as a member, or as the owner of
/// the deployment. 404 if it does not exist, 403 if `p` may not.
pub async fn readable_project(app: &Core, p: &Person, id: &str) -> Result<(String, Project), Fail> {
    let t = team(app).await?;
    let pr = app
        .spaces
        .get::<Project>(&t, id)
        .await?
        .ok_or_else(|| not_found("project"))?;
    if !pr.readable_by(p) {
        return Err(forbidden(NOT_A_MEMBER));
    }
    Ok((t, pr))
}

/// A project that the signed-in person may change (a member, or the owner),
/// and that is not archived.
pub async fn member_project(app: &Core, p: &Person, id: &str) -> Result<(String, Project), Fail> {
    let (t, pr) = readable_project(app, p, id).await?;
    writable(&pr)?;
    Ok((t, pr))
}

/// The IDs of the projects that `p` may read (all of them for the owner).
pub async fn readable_ids(app: &Core, p: &Person) -> Result<HashSet<String>, Fail> {
    let t = team(app).await?;
    Ok(app
        .spaces
        .every::<Project>(&t, None)
        .await?
        .into_iter()
        .filter(|pr| pr.readable_by(p))
        .map(|pr| pr.id)
        .collect())
}

/// Whether `p` may see an object of the team space that belongs to
/// `project` (one with no project is for everyone in the team).
pub fn in_readable(project: Option<&str>, ids: &HashSet<String>) -> bool {
    project.is_none_or(|id| ids.contains(id))
}

/// 403 unless `p` may read the project `project` (no project: allowed).
pub async fn may_read(app: &Core, p: &Person, project: Option<&str>) -> Result<(), Fail> {
    if let Some(id) = project
        && !p.owner
    {
        let t = team(app).await?;
        if let Some(pr) = app.spaces.get::<Project>(&t, id).await?
            && !pr.readable_by(p)
        {
            return Err(forbidden(NOT_A_MEMBER));
        }
    }
    Ok(())
}

/// Refuses a write in a thread of an archived project.
pub async fn writable_thread(app: &Core, project: Option<&str>) -> Result<(), Fail> {
    let Some(id) = project else {
        return Ok(());
    };
    let t = team(app).await?;
    if let Some(pr) = app.spaces.get::<Project>(&t, id).await? {
        writable(&pr)?;
    }
    Ok(())
}

/// The owner of the deployment, or the person who made the project.
pub fn admin_of(p: &Person, pr: &Project) -> bool {
    p.owner || pr.admin() == Some(p.id.as_str())
}

pub async fn readable_item(
    app: &Core,
    p: &ether_data::types::Person,
    id: &str,
) -> Result<(String, WorkItem), Fail> {
    let t = team(app).await?;
    let item = app.spaces.get::<WorkItem>(&t, id).await?;
    let item = item.ok_or_else(|| not_found("work item"))?;
    may_read(app, p, Some(&item.project)).await?;
    Ok((t, item))
}

/// Whether the Inbox of `p` shows the item, if they see its space.
pub fn in_inbox(i: &InboxItem, p: &Person, projects: &[Project]) -> bool {
    i.person.as_ref().is_none_or(|x| *x == p.id)
        // A new member does not get their own request.
        && i.asker.as_ref() != Some(&p.id)
        && i.project.as_ref().is_none_or(|id| {
            projects.iter().any(|pr| pr.id == *id && pr.readable_by(p))
        })
}
