//! Whether a notice is still news when it is due, and what it says.
//!
//! What ends a turn, or asks a question, writes a [`Notice`] in the same write.
//! The leader looks at it [`crate::DELAY_MS`] later ([`look`]), sends it if it is
//! still news, and deletes it. So it goes out one time, also after a restart or
//! with a new leader, and no tick reads the runs or the messages of a whole
//! space.

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::model::Query;
use ether_data::notice::{About, Notice};
use ether_data::tool_types::ToolCard;
use ether_data::types::{
    AuthorKind, InboxKind, LocalSession, Message, Person, Project, Run, RunState, Thread,
};
use ether_http::projects::in_inbox;

use crate::Notifications;
use crate::sender::newest;

/// A terminal without a sign of life for this long is lost, as the web app
/// shows it (web/src/lib/local.ts).
const LOST_MS: u64 = 3 * 60 * 1000;

/// What to do with a notice now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fate {
    Send {
        title: String,
        body: String,
    },
    /// It is no news any more.
    Drop,
    /// Not now. A write in the space changes that.
    Hold,
}

/// Looks at a notice when it is due. `person` is the one that it is for, and
/// sees the space.
pub(crate) async fn look(
    state: &Notifications,
    space: &str,
    n: &Notice,
    person: &Person,
    projects: &[Project],
    now: u64,
) -> Res<Fate> {
    let app = &*state.core;
    let Some(t) = app.spaces.get::<Thread>(space, &n.thread).await? else {
        return Ok(Fate::Drop);
    };
    let reads = |id: &String| {
        projects
            .iter()
            .any(|p| p.id == *id && p.readable_by(person))
    };
    if !t.project.as_ref().is_none_or(reads) {
        return Ok(Fate::Drop);
    }
    let run = match &n.about {
        About::Asks { question } => return Ok(asks(&t, question, now)),
        About::Quiet { run, call } => {
            let r = match t.run.as_ref() == Some(run) {
                true => app.spaces.get::<Run>(space, run).await?,
                false => None,
            };
            return Ok(still_quiet(&t, r, call, now));
        }
        About::Finished { run } => run,
    };
    let over = match (run, &t.local) {
        (Some(run), _) => ended(state, space, n, &t, run, person, projects).await?,
        (None, Some(l)) => match quiet(l) {
            true => None,
            false => Some(Fate::Drop),
        },
        (None, None) => Some(Fate::Drop),
    };
    if let Some(f) = over {
        return Ok(f);
    }
    if wrote_since(app, space, n).await? {
        return Ok(Fate::Drop);
    }
    let said = newest_messages(app, space, &n.thread).await?;
    if run.is_none() {
        // All turns of a local session have one run: only the cards of this
        // turn count.
        let from = said.iter().find(|m| m.author == AuthorKind::Person);
        let from = from.map_or(0, |m| m.created);
        let cards = app.spaces.every::<ToolCard>(space, Some(&t.id)).await?;
        if cards
            .iter()
            .any(|c| c.run == t.run && c.created >= from && asks_at_end(c, n))
        {
            return Ok(Fate::Drop);
        }
    }
    Ok(Fate::Send {
        title: t.title,
        body: last_words(&said).unwrap_or_else(|| "The agent finished.".into()),
    })
}

/// The question goes out while it is open in a terminal that is there. Also
/// when the session takes nothing from the web app: the agent waits.
fn asks(t: &Thread, question: &str, now: u64) -> Fate {
    let Some(l) = t.local.as_ref().filter(|l| l.open) else {
        return Fate::Drop;
    };
    let Some(q) = l.question.as_ref().filter(|q| q.id == question) else {
        return Fate::Drop;
    };
    if now > l.seen + LOST_MS {
        // The terminal writes when it is back.
        return Fate::Hold;
    }
    Fate::Send {
        title: format!("Asks you · {}", t.title),
        body: q.text.clone(),
    }
}

/// The command goes out while it still runs with no output.
fn still_quiet(t: &Thread, run: Option<Run>, call: &str, now: u64) -> Fate {
    let run = run.filter(|r| r.state == RunState::Running && !r.stop_requested);
    let Some(q) = run.and_then(|r| r.quiet).filter(|q| q.call == call) else {
        return Fate::Drop;
    };
    Fate::Send {
        title: format!("Still runs · {}", t.title),
        body: format!(
            "No output for {} minutes: {}",
            now.saturating_sub(q.since) / 60_000,
            q.command
        ),
    }
}

/// The local session waits for the next message of its person.
fn quiet(l: &LocalSession) -> bool {
    l.open && !l.working && l.question.is_none()
}

/// Why the end of the run `id` is no news now, if that is so.
async fn ended(
    state: &Notifications,
    space: &str,
    n: &Notice,
    t: &Thread,
    id: &str,
    person: &Person,
    projects: &[Project],
) -> Res<Option<Fate>> {
    let app = &*state.core;
    if t.run.as_deref() != Some(id) {
        return Ok(Some(Fate::Drop));
    }
    let run = app.spaces.get::<Run>(space, id).await?;
    if !run.is_some_and(|r| r.state == RunState::Done && !r.stop_requested) {
        return Ok(Some(Fate::Drop));
    }
    // One notification, not two: a card or an Inbox item of the run that was
    // open at the end, or came after it, tells the person already.
    let cards = app.spaces.every::<ToolCard>(space, Some(&t.id)).await?;
    if cards
        .iter()
        .any(|c| c.run.as_deref() == Some(id) && asks_at_end(c, n))
    {
        return Ok(Some(Fate::Drop));
    }
    // Before the Inbox: the item of a PR comes with the write that ends this.
    let ships = state.inbox.pr_comes(space, id, &person.id).await?;
    let items = newest(app, space).await?;
    if items.iter().any(|i| {
        i.run.as_deref() == Some(id)
            && i.kind != InboxKind::Budget
            && open_at(i.resolved, n.at)
            && in_inbox(i, person, projects)
    }) {
        return Ok(Some(Fate::Drop));
    }
    Ok(ships.then_some(Fate::Hold))
}

/// Whether something that ended at `done`, if it did, was open at `at`.
fn open_at(done: Option<u64>, at: u64) -> bool {
    done.is_none_or(|d| d >= at)
}

/// Whether the card still asked the person at the end of the turn.
fn asks_at_end(c: &ToolCard, n: &Notice) -> bool {
    c.run.is_some() && c.person == n.person && open_at(c.decided, n.at)
}

/// Whether the person wrote in the thread after the notice.
async fn wrote_since(app: &Core, space: &str, n: &Notice) -> Res<bool> {
    let q = Query::List {
        kind: "message".into(),
        parent: Some(n.thread.clone()),
        after: Some(n.at as i64),
        after_id: None,
        limit: Some(50),
        desc: false,
    };
    let list = app.spaces.every_q::<Message>(space, q).await?;
    Ok(list
        .iter()
        .any(|m| m.author == AuthorKind::Person && m.author_id == n.person))
}

async fn newest_messages(app: &Core, space: &str, thread: &str) -> Res<Vec<Message>> {
    let q = Query::List {
        kind: "message".into(),
        parent: Some(thread.into()),
        after: None,
        after_id: None,
        limit: Some(20),
        desc: true,
    };
    app.spaces.first_q(space, q).await
}

/// The first line of the agent's last message since a person wrote.
fn last_words(newest_first: &[Message]) -> Option<String> {
    newest_first
        .iter()
        .take_while(|m| m.author != AuthorKind::Person)
        .filter(|m| m.author == AuthorKind::Agent)
        .find_map(|m| first_line(&m.body))
}

/// The first line with words in a Markdown text, without the Markdown signs.
fn first_line(text: &str) -> Option<String> {
    text.lines().map(plain).find(|l| {
        // Not a rule, the end of a code block or the line of a table head.
        l.chars().any(char::is_alphanumeric)
    })
}

/// One line of Markdown as plain text.
fn plain(line: &str) -> String {
    let mut l = line.trim();
    if l.starts_with("```") || l.starts_with("~~~") {
        return String::new();
    }
    // Quotes, headings and list signs, also one in the other.
    loop {
        let digits = l.len() - l.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let rest = l
            .strip_prefix('>')
            .or_else(|| {
                let r = l.trim_start_matches('#');
                (r.len() < l.len() && r.starts_with(' ')).then_some(r)
            })
            .or_else(|| ["- ", "* ", "+ "].iter().find_map(|s| l.strip_prefix(s)))
            .or_else(|| {
                ["[ ] ", "[x] ", "[X] "]
                    .iter()
                    .find_map(|s| l.strip_prefix(s))
            })
            .or_else(|| {
                (1..4)
                    .contains(&digits)
                    .then(|| l[digits..].strip_prefix(". "))
                    .flatten()
            });
        match rest {
            Some(r) => l = r.trim_start(),
            None => break,
        }
    }
    inline(l.trim_matches('|').trim())
}

/// Text without the signs for bold, italic, code and links.
fn inline(l: &str) -> String {
    let c: Vec<char> = l.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            // What is in code stays as it is.
            '`' => {
                let ticks = c[i..].iter().take_while(|x| **x == '`').count();
                let from = i + ticks;
                let end = (from..c.len())
                    .find(|e| c[*e..].iter().take_while(|x| **x == '`').count() == ticks);
                match end {
                    Some(e) => {
                        out.extend(&c[from..e]);
                        i = e + ticks;
                    }
                    None => i = from,
                }
            }
            '\\' if c.get(i + 1).is_some_and(char::is_ascii_punctuation) => {
                out.push(c[i + 1]);
                i += 2;
            }
            '!' if c.get(i + 1) == Some(&'[') && link(&c[i + 1..]).is_some() => i += 1,
            '[' => match link(&c[i..]) {
                Some((name, len)) => {
                    out.push_str(&inline(&name));
                    i += len;
                }
                None => {
                    out.push('[');
                    i += 1;
                }
            },
            s @ ('*' | '_' | '~') => {
                let n = c[i..].iter().take_while(|x| **x == s).count();
                let before = i.checked_sub(1).map(|b| c[b]);
                let after = c.get(i + n);
                // `2 * 3`, `some_name` and `~5` are no signs.
                let sign = match s {
                    '*' => {
                        before.is_some_and(|x| !x.is_whitespace())
                            || after.is_some_and(|x| !x.is_whitespace())
                    }
                    '_' => {
                        !(before.is_some_and(char::is_alphanumeric)
                            && after.is_some_and(|x| x.is_alphanumeric()))
                    }
                    _ => n == 2,
                };
                if !sign {
                    out.extend(std::iter::repeat_n(s, n));
                }
                i += n;
            }
            x => {
                out.push(x);
                i += 1;
            }
        }
    }
    out.trim().into()
}

/// The name of the link `[name](address)` at the start of `c`, and how long
/// all of it is.
fn link(c: &[char]) -> Option<(String, usize)> {
    let end = |from: usize, open: char, close: char| {
        let mut depth = 0;
        for (i, x) in c.iter().enumerate().skip(from) {
            if *x == open {
                depth += 1;
            } else if *x == close {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
        }
        None
    };
    let name = end(0, '[', ']')?;
    if c.get(name + 1) != Some(&'(') {
        return None;
    }
    let to = end(name + 1, '(', ')')?;
    Some((c[1..name].iter().collect(), to + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_line_is_plain() {
        for (text, line) in [
            ("Done.\nMore.", "Done."),
            ("\n\n## The **fix** is in\n\ntext", "The fix is in"),
            ("---\n> - [x] `cargo test` passes", "cargo test passes"),
            (
                "1. See [the *PR*](https://x.test/a_(b)) now",
                "See the PR now",
            ),
            ("![a picture](p.png)", "a picture"),
            ("```rust\nlet a_b = 2 * 3;\n```", "let a_b = 2 * 3;"),
            (
                "Call `a__b(*x)` in some_file_name.rs",
                "Call a__b(*x) in some_file_name.rs",
            ),
            ("_Ready_, ~~not~~ __all__ of ~5", "Ready, not all of ~5"),
            ("| Name | Size |\n|---|---|", "Name | Size"),
            ("#5 is \\*open\\* [now]", "#5 is *open* [now]"),
            ("An open ` and [a", "An open  and [a"),
            ("2026. That is the year", "2026. That is the year"),
        ] {
            assert_eq!(first_line(text).as_deref(), Some(line), "{text}");
        }
        assert_eq!(first_line("***\n\n```\n```\n"), None);
    }
}
