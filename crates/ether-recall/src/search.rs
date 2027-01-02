//! Recall: a full-text index inside each space file, and a search that fans
//! out over the spaces that a person can read now.
//!
//! - The index is an SQLite FTS5 table (`recall`) with a map table
//!   (`recall_map`) from each object part to its row. Triggers on `obj` keep
//!   it in step with every write, so it is part of the space file, of its
//!   snapshots and of every restore. [`migrate`] builds it for a space file
//!   that has none yet (it runs when the space opens).
//! - What is indexed: messages, thread titles and details, the PR title of a
//!   thread, the plan of a run, the questions and answers of a run (decisions),
//!   and work items.
//! - [`search`] asks the leader of each space that the person reads now: their
//!   own space, and the team space limited to the projects that they are a
//!   member of (archived projects included). There is no central copy.
//!
//! See `docs/decisions.md`, "Recall across projects (2026-12-20)".

use serde::Serialize;
use utoipa::ToSchema;

use ether_core::facts::Core;
use ether_core::spaces::SpaceError;
use ether_data::model::Query;
use ether_data::types::{Person, Project};

use ether_data::recall::*;
use ether_http::{Fail, bad, forbidden};

// ---- The search across spaces ----

/// A search, as the API and the Assistant's tool give it.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    pub q: Option<String>,
    /// A thread must have every tag; matching ignores case and surrounding spaces.
    pub tags: Vec<String>,
    /// From this time (ms), included.
    pub from: Option<u64>,
    /// Up to this time (ms), not included.
    pub to: Option<u64>,
    /// One space: the person's own space, the team space, or a project ID.
    pub space: Option<String>,
    pub kinds: Vec<Kind>,
    pub limit: Option<usize>,
}

/// A piece of a snippet: matched words are `hit`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct Part {
    pub text: String,
    pub hit: bool,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct Hit {
    pub kind: Kind,
    /// The space of the thread: open it at `/s/{space}/threads/{thread}`.
    pub space: String,
    /// The ID of what matched: a message, thread, run, step or work item.
    pub id: String,
    pub thread: Option<String>,
    pub thread_title: Option<String>,
    /// The thread is a subagent's: the thread that it worked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<ether_data::types::ParentThread>,
    pub project: Option<String>,
    pub project_name: Option<String>,
    /// The project is archived (read-only).
    pub archived: bool,
    /// When it was written (ms).
    pub at: u64,
    /// Who wrote it, for a message or a plan.
    pub who: Option<String>,
    /// The snippet as text, with `**` around the matched words.
    pub snippet: String,
    pub parts: Vec<Part>,
    /// The web app's path of the thread (or the work item's project).
    pub link: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    /// Spaces that no node could answer for now: their results are missing.
    pub missing: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum RecallError {
    #[error("{0}")]
    Bad(String),
    #[error("{0}")]
    Forbidden(String),
    #[error(transparent)]
    Space(#[from] SpaceError),
}

impl From<RecallError> for Fail {
    fn from(e: RecallError) -> Self {
        match e {
            RecallError::Bad(w) => bad(w),
            RecallError::Forbidden(w) => forbidden(w),
            RecallError::Space(e) => e.into(),
        }
    }
}

/// The most hits that one search returns.
pub const MAX_HITS: usize = 50;
pub const DEFAULT_HITS: usize = 20;

/// Splits a snippet with \u{2} and \u{3} marks into parts.
pub fn parts_of(snippet: &str) -> Vec<Part> {
    let mut out: Vec<Part> = Vec::new();
    let mut cur = String::new();
    let mut hit = false;
    for c in snippet.chars() {
        match c {
            '\u{2}' | '\u{3}' => {
                if !cur.is_empty() {
                    out.push(Part {
                        text: std::mem::take(&mut cur),
                        hit,
                    });
                }
                hit = c == '\u{2}';
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(Part { text: cur, hit });
    }
    out
}

fn plain(parts: &[Part]) -> String {
    parts
        .iter()
        .map(|p| {
            if p.hit {
                format!("**{}**", p.text)
            } else {
                p.text.clone()
            }
        })
        .collect()
}

/// What a search or a read may reach: a person's own space and the projects
/// that they read now, or the one project of an agent's run.
#[derive(Clone, Debug)]
pub struct Reach {
    /// The person's own space; None for the run of a project.
    pub own: Option<String>,
    pub projects: Vec<Project>,
}

impl Reach {
    /// All that `person` reads now, archived projects included.
    pub async fn of(app: &Core, person: &Person) -> Result<Reach, SpaceError> {
        let projects = match app.deployment().await? {
            Some(d) => app
                .spaces
                .every::<Project>(&d.team_space, None)
                .await?
                .into_iter()
                .filter(|p| p.readable_by(person))
                .collect(),
            None => Vec::new(),
        };
        Ok(Reach {
            own: Some(person.space.clone()),
            projects,
        })
    }
}

/// Searches every space that `person` reads now: their own space, and in
/// the team space the projects that they are a member of, archived ones
/// included. A person who left a project finds nothing of it.
pub async fn search(app: &Core, person: &Person, f: &Filter) -> Result<SearchResult, RecallError> {
    search_in(app, &Reach::of(app, person).await?, f).await
}

/// [`search`] within `reach`, and nothing else.
pub async fn search_in(app: &Core, reach: &Reach, f: &Filter) -> Result<SearchResult, RecallError> {
    let expr = match f.q.as_deref().and_then(match_expr) {
        Some(expr) => Some(expr),
        None if !f.tags.is_empty() => None,
        None => {
            return Err(RecallError::Bad(
                "type a word or choose a tag to search".into(),
            ));
        }
    };
    if f.tags.len() > 20
        || f.tags
            .iter()
            .any(|tag| tag.trim().is_empty() || tag.trim().chars().count() > 40)
    {
        return Err(RecallError::Bad(
            "each search tag must have 1 to 40 characters".into(),
        ));
    }
    if let (Some(a), Some(b)) = (f.from, f.to)
        && a >= b
    {
        return Err(RecallError::Bad("`from` must be before `to`".into()));
    }
    let limit = f.limit.unwrap_or(DEFAULT_HITS).clamp(1, MAX_HITS);
    let team = app.deployment().await?.map(|d| d.team_space);
    let mine = &reach.projects;
    let own = reach.own.as_deref();
    // (space, the projects to keep there; None keeps all)
    let mut plan: Vec<(String, Option<Vec<String>>)> = Vec::new();
    let all_mine = || mine.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
    match f.space.as_deref().filter(|s| !s.is_empty()) {
        None => {
            if let Some(own) = own {
                plan.push((own.to_string(), None));
            }
            if let Some(t) = &team {
                plan.push((t.clone(), Some(all_mine())));
            }
        }
        Some(s) if Some(s) == own => plan.push((s.to_string(), None)),
        Some(s) if team.as_deref() == Some(s) => plan.push((s.to_string(), Some(all_mine()))),
        Some(s) => {
            if !mine.iter().any(|p| p.id == s) {
                return Err(RecallError::Forbidden(
                    "you can search only your own space and the projects you are a member of"
                        .into(),
                ));
            }
            if let Some(t) = &team {
                plan.push((t.clone(), Some(vec![s.to_string()])));
            }
        }
    }
    let kinds: Option<Vec<String>> = if f.kinds.is_empty() {
        None
    } else {
        Some(f.kinds.iter().map(|k| k.as_str().to_string()).collect())
    };
    let mut rows: Vec<(String, Row)> = Vec::new();
    let mut missing = Vec::new();
    for (space, projects) in plan {
        // A member of no project reads nothing of the team space.
        if projects.as_ref().is_some_and(|p| p.is_empty()) {
            continue;
        }
        let q = Query::Search {
            expr: expr.clone(),
            from: f.from,
            to: f.to,
            kinds: kinds.clone(),
            projects: projects.clone(),
            tags: f.tags.iter().map(|tag| tag.trim().to_string()).collect(),
            limit: limit as i64,
        };
        match app.spaces.first_q::<Row>(&space, q).await {
            Ok(found) => rows.extend(found.into_iter().map(|r| (space.clone(), r))),
            Err(SpaceError::Unavailable(_)) => missing.push(space),
            Err(e) => return Err(e.into()),
        }
    }
    // The leader filters too; this keeps the rule in one more place.
    rows.retain(|(space, r)| {
        Some(space.as_str()) != team.as_deref()
            || r.project
                .as_ref()
                .is_some_and(|p| mine.iter().any(|m| &m.id == p))
    });
    rows.sort_by(|a, b| {
        a.1.score
            .total_cmp(&b.1.score)
            .then(b.1.at.cmp(&a.1.at))
            .then(a.1.id.cmp(&b.1.id))
    });
    rows.truncate(limit);
    let hits = rows
        .into_iter()
        .map(|(space, r)| {
            let project = r
                .project
                .as_ref()
                .and_then(|id| mine.iter().find(|p| &p.id == id));
            let parts = parts_of(&r.snippet);
            let link = match (&r.thread, &project) {
                (Some(t), _) => Some(format!("/threads/{space}/{t}")),
                (None, Some(p)) => Some(format!("/projects/{}/work", p.id)),
                _ => None,
            };
            Hit {
                kind: Kind::parse(&r.kind).unwrap_or(Kind::Message),
                space,
                id: r.id,
                thread: r.thread,
                thread_title: r.thread_title,
                parent: None,
                project: r.project.clone(),
                project_name: project.map(|p| p.name.clone()),
                archived: project.is_some_and(|p| p.archived.is_some()),
                at: r.at,
                who: r.who,
                snippet: plain(&parts),
                parts,
                link,
            }
        })
        .collect();
    let mut hits: Vec<Hit> = hits;
    let mut parents = std::collections::HashMap::new();
    for h in &mut hits {
        let Some(t) = &h.thread else { continue };
        let at = (h.space.clone(), t.clone());
        if !parents.contains_key(&at) {
            let of = match app
                .spaces
                .get::<ether_data::types::Thread>(&at.0, &at.1)
                .await
            {
                Ok(Some(t)) => ether_core::work::parent_of(app, &t).await.ok().flatten(),
                _ => None,
            };
            parents.insert(at.clone(), of);
        }
        h.parent = parents[&at].clone();
    }
    Ok(SearchResult { hits, missing })
}

/// A date as `YYYY-MM-DD` (UTC).
pub fn day_of(ms: u64) -> String {
    let t = time::OffsetDateTime::from_unix_timestamp((ms / 1000) as i64)
        .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    let fmt = time::macros::format_description!("[year]-[month]-[day]");
    t.format(&fmt).unwrap_or_default()
}

/// The hits as text, for the Assistant's tool.
pub fn as_text(r: &SearchResult) -> String {
    let mut s = String::new();
    if r.hits.is_empty() {
        s.push_str("Nothing found.\n");
    }
    for (i, h) in r.hits.iter().enumerate() {
        let place = match (&h.project_name, h.archived) {
            (Some(p), true) => format!("project {p} (archived)"),
            (Some(p), false) => format!("project {p}"),
            (None, _) => "own space".to_string(),
        };
        let of = h.parent.as_ref().map(|p| {
            let title = &p.title;
            format!(" (a subagent of thread \"{title}\", {})", p.id)
        });
        s.push_str(&format!(
            "{}. [{}] {} · {} · thread \"{}\"{}\n   space={} thread={}{}\n   {}\n",
            i + 1,
            h.kind.as_str(),
            day_of(h.at),
            place,
            h.thread_title.as_deref().unwrap_or("-"),
            of.unwrap_or_default(),
            h.space,
            h.thread.as_deref().unwrap_or("-"),
            h.project
                .as_ref()
                .map(|p| format!(" project={p}"))
                .unwrap_or_default(),
            h.snippet.replace('\n', " "),
        ));
    }
    if !r.missing.is_empty() {
        s.push_str(&format!(
            "\nNothing could answer for these spaces now, so their results are missing: {}\n",
            r.missing.join(", ")
        ));
    }
    s
}

/// The text of one thread for the Assistant: its title, project, PR, plan,
/// decisions and messages. The same rule as [`search`]: the person's own
/// space, or a thread of a project that they are a member of now.
pub async fn read_thread(
    app: &Core,
    person: &Person,
    space: &str,
    id: &str,
) -> Result<String, String> {
    let reach = Reach::of(app, person).await.map_err(|e| e.to_string())?;
    read_thread_in(app, &reach, space, id).await
}

/// [`read_thread`] within `reach`, and nothing else.
pub async fn read_thread_in(
    app: &Core,
    reach: &Reach,
    space: &str,
    id: &str,
) -> Result<String, String> {
    use ether_data::types::{Message, Run, Step, StepKind, Thread};
    let team = app
        .deployment()
        .await
        .map_err(|e| e.to_string())?
        .map(|d| d.team_space);
    let own = reach.own.as_deref() == Some(space);
    if !own && team.as_deref() != Some(space) {
        return Err("you can read only your own space and your projects".into());
    }
    let thread = app
        .spaces
        .get::<Thread>(space, id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("no such thread")?;
    let mut project: Option<&Project> = None;
    if !own {
        let pid = thread.project.as_deref().ok_or("no such thread")?;
        let pr = reach
            .projects
            .iter()
            .find(|p| p.id == pid)
            .ok_or("you are not a member of this thread's project")?;
        project = Some(pr);
    }
    let mut s = format!("# {}\n", thread.title);
    s.push_str(&format!(
        "Started {} by {}",
        day_of(thread.created),
        thread.worker
    ));
    if let Some(p) = project {
        s.push_str(&format!(
            " · project {}{}",
            p.name,
            if p.archived.is_some() {
                " (archived)"
            } else {
                ""
            }
        ));
    }
    s.push('\n');
    for pr in &thread.prs {
        let of = match thread.prs.len() {
            1 => String::new(),
            _ => format!(" in {}", pr.repo),
        };
        s.push_str(&format!(
            "PR #{}{of} {} ({})\n",
            pr.number, pr.title, pr.state
        ));
    }
    if let Some(r) = &thread.run
        && let Some(run) = app
            .spaces
            .get::<Run>(space, r)
            .await
            .map_err(|e| e.to_string())?
    {
        if !run.plan.is_empty() {
            s.push_str("\n## Plan\n");
            for p in &run.plan {
                let mark = if p.state == "done" { "x" } else { " " };
                s.push_str(&format!("- [{mark}] {}\n", p.text));
            }
        }
        let steps = app
            .spaces
            .every::<Step>(space, Some(r))
            .await
            .map_err(|e| e.to_string())?;
        let decisions: Vec<&Step> = steps
            .iter()
            .filter(|st| matches!(st.kind, StepKind::Question | StepKind::Answer))
            .collect();
        if !decisions.is_empty() {
            s.push_str("\n## Questions and answers\n");
            for st in decisions {
                s.push_str(&format!("- {} {}\n", day_of(st.created), st.title));
            }
        }
    }
    let msgs = app
        .spaces
        .every::<Message>(space, Some(id))
        .await
        .map_err(|e| e.to_string())?;
    s.push_str("\n## Messages\n");
    for m in msgs {
        s.push_str(&format!(
            "\n[{}] {}:\n{}\n",
            day_of(m.created),
            m.author_name,
            m.body
        ));
    }
    Ok(s)
}

/// A date or a time for `from` and `to`: ms since 1970, or `YYYY-MM-DD`
/// (UTC). As `to`, a date means the end of that day.
pub fn parse_time(s: &str, end: bool) -> Result<u64, String> {
    let s = s.trim();
    if let Ok(ms) = s.parse::<u64>() {
        return Ok(ms);
    }
    let fmt = time::macros::format_description!("[year]-[month]-[day]");
    let d = time::Date::parse(s, &fmt)
        .map_err(|_| format!("`{s}` is not a date: use YYYY-MM-DD or ms since 1970"))?;
    let d = if end { d.next_day().unwrap_or(d) } else { d };
    let secs = d.midnight().assume_utc().unix_timestamp();
    Ok((secs.max(0) as u64) * 1000)
}

/// The kinds of a `kind=` value: names split by commas.
pub fn parse_kinds(s: &str) -> Result<Vec<Kind>, String> {
    s.split(',')
        .filter(|k| !k.trim().is_empty())
        .map(|k| {
            Kind::parse(k).ok_or_else(|| {
                format!(
                    "unknown kind `{}`: use message, thread, decision, plan, work_item or pr",
                    k.trim()
                )
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippets_split_into_parts() {
        let p = parts_of("the \u{2}roof\u{3} and \u{2}tiles\u{3}");
        assert_eq!(
            p,
            vec![
                Part {
                    text: "the ".into(),
                    hit: false
                },
                Part {
                    text: "roof".into(),
                    hit: true
                },
                Part {
                    text: " and ".into(),
                    hit: false
                },
                Part {
                    text: "tiles".into(),
                    hit: true
                },
            ]
        );
        assert_eq!(plain(&p), "the **roof** and **tiles**");
    }

    #[test]
    fn times_and_kinds_parse() {
        assert_eq!(
            parse_time("1700000000000", false).unwrap(),
            1_700_000_000_000
        );
        assert_eq!(parse_time("2026-01-01", false).unwrap(), 1_767_225_600_000);
        assert_eq!(parse_time("2026-01-01", true).unwrap(), 1_767_312_000_000);
        assert!(parse_time("last year", false).is_err());
        assert_eq!(
            parse_kinds("message,pr").unwrap(),
            [Kind::Message, Kind::Pr]
        );
        assert!(parse_kinds("cost").is_err());
        assert!(parse_kinds("").unwrap().is_empty());
    }
}
