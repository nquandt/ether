//! Cards: a write of the Assistant that waits for its person.
//!
//! A card is in the person's own space. It holds the exact write (IDs and
//! texts) and the same in words. The run gets "it waits" at once and never
//! hears more in that call. Only [`decide`] changes the state of a card, and
//! only the API route `POST /cards/{id}` calls it, with the person of the
//! session cookie. The gateway has no way to it: a run can make a card, but
//! not approve one.

use serde_json::{Value, json};

use crate::act;
use crate::call::{done, input};
use crate::registry::{self, Row};
use ether_core::facts::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{CHANGED, Cmd, Obj, insert_cmd};
use ether_data::tool_types::Who;
use ether_data::tool_types::*;
use ether_data::types::*;
use ether_data::util::{key_id, now_ms, sha256_hex};
use ether_http::{Fail, bad, not_found};
use ether_recall::{Actor, Caller, No, Out, no};

/// The most buttons under an answer.
pub const MAX_ACTIONS: usize = 3;

/// The tools that a button can call.
const ACTIONS: &[&str] = &[
    "ether_handover",
    "ether_work_create",
    "ether_work_comment",
    "ether_project_create",
    "ether_project_archive",
];

const WAITS: &str = "This waits for the person. They see a card with the exact text in this thread and in their Inbox. \
     Nothing is done until they approve it. Say in one sentence what waits, and end your message.";

fn card(c: &Caller, person: &Person, row: &Row, plan: act::Plan, id: String) -> ToolCard {
    ToolCard {
        id,
        space: person.space.clone(),
        thread: c.run.thread.clone(),
        run: Some(c.run.id.clone()),
        person: person.id.clone(),
        tool: row.name.into(),
        tool_version: row.version,
        label: None,
        title: plan.title,
        lines: plan.lines,
        action: json!(plan.action),
        state: CardState::Waiting,
        result: None,
        link: None,
        created: now_ms(),
        decided: None,
        version: 0,
        pushed: None,
    }
}

/// Makes the card of a write, once, and says that it waits.
pub async fn wait(app: &Core, c: &Caller, row: &Row, plan: act::Plan, key: &str) -> Out<Value> {
    let card = card(c, c.person()?, row, plan, key_id("card", &[key]));
    if app
        .spaces
        .get::<ToolCard>(&card.space, &card.id)
        .await?
        .is_none()
    {
        app.spaces.insert(&card.space, &card).await?;
    }
    Ok(done(ToolResult::Waiting, WAITS, None))
}

/// The first answer of a write that came again. For a card: what the person
/// decided since.
pub async fn answer_now(app: &Core, c: &Caller, key: &str, first: Value) -> Out<Value> {
    if first["result"] != json!(ToolResult::Waiting) {
        return Ok(first);
    }
    let id = key_id("card", &[key]);
    let Some(card) = app.spaces.get::<ToolCard>(&c.run.space, &id).await? else {
        return Ok(first);
    };
    let text = card.result.unwrap_or_default();
    Ok(match card.state {
        CardState::Approved => done(ToolResult::Ok, text, card.link),
        CardState::Declined => done(ToolResult::Refused, "The person declined it.", None),
        CardState::Failed => {
            let text = format!("The person approved it, but it did not work: {text}");
            done(ToolResult::Error, text, None)
        }
        CardState::Proposed | CardState::Waiting => first,
    })
}

/// The buttons of a quick chat: at most 3 proposed cards of this run. A new
/// call replaces those that the person did not use.
pub async fn propose(app: &Core, c: &Caller, args: &Value) -> Out<Value> {
    let i: ProposeIn = input(args)?;
    if i.actions.is_empty() || i.actions.len() > MAX_ACTIONS {
        return Err(no(format!("propose one to {MAX_ACTIONS} actions")));
    }
    let person = c.person()?;
    let mut cards = Vec::new();
    for (n, a) in i.actions.iter().enumerate() {
        let row = registry::find(&a.tool, Who::Assistant).filter(|r| ACTIONS.contains(&r.name));
        let row = row.ok_or_else(|| {
            no(format!(
                "{} cannot be a button",
                ether_api::file_names::clean(&a.tool)
            ))
        })?;
        let label = ether_api::file_names::clean(&a.label).replace('\n', " ");
        if label.is_empty() || label.chars().count() > 40 {
            return Err(no("a label has 1 to 40 characters"));
        }
        let plan = act::plan(app, c, row.name, &a.input).await?;
        let sha = sha256_hex(&json!(plan.action).to_string());
        let id = key_id("card", &[&c.run.id, "propose", &sha]);
        if cards.iter().any(|x: &ToolCard| x.id == id) {
            continue;
        }
        let mut card = card(c, person, row, plan, id);
        card.state = CardState::Proposed;
        card.label = Some(label);
        // The buttons keep the order of the call.
        card.created += n as u64;
        cards.push(card);
    }
    let old = app
        .spaces
        .every::<ToolCard>(&person.space, Some(&c.run.thread));
    let mut cmds = Vec::new();
    for x in old.await? {
        let mine = x.run.as_deref() == Some(c.run.id.as_str());
        if cards.iter().any(|n| n.id == x.id) {
            cards.retain(|n| n.id != x.id);
        } else if mine && x.state == CardState::Proposed {
            cmds.push(Cmd::Delete {
                kind: ToolCard::KIND.into(),
                id: x.id,
            });
        }
    }
    cmds.extend(cards.iter().map(insert_cmd));
    let effects = Vec::new();
    app.spaces
        .write(&person.space, Cmd::Batch { cmds, effects })
        .await?;
    let text = "The buttons are under your answer. Nothing happens until the person presses one. Do not say that it is done.";
    Ok(done(ToolResult::Ok, text, None))
}

/// The card with which a person hands a quick chat to the agent of a
/// project: the text is the chat itself.
pub async fn from_chat(
    app: &Core,
    p: &Person,
    chat: &Thread,
    pr: &Project,
) -> Result<ToolCard, Fail> {
    let messages = app
        .spaces
        .every::<Message>(&p.space, Some(&chat.id))
        .await?;
    let brief = brief_of(chat, &messages);
    let brief = brief.ok_or_else(|| bad("ask something first: the chat is empty"))?;
    let team = ether_http::projects::team(app).await?;
    let plan = act::handover(app, &team, pr, None, &brief)
        .await
        .map_err(fail)?;
    let id = key_id(
        "card",
        &[
            &chat.id,
            &pr.id,
            &sha256_hex(&json!(plan.action).to_string()),
        ],
    );
    if let Some(made) = app.spaces.get::<ToolCard>(&p.space, &id).await? {
        return Ok(made);
    }
    let card = ToolCard {
        id,
        space: p.space.clone(),
        thread: chat.id.clone(),
        run: None,
        person: p.id.clone(),
        tool: "ether_handover".into(),
        tool_version: 1,
        label: None,
        title: plan.title,
        lines: plan.lines,
        action: json!(plan.action),
        state: CardState::Proposed,
        result: None,
        link: None,
        created: now_ms(),
        decided: None,
        version: 0,
        pushed: None,
    };
    app.spaces.insert(&p.space, &card).await?;
    Ok(card)
}

/// The chat as a brief: the page, then who said what. A long chat loses its
/// start, never its end.
fn brief_of(chat: &Thread, messages: &[Message]) -> Option<String> {
    const MOST: usize = 18_000;
    let mut parts = Vec::new();
    let mut size = 0;
    let said = messages.iter().filter(|m| m.author != AuthorKind::System);
    for m in said.rev() {
        let text = ether_api::file_names::clean(&m.body);
        let who = match m.author {
            AuthorKind::Person => m.author_name.as_str(),
            _ => "Assistant",
        };
        let mut part = format!("**{who}:** {text}");
        let n = part.chars().count();
        if size + n > MOST {
            if parts.is_empty() {
                part = part.chars().take(MOST).collect();
                parts.push(part);
            }
            parts.push("(The start of the chat is not here.)".into());
            break;
        }
        size += n;
        parts.push(part);
    }
    if parts.is_empty() {
        return None;
    }
    parts.reverse();
    let mut s =
        String::from("This is a chat with the findings so far. Do the work that it asks for.\n\n");
    if let Some(page) = &chat.context {
        s.push_str(&format!("Asked from: {page}\n\n"));
    }
    s.push_str(&parts.join("\n\n"));
    Some(s)
}

fn fail(e: No) -> Fail {
    match e {
        No::Unknown => not_found("tool"),
        No::Refused(w) => bad(w),
        No::Error(w) => SpaceError::Unavailable(w).into(),
    }
}

/// Changes a card if nobody changed it since `card` was read. None: somebody
/// did.
async fn change(app: &Core, card: &ToolCard, patch: Value) -> Res<Option<ToolCard>> {
    let cmd = Cmd::Edit {
        kind: ToolCard::KIND.into(),
        id: card.id.clone(),
        patch,
        version: Some(card.version),
    };
    match app.spaces.write(&card.space, cmd).await {
        Ok(v) => serde_json::from_value(v)
            .map(Some)
            .map_err(|e| SpaceError::Unavailable(e.to_string())),
        Err(SpaceError::Refused(w)) if w.contains(CHANGED) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The answer of `person` to a card. `person` comes from a session cookie:
/// this is the only way to approve. Approve does the write with the rights
/// that the person has now. A second answer changes nothing.
pub async fn decide(
    app: &Core,
    person: &Person,
    id: &str,
    approve: bool,
) -> Result<ToolCard, Fail> {
    // The card of another person is not in this space.
    let card = app.spaces.get::<ToolCard>(&person.space, id).await?;
    let card = card
        .filter(|c| c.person == person.id)
        .ok_or_else(|| not_found("card"))?;
    match (card.state, approve) {
        (CardState::Declined, false) => return Ok(card),
        (CardState::Declined, true) => return Err(bad("you declined this card already")),
        (CardState::Approved, true) if card.result.is_some() => return Ok(card),
        (CardState::Approved, false) => return Err(bad("you approved this card already")),
        // Approved with no result: the node stopped between the two. The
        // write has a key, so it is safe to do it again.
        _ => {}
    }
    let state = match approve {
        true => CardState::Approved,
        false => CardState::Declined,
    };
    let patch = json!({"state": state, "decided": now_ms(), "result": null});
    let Some(card) = change(app, &card, patch).await? else {
        // Another tab or device answered it just now.
        let now = app.spaces.get::<ToolCard>(&person.space, id).await?;
        return now.ok_or_else(|| not_found("card"));
    };
    if !approve {
        // Only a card that a run waits for is worth a line in the thread.
        if card.label.is_none() && card.run.is_some() {
            let text = format!("You declined: {}", card.title);
            let line = key_id("msg", &[&card.id, "declined"]);
            app.system_message_once(&card.space, &card.thread, &line, &text)
                .await?;
        }
        return Ok(card);
    }
    let action: act::Action = serde_json::from_value(card.action.clone())
        .map_err(|_| bad("a newer version of Ether made this card: update this computer first"))?;
    let from_thread =
        matches!(&action, act::Action::Handover { .. }).then_some(card.thread.as_str());
    let did = act::run(
        app,
        &Actor::Person(person.clone()),
        &action,
        &card.id,
        from_thread,
    )
    .await;
    let patch = match &did {
        Ok(d) => json!({"result": d.text, "link": d.link}),
        Err(e) => {
            let why = match e {
                No::Unknown => "Ether does not know this tool".to_string(),
                No::Refused(w) | No::Error(w) => w.clone(),
            };
            json!({"state": CardState::Failed, "result": why})
        }
    };
    let after = change(app, &card, patch).await?;
    if let Ok(d) = &did {
        act::say(app, &card.space, &card.thread, &card.id, d)
            .await
            .map_err(fail)?;
    }
    match after {
        Some(c) => Ok(c),
        None => {
            let now = app.spaces.get::<ToolCard>(&person.space, id).await?;
            now.ok_or_else(|| not_found("card"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(author: AuthorKind, name: &str, body: &str) -> Message {
        Message {
            id: "m".into(),
            thread: "th".into(),
            author,
            author_id: "x".into(),
            author_name: name.into(),
            body: body.into(),
            from: None,
            client_id: None,
            created: 1,
            tools: Vec::new(),
        }
    }

    fn chat() -> Thread {
        serde_json::from_value(json!({
            "id": "th", "space": "me-a", "project": null, "repos": [], "title": "t",
            "created_by": "p", "worker": "Assistant", "state": "idle", "run": null,
            "work_item": null, "prs": [], "created": 1, "updated": 1, "quick": true,
            "context": "Billing · Work board"
        }))
        .unwrap()
    }

    #[test]
    fn the_brief_is_the_chat() {
        let m = [
            said(AuthorKind::Person, "Ana", "Why is it red?"),
            said(AuthorKind::System, "Ether", "Something"),
            said(AuthorKind::Agent, "Assistant", "A test fails."),
        ];
        let b = brief_of(&chat(), &m).unwrap();
        assert!(b.contains("Asked from: Billing · Work board"));
        assert!(b.ends_with("**Ana:** Why is it red?\n\n**Assistant:** A test fails."));
        assert!(!b.contains("Something"));
        assert_eq!(brief_of(&chat(), &m[1..2]), None);
    }

    #[test]
    fn a_long_chat_keeps_its_end() {
        let m = [
            said(AuthorKind::Person, "Ana", "first"),
            said(AuthorKind::Agent, "Assistant", &"x".repeat(17_000)),
            said(AuthorKind::Person, "Ana", &"y".repeat(5_000)),
        ];
        let b = brief_of(&chat(), &m).unwrap();
        assert!(b.contains("(The start of the chat is not here.)"));
        assert!(!b.contains("first") && b.ends_with("yyy"));
        let one = [said(AuthorKind::Person, "Ana", &"z".repeat(30_000))];
        assert!(brief_of(&chat(), &one).unwrap().chars().count() < 20_000);
    }
}
