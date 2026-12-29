//! The tools that only read.

use serde_json::{Value, json};

use super::access::Caller;
use super::{No, Out, input, no};
use crate::app::App;
use crate::recall;
use ether_core::facts::Core;
use ether_core::spaces::SpaceError;
use ether_data::model::{DEPLOYMENT, Query};
use ether_data::tool_types::*;
use ether_data::types::*;
use ether_data::util::iso_of;

const MAX_LIST: usize = 50;

pub async fn run(app: &App, c: &Caller, name: &str, args: &Value) -> Out<Value> {
    Ok(match name {
        "ether_project_list" => {
            let i: ProjectListIn = input(args)?;
            let agents = agents(app, c).await?;
            let projects = c.reach.projects.iter();
            let projects = projects
                .filter(|p| i.archived || p.archived.is_none())
                .map(|p| project(p, &agents))
                .collect();
            json!(ProjectList { projects })
        }
        "ether_project_read" => {
            let i: ProjectIn = input(args)?;
            json!(project_detail(app, c, c.project(i.project.as_deref())?).await?)
        }
        "ether_work_list" => json!(work_list(app, c, &input(args)?).await?),
        "ether_work_read" => {
            let i: WorkReadIn = input(args)?;
            let (item, pr) = c.item(app, &i.item).await?;
            let comments = app.spaces.list::<WorkComment>(&c.team, Some(&item.id));
            let comments = comments.await?.into_iter().map(|m| CommentBrief {
                by: m.author_name,
                at: iso_of(m.created),
                text: m.body,
            });
            json!(WorkDetail {
                item: work(&item, pr),
                body: item.body.clone(),
                prs: item.prs.iter().map(pr_line).collect(),
                comments: comments.collect(),
            })
        }
        "ether_thread_list" => json!(thread_list(app, c, &input(args)?).await?),
        "ether_thread_read" => {
            let t = c.thread(app, &input(args)?).await?;
            let text = recall::read_thread_in(app, &c.reach, &t.space, &t.id).await;
            json!(text.map_err(No::Refused)?)
        }
        "ether_run_status" => {
            let t = c.thread(app, &input(args)?).await?;
            json!(status(app, c, &t).await?)
        }
        "ether_recall_search" => {
            let i: RecallIn = input(args)?;
            let project = i
                .project
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty());
            let space = match project {
                // The person's own space, from an earlier result.
                Some(p) if c.reach.own.as_deref() == Some(p) => Some(p.to_string()),
                Some(p) => Some(c.project(Some(p))?.id.clone()),
                None => None,
            };
            let day = |d: &Option<String>, end| {
                let d = d.as_deref().map(str::trim).filter(|d| !d.is_empty());
                d.map(|d| recall::parse_time(d, end)).transpose()
            };
            let f = recall::Filter {
                q: i.q,
                from: day(&i.from, false).map_err(No::Refused)?,
                to: day(&i.to, true).map_err(No::Refused)?,
                space,
                kinds: recall::parse_kinds(i.kind.as_deref().unwrap_or_default())
                    .map_err(No::Refused)?,
                limit: None,
            };
            match recall::search_in(app, &c.reach, &f).await {
                Ok(r) => json!(recall::as_text(&r)),
                Err(recall::RecallError::Space(e)) => return Err(e.into()),
                Err(e) => return Err(no(e.to_string())),
            }
        }
        "ether_schedule_list" => {
            let i: ProjectIn = input(args)?;
            let pr = c.project(i.project.as_deref())?;
            json!(app.spaces.list::<Schedule>(&c.team, Some(&pr.id)).await?)
        }
        "ether_trigger_list" => {
            let i: ProjectIn = input(args)?;
            let pr = c.project(i.project.as_deref())?;
            json!(app.spaces.list::<Trigger>(&c.team, Some(&pr.id)).await?)
        }
        "ether_deployment_read" => json!(deployment(app, c).await?),
        _ => return Err(No::Unknown),
    })
}

async fn agents(app: &Core, c: &Caller) -> Out<Vec<Agent>> {
    Ok(app.spaces.list::<Agent>(&c.team, None).await?)
}

fn works_as(p: &Project, agents: &[Agent]) -> String {
    match &p.acts_as {
        ActsAs::Agent { agent } => agents
            .iter()
            .find(|a| &a.id == agent)
            .map_or("an agent".into(), |a| a.name.clone()),
        ActsAs::Owner { .. } => "the Assistant of its owner".into(),
    }
}

fn project(p: &Project, agents: &[Agent]) -> ProjectBrief {
    let repo = |r: &ProjectRepo| {
        let host = match r.host {
            GitHost::Github => "GitHub",
            GitHost::AzureDevops => "Azure DevOps",
        };
        format!("{} ({host}, {})", r.name, r.default_branch)
    };
    ProjectBrief {
        id: p.id.clone(),
        name: p.name.clone(),
        key: p.key.clone(),
        repos: p.repos.iter().map(repo).collect(),
        works_as: works_as(p, agents),
        archived: p.archived.is_some(),
        link: format!("/projects/{}", p.id),
    }
}

async fn project_detail(app: &Core, c: &Caller, p: &Project) -> Out<ProjectDetail> {
    let agents = agents(app, c).await?;
    let people = app.spaces.list::<Person>(DEPLOYMENT, None).await?;
    let items = app.spaces.list::<WorkItem>(&c.team, Some(&p.id)).await?;
    let mut threads = threads(app, c, Some(p)).await?;
    threads.truncate(10);
    let name = |id: &String| people.iter().find(|x| &x.id == id).map(|x| x.name.clone());
    Ok(ProjectDetail {
        project: project(p, &agents),
        members: p.members.iter().filter_map(name).collect(),
        open_work_items: items.iter().filter(|i| i.state != ItemState::Done).count(),
        threads: threads.iter().map(|t| thread(c, t)).collect(),
    })
}

/// A state as the API writes it.
fn word<T: serde::Serialize>(s: &T) -> String {
    json!(s).as_str().unwrap_or_default().to_string()
}

fn pr_line(p: &PrRef) -> String {
    format!(
        "{} #{} {} ({}) {}",
        p.repo, p.number, p.title, p.state, p.url
    )
}

fn work(i: &WorkItem, p: &Project) -> WorkBrief {
    WorkBrief {
        id: i.id.clone(),
        key: i.key.clone(),
        title: i.title.clone(),
        project: p.name.clone(),
        state: word(&i.state),
        thread: i.thread.clone(),
        updated: iso_of(i.updated),
        link: super::act::item_link(i),
    }
}

async fn work_list(app: &Core, c: &Caller, i: &WorkListIn) -> Out<WorkList> {
    let state = i.state.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let Some(s) = state
        && !["todo", "doing", "review", "done"].contains(&s)
    {
        return Err(no("the state is one of todo, doing, review and done"));
    }
    let named = i.project.as_deref().filter(|p| !p.trim().is_empty());
    let projects: Vec<&Project> = match named {
        Some(p) => vec![c.project(Some(p))?],
        None => {
            let all = c.reach.projects.iter();
            all.filter(|p| p.archived.is_none()).collect()
        }
    };
    let mut items = Vec::new();
    for p in projects {
        let of = app.spaces.list::<WorkItem>(&c.team, Some(&p.id)).await?;
        items.extend(of.into_iter().map(|i| (i, p)));
    }
    items.retain(|(i, _)| state.is_none_or(|s| word(&i.state) == s));
    items.sort_by_key(|(i, _)| std::cmp::Reverse(i.updated));
    let more = items.len() > MAX_LIST;
    items.truncate(MAX_LIST);
    Ok(WorkList {
        items: items.iter().map(|(i, p)| work(i, p)).collect(),
        more,
    })
}

fn thread(c: &Caller, t: &Thread) -> ThreadBrief {
    let project = t.project.as_deref().and_then(|p| c.known(p));
    ThreadBrief {
        id: t.id.clone(),
        space: t.space.clone(),
        title: t.title.clone(),
        project: project.map(|p| p.name.clone()),
        worker: t.worker.clone(),
        state: word(&t.state),
        updated: iso_of(t.updated),
        prs: t.prs.iter().map(pr_line).collect(),
        link: format!("/threads/{}/{}", t.space, t.id),
    }
}

/// The newest threads that the run may see, of `only` or of all its projects
/// and the person's own space. Quick chats are not in it.
async fn threads(app: &Core, c: &Caller, only: Option<&Project>) -> Out<Vec<Thread>> {
    let q = || Query::List {
        kind: "thread".into(),
        parent: None,
        after: None,
        limit: Some(1000),
        desc: true,
    };
    let mut out = app.spaces.list_q::<Thread>(&c.team, q()).await?;
    out.retain(|t| match (only, t.project.as_deref()) {
        (Some(p), Some(id)) => p.id == id,
        (None, Some(id)) => c.known(id).is_some(),
        (_, None) => false,
    });
    if let (None, Some(own)) = (only, &c.reach.own) {
        match app.spaces.list_q::<Thread>(own, q()).await {
            Ok(mine) => out.extend(mine),
            Err(SpaceError::Unavailable(_)) => {}
            Err(e) => return Err(e.into()),
        }
    }
    out.retain(|t| !t.unlisted());
    out.sort_by_key(|t| std::cmp::Reverse(t.updated));
    Ok(out)
}

async fn thread_list(app: &Core, c: &Caller, i: &ThreadListIn) -> Out<ThreadList> {
    let named = i.project.as_deref().filter(|p| !p.trim().is_empty());
    let only = named.map(|p| c.project(Some(p))).transpose()?;
    let mut list = threads(app, c, only).await?;
    list.retain(|t| !i.working || t.works());
    let more = list.len() > MAX_LIST;
    list.truncate(MAX_LIST);
    Ok(ThreadList {
        threads: list.iter().map(|t| thread(c, t)).collect(),
        more,
    })
}

async fn status(app: &Core, c: &Caller, t: &Thread) -> Out<RunStatus> {
    let run = match &t.run {
        Some(r) => app.spaces.get::<Run>(&t.space, r).await?,
        None => None,
    };
    let messages = app.spaces.every::<Message>(&t.space, Some(&t.id)).await?;
    let last = messages
        .iter()
        .rev()
        .find(|m| m.author == AuthorKind::Agent);
    let end = |s: &str| {
        let n = s.chars().count();
        s.chars().skip(n.saturating_sub(1500)).collect::<String>()
    };
    let plan = |r: &Run| {
        let mark = |p: &PlanItem| if p.state == "done" { "x" } else { " " };
        let items = r.plan.iter();
        items.map(|p| format!("[{}] {}", mark(p), p.text)).collect()
    };
    Ok(RunStatus {
        thread: thread(c, t),
        run: run.as_ref().map(|r| word(&r.state)),
        activity: run
            .as_ref()
            .filter(|r| r.state.active())
            .and_then(|r| r.activity.clone()),
        question: run
            .as_ref()
            .and_then(|r| r.question.as_ref())
            .map(|q| q.text.clone()),
        error: run.as_ref().and_then(|r| r.error.clone()),
        plan: run.as_ref().map(plan).unwrap_or_default(),
        last_answer: last.map(|m| end(&m.body)),
    })
}

/// No join ticket, no key, no address: only what helps to answer a question.
async fn deployment(app: &App, c: &Caller) -> Out<DeploymentInfo> {
    let person = c.person()?;
    let nodes = match ether_operations::nodes_of(&app.operations).await {
        Ok(v) => v.nodes,
        // A company's servers are not a person's computers.
        Err(_) => Vec::new(),
    };
    let models = app.spaces.list::<Backend>(DEPLOYMENT, None).await?;
    Ok(DeploymentInfo {
        version: app.version.into(),
        this_node: app.node_name.clone(),
        nodes: nodes
            .into_iter()
            .map(|n| NodeBrief {
                name: n.name,
                online: n.online,
                problem: n.problem,
            })
            .collect(),
        models: models
            .into_iter()
            .filter(|b| ether_http::visible_to(b.person.as_deref(), b.kind.is_personal(), person))
            .map(|b| ModelBrief {
                shared: b.person.is_none(),
                name: b.name,
                default_model: b.default_model,
            })
            .collect(),
    })
}
