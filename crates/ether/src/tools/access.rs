//! Who a run is, and what it may see: read again for each tool call.

use super::registry::Who;
use super::{Out, no};
use crate::recall::Reach;
use ether_core::facts::Core;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, Agent, Person, Project, Run, Thread, WorkItem};

pub struct Caller {
    pub run: Run,
    pub who: Who,
    /// The person that the run acts for.
    pub person: Option<Person>,
    /// The agent that the run acts as.
    pub agent: Option<Agent>,
    /// The person's own space and projects, or the one project of the run.
    pub reach: Reach,
    pub team: String,
    /// The run may do nothing any more: the person or the agent lost the
    /// access. The call is recorded, and the answer says why.
    pub refused: Option<String>,
}

/// Who does a write.
pub enum Actor {
    /// The person, by a card that they approved.
    Person(Person),
    /// A run: an agent, or the Assistant for `for_person`.
    Run {
        id: String,
        name: String,
        for_person: Option<Person>,
        project: Option<String>,
    },
}

/// Reads the run and who it is. The scope comes only from what the node
/// keeps: the run, its thread, the person, the agent and the projects.
pub async fn caller(app: &Core, space: &str, run: &str) -> Out<Caller> {
    let gone = || no("this run is gone");
    let run: Run = app.spaces.get(space, run).await?.ok_or_else(gone)?;
    let team = match app.deployment().await? {
        Some(d) => d.team_space,
        None => return Err(gone()),
    };
    let mut refused = None;
    let mut refuse = |why: &str| {
        refused.get_or_insert_with(|| why.to_string());
    };
    let mut person = None;
    let mut agent = None;
    match &run.acts_as {
        ActsAs::Owner { person: id } => {
            person = app.spaces.get::<Person>(DEPLOYMENT, id).await?;
            if person.as_ref().is_none_or(|p| p.inactive || p.removed) {
                refuse("the person of this run has no access to Ether any more");
            }
        }
        ActsAs::Agent { agent: id } => {
            agent = app.spaces.get::<Agent>(&team, id).await?;
            if agent.as_ref().is_none_or(|a| a.stopped) {
                refuse("the agent of this run is stopped");
            }
        }
    }
    let empty = Reach {
        own: None,
        projects: Vec::new(),
    };
    let (who, reach) = match &run.project {
        Some(id) => {
            let project = app.spaces.get::<Project>(&team, id).await?;
            let may = match (&project, &person, &agent) {
                (Some(pr), Some(p), _) => pr.readable_by(p),
                (Some(pr), _, Some(a)) => a.projects.contains(&pr.id),
                _ => false,
            };
            if !may {
                refuse("this run has no access to its project any more");
            }
            let projects = project.filter(|_| may).into_iter().collect();
            (
                match run.helper {
                    Some(_) => Who::Helper,
                    None => Who::Project,
                },
                Reach {
                    own: None,
                    projects,
                },
            )
        }
        None => {
            let thread = app.spaces.get::<Thread>(space, &run.thread).await?;
            let who = match thread.is_some_and(|t| t.quick) {
                _ if run.helper.is_some() => Who::Helper,
                true => Who::QuickChat,
                false => Who::Assistant,
            };
            // The Assistant works only in the person's own space.
            match &person {
                Some(p) if p.space == space && !(p.inactive || p.removed) => {
                    (who, Reach::of(app, p).await?)
                }
                _ => {
                    refuse("this run has no person");
                    (who, empty)
                }
            }
        }
    };
    Ok(Caller {
        run,
        who,
        person,
        agent,
        reach,
        team,
        refused,
    })
}

impl Caller {
    pub fn agent_id(&self) -> Option<String> {
        match &self.run.acts_as {
            ActsAs::Agent { agent } => Some(agent.clone()),
            ActsAs::Owner { .. } => None,
        }
    }

    /// The person of the Assistant.
    pub fn person(&self) -> Out<&Person> {
        self.person
            .as_ref()
            .ok_or_else(|| no("this run has no person"))
    }

    pub fn actor(&self) -> Out<Actor> {
        Ok(Actor::Run {
            id: match (&self.agent, &self.person) {
                (Some(a), _) => a.id.clone(),
                (None, Some(p)) => p.id.clone(),
                _ => return Err(no("this run has no person")),
            },
            name: self.run.worker.clone(),
            for_person: self.person.clone(),
            project: self.run.project.clone(),
        })
    }

    /// The project that the call names: by ID, key, name or repository, among
    /// the projects that the run may see. An agent can leave it out.
    pub fn project(&self, name: Option<&str>) -> Out<&Project> {
        let name = name.map(str::trim).filter(|n| !n.is_empty());
        let Some(name) = name else {
            return match self.who {
                Who::Project => self.reach.projects.first(),
                Who::Helper if self.run.project.is_some() => self.reach.projects.first(),
                _ => None,
            }
            .ok_or_else(|| no("say which project: its name, key or ID"));
        };
        let all = &self.reach.projects;
        let same = |s: &str| s.eq_ignore_ascii_case(name);
        let fits: [&dyn Fn(&Project) -> bool; 4] = [
            &|p| p.id == name,
            &|p| same(&p.key),
            &|p| p.name.to_lowercase() == name.to_lowercase(),
            &|p| p.repos.iter().any(|r| same(&r.name)),
        ];
        for fit in fits {
            let mut found: Vec<&Project> = all.iter().filter(|p| fit(p)).collect();
            // A project that is not archived wins over an archived one.
            if found.iter().any(|p| p.archived.is_none()) {
                found.retain(|p| p.archived.is_none());
            }
            match found.as_slice() {
                [] => {}
                [one] => return Ok(one),
                many => {
                    let ids: Vec<String> = many
                        .iter()
                        .map(|p| format!("{} ({}, {})", p.name, p.key, p.id))
                        .collect();
                    let ids = ids.join("; ");
                    return Err(no(format!("more than one project fits, use the ID: {ids}")));
                }
            }
        }
        // The same words for a project that does not exist and for one that
        // the run may not see.
        Err(no("no such project that this run can see"))
    }

    /// A project that the run may see, by its ID.
    pub fn known(&self, id: &str) -> Option<&Project> {
        self.reach.projects.iter().find(|p| p.id == id)
    }

    /// The work item that the call names, by key or ID.
    pub async fn item(&self, app: &Core, name: &str) -> Out<(WorkItem, &Project)> {
        let name = name.trim();
        let none = || no("no such work item that this run can see");
        if let Some(i) = app.spaces.get::<WorkItem>(&self.team, name).await? {
            let pr = self.known(&i.project).ok_or_else(none)?;
            return Ok((i, pr));
        }
        // The copies of an outside tool have its numbers: `AB#123`.
        let copy = name.to_ascii_uppercase().starts_with("AB#");
        let prefix = match name.rsplit_once('-') {
            Some((p, _)) => p,
            None if copy => "",
            None => return Err(none()),
        };
        // Two projects can have the same key.
        let mut found = Vec::new();
        for pr in &self.reach.projects {
            if copy || pr.key.eq_ignore_ascii_case(prefix) {
                let items = app
                    .spaces
                    .list::<WorkItem>(&self.team, Some(&pr.id))
                    .await?;
                let fit = |i: &WorkItem| i.key.eq_ignore_ascii_case(name);
                found.extend(items.into_iter().find(fit).map(|i| (i, pr)));
            }
        }
        match found.len() {
            0 => Err(none()),
            1 => Ok(found.remove(0)),
            _ => {
                let ids: Vec<String> = found
                    .iter()
                    .map(|(i, p)| format!("{} ({})", i.id, p.name))
                    .collect();
                let ids = ids.join("; ");
                Err(no(format!(
                    "more than one work item has this key, use the ID: {ids}"
                )))
            }
        }
    }

    /// The thread that the call names. A thread of another space or project
    /// gives the same answer as one that does not exist.
    pub async fn thread(&self, app: &Core, i: &ether_data::tool_types::ThreadIn) -> Out<Thread> {
        let id = i.thread.trim();
        let mut spaces: Vec<&str> = self.reach.own.as_deref().into_iter().collect();
        spaces.push(&self.team);
        if let Some(s) = i.space.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            spaces.retain(|x| *x == s);
        }
        for s in spaces {
            if let Some(t) = app.spaces.get::<Thread>(s, id).await? {
                let own = self.reach.own.as_deref() == Some(s);
                if own
                    || t.project
                        .as_deref()
                        .is_some_and(|p| self.known(p).is_some())
                {
                    return Ok(t);
                }
            }
        }
        Err(no("no such thread that this run can see"))
    }
}
