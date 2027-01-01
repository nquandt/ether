//! A request to join a project, once it is there: its answer, and its end. A
//! member answers it in the Inbox; it also ends when a member adds the person
//! in the settings of the project, and when the person is removed.

use serde_json::json;

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, InboxItem, InboxKind, Person, Project};
use ether_data::util::now_ms;
use ether_http::{Fail, bad, not_found, save_edit};

/// The answers to a request.
pub const ADD: &str = "Add to the project";
pub const DECLINE: &str = "Decline";

/// The ID of the request: there is one for each person and project.
pub fn request_id(project: &str, person: &str) -> String {
    format!("join-{project}-{person}")
}

/// An Inbox item of a project about joining it.
pub fn join_item(id: String, space: &str, project: &str, now: u64) -> InboxItem {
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
        resolved_by_pr: None,
    }
}

/// Does what a member answered to a request: adds the person, or not. A
/// dismissed request is declined. The caller checked that the member may
/// change the project, and closes the item after this.
pub async fn answered(app: &Core, item: &InboxItem, answer: Option<&str>) -> Result<(), Fail> {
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
        ..join_item(format!("joined-{project}-{asker}"), t, project, now)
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
pub async fn close(app: &Core, team: &str, project: &str, person: &str, added: bool) -> Res<()> {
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
