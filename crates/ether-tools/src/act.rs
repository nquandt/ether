//! The writes: what a call asks for ([`plan`]), and doing it ([`run`]).
//!
//! `plan` reads the input, finds the objects that it names and puts it in
//! words; it writes nothing. `run` does it, with the permission check of the
//! API route as it is at that moment. Each object that `run` makes has an ID
//! from the key of the call, so a second run of the same call finds the
//! first object and makes nothing twice.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use ether_api::file_names::clean;

use crate::call::input;
use ether_core::facts::Core;
use ether_core::spaces::SpaceError;
use ether_data::effects::{self, source_comment};
use ether_data::model::{DEPLOYMENT, NewEffect};
use ether_data::tool_types::Who;
use ether_data::tool_types::*;
use ether_data::types::*;
use ether_data::util::{key_id, now_ms};
use ether_data::work_source::{outside_text, source_ref};
use ether_git::html_text::escape;
use ether_http::projects::{member_project, readable_project, team};
use ether_recall::{Actor, Caller, No, Out, no};
use ether_work::{NewSchedule, NewTrigger, make_schedule, make_trigger};

/// A write as the node keeps it in a card and runs it. IDs, not names: what
/// the person approves is what runs, also when a name changed since.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    ProjectCreate {
        name: String,
        key: Option<String>,
        repos: Vec<(GitHost, String, String)>,
        agent: Option<String>,
    },
    ProjectArchive {
        project: String,
    },
    WorkCreate {
        project: String,
        title: String,
        body: String,
    },
    WorkComment {
        item: String,
        text: String,
    },
    Handover {
        project: String,
        agent: Option<String>,
        brief: String,
    },
    ScheduleCreate {
        project: String,
        name: String,
        task: String,
        every_minutes: u64,
    },
    ScheduleDelete {
        project: String,
        id: String,
    },
    TriggerCreate {
        project: String,
        name: String,
        on: EventKind,
        task: String,
    },
    TriggerDelete {
        project: String,
        id: String,
    },
    PrDescribe {
        description: Box<PrDescription>,
        space: String,
        acts_as: ActsAs,
        branch: Option<String>,
        number: Option<u64>,
        run: String,
    },
}

/// A write that is ready to run or to go on a card.
pub struct Plan {
    pub action: Action,
    /// What it does, in one line.
    pub title: String,
    /// The exact input, in words.
    pub lines: Vec<CardLine>,
    /// Nobody but the person can read what it writes.
    pub private: bool,
}

/// What a write did.
pub struct Did {
    pub text: String,
    /// The line in the thread: Markdown with a link of the web app.
    pub line: String,
    /// The text that was written, folded under the line.
    pub more: String,
    pub link: String,
}

const MAX_TITLE: usize = 200;
const MAX_TEXT: usize = 20_000;
const PR_TITLE_MAX: usize = 256;
const ADO_TITLE_LIMIT: usize = 255;
const ADO_DESCRIPTION_LIMIT: usize = 4_000;

fn one_line(s: &str, what: &str) -> Out<String> {
    let s = clean(s).split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() {
        return Err(no(format!("{what} is empty")));
    }
    if s.chars().count() > MAX_TITLE {
        return Err(no(format!(
            "{what} is too long: at most {MAX_TITLE} characters"
        )));
    }
    Ok(s)
}

fn pr_title(s: &str, host: GitHost) -> Out<String> {
    if s.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return Err(no("the pull request title must be one line"));
    }
    let title = clean(s).trim().to_string();
    if title.is_empty() {
        return Err(no("the pull request title is empty"));
    }
    let max = match host {
        GitHost::Github => PR_TITLE_MAX,
        GitHost::AzureDevops => ADO_TITLE_LIMIT,
    };
    if title.chars().count() > max {
        return Err(no(format!(
            "the pull request title is too long: at most {max} characters for this host"
        )));
    }
    Ok(title)
}

/// Refuses a whole PR text that the host does not take. GitHub takes much more
/// than [`MAX_TEXT`].
fn fits_host(body: &str, host: GitHost) -> Out<()> {
    let chars = body.chars().count();
    if host == GitHost::AzureDevops && chars > ADO_DESCRIPTION_LIMIT {
        return Err(no(format!(
            "the pull request text is too long: with Ether's footer and marker it has {chars} characters; Azure DevOps accepts at most {ADO_DESCRIPTION_LIMIT}"
        )));
    }
    Ok(())
}

fn host_name(host: GitHost) -> &'static str {
    match host {
        GitHost::Github => "github",
        GitHost::AzureDevops => "azure_devops",
    }
}

fn repository_choices(repos: &[RunRepo]) -> String {
    repos
        .iter()
        .map(|r| format!("{}:{}", host_name(r.host), r.name))
        .collect::<Vec<_>>()
        .join(", ")
}

fn long(s: &str, what: &str) -> Out<String> {
    let s = clean(s);
    if s.is_empty() {
        return Err(no(format!("{what} is empty")));
    }
    if s.chars().count() > MAX_TEXT {
        return Err(no(format!(
            "{what} is too long: at most {MAX_TEXT} characters"
        )));
    }
    Ok(s)
}

fn line(label: &str, text: impl Into<String>) -> CardLine {
    CardLine {
        label: label.into(),
        text: text.into(),
    }
}

fn open(p: &Project) -> Out<&Project> {
    match p.archived {
        Some(_) => Err(no(ether_data::parts::ARCHIVED)),
        None => Ok(p),
    }
}

/// Who reads what goes into the project: a line for the card, and whether it
/// is only `me`.
async fn readers(app: &Core, p: &Project, me: Option<&Person>) -> Out<(CardLine, bool)> {
    let people = app.spaces.every::<Person>(DEPLOYMENT, None).await?;
    let names: Vec<String> = people
        .iter()
        .filter(|x| !x.removed && p.readable_by(x))
        .map(|x| x.name.clone())
        .collect();
    let only_me = me.is_some_and(|me| {
        people
            .iter()
            .filter(|x| !x.removed && p.readable_by(x))
            .all(|x| x.id == me.id)
    });
    let who = match names.len() {
        0..=5 => names.join(", "),
        n => format!("{} and {} more people", names[..4].join(", "), n - 4),
    };
    Ok((line("Who can read it", who), only_me))
}

/// The agent of a hand-over. A thread in a project works as the project's
/// agent: another agent is refused here until a thread can have its own.
fn agent_for(p: &Project, agents: &[Agent], asked: Option<&str>) -> Out<(Option<String>, String)> {
    let own = match &p.acts_as {
        ActsAs::Agent { agent } => agents.iter().find(|a| &a.id == agent),
        ActsAs::Owner { .. } => None,
    };
    let asked = asked.map(str::trim).filter(|n| !n.is_empty());
    let a = match asked {
        // Another agent that an owner gave this project.
        Some(name) => {
            let fits = |a: &&Agent| a.id == name || a.name.eq_ignore_ascii_case(name);
            let here = |a: &&Agent| a.projects.contains(&p.id);
            let found = own.filter(fits);
            found.or_else(|| agents.iter().filter(here).find(fits))
        }
        None => own,
    };
    match (a, asked, &p.acts_as) {
        (Some(a), _, _) if a.stopped => Err(no(format!("the agent {} is stopped", a.name))),
        (Some(a), _, _) => Ok((Some(a.id.clone()), a.name.clone())),
        (None, Some(_), _) => {
            let mut names: Vec<&str> = agents
                .iter()
                .filter(|a| a.projects.contains(&p.id))
                .map(|a| a.name.as_str())
                .collect();
            if own.is_none() {
                names.push("the Assistant of its owner (leave out the agent)");
            }
            Err(no(format!(
                "that agent does not work in the project {}. These do: {}",
                p.name,
                names.join(", ")
            )))
        }
        (None, None, ActsAs::Agent { .. }) => Err(no("the agent of this project is gone")),
        (None, None, ActsAs::Owner { .. }) => Ok((None, "Assistant".into())),
    }
}

/// Reads the input of the write `name` and checks it. Writes nothing.
pub async fn plan(app: &Core, c: &Caller, name: &str, args: &Value) -> Out<Plan> {
    let me = match c.who {
        Who::Project | Who::Helper => None,
        _ => Some(c.person()?),
    };
    match name {
        "ether_pr_describe" => {
            if c.who != Who::Project || c.run.helper.is_some() {
                return Err(no("this tool is only for a project run with a repository"));
            }
            let i: PrDescribeIn = input(args)?;
            let repositories = &c.run.repos;
            if repositories.is_empty() {
                return Err(no("this thread has no repository"));
            }
            let repo = match i
                .repository
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(name) => {
                    let matches: Vec<_> = repositories
                        .iter()
                        .filter(|r| {
                            r.name.eq_ignore_ascii_case(name)
                                || format!("{}:{}", host_name(r.host), r.name)
                                    .eq_ignore_ascii_case(name)
                        })
                        .collect();
                    match matches.as_slice() {
                        [one] => *one,
                        [] => {
                            return Err(no(format!(
                                "no such repository in this run; choose: {}",
                                repository_choices(repositories)
                            )));
                        }
                        _ => {
                            return Err(no(format!(
                                "more than one repository fits; choose: {}",
                                repository_choices(repositories)
                            )));
                        }
                    }
                }
                None if repositories.len() == 1 => &repositories[0],
                None => {
                    return Err(no(format!(
                        "say which repository; choose: {}",
                        repository_choices(repositories)
                    )));
                }
            };
            let title = pr_title(&i.title, repo.host)?;
            let branch = repo.branch.clone();
            let marker_key = key_id(
                "fx",
                &[
                    &c.run.space,
                    ether_data::effects::OPEN_PR,
                    &repo.name,
                    branch.as_deref().unwrap_or("run"),
                ],
            );
            let text = clean(&i.description);
            if text.chars().count() > MAX_TEXT {
                return Err(no(format!(
                    "the pull request description is too long: at most {MAX_TEXT} characters"
                )));
            }
            let id = effects::pr_description_id(&c.run.thread, repo.host, &repo.name);
            let old = app.spaces.get::<PrDescription>(&c.run.space, &id).await?;
            // An open PR keeps the footer that it has.
            let footer = old
                .as_ref()
                .and_then(|d| d.footer.clone())
                .unwrap_or_else(|| effects::pr_footer(&c.run.worker, &c.run.id));
            fits_host(
                &effects::pr_body_with(&text, &footer, &marker_key),
                repo.host,
            )?;
            let description = PrDescription {
                id,
                thread: c.run.thread.clone(),
                host: repo.host,
                repo: repo.name.clone(),
                title: title.clone(),
                text: text.clone(),
                updated: now_ms(),
                written_title: old.as_ref().and_then(|d| d.written_title.clone()),
                written_text: old.as_ref().and_then(|d| d.written_text.clone()),
                footer: old.as_ref().and_then(|d| d.footer.clone()),
                marker_key: old.as_ref().and_then(|d| d.marker_key.clone()),
            };
            let thread = app
                .spaces
                .get::<Thread>(&c.run.space, &c.run.thread)
                .await?
                .ok_or_else(|| no("this thread is gone"))?;
            if thread.quick || thread.helper.is_some() || thread.project != c.run.project {
                return Err(no(
                    "this tool is only for a project thread with a repository",
                ));
            }
            let open = thread.prs.iter().find(|pr| {
                pr.host == repo.host
                    && pr.repo.eq_ignore_ascii_case(&repo.name)
                    && pr.state == "open"
            });
            let branch = branch.or_else(|| open.map(|pr| pr.branch.clone()));
            Ok(Plan {
                title: "Set the pull request title and text".into(),
                action: Action::PrDescribe {
                    description: Box::new(description),
                    space: c.run.space.clone(),
                    acts_as: c.run.acts_as.clone(),
                    branch,
                    number: open.map(|pr| pr.number),
                    run: c.run.id.clone(),
                },
                lines: vec![
                    line(
                        "Repository",
                        format!("{}:{}", host_name(repo.host), repo.name),
                    ),
                    line("Title", title),
                    line("Description", text),
                ],
                private: true,
            })
        }
        "ether_project_create" => {
            let i: ProjectCreateIn = input(args)?;
            let name = one_line(&i.name, "the name")?;
            if i.repos.is_empty() {
                return Err(no("give the project at least one repository"));
            }
            let mut repos = Vec::new();
            for r in &i.repos {
                let branch = match r.default_branch.as_deref().map(str::trim) {
                    None | Some("") => "main".to_string(),
                    Some(b) => one_line(b, "the branch")?,
                };
                repos.push((r.host, one_line(&r.name, "the repository")?, branch));
            }
            check_repos(repos.iter().map(|r| r.1.as_str())).map_err(no)?;
            let key = i.key.as_deref().map(str::trim).filter(|k| !k.is_empty());
            let key = key.map(|k| one_line(k, "the key")).transpose()?;
            let asked = i.agent.as_deref().map(str::trim).filter(|a| !a.is_empty());
            let agent = match asked {
                None => None,
                Some(a) => {
                    let all = app.spaces.every::<Agent>(&c.team, None).await?;
                    let fit = |x: &Agent| x.id == a || x.name.eq_ignore_ascii_case(a);
                    let found = all.into_iter().find(fit);
                    Some(found.ok_or_else(|| no("no such agent"))?)
                }
            };
            let mut lines = vec![line("Name", &name)];
            if let Some(k) = &key {
                lines.push(line("Key", k));
            }
            for (host, repo, branch) in &repos {
                let host = match host {
                    GitHost::Github => "GitHub",
                    GitHost::AzureDevops => "Azure DevOps",
                };
                lines.push(line(
                    "Repository",
                    format!("{repo} ({host}, branch {branch})"),
                ));
            }
            let works = agent.as_ref().map_or("you", |a| a.name.as_str());
            lines.push(line("Works as", works));
            Ok(Plan {
                title: format!("Make the project {name}"),
                action: Action::ProjectCreate {
                    name,
                    key,
                    repos,
                    agent: agent.map(|a| a.id),
                },
                lines,
                private: false,
            })
        }
        "ether_project_archive" => {
            let i: ProjectIn = input(args)?;
            let p = c.project(i.project.as_deref())?;
            if p.archived.is_some() {
                return Err(no("this project is archived already"));
            }
            Ok(Plan {
                title: format!("Archive the project {}", p.name),
                lines: vec![
                    line("Project", format!("{} ({})", p.name, p.key)),
                    line(
                        "What happens",
                        "It becomes read-only and leaves the main list. Nothing is deleted, and you can bring it back.",
                    ),
                ],
                action: Action::ProjectArchive {
                    project: p.id.clone(),
                },
                private: false,
            })
        }
        "ether_work_create" => {
            let i: WorkCreateIn = input(args)?;
            let p = open(c.project(i.project.as_deref())?)?;
            let title = one_line(&i.title, "the title")?;
            let body = clean(i.body.as_deref().unwrap_or_default());
            if !body.is_empty() {
                long(&body, "the text")?;
            }
            let (who, private) = readers(app, p, me).await?;
            let mut lines = vec![line("Project", &p.name), line("Title", &title)];
            if !body.is_empty() {
                lines.push(line("Text", &body));
            }
            lines.push(who);
            Ok(Plan {
                title: format!("Make a work item in {}", p.name),
                action: Action::WorkCreate {
                    project: p.id.clone(),
                    title,
                    body,
                },
                lines,
                private,
            })
        }
        "ether_work_comment" => {
            let i: WorkCommentIn = input(args)?;
            let (item, p) = c.item(app, &i.item).await?;
            let p = open(p)?;
            let text = long(&i.text, "the comment")?;
            let (who, private) = readers(app, p, me).await?;
            Ok(Plan {
                title: format!("Comment on {}", item.key),
                lines: vec![
                    line(
                        "Work item",
                        format!("{} {} ({})", item.key, item.title, p.name),
                    ),
                    line("Comment", &text),
                    who,
                ],
                action: Action::WorkComment {
                    item: item.id,
                    text,
                },
                private,
            })
        }
        "ether_handover" => {
            let i: HandoverIn = input(args)?;
            let p = open(c.project(Some(&i.project))?)?;
            handover(app, &c.team, p, i.agent.as_deref(), &i.brief).await
        }
        "ether_schedule_create" => {
            let i: ScheduleCreateIn = input(args)?;
            let p = open(c.project(Some(&i.project))?)?;
            let (name, task) = (one_line(&i.name, "the name")?, long(&i.task, "the task")?);
            if i.every_minutes == 0 {
                return Err(no("a schedule runs at most once a minute"));
            }
            Ok(Plan {
                title: format!("Add a schedule to {}", p.name),
                lines: vec![
                    line("Project", &p.name),
                    line("Name", &name),
                    line("Runs every", minutes(i.every_minutes)),
                    line("Task", &task),
                ],
                action: Action::ScheduleCreate {
                    project: p.id.clone(),
                    name,
                    task,
                    every_minutes: i.every_minutes,
                },
                private: false,
            })
        }
        "ether_schedule_delete" => {
            let i: DeleteIn = input(args)?;
            let p = open(c.project(Some(&i.project))?)?;
            let s = app.spaces.get::<Schedule>(&c.team, i.id.trim()).await?;
            let s = s
                .filter(|s| s.project == p.id)
                .ok_or_else(|| no("no such schedule"))?;
            Ok(Plan {
                title: format!("Delete the schedule {}", clean(&s.name)),
                lines: vec![
                    line("Project", &p.name),
                    line("Runs every", minutes(s.every_ms / 60_000)),
                    line("Task", clean(&s.task)),
                ],
                action: Action::ScheduleDelete {
                    project: p.id.clone(),
                    id: s.id,
                },
                private: false,
            })
        }
        "ether_trigger_create" => {
            let i: TriggerCreateIn = input(args)?;
            let p = open(c.project(Some(&i.project))?)?;
            let (name, task) = (one_line(&i.name, "the name")?, long(&i.task, "the task")?);
            Ok(Plan {
                title: format!("Add an event trigger to {}", p.name),
                lines: vec![
                    line("Project", &p.name),
                    line("Name", &name),
                    line("Starts for", event(i.on)),
                    line("Task", &task),
                ],
                action: Action::TriggerCreate {
                    project: p.id.clone(),
                    name,
                    on: i.on,
                    task,
                },
                private: false,
            })
        }
        "ether_trigger_delete" => {
            let i: DeleteIn = input(args)?;
            let p = open(c.project(Some(&i.project))?)?;
            let t = app.spaces.get::<Trigger>(&c.team, i.id.trim()).await?;
            let t = t
                .filter(|t| t.project == p.id)
                .ok_or_else(|| no("no such trigger"))?;
            Ok(Plan {
                title: format!("Delete the event trigger {}", clean(&t.name)),
                lines: vec![
                    line("Project", &p.name),
                    line("Starts for", event(t.on)),
                    line("Task", clean(&t.task)),
                ],
                action: Action::TriggerDelete {
                    project: p.id.clone(),
                    id: t.id,
                },
                private: false,
            })
        }
        _ => Err(No::Unknown),
    }
}

/// A hand-over: always with a card, whoever asks for it.
pub async fn handover(
    app: &Core,
    team: &str,
    p: &Project,
    agent: Option<&str>,
    brief: &str,
) -> Out<Plan> {
    let brief = long(brief, "the brief")?;
    let agents = app.spaces.every::<Agent>(team, None).await?;
    let (agent, name) = agent_for(p, &agents, agent)?;
    let (who, _) = readers(app, p, None).await?;
    Ok(Plan {
        title: format!("Start a thread with {name} in {}", p.name),
        lines: vec![
            line("Project", &p.name),
            line("Agent", name),
            line("Text", &brief),
            who,
        ],
        action: Action::Handover {
            project: p.id.clone(),
            agent,
            brief,
        },
        private: false,
    })
}

fn minutes(m: u64) -> String {
    match m {
        m if m > 0 && m % 1440 == 0 => plural(m / 1440, "day"),
        m if m > 0 && m % 60 == 0 => plural(m / 60, "hour"),
        m => plural(m, "minute"),
    }
}

fn plural(n: u64, what: &str) -> String {
    match n {
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    }
}

fn event(on: EventKind) -> &'static str {
    match on {
        EventKind::Issue => "each new issue",
        EventKind::PullRequest => "each new pull request",
    }
}

/// Text inside a line of Markdown: it cannot make a link of its own.
fn plain(s: &str) -> String {
    s.replace('[', "(").replace(']', ")").replace('\n', " ")
}

impl Did {
    fn new(what: &str, name: &str, link: String, after: &str, more: String) -> Did {
        let after = match after {
            "" => String::new(),
            a => format!(": {}", plain(a)),
        };
        let name = plain(name);
        Did {
            text: format!("{what} {name}{after}"),
            line: format!("{what} [{name}]({link}){after}"),
            more,
            link,
        }
    }
}

/// Does the write, once for each `key`. The permission check is the one of
/// the API route, on what the node knows now.
/// Adds tags to the thread of the current run. The store compares the tags
/// read here and changes the thread and its event in one transaction.
pub async fn add_thread_tags(app: &Core, c: &Caller, wanted: &[String]) -> Out<String> {
    let wanted = ether_data::types::clean_thread_tags(wanted).map_err(no)?;
    if !(1..=3).contains(&wanted.len()) {
        return Err(no("Give one to three tags in this call."));
    }
    if !c.run.state.active() {
        return Err(no("This run has ended; start a new run to add tags."));
    }
    if c.run.helper.is_some() {
        return Err(no(
            "Subagents cannot add tags; ask the project agent to add them.",
        ));
    }
    match c.who {
        Who::Project
            if c.run.project.is_some()
                && matches!(c.run.acts_as, ActsAs::Agent { .. })
                && c.agent.is_some() => {}
        Who::Assistant
            if c.run.project.is_none()
                && matches!(
                    (&c.run.acts_as, &c.person),
                    (ActsAs::Owner { person }, Some(owner)) if person == &owner.id
                ) => {}
        _ => return Err(no("Only a project agent or the Assistant can add tags.")),
    }
    let space = &c.run.space;
    let thread_id = &c.run.thread;
    for attempt in 0..=1 {
        let thread = app
            .spaces
            .get::<Thread>(space, thread_id)
            .await?
            .ok_or_else(|| no("This run's thread is gone."))?;
        if thread.quick || thread.helper.is_some() || thread.project != c.run.project {
            return Err(no("Use this tool only for the thread of this run."));
        }
        if let Some(project_id) = &c.run.project {
            let project = app
                .spaces
                .get::<Project>(&c.team, project_id)
                .await?
                .ok_or_else(|| no("This project is no longer available."))?;
            if project.archived.is_some() {
                return Err(no(
                    "This project is archived; ask a person to add the tags.",
                ));
            }
            if !c
                .agent
                .as_ref()
                .is_some_and(|agent| agent.projects.contains(project_id))
            {
                return Err(no("This agent no longer works in the project."));
            }
        } else if c
            .person
            .as_ref()
            .is_none_or(|person| person.space != space.as_str())
        {
            return Err(no("This Assistant can tag only its person's own thread."));
        }
        let result = app
            .spaces
            .write(
                space,
                ether_data::model::Cmd::ThreadTags {
                    id: thread_id.clone(),
                    expected: thread.tags.clone(),
                    tags: wanted.clone(),
                    editor: ether_data::model::ThreadTagEditor::Agent {
                        run: c.run.id.clone(),
                        worker: c.run.worker.clone(),
                    },
                    at: now_ms(),
                    event_id: ether_data::util::new_id("the"),
                    patch: serde_json::json!({}),
                    events: Vec::new(),
                },
            )
            .await?;
        match result["state"].as_str() {
            Some("changed") if attempt == 0 => continue,
            Some("changed") => {
                return Err(no(
                    "Tags changed while I was adding them; ask the person to try again.",
                ));
            }
            Some("refused") => {
                return Err(no(result["reason"]
                    .as_str()
                    .unwrap_or("Ask the person to change the tags.")));
            }
            Some("unchanged") => return Ok("These tags are already on this thread.".into()),
            Some("added") => {
                let added: Vec<String> =
                    serde_json::from_value(result["added"].clone()).unwrap_or_default();
                return Ok(format!("Added tags: {}.", added.join(", ")));
            }
            _ => {
                return Err(no(
                    "The tags could not be saved; ask the person to try again.",
                ));
            }
        }
    }
    Err(no(
        "Tags changed while I was adding them; ask the person to try again.",
    ))
}

pub async fn run(
    app: &Core,
    who: &Actor,
    a: &Action,
    key: &str,
    from_thread: Option<&str>,
) -> Out<Did> {
    // Only a person, by a card, does more than the small writes.
    let person = match who {
        Actor::Person(p) => Some(p),
        Actor::Run { .. } => None,
    };
    let by_card = || person.ok_or_else(|| no("only a person can do this"));
    match a {
        Action::PrDescribe {
            description,
            space,
            acts_as,
            branch,
            number,
            run,
        } => {
            let (project, thread_id) = match who {
                Actor::Run {
                    project: Some(project),
                    ..
                } => (project.clone(), description.thread.clone()),
                _ => {
                    return Err(no(
                        "only a project run can set its pull request title and text",
                    ));
                }
            };
            let thread = app.spaces.get::<Thread>(space, &thread_id).await?;
            let thread = thread.ok_or_else(|| no("this thread is gone"))?;
            if thread.project.as_deref() != Some(project.as_str())
                || thread.quick
                || thread.helper.is_some()
            {
                return Err(no(
                    "this tool is only for a project thread with a repository",
                ));
            }
            let now = now_ms();
            let cmds = vec![
                ether_data::model::Cmd::Ensure {
                    kind: "prdescription".into(),
                    id: description.id.clone(),
                    parent: Some(thread_id.clone()),
                    sort: now as i64,
                    data: serde_json::to_value(description).expect("description serializes"),
                },
                ether_data::model::Cmd::Patch {
                    kind: "prdescription".into(),
                    id: description.id.clone(),
                    patch: json!({
                        "title": description.title,
                        "text": description.text,
                        "updated": description.updated
                    }),
                },
            ];
            let mut outside = Vec::new();
            if let (Some(branch), Some(number)) = (branch.as_ref(), number) {
                let p = ether_data::effects::UpdatePr {
                    host: description.host,
                    acts_as: acts_as.clone(),
                    repo: description.repo.clone(),
                    branch: branch.clone(),
                    number: *number,
                    thread: thread_id.clone(),
                    run: run.clone(),
                    title: description.title.clone(),
                    text: description.text.clone(),
                    chosen: description.updated,
                };
                outside.push(effects::update_pr(&p, space, now));
            }
            app.spaces
                .write(
                    space,
                    ether_data::model::Cmd::Batch {
                        cmds,
                        effects: outside,
                    },
                )
                .await?;
            Ok(Did::new(
                "Saved the pull request for",
                &format!("{}:{}", host_name(description.host), description.repo),
                format!("/threads/{space}/{thread_id}"),
                &description.title,
                description.text.clone(),
            ))
        }
        Action::ProjectCreate {
            name,
            key: short,
            repos,
            agent,
        } => {
            let new = ether_work::NewProject {
                name: name.clone(),
                key: short.clone(),
                repos: repos
                    .iter()
                    .map(|(host, name, branch)| ether_work::NewRepo {
                        host: *host,
                        name: name.clone(),
                        default_branch: Some(branch.clone()),
                    })
                    .collect(),
                host: None,
                repo: None,
                default_branch: None,
                agent: agent.clone(),
            };
            let p = ether_work::make_project(app, by_card()?, new, key_id("pr", &[key])).await?;
            let link = format!("/projects/{}", p.id);
            Ok(Did::new(
                "Made the project",
                &p.name,
                link,
                "",
                String::new(),
            ))
        }
        Action::ProjectArchive { project } => {
            let p = ether_work::archive(app, by_card()?, project).await?;
            let link = format!("/projects/{}", p.id);
            Ok(Did::new(
                "Archived the project",
                &p.name,
                link,
                "",
                String::new(),
            ))
        }
        Action::WorkCreate {
            project,
            title,
            body,
        } => {
            let (team, pr) = writable_project(app, who, project).await?;
            let new = ether_work::ItemText {
                title: title.clone(),
                body: body.clone(),
                assignee: None,
                by: match who {
                    Actor::Person(p) => Some(p.id.clone()),
                    Actor::Run { for_person, .. } => for_person.as_ref().map(|p| p.id.clone()),
                },
            };
            let id = key_id("wi", &[key]);
            let i = ether_work::make_item(app, &team, pr, new, id).await?;
            let link = item_link(&i);
            Ok(Did::new("Made work item", &i.key, link, &i.title, i.body))
        }
        Action::WorkComment { item, text } => {
            let team = team(app).await?;
            let i = app.spaces.get::<WorkItem>(&team, item).await?;
            let i = i.ok_or_else(|| no("no such work item"))?;
            writable_project(app, who, &i.project).await?;
            let c = comment(app, &team, &i, who, text, key_id("wc", &[key])).await?;
            let link = item_link(&i);
            Ok(Did::new("Commented on", &i.key, link, &i.title, c.body))
        }
        Action::Handover {
            project,
            agent,
            brief,
        } => {
            let p = by_card()?;
            start(app, p, project, agent.as_deref(), brief, key, from_thread).await
        }
        Action::ScheduleCreate {
            project,
            name,
            task,
            every_minutes,
        } => {
            let new = NewSchedule {
                name: name.clone(),
                task: task.clone(),
                every_minutes: *every_minutes,
                first: None,
                missed: None,
            };
            let id = key_id("sch", &[key]);
            let s = make_schedule(app, by_card()?, project, new, id).await?;
            let link = format!("/projects/{project}/settings/automation");
            Ok(Did::new("Added the schedule", &s.name, link, "", s.task))
        }
        Action::ScheduleDelete { project, id } => {
            let (team, p) = member_project(app, by_card()?, project).await?;
            // Gone already: a second run of the same approval.
            let s = app.spaces.get::<Schedule>(&team, id).await?;
            let name = match s.filter(|s| s.project == p.id) {
                Some(s) => {
                    app.spaces.delete::<Schedule>(&team, id).await?;
                    s.name
                }
                None => "that you chose".into(),
            };
            let link = format!("/projects/{project}/settings/automation");
            Ok(Did::new(
                "Deleted the schedule",
                &name,
                link,
                "",
                String::new(),
            ))
        }
        Action::TriggerCreate {
            project,
            name,
            on,
            task,
        } => {
            let new = NewTrigger {
                name: name.clone(),
                on: *on,
                task: task.clone(),
                late: None,
            };
            let id = key_id("trg", &[key]);
            let t = make_trigger(app, by_card()?, project, new, id).await?;
            let link = format!("/projects/{project}/settings/automation");
            Ok(Did::new(
                "Added the event trigger",
                &t.name,
                link,
                "",
                t.task,
            ))
        }
        Action::TriggerDelete { project, id } => {
            let (team, p) = member_project(app, by_card()?, project).await?;
            let t = app.spaces.get::<Trigger>(&team, id).await?;
            let name = match t.filter(|t| t.project == p.id) {
                Some(t) => {
                    app.spaces.delete::<Trigger>(&team, id).await?;
                    t.name
                }
                None => "that you chose".into(),
            };
            let link = format!("/projects/{project}/settings/automation");
            Ok(Did::new(
                "Deleted the event trigger",
                &name,
                link,
                "",
                String::new(),
            ))
        }
    }
}

/// The page of a work item.
pub fn item_link(i: &WorkItem) -> String {
    format!("/work/{}", i.id)
}

/// The project of a small write: read again, with the check for who does it.
async fn writable_project(app: &Core, who: &Actor, id: &str) -> Out<(String, Project)> {
    let (team, p) = match who {
        Actor::Person(p) => readable_project(app, p, id).await?,
        Actor::Run {
            for_person: Some(p),
            project,
            ..
        } if project.as_deref().is_none_or(|x| x == id) => readable_project(app, p, id).await?,
        Actor::Run {
            project: Some(x), ..
        } if x == id => {
            let team = team(app).await?;
            let p = app.spaces.get::<Project>(&team, id).await?;
            (team, p.ok_or_else(|| no("no such project"))?)
        }
        Actor::Run { .. } => return Err(no("no such project that this run can see")),
    };
    open(&p)?;
    Ok((team, p))
}

/// Adds the comment with the ID `id` to the work item, once.
pub async fn comment(
    app: &Core,
    team: &str,
    item: &WorkItem,
    who: &Actor,
    text: &str,
    id: String,
) -> Out<WorkComment> {
    if let Some(made) = app.spaces.get::<WorkComment>(team, &id).await? {
        return Ok(made);
    }
    let (author, author_id, author_name) = match who {
        Actor::Person(p) => (AuthorKind::Person, p.id.clone(), p.name.clone()),
        Actor::Run { id, name, .. } => (AuthorKind::Agent, id.clone(), name.clone()),
    };
    let c = WorkComment {
        id,
        item: item.id.clone(),
        project: item.project.clone(),
        author,
        author_id,
        author_name,
        body: long(text, "the comment")?,
        created: now_ms(),
    };
    // On a copy, the comment goes to the outside tool too, in the same write.
    let effects = match item.is_copy() {
        true => {
            let pr = app.spaces.get::<Project>(team, &item.project).await?;
            pr.and_then(|p| comment_effect(&p, item, &c))
        }
        false => None,
    };
    let add = ether_data::model::Cmd::Batch {
        cmds: vec![ether_data::model::insert_cmd(&c)],
        effects: effects.into_iter().collect(),
    };
    match app.spaces.write(team, add).await {
        // The same call on another node made it just now.
        Err(SpaceError::Refused(w)) => match app.spaces.get(team, &c.id).await? {
            Some(made) => return Ok(made),
            None => return Err(No::Refused(w)),
        },
        r => drop(r?),
    }
    let patch = serde_json::json!({"updated": c.created});
    app.spaces.patch::<WorkItem>(team, &item.id, patch).await?;
    Ok(c)
}

/// The thread of a hand-over: in the project, started by the person, with the
/// text that they approved. It has no link to the thread that it came from:
/// that one is private.
async fn start(
    app: &Core,
    p: &Person,
    project: &str,
    agent: Option<&str>,
    brief: &str,
    key: &str,
    from_thread: Option<&str>,
) -> Out<Did> {
    let (team, pr) = readable_project(app, p, project).await?;
    open(&pr)?;
    // The person approved this agent: no other one may do the work.
    let now = match &pr.acts_as {
        ActsAs::Agent { agent } => Some(agent.as_str()),
        ActsAs::Owner { .. } => None,
    };
    let chosen = match agent {
        Some(a) if now != Some(a) => {
            // Another agent of the project, or the project changed since.
            ether_core::work::agent_of(app, &team, a, &pr).await?;
            Some(a.to_string())
        }
        None if now.is_some() => {
            return Err(no("the project has an agent of its own now: ask again"));
        }
        _ => None,
    };
    let id = key_id("th", &[key]);
    let link = format!("/threads/{team}/{id}");
    let at = now_ms();
    if app.spaces.get::<Thread>(&team, &id).await?.is_none() {
        let thread = Thread {
            source: None,
            id: id.clone(),
            space: team.clone(),
            project: Some(pr.id.clone()),
            repos: Vec::new(),
            title: ether_data::util::title_of(brief),
            past_titles: Vec::new(),
            note: String::new(),
            tags: Vec::new(),
            agent_tags: Vec::new(),
            rejected_agent_tags: Vec::new(),
            links: Vec::new(),
            created_by: p.id.clone(),
            worker: String::new(),
            state: ThreadState::Idle,
            run: None,
            work_item: None,
            prs: Vec::new(),
            created: at,
            updated: at,
            quick: false,
            expires: None,
            context: None,
            agent: chosen,
            imported: None,
            local: None,
            from_chat: true,
            helper: None,
        };
        app.spaces.insert(&team, &thread).await?;
    }
    let message = key_id("msg", &[key]);
    if app.spaces.get::<Message>(&team, &message).await?.is_none() {
        let m = Message {
            id: message.clone(),
            thread: id.clone(),
            author: AuthorKind::Person,
            author_id: p.id.clone(),
            author_name: p.name.clone(),
            body: brief.into(),
            from: Some("Assistant".into()),
            client_id: None,
            created: at,
            tools: Vec::new(),
        };
        app.spaces.insert(&team, &m).await?;
    }
    let run = key_id("run", &[key]);
    match ether_runs::start_run_once(app, Some(p), &team, &id, run).await {
        Ok(r) => {
            if let Some(from_thread) = from_thread {
                // The source is in the person's own space or, for an
                // Assistant thread in a single-member project, the team
                // space. The relationship is never copied into the new
                // thread's store.
                let mut source_space = p.space.as_str();
                let mut source = app
                    .spaces
                    .get::<Thread>(source_space, from_thread)
                    .await
                    .ok()
                    .flatten();
                if source.is_none() {
                    source_space = &team;
                    source = app
                        .spaces
                        .get::<Thread>(source_space, from_thread)
                        .await
                        .ok()
                        .flatten();
                }
                if let Some(source) = source
                    && source.space == source_space
                    && let Ok(source) =
                        ether_http::threads::readable_thread(app, p, source_space, from_thread)
                            .await
                    && !(source.quick && !source.expires.is_some_and(|expires| expires > app.now()))
                {
                    let _ = app
                        .spaces
                        .insert(
                            &source.space,
                            &ChatLink {
                                id: id.clone(),
                                parent: source.id,
                                space: team.clone(),
                                created: at,
                            },
                        )
                        .await;
                }
            }
            Ok(Did::new(
                "Started a thread with",
                &format!("{} in {}", r.worker, pr.name),
                link,
                &ether_data::util::title_of(brief),
                brief.into(),
            ))
        }
        Err(SpaceError::Refused(w)) => {
            // Nothing works in it: no empty thread stays in the project.
            app.spaces.delete::<Message>(&team, &message).await?;
            app.spaces.delete::<Thread>(&team, &id).await?;
            Err(No::Refused(w))
        }
        Err(e) => Err(e.into()),
    }
}

/// Puts the line about a write in the thread, once.
pub async fn say(app: &Core, space: &str, thread: &str, key: &str, d: &Did) -> Out<()> {
    // The card can outlive its chat. The approved write stands; there is no
    // thread to annotate and no orphan message to leave behind.
    if app.spaces.get::<Thread>(space, thread).await?.is_none() {
        return Ok(());
    }
    let body = match d.more.is_empty() {
        true => d.line.clone(),
        false => format!("{}\n\n{}", d.line, d.more),
    };
    let id = key_id("msg", &[key, "did"]);
    Ok(app.system_message_once(space, thread, &id, &body).await?)
}

/// The effect that adds a comment on the copy to the item in Azure DevOps.
/// None: the item is of Ether only.
fn comment_effect(p: &Project, i: &WorkItem, c: &WorkComment) -> Option<NewEffect> {
    let s = i.source.as_ref().filter(|s| s.live)?;
    Some(source_comment(
        &source_ref(s),
        &p.acts_as,
        &p.space,
        &c.id,
        escape(&outside_text(&c.author_name, &c.body)),
        c.created,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_has_no_hidden_text() {
        let s = "Fix it\u{202e}gnp.exe\u{200b}\r\nNow\u{7}\u{e0041}";
        assert_eq!(clean(s), "Fix itgnp.exe\nNow");
        assert_eq!(one_line("a\n  b", "it").unwrap(), "a b");
        assert!(one_line(" \u{200b} ", "it").is_err());
        assert!(one_line(&"x".repeat(201), "it").is_err());
        assert!(long(&"x".repeat(20_001), "it").is_err());
    }

    /// The title of a work item can come from an issue of anybody.
    #[test]
    fn a_title_cannot_make_a_link() {
        let link = "/projects/p/work".to_string();
        let d = Did::new(
            "Made work item",
            "BIL-1",
            link,
            "[x](/settings)\ny",
            String::new(),
        );
        assert_eq!(
            d.line,
            "Made work item [BIL-1](/projects/p/work): (x)(/settings) y"
        );
        assert_eq!(d.text, "Made work item BIL-1: (x)(/settings) y");
    }

    #[test]
    fn pr_titles_are_one_line_and_host_limits_are_applied() {
        assert_eq!(pr_title("  A title  ", GitHost::Github).unwrap(), "A title");
        assert!(pr_title("two\nlines", GitHost::Github).is_err());
        assert!(pr_title(&"x".repeat(PR_TITLE_MAX + 1), GitHost::Github).is_err());
        assert!(pr_title(&"x".repeat(ADO_TITLE_LIMIT + 1), GitHost::AzureDevops).is_err());
    }

    #[test]
    fn only_azure_devops_has_the_small_limit_for_the_pr_text() {
        let long = "x".repeat(ADO_DESCRIPTION_LIMIT + 1);
        assert!(fits_host(&long, GitHost::Github).is_ok());
        assert!(fits_host(&long, GitHost::AzureDevops).is_err());
        assert!(fits_host(&long[1..], GitHost::AzureDevops).is_ok());
    }

    #[test]
    fn a_pr_description_keeps_false_markers_and_ether_adds_its_own_footer_and_marker() {
        let body = ether_data::effects::pr_body(
            "Description mentions <!-- ether:not-the-marker -->",
            "Agent",
            "run_1",
            "the-real-marker",
        );
        assert!(body.contains("Description mentions <!-- ether:not-the-marker -->"));
        assert!(body.contains("Opened by Agent in Ether (run `run_1`)."));
        assert!(body.ends_with("<!-- ether:the-real-marker -->"));
    }

    #[test]
    fn the_time_of_a_schedule_is_in_words() {
        assert_eq!(minutes(1), "1 minute");
        assert_eq!(minutes(120), "2 hours");
        assert_eq!(minutes(1440), "1 day");
        assert_eq!(minutes(90), "90 minutes");
    }
}
