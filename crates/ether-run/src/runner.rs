//! Runs: placement, the run loop with a commit after each model call and
//! each tool call, resume on another node, and the PR loop.
//!
//! A run has a session lease with an epoch (`RunTake`). Every commit carries
//! the epoch, so the leader refuses a commit from a node that lost the run.

use ether_git::hosts::Host;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::process::Command;

use crate::Runs;
use ether_api::tools::tool_title;
use ether_core::facts::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::failure::{FailedTry, Failure};
use ether_data::model::{Cmd, DEPLOYMENT, Query, merge};
use ether_data::notice::Notice;
use ether_data::sandbox_settings::SandboxLimits;
use ether_data::start_steps::{Start, StartState, StartWhat};
use ether_data::tool_types::Who;
use ether_data::types::*;
use ether_data::util::{is_seed, key_id, month_of, new_id, now_ms, random_hex, title_of};
use ether_run_sandboxes::remote::Remote;
use ether_run_tokens as run_tokens;
use ether_run_tokens::Why as Limit;
use ether_runner_protocol::{CheckpointRepo, StageSetup};
use ether_runs::{
    actor, change_of, diff_cmd, diff_entry, diff_key, diff_repos, finished_of, parent_ended,
    read_late, repos_of, stop_parked,
};
use ether_sandbox::harness::{Pi, SandboxKind, Spec};
use ether_sandbox::sandbox::Size;

mod drive;
mod end;
mod git;
mod place;
mod ship;
mod start;
mod texts;
mod waiting;

/// The hosts this run's sandbox sends through the egress gateway, before the
/// node's built-in rules are added.
pub fn egress_hosts(
    mut hosts: Vec<String>,
    cfg: &ether_egress::settings::EgressConfig,
) -> Vec<String> {
    for host in ether_egress::settings::ruled::ruled_hosts(cfg) {
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    hosts
}

/// The egress-policy part of the sandbox fingerprint. The per-run key is
/// intentionally excluded, just as it is from the full fingerprint.
pub fn egress_policy_fingerprint(egress: &ether_run_sandboxes::remote::SandboxEgress) -> String {
    ether_run_sandboxes::kept::print(&start::print_egress(egress))
}

use end::*;
use git::*;
use place::*;
use ship::*;
use texts::*;
pub use texts::{CONTINUE_MOVED, CONTINUE_RETRY, prompt_text};

// ---- The runner on each node ----

pub struct Runner {
    pub app: Arc<Runs>,
    pub sandbox: SandboxKind,
    /// The gateway base as a sandbox sees it.
    pub gateway: String,
    /// The session lease of a run; the node renews it at a third of this.
    pub run_lease: Duration,
    /// How often it looks for a run to take, if nothing wakes it.
    pub turn: Duration,
    /// The microsandbox home of the node (`msb_home` in the config).
    pub msb_home: Option<std::path::PathBuf>,
    /// The limits of a run on the model gateway.
    pub gateway_limits: ether_data::parts::GatewayLimits,
    /// The limits of a run on the Git route.
    pub git_limits: ether_data::parts::GitLimits,
    /// The folder of the Git mirror cache, if it is on.
    pub git_mirror: Option<PathBuf>,
    /// How long a run that waits on a question keeps its sandbox
    /// (`sandbox_idle_ms`); then it parks.
    pub idle: Duration,
    /// The runs of this node that wait on a question, with the time since
    /// when, and the one that `place` asked to park now for a queued run.
    pub idle_runs: Idle,
    /// The sandbox group of this machine. A run whose kind can run
    /// `ether-runner` goes through it (see [`runner_command`]); none: every
    /// run takes the stdio path.
    pub group: Option<Arc<dyn ether_sandbox::sandbox::SandboxGroup>>,
    /// The deployment and this node, for sandbox names and labels.
    pub deployment: String,
    pub node_id: String,
    /// The node's sandbox listener (the gateway listener).
    pub listener: std::net::SocketAddr,
    /// The image and the node's address for runs on the ACA sandbox group,
    /// from the node setting `aca`; none: no runs on it.
    pub aca_runs: Option<ether_sandbox::sandbox::aca::AcaRuns>,
    /// The node's egress gateway (see [`ether_egress`]).
    pub egress: Option<Arc<ether_egress::NodeEgress>>,
    /// The local group's egress proxy sends the ruled hosts' calls to the
    /// egress gateway.
    pub egress_local: bool,
}

/// The harness of a run: Pi over stdio on this node, or `ether-runner` in a
/// sandbox of the node's group. Both take Pi's RPC commands and give Pi's
/// events, so the run's lifecycle code is the same for both.
pub enum Harness {
    Local(Box<Pi>),
    Remote(Box<Remote>),
}

impl Harness {
    pub async fn send(&mut self, v: Value) -> std::io::Result<()> {
        match self {
            Harness::Local(p) => p.send(v).await,
            Harness::Remote(r) => {
                r.send(&v);
                Ok(())
            }
        }
    }

    pub async fn next(&mut self) -> Option<Value> {
        match self {
            Harness::Local(p) => p.next().await,
            Harness::Remote(r) => r.next().await,
        }
    }

    pub fn exit_reason(&self) -> String {
        match self {
            Harness::Local(p) => p.exit_reason(),
            Harness::Remote(r) => r.exit_reason(),
        }
    }

    /// The run's `runstate` now: the harness session, and through the
    /// runner the files of the same step.
    pub fn state(&self) -> Option<Value> {
        match self {
            Harness::Local(p) => p.session().map(|s| json!({"session": s})),
            Harness::Remote(r) => r.state(),
        }
    }

    pub async fn stop(self) {
        match self {
            Harness::Local(p) => (*p).stop().await,
            Harness::Remote(r) => r.stop().await,
        }
    }
}

/// The command that starts `ether-runner` in a sandbox of `kind`, or none
/// where the kind does not run it on this node yet:
///
/// - host (tests only): the command in `ETHER_HOST_RUNNER`, else in the
///   file `host-runner.json` of the data folder, a JSON array such as
///   `["node", "<checkout>/runner/src/main.ts"]`; the host kind has no image
///   to take the runner from.
/// - microsandbox: the image's `ether-runner`.
///   `ETHER_SANDBOX_RUNNER=0` goes back to Pi over stdio, which has open
///   internet access and loses more after a power cut; it goes away in a
///   release after 0.1.22.
/// - aca: the image's `ether-runner` (the image is the node setting
///   `aca.image`; a node whose `aca` lacks a setting for runs has no slots,
///   see `check_slots` in `node_group.rs` of `ether`).
pub fn runner_command(kind: SandboxKind, data_dir: &Path) -> Option<Vec<String>> {
    match kind {
        SandboxKind::Host => std::env::var("ETHER_HOST_RUNNER")
            .ok()
            .or_else(|| std::fs::read_to_string(data_dir.join("host-runner.json")).ok())
            .and_then(|v| serde_json::from_str::<Vec<String>>(&v).ok())
            .filter(|c| !c.is_empty()),
        SandboxKind::Microsandbox => (std::env::var("ETHER_SANDBOX_RUNNER").as_deref() != Ok("0"))
            .then(|| vec!["ether-runner".to_string()]),
        SandboxKind::Aca => Some(vec!["ether-runner".to_string()]),
    }
}

/// The runs of a node that wait on a question (see [`Runner::idle_runs`]).
#[derive(Default)]
pub struct Idle {
    since: std::sync::Mutex<std::collections::BTreeMap<String, tokio::time::Instant>>,
    park: std::sync::Mutex<Option<String>>,
}

impl Idle {
    fn start(&self, run: &str) {
        self.since
            .lock()
            .expect("lock")
            .insert(run.to_string(), tokio::time::Instant::now());
    }

    fn end(&self, run: &str) {
        self.since.lock().expect("lock").remove(run);
        let mut p = self.park.lock().expect("lock");
        if p.as_deref() == Some(run) {
            *p = None;
        }
    }

    fn any(&self) -> bool {
        !self.since.lock().expect("lock").is_empty()
    }

    /// Asks the run that has waited longest to park, unless a park is
    /// under way. True if one was asked.
    fn park_oldest(&self) -> bool {
        let mut p = self.park.lock().expect("lock");
        if p.is_some() {
            return false;
        }
        let since = self.since.lock().expect("lock");
        *p = since
            .iter()
            .min_by_key(|(_, t)| **t)
            .map(|(id, _)| id.clone());
        p.is_some()
    }

    fn asked(&self, run: &str) -> bool {
        self.park.lock().expect("lock").as_deref() == Some(run)
    }
}

struct Job {
    r: Arc<Runner>,
    space: String,
    run: Run,
    epoch: u64,
    work: PathBuf,
    token: RunToken,
    agent: Option<Agent>,
    /// The node stops: hand the run over.
    stop: tokio::sync::watch::Receiver<bool>,
    /// A message for Pi when the run resumes.
    note: Option<String>,
    /// For each steer of the turn: what the run had read before it.
    steers: Vec<u64>,
    /// Since when the run waits on a question with its sandbox up.
    idle_since: Option<tokio::time::Instant>,
    /// The run's sandbox is there: reattach to it, no new sandbox.
    adopt: Option<ether_run_sandboxes::remote::Adopt>,
    /// The acks of a run through the runner: each commit holds them.
    acks: Option<Arc<ether_run_sandboxes::remote::Acks>>,
    /// Removes the step files that no commit names any more.
    keeper: Option<ether_checkpoints::Keeper>,
    /// A released sandbox's connection: it gets `moved` once the lease is
    /// free (a drain).
    moving: Option<ether_runner_link::RunnerConn>,
    /// The kept record of the run's sandbox, if an earlier run of the
    /// thread made it (see [`ether_run_sandboxes::kept`]).
    kept: Option<KeptSandbox>,
    /// The sandbox of the run that is done: it stays for the next one.
    idle: Option<ether_run_sandboxes::remote::Idle>,
    /// What a next run must equal to use the sandbox of this one.
    print: String,
    /// The person that the thread's runs act for.
    person: String,
    /// The kept sandbox was of no use: `run_inner` goes again, with a new
    /// one.
    again: bool,
    no_reuse: bool,
    /// The entries of the run's diff object (see [`diff_repos`]).
    diff: Vec<Value>,
    /// The project's default for the changes at the end of a message.
    when_done: WhenDone,
    /// The shell command of the next step to commit.
    command: Option<String>,
    /// What the run waits for, as its activity shows it.
    waits: Option<Limit>,
    /// The model's service took no calls for too long: no retry at once.
    no_retry: bool,
    /// The gateway's count of the run's model calls.
    meter: Option<Arc<ether_usage::Meter>>,
    /// The size of the run's sandbox, and the setup command that it runs.
    size: Size,
    /// The size of its Docker VM, if it has Docker.
    docker: Option<Size>,
    setup: Option<StageSetup>,
    limits: SandboxLimits,
    /// The shell command that the agent runs now, for the text of a failure.
    during: Option<String>,
    /// The commands whose silence the person knows of: one notification each.
    told_quiet: std::collections::HashSet<String>,
}

enum End {
    Done,
    Stopped,
    Fenced,
    /// The node stops; another node resumes the run.
    Handover,
    /// The run waited on a question past the idle window (or its slot went
    /// to a queued run): the session is saved, the sandbox stops, and the
    /// answer resumes the run on any node.
    Parked,
}

impl Job {
    fn new(
        r: Arc<Runner>,
        space: String,
        run: Run,
        epoch: u64,
        stop: tokio::sync::watch::Receiver<bool>,
    ) -> Self {
        let work = r.app.data_dir.join("work").join(&run.id);
        Job {
            r,
            space,
            run,
            epoch,
            work,
            token: RunToken::new(),
            agent: None,
            stop,
            note: None,
            steers: Vec::new(),
            idle_since: None,
            adopt: None,
            acks: None,
            keeper: None,
            moving: None,
            kept: None,
            idle: None,
            print: String::new(),
            person: String::new(),
            again: false,
            no_reuse: false,
            diff: Vec::new(),
            when_done: WhenDone::default(),
            command: None,
            waits: None,
            no_retry: false,
            meter: None,
            size: Size::default(),
            docker: None,
            setup: None,
            limits: SandboxLimits::default(),
            during: None,
            told_quiet: Default::default(),
        }
    }

    fn app(&self) -> &Runs {
        &self.r.app
    }

    /// A fenced commit: a step, a change to the run, and the harness state.
    async fn commit(
        &mut self,
        step: Option<(StepKind, String, Option<String>)>,
        patch: Value,
        state: Option<Value>,
    ) -> Result<(), String> {
        self.commit_with(step, patch, state, Vec::new()).await
    }

    /// [`Job::commit`] with outside effects for the outbox, in the same
    /// write: they are carried out once the commit is durable.
    async fn commit_with(
        &mut self,
        step: Option<(StepKind, String, Option<String>)>,
        patch: Value,
        state: Option<Value>,
        effects: Vec<ether_data::model::NewEffect>,
    ) -> Result<(), String> {
        self.commit_and(step, patch, state, effects, Vec::new())
            .await
            .map(drop)
    }

    /// [`Job::commit_with`] and `more` commands in one write: all of it or
    /// nothing. The answers of `more`.
    async fn commit_and(
        &mut self,
        step: Option<(StepKind, String, Option<String>)>,
        patch: Value,
        state: Option<Value>,
        effects: Vec<ether_data::model::NewEffect>,
        more: Vec<Cmd>,
    ) -> Result<Vec<Value>, String> {
        let now = now_ms();
        let mut patch = patch;
        let (step_v, sid, seq) = match step {
            Some((kind, title, detail)) => {
                let seq = self.run.step + 1;
                let s = Step {
                    id: format!("{}-{seq:06}", self.run.id),
                    run: self.run.id.clone(),
                    seq,
                    kind,
                    title,
                    detail,
                    command: self.command.take(),
                    node: self.app().node_name.clone(),
                    created: now,
                };
                patch["step"] = json!(seq);
                (
                    Some(serde_json::to_value(&s).expect("steps serialize")),
                    Some(s.id),
                    seq,
                )
            }
            None => (None, None, 0),
        };
        patch["updated"] = json!(now);
        // Through the runner: the commit holds what the run has taken, so
        // a new owner starts after it (see `ether_run_sandboxes::remote::Acks`).
        let held = self.acks.as_ref().map(|a| a.held());
        if let Some(h) = held {
            patch["runner_ack"] = json!(h);
        }
        let files = state.as_ref().and_then(ether_checkpoints::manifest_of);
        let cmd = Cmd::RunCommit {
            id: self.run.id.clone(),
            epoch: self.epoch,
            step: step_v,
            sort: seq as i64,
            step_id: sid,
            patch: patch.clone(),
            state,
            effects,
        };
        let alone = more.is_empty();
        let cmd = match alone {
            true => cmd,
            false => Cmd::Batch {
                cmds: std::iter::once(cmd).chain(more).collect(),
                effects: Vec::new(),
            },
        };
        let out = self
            .app()
            .spaces
            .write(&self.space, cmd)
            .await
            .map_err(|e| e.to_string())?;
        if let (Some(a), Some(h)) = (&self.acks, held) {
            a.committed(h);
        }
        if let (Some(k), Some(f)) = (&self.keeper, files) {
            k.committed(f);
        }
        let (out, more) = match out {
            Value::Array(mut a) if !alone && !a.is_empty() => {
                let more = a.split_off(1);
                (a.remove(0), more)
            }
            out => (out, Vec::new()),
        };
        // The store may number the step after one that the leader added.
        let seq = out.as_u64().unwrap_or(seq);
        if seq > 0 {
            self.run.step = seq;
            patch["step"] = json!(seq);
        }
        // Keep the local copy in step with what was committed.
        let mut v = serde_json::to_value(&self.run).expect("runs serialize");
        ether_data::model::merge_obj("run", &mut v, &patch);
        if let Ok(r) = serde_json::from_value(v) {
            self.run = r;
        }
        Ok(more)
    }

    async fn thread_patch(&self, patch: Value) {
        let _ = self
            .app()
            .spaces
            .patch::<Thread>(&self.space, &self.run.thread, patch)
            .await;
    }

    async fn run(&mut self) -> Result<End, String> {
        let app = self.r.app.clone();
        let resumed = self.run.state != RunState::Queued;
        // A run that waits on a question: its answer, or it parks again. A
        // reattached run goes on where it is: its runner has the question.
        let adopt = self.adopt.is_some();
        let waiting =
            !adopt && self.run.state == RunState::NeedsInput && self.run.ui_request.is_some();
        let moved = moved_text(&self.run, &app.node_name, app.company());
        let mut patch = json!({"holder_name": app.node_name, "parked": false, "waiting": null});
        // A Stop can come between the take and this write: keep the request.
        if !waiting && !adopt {
            patch["state"] = json!(RunState::Running);
            patch["activity"] = json!("Setting up");
            // An earlier try can have stopped in the middle of a wait.
            patch["waits_on"] = Value::Null;
            patch["ui_request"] = Value::Null;
        }
        let step = moved.map(|t| (StepKind::Note, t, None));
        self.commit(step, patch, None).await?;
        // A reattached run can wait on a question: that stays as it is.
        if !waiting && !self.waits_now() {
            self.thread_patch(json!({"state": ThreadState::Running}))
                .await;
        }

        // The lease renewal.
        let (lost_tx, mut lost) = tokio::sync::watch::channel(false);
        let renew = Renewal({
            let app = app.clone();
            let (space, id, epoch) = (self.space.clone(), self.run.id.clone(), self.epoch);
            let ttl = self.r.run_lease;
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(ttl / 3).await;
                    let cmd = Cmd::RunRenew {
                        id: id.clone(),
                        node: app.node_id.clone(),
                        epoch,
                        now: app.now(),
                        ttl: ttl.as_millis() as u64,
                    };
                    match app.spaces.write(&space, cmd).await {
                        Ok(_) => {}
                        Err(SpaceError::Refused(_)) => {
                            let _ = lost_tx.send(true);
                            return;
                        }
                        Err(SpaceError::Unavailable(_)) => {}
                    }
                }
            })
        });
        let res = match waiting {
            true => self.wait_for_answer(&mut lost).await,
            false => Ok(None),
        };
        let res = match res {
            Ok(None) => loop {
                self.again = false;
                let res = self.run_inner(resumed, &mut lost).await;
                if !self.again {
                    break res;
                }
                // With a new sandbox now, from the checkpoint. The old run
                // token is dead.
                self.no_reuse = true;
                self.token = RunToken::new();
            },
            Ok(Some(end)) => Ok(end),
            Err(e) => Err(e),
        };
        drop(renew);
        res
    }

    async fn run_inner(
        &mut self,
        resumed: bool,
        lost: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<End, String> {
        let app = self.r.app.clone();
        let backend = app
            .spaces
            .get::<Backend>(DEPLOYMENT, &self.run.backend)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("the run's model is gone")?;
        let deployment = app.deployment().await.map_err(|e| e.to_string())?;
        self.limits = deployment
            .as_ref()
            .map(|d| d.sandbox_limits)
            .unwrap_or_default();
        let team = deployment.map(|d| d.team_space).unwrap_or_default();
        if let ActsAs::Agent { agent } = &self.run.acts_as {
            self.agent = app
                .spaces
                .get::<Agent>(&team, agent)
                .await
                .map_err(|e| e.to_string())?;
        }

        // The harness: Pi over stdio on this node, or ether-runner in a
        // sandbox of the node's group (see `ether_run_sandboxes::remote`). The Assistant's
        // recall tools work on both: through the runner, each call goes to
        // the gateway's tool route on the runner connection.
        let recall_person = self.recall_person().await;
        let project = match &self.run.project {
            Some(p) => app.spaces.get::<Project>(&team, p).await.ok().flatten(),
            None => None,
        };
        self.sandbox_settings(project.as_ref());
        let remote = self.remote_kind();
        if remote.is_none() && self.run.repos.len() > 1 {
            return Err(
                "this machine cannot run a task with several repositories: its sandbox kind \
                 has no ether-runner"
                    .into(),
            );
        }

        // The workspace. On the stdio path: a fresh full clone here, with
        // the saved diff on top. Through the runner: the runner clones in
        // its sandbox through the Git route, and the node keeps no clone.
        let _ = std::fs::remove_dir_all(&self.work);
        std::fs::create_dir_all(&self.work).map_err(|e| e.to_string())?;
        let ws = self.work.join("repo");
        // The sandbox of this lease acts as the run's identity: bound here,
        // in the deployment's records, before any call on its behalf. A
        // reattach keeps the sandbox, and its binding.
        let mut adopt = self.adopt.clone().filter(|_| remote.is_some());
        self.when_done = project.as_ref().map(|p| p.when_done).unwrap_or_default();
        let sandbox_egress = match &remote {
            Some((_, kind, _)) => self.sandbox_egress(*kind).await?,
            None => None,
        };
        if let Some((_, kind, command)) = &remote {
            self.person = app
                .spaces
                .get::<Thread>(&self.space, &self.run.thread)
                .await
                .map_err(|e| e.to_string())?
                .map(|t| t.created_by)
                .unwrap_or_default();
            self.print = self.print_of(*kind, command, project.as_ref(), sandbox_egress.as_ref());
        }
        if let Some(a) = &adopt
            && a.origin.is_some()
        {
            self.kept = app
                .spaces
                .get::<KeptSandbox>(&self.space, &a.sandbox)
                .await
                .map_err(|e| e.to_string())?;
        }
        // The sandbox of the thread's last turn, if it still is as this run
        // would make it (see `ether_run_sandboxes::kept`), or the new one that waits for
        // this message: its print has no thread.
        let mut reuse = None;
        let typist = match &remote {
            Some((_, kind, command)) if self.run.helper.is_none() && !self.run.ship_only => {
                let thread = std::mem::take(&mut self.run.thread);
                let egress = sandbox_egress.as_ref();
                let print = self.print_of(*kind, command, project.as_ref(), egress);
                self.run.thread = thread;
                Some((self.person.clone(), print))
            }
            _ => None,
        };
        if remote.is_some()
            && adopt.is_none()
            && !resumed
            && self.run.retries == 0
            && !self.no_reuse
            && let Some(mut t) = app
                .sandboxes
                .keeper
                .pick(
                    &app.sandboxes,
                    &self.space,
                    &self.run.thread,
                    &self.run.id,
                    &self.print,
                    typist.as_ref().map(|(p, print)| (&**p, &**print)),
                )
                .await
            && let Some(h) = t.held.take()
        {
            let (id, run, who) = (&h.rec.id, &self.run.id, &self.run.acts_as);
            let bound = match h.fresh {
                true => ether_identity::sandbox::bind(&app, id, &self.space, run, who).await,
                false => ether_identity::sandbox::rebind(&app, id, &self.space, run, who).await,
            };
            match bound {
                Ok(()) => reuse = Some((t, h)),
                Err(e) => {
                    app.sandboxes
                        .keeper
                        .drop_rec(&app, &h.rec, &e.to_string())
                        .await;
                }
            }
        }
        let fresh = reuse.as_ref().is_some_and(|(_, h)| h.fresh);
        // This run has its slot; the warm sandboxes have the rest.
        if remote.is_some() {
            app.sandboxes.keeper.make_room(&app.sandboxes).await;
        }
        let sandbox = match (&adopt, &reuse) {
            (Some(a), _) => a.sandbox.clone(),
            (_, Some((_, h))) => h.rec.id.clone(),
            _ => ether_sandbox::sandbox::sandbox_name(&self.r.deployment, &self.run.id, self.epoch),
        };
        if reuse.is_none() {
            ether_identity::sandbox::bind(
                &app,
                &sandbox,
                &self.space,
                &self.run.id,
                &self.run.acts_as,
            )
            .await
            .map_err(|e| e.to_string())?;
        }
        std::fs::create_dir_all(&ws).map_err(|e| e.to_string())?;
        let v = app
            .spaces
            .query(
                &self.space,
                Query::Get {
                    kind: "diff".into(),
                    id: self.run.id.clone(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        self.diff = diff_repos(&v, &self.run);
        // A run of an older version does not know its host.
        let mut whole = false;
        for r in &mut self.run.repos {
            let host = project
                .iter()
                .flat_map(|p| &p.repos)
                .find(|x| x.name.eq_ignore_ascii_case(&r.name))
                .map(|x| x.host);
            if let Some(h) = host.filter(|h| *h != r.host) {
                r.host = h;
                if let Some(pr) = &mut r.pr {
                    pr.host = h;
                }
                whole = true;
            }
        }
        let (gits, no_git) = self.gits(&sandbox).await?;
        if remote.is_none()
            && let Some(g) = gits.first()
        {
            use {StartState::*, StartWhat::Clone};
            // Before the "Set up" step, whose number the start has.
            self.begin_start();
            let what = format!("Cloning {}", g.repo.name);
            let patch = self.start_step(Clone, Running, &what, None);
            self.commit(None, patch, None).await?;
            let merged = self.clone_here(g, &ws).await?;
            let what = format!("Cloned {}", g.repo.name);
            let patch = self.start_step(Clone, Done, &what, None);
            self.commit(None, patch, None).await?;
            // Besides the answer of the person, if there is one.
            if let Some(merged) = merged {
                self.note = Some(match self.note.take() {
                    Some(n) => format!("{n}\n\n{merged}"),
                    None => merged,
                });
            }
        }
        let branch = gits.first().and_then(|g| g.repo.branch.clone());
        for g in &gits {
            if let Some(r) = self.run.repos.iter_mut().find(|r| r.key() == g.repo.key()) {
                r.base = g.repo.base.clone();
                r.branch = g.repo.branch.clone();
            }
        }
        let setup_title = match adopt {
            Some(_) if app.company() => "Reattached to the sandbox".to_string(),
            None if app.company() => "Set up the sandbox".to_string(),
            Some(_) => format!("Reattached on {}", app.node_name),
            None => format!("Set up on {}", app.node_name),
        };
        // Entry by entry: the outbox may write the PR of an earlier try now.
        let repos = match whole {
            true => json!(self.run.repos),
            false => json!({"set": gits.iter().map(|g| json!({
                "host": g.repo.host, "name": g.repo.name, "folder": g.repo.folder,
                "base": g.repo.base, "branch": g.repo.branch,
            })).collect::<Vec<_>>()}),
        };
        let mut setup = json!({"repos": repos, "activity": "Starting the sandbox"});
        if adopt.is_none() {
            // The command of the sandbox before it is gone.
            setup["quiet"] = Value::Null;
        }
        if remote.is_some() {
            // The run's current sandbox, and the acks from the store: a
            // fresh sandbox starts at 0, a reattach where the store is.
            let acked = match (&adopt, &reuse) {
                (Some(_), _) => self.run.runner_ack,
                (_, Some((_, h))) => h.rec.acked,
                _ => 0,
            };
            self.acks = Some(ether_run_sandboxes::remote::Acks::stored(acked));
            setup["runner_sandbox"] = json!(sandbox);
            if adopt.is_some() {
                setup["activity"] = match self.waits_now() {
                    true => json!(self.waiting_activity()),
                    false => json!("Working"),
                };
            }
        }
        if reuse.is_some() && !fresh {
            self.begin_start();
            let title = "Waking the thread's sandbox";
            merge(
                &mut setup,
                &self.start_step(StartWhat::Wake, StartState::Running, title, None),
            );
        } else if adopt.is_some() {
            // It is there already, and its runner tells the rest.
            merge(&mut setup, &self.start_there());
        } else {
            if remote.is_some() || gits.is_empty() {
                self.begin_start();
            }
            let title = "Creating the sandbox";
            merge(
                &mut setup,
                &self.start_step(StartWhat::Create, StartState::Running, title, None),
            );
        }
        let branch_note = branch.map(|b| format!("Branch {b}"));
        let mut held = None;
        if let Some((_taken, mut h)) = reuse {
            // The claim: the record and the run change in one write, so of
            // this and a give-up one wins.
            let mut claim = json!({"run": self.run.id, "ready": false, "node": app.node_id});
            let mut place = None;
            if fresh {
                // From now on it is a sandbox of this thread.
                claim["thread"] = json!(self.run.thread);
                claim["print"] = json!(self.print);
                place = Some(Cmd::Touch {
                    kind: "kept".into(),
                    id: h.rec.id.clone(),
                    parent: Some(self.run.thread.clone()),
                    patch: json!({}),
                });
            } else {
                setup["activity"] = json!("Waking the sandbox");
            }
            let claim = std::iter::once(ether_run_sandboxes::kept::edit(&h.rec, claim));
            match self
                .commit_and(None, setup, None, Vec::new(), claim.chain(place).collect())
                .await
            {
                Ok(out) => {
                    h.rec = out
                        .first()
                        .and_then(ether_run_sandboxes::kept::edited)
                        .ok_or("a bad kept record")?;
                }
                Err(e) => {
                    ether_data::log::log_line(&format!(
                        "[{sandbox}] the kept sandbox was not taken: {e}"
                    ));
                    self.again = true;
                    return Err(e);
                }
            }
            adopt = Some(ether_run_sandboxes::remote::Adopt {
                sandbox: h.rec.id.clone(),
                since: h.rec.since,
                origin: Some(h.rec.origin.clone()),
            });
            held = Some(h);
        } else {
            self.commit(
                Some((StepKind::Setup, setup_title, branch_note.clone())),
                setup,
                None,
            )
            .await?;
        }

        // Only to ship: the stdio path has all it needs in the clone.
        if self.run.ship_only && remote.is_none() {
            if let Some(g) = gits.first() {
                self.ship(g, &ws).await?;
            }
            return Ok(End::Done);
        }

        // The harness.
        let st = app
            .spaces
            .query(
                &self.space,
                Query::Get {
                    kind: "runstate".into(),
                    id: self.run.id.clone(),
                },
            )
            .await
            .map_err(|e| e.to_string())?;
        let session = st["session"].as_str().map(String::from);
        let fresh_from_prev = st["fresh"].as_bool() == Some(true);
        // Again at each start: the mode or the model may be other than when
        // the run was made.
        if let ActsAs::Owner { person } = &self.run.acts_as {
            let team = app.deployment().await.map_err(|e| e.to_string())?;
            let team = team.and_then(|d| d.mode) == Some(ether_data::types::Mode::Team);
            if !backend.is_personal() && !backend.serves_person(person, team) {
                return Err(ether_data::parts::OWN_MODEL.into());
            }
        }
        let secret = app.secret(&backend.id).await.map_err(|e| e.to_string())?;
        let (api, mut route) =
            ether_model_gateway::route_for(&backend, &self.run.acts_as, &self.run.model, secret)?;
        route.recall = recall_person;
        let recall = route.recall.is_some();
        let model_entry = ether_model_hosts::pi_models::entry(
            route.kind,
            route.provider.as_deref(),
            api,
            &self.run.model,
            backend.catalog_name(&self.run.model),
        );
        let quick = self.quick_rules().await;
        // The calls of the run so far (a resumed run keeps its count): the
        // seq of its last audit record.
        let earlier = app
            .spaces
            .every::<ether_data::types::GatewayCall>(&self.space, Some(&self.run.id))
            .await
            .unwrap_or_default();
        let calls = earlier.last().map_or(0, |c| c.seq);
        let refused_public_hosts = app
            .spaces
            .every::<EgressCall>(&self.space, Some(&self.run.id))
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|call| call.result == "refused: public host")
            .map(|call| call.host)
            .collect::<Vec<_>>();
        run_tokens::open_run_with_refused_public_hosts(
            &self.token,
            route,
            self.r.gateway_limits,
            run_tokens::RunAudit {
                core: app.core.clone(),
                space: self.space.clone(),
                run: self.run.id.clone(),
                calls,
            },
            refused_public_hosts,
        );
        let meter = run_tokens::meter(&self.token);
        meter.start(
            ether_model_gateway::prices(&backend),
            self.run.counted,
            &earlier,
        );
        self.meter = Some(meter);
        // The Git route of the run on the same token: the runner's clone,
        // fetch and push go through it (the stdio path still clones here).
        let mut stage_repos = Vec::new();
        if !gits.is_empty() {
            let git_calls = app
                .spaces
                .query(
                    &self.space,
                    Query::List {
                        kind: "gitcall".into(),
                        parent: Some(self.run.id.clone()),
                        after: None,
                        after_id: None,
                        limit: Some(1),
                        desc: true,
                    },
                )
                .await
                .ok()
                .and_then(|v| v[0]["seq"].as_u64())
                .unwrap_or(0);
            let mut routes = Vec::new();
            for g in &gits {
                let route = g.ctx.route(
                    &self.run,
                    &sandbox,
                    &g.repo,
                    project.as_ref(),
                    self.r.git_limits,
                    self.r.git_mirror.clone(),
                );
                // Through the egress layer the sandbox clones the real URL and
                // the egress gateway maps it to the route; else the route's
                // `/git/<run token>/` form on the runner's local forward.
                let remote = match (&sandbox_egress, &route.public) {
                    (Some(_), Some(public)) => public.clone(),
                    _ => route.name.clone(),
                };
                let key = g.repo.key();
                let saved = self.diff.iter().find(|e| diff_key(e) == key);
                stage_repos.push(ether_runner_protocol::StageRepo {
                    folder: g.repo.folder.clone(),
                    remote,
                    base: g.repo.base.clone().unwrap_or_default(),
                    branch: g.repo.branch.clone().unwrap_or_default(),
                    author: ether_runner_protocol::GitAuthor {
                        name: g.ctx.author.0.clone(),
                        email: g.ctx.author.1.clone(),
                    },
                    diff: saved.and_then(|e| {
                        ether_run_sandboxes::remote::saved_diff(
                            e["restore"].as_str(),
                            e["start"].as_str(),
                        )
                    }),
                    change: change_of(&st, &key),
                    // A helper works at the commit of its parent's change.
                    kept: g.repo.kept || self.run.helper.is_some(),
                });
                routes.push(route);
            }
            run_tokens::open_gits(&self.token, routes, git_calls);
        }
        // Whose saved change is finished work, by key and folder. In a
        // folder that is not in the list any more, nothing is there.
        let mut finished: Vec<(String, String)> = Vec::new();
        for r in &self.run.repos {
            if !change_of(&st, &r.key()) {
                finished.push((r.key(), r.folder.clone()));
            }
        }
        for k in finished_of(&st) {
            if !finished.iter().any(|(f, _)| *f == k) {
                finished.push((k, String::new()));
            }
        }
        // The runner registers the tools of the registry; the stdio path has
        // only the older recall tools.
        let who = match (&self.run.project, &quick) {
            _ if self.run.helper.is_some() => Who::Helper,
            (Some(_), _) => Who::Project,
            (None, Some(_)) => Who::QuickChat,
            (None, None) => Who::Assistant,
        };
        let tools = remote.is_some().then_some(who);
        let mut instructions = self.instructions(recall, tools, quick.as_deref());
        if tools.is_some() {
            instructions.push_str(&self.thread_tag_rules(who).await);
        }
        let mut run_tools = (app.tools.list)(who, !self.run.repos.is_empty());
        // Only through the runner: a wait must last over a stop of the node.
        if remote.is_some()
            && let Some(n) = ether_helpers::offered(&app, &self.run)
                .await
                .map_err(|e| e.to_string())?
        {
            run_tools.extend(ether_helpers::tools());
            instructions.push_str(&ether_helpers::rules(n));
        }
        let has_session = session.is_some();
        let mut pi = match remote {
            Some((group, kind, command)) => {
                let (work, _) = ether_run_sandboxes::remote::folders(kind);
                let (image, listener) = self.image_and_listener(kind);
                // The runner's token names the run that made the sandbox.
                let origin = adopt.as_ref().and_then(|a| a.origin.as_deref());
                let since = adopt.as_ref().map_or(self.epoch, |a| a.since);
                let scope = ether_checkpoints::Scope {
                    deployment: self.r.deployment.clone(),
                    space: self.space.clone(),
                    thread: self.run.thread.clone(),
                    owner: ether_identity::sandbox::label(&self.run.acts_as),
                    meter: Default::default(),
                };
                if adopt.is_none() || fresh {
                    ether_checkpoints::sweep(
                        &app.step_files,
                        &scope,
                        &self.run.id,
                        self.epoch,
                        &st,
                    )
                    .await;
                }
                self.keeper = Some(ether_checkpoints::Keeper::start(
                    app.step_files.clone(),
                    scope.clone(),
                    &st,
                ));
                let files =
                    ether_checkpoints::stage(&app.step_files, &st, self.run.helper.is_some()).await;
                instructions.push_str(KEEP_FOLDER);
                let runner_token = match ether_runner_link::token::issue(
                    &app.runner_link,
                    &self.r.deployment,
                    &self.space,
                    origin.unwrap_or(&self.run.id),
                    &sandbox,
                    since,
                )
                .await
                {
                    Ok(t) => t,
                    Err(e) => {
                        run_tokens::finish(&self.token).await;
                        return Err(format!("no runner token: {e}"));
                    }
                };
                let restore = ((adopt.is_none() || fresh) && has_session).then(|| {
                    ether_run_sandboxes::kept::restore_note(!stage_repos.is_empty())
                        + &self.left_note()
                });
                let spec = ether_run_sandboxes::remote::RemoteSpec {
                    app: Some(app.sandboxes.clone()),
                    group,
                    kind,
                    image,
                    command,
                    deployment: self.r.deployment.clone(),
                    node: self.r.node_id.clone(),
                    space: self.space.clone(),
                    run: self.run.id.clone(),
                    epoch: self.epoch,
                    identity: ether_identity::sandbox::label(&self.run.acts_as),
                    listener,
                    // The ACA egress cannot add a header to the upgrade.
                    token_in_env: kind == SandboxKind::Aca,
                    gateway_token: self.token.to_string(),
                    egress: sandbox_egress.clone(),
                    runner_token,
                    adopt: adopt.clone(),
                    acks: self.acks.clone().unwrap_or_default(),
                    files: Some(scope),
                    size: self.size,
                    docker: self.docker,
                    stage: ether_runner_protocol::Stage {
                        work: work.into(),
                        instructions,
                        model: self.run.model.clone(),
                        model_entry: Some(model_entry),
                        api: api.into(),
                        tools: run_tools,
                        session: ether_run_sandboxes::remote::saved_session(session),
                        answer: None,
                        restore,
                        git: None,
                        diff: None,
                        files: Some(files),
                        repos: (!stage_repos.is_empty()).then_some(stage_repos),
                        ship_only: self.run.ship_only,
                        setup: self.setup.clone(),
                    },
                    finished,
                };
                if let Some(h) = held {
                    match self.reuse(spec, h, branch_note, lost).await {
                        Ok(r) => Harness::Remote(Box::new(r)),
                        Err(r) => return r,
                    }
                } else {
                    match Remote::start(spec).await {
                        Ok(r) => {
                            if adopt.is_none() {
                                let patch = self.created();
                                self.commit(None, patch, None).await?;
                            }
                            Harness::Remote(Box::new(r))
                        }
                        Err(e) => {
                            run_tokens::finish(&self.token).await;
                            return Err(e);
                        }
                    }
                }
            }
            None => {
                let spec = Spec {
                    run: self.run.id.clone(),
                    kind: self.r.sandbox,
                    workspace: ws.clone(),
                    home: self.work.join("pi"),
                    gateway: self.r.gateway.clone(),
                    token: self.token.to_string(),
                    api: api.into(),
                    model: self.run.model.clone(),
                    model_entry,
                    instructions,
                    recall,
                    repo: !self.run.repos.is_empty(),
                    session,
                    msb_home: self.r.msb_home.clone(),
                    size: self.size,
                };
                let pi = match Pi::start(&spec).await {
                    Ok(p) => p,
                    Err(e) => {
                        run_tokens::finish(&self.token).await;
                        return Err(format!("the sandbox did not start: {e}"));
                    }
                };
                Harness::Local(Box::new(pi))
            }
        };
        // Its memory is in use now: a next run sees that in what is free.
        app.sandboxes.slots.started(&self.run.id);
        if !no_git.is_empty() && self.adopt.is_none() {
            let mut told = String::from(
                "Ether could not clone these repositories, so their folders are not there:\n",
            );
            for (name, why) in &no_git {
                told.push_str(&format!("- {name}: {why}\n"));
                let title = format!("Could not clone {name}");
                let step = (StepKind::Error, title, Some(why.clone()));
                self.commit(Some(step), json!({}), None).await?;
            }
            self.note = Some(match self.note.take() {
                Some(n) => format!("{told}\n{n}"),
                None => told,
            });
        }
        if let (Harness::Local(_), false) = (&pi, self.run.ship_only) {
            // Pi is there at once: it has no connection to wait for.
            let title = "Created the sandbox";
            self.start_step(StartWhat::Create, StartState::Done, title, None);
            let patch = self.start_ready().unwrap_or_else(|| json!({}));
            self.commit(None, patch, None).await?;
            if self.setup.is_some() {
                let step = (
                    StepKind::Error,
                    "The setup command did not run".to_string(),
                    Some("The sandbox of this machine has no ether-runner, which runs it.".into()),
                );
                self.commit(Some(step), json!({}), None).await?;
            }
        }
        let res = if self.run.ship_only {
            self.commit(None, json!({"activity": "Opening the PR"}), None)
                .await
                .map(|()| End::Done)
        } else {
            self.drive(&mut pi, &ws, resumed && !fresh_from_prev, has_session, lost)
                .await
        };
        // Through the runner, the end of a run happens while the sandbox is
        // still there: park saves the session, ship pushes through the Git
        // route (which needs the run token).
        let mut res = res;
        if let Harness::Remote(r) = &mut pi {
            // No reconnect in time with the sandbox still there: in a shared
            // group another gateway may reach it; hand over, keep it.
            if res.is_err() && r.gave_up_alive() && app.sandboxes.slots.group_shared() {
                res = Ok(End::Handover);
            }
            match &res {
                Ok(End::Parked) => {
                    if let Err(e) = r.park().await {
                        res = Err(e);
                    }
                }
                // A helper pushes nothing: its change stays in the store, for
                // its parent.
                Ok(End::Done) if self.run.helper.is_some() => {
                    let saved = self.save_changes(&r.changes()).await;
                    let end = match saved {
                        Ok(s) => self.commit(None, s, r.state()).await,
                        Err(e) => Err(e),
                    };
                    if let Err(e) = end {
                        res = Err(e);
                    }
                }
                Ok(End::Done) if !gits.is_empty() => {
                    if let Some(s) = r.state() {
                        let _ = self.commit(None, json!({}), Some(s)).await;
                    }
                    let now = r.changes();
                    let end = match self.keeps(&now) {
                        true => self.keep(&now).await,
                        false => self.ship_remote(&gits, r).await,
                    };
                    if let Err(e) = end {
                        res = Err(e);
                    }
                }
                _ => {}
            }
        }
        let shipped = matches!(pi, Harness::Remote(_));
        let state = pi.state();
        // In a shared group the sandbox outlives this node's hold on the
        // run: at a drain (or when another node took the run) it is let go,
        // not destroyed, and the next owner adopts it.
        let shared = app.sandboxes.slots.group_shared();
        match pi {
            Harness::Remote(r) if shared && matches!(res, Ok(End::Handover | End::Fenced)) => {
                let conn = r.release();
                if matches!(res, Ok(End::Handover)) {
                    self.moving = Some(conn);
                }
            }
            // The next message of the thread goes on in it. It is idle only
            // once the run is done in the store (see `Job::finish`).
            Harness::Remote(r)
                if matches!(res, Ok(End::Done))
                    && r.reusable()
                    && self.windows(r.ruled(), app.now()).is_some() =>
            {
                self.idle = Some(r.keep());
            }
            pi => {
                // The record goes first: nothing may find the sandbox.
                self.forget_kept().await;
                pi.stop().await
            }
        }
        run_tokens::finish(&self.token).await;
        // The calls that no message of the runner told of.
        if !matches!(res, Ok(End::Fenced)) {
            self.book_rest().await;
        }
        let end = res?;
        if matches!(end, End::Fenced) {
            return Ok(End::Fenced);
        }
        if let Some(s) = state
            && let Err(e) = self.commit(None, json!({}), Some(s)).await
            && let Some(idle) = self.idle.take()
        {
            // The checkpoint is the state: with none, the sandbox goes.
            self.end_idle(idle, &format!("its session was not saved: {e}"))
                .await;
        }
        if matches!(end, End::Stopped | End::Handover | End::Parked) {
            return Ok(end);
        }
        if !shipped
            && self.run.helper.is_none()
            && let Some(g) = gits.first()
        {
            let now = [self.diff(&ws).await?];
            if self.keeps(&now) {
                self.keep(&now).await?;
            } else {
                self.ship(g, &ws).await?;
            }
        }
        Ok(End::Done)
    }
}

/// The run token of one try, with the egress key that is bound to it. The try
/// ends it and waits for its audit; the drop is for a task that fails before.
struct RunToken(String);

impl RunToken {
    fn new() -> RunToken {
        RunToken(random_hex(24))
    }
}

impl std::ops::Deref for RunToken {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl Drop for RunToken {
    fn drop(&mut self) {
        run_tokens::close(&self.0);
    }
}

/// The task that renews the lease of a run. It ends with the task of the run,
/// however that ends: else the run stays with this node, and nobody does it.
struct Renewal(tokio::task::JoinHandle<()>);

impl Drop for Renewal {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::drive::end_choice;
    use super::start::{print_egress, print_for};
    use super::*;

    fn a_run(state: RunState) -> Run {
        serde_json::from_value(json!({
            "id": "run-1", "space": "default", "thread": "th-1",
            "acts_as": {"kind": "owner", "person": "p-1"},
            "worker": "Rook", "backend": "be-1", "model": "m", "state": state,
            "step": 0, "plan": [], "holder": "", "holder_name": "",
            "lease_epoch": 1, "lease_until": 0, "spent_cents": 0, "tokens": 0,
            "started": 1, "updated": 1
        }))
        .expect("a run")
    }

    /// Any change of whom a sandbox works for, or with which project
    /// settings, changes its fingerprint.
    #[test]
    fn the_fingerprint_covers_identity_and_project_settings() {
        let run = || -> Run {
            serde_json::from_value(json!({
                "id": "r1", "space": "s1", "thread": "t1", "project": "p1",
                "acts_as": {"kind": "agent", "agent": "ag1"},
                "worker": "Dev", "backend": "b", "model": "m", "state": "queued",
                "step": 0, "plan": [], "holder": "", "holder_name": "", "lease_epoch": 0,
                "lease_until": 0, "repo": "o/r", "base": "main", "branch": null, "pr": null,
                "changes": null, "spent_cents": 0, "tokens": 0, "question": null,
                "error": null, "activity": null, "started": 1, "updated": 1
            }))
            .unwrap()
        };
        let project = || -> Project {
            serde_json::from_value(json!({
                "id": "p1", "space": "s1", "name": "Notes", "key": "NOT", "host": "github",
                "repo": "o/r", "default_branch": "main",
                "acts_as": {"kind": "agent", "agent": "ag1"},
                "members": ["ana"], "next_item": 1, "created": 1
            }))
            .unwrap()
        };
        let print = |r: &Run, who: &str, p: &Project| {
            ether_run_sandboxes::kept::print(&print_for(r, who, None, Some(p)))
        };
        let base = print(&run(), "ana", &project());
        // The next run of the thread: the same.
        let mut next = run();
        next.id = "r2".into();
        next.started = 2;
        next.repos[0].branch = Some("ether/x".into());
        assert_eq!(print(&next, "ana", &project()), base);

        assert_ne!(print(&run(), "bob", &project()), base);
        let owner = ActsAs::Owner {
            person: "ana".into(),
        };
        let runs: [fn(&mut Run); 4] = [
            |r| r.thread = "t2".into(),
            |r| r.space = "s2".into(),
            |r| r.repos[0].name = "o/other".into(),
            |r| {
                r.acts_as = ActsAs::Agent {
                    agent: "ag2".into(),
                }
            },
        ];
        for change in runs {
            let mut r = run();
            change(&mut r);
            assert_ne!(print(&r, "ana", &project()), base);
        }
        let mut r = run();
        r.acts_as = owner.clone();
        assert_ne!(print(&r, "ana", &project()), base);
        let projects: [fn(&mut Project); 6] = [
            |p| p.id = "p2".into(),
            |p| p.repos[0].name = "o/other".into(),
            |p| p.repos[0].default_branch = "dev".into(),
            |p| p.repos.push(p.repos[0].clone()),
            |p| {
                p.git = Some(ether_data::types::ProjectGit {
                    limits: None,
                    protected: vec!["release".into()],
                })
            },
            |p| p.needs.labels = vec!["gpu".into()],
        ];
        for change in projects {
            let mut p = project();
            change(&mut p);
            assert_ne!(print(&run(), "ana", &p), base);
        }
        let mut p = project();
        p.acts_as = owner;
        assert_ne!(print(&run(), "ana", &p), base);
    }

    #[test]
    fn the_fingerprint_covers_the_egress_policy_but_not_the_key() {
        let egress = || ether_run_sandboxes::remote::SandboxEgress {
            ruled: vec!["github.com".into()],
            bypass: Vec::new(),
            github: "on".into(),
            key: ether_sandbox::sandbox::Secret::new(ether_egress::new_key()),
            trust: ether_run_sandboxes::remote::Trust::Pem("ca".into()),
            rewrite_to: None,
        };
        let base = print_egress(&egress());
        assert_eq!(print_egress(&egress()), base, "each run has its own key");
        let mut e = egress();
        e.github = "off".into();
        assert_ne!(print_egress(&e), base);
        let mut e = egress();
        e.ruled.push("feed.example".into());
        assert_ne!(print_egress(&e), base);
        let mut e = egress();
        e.bypass.push("pinned.example".into());
        assert_ne!(print_egress(&e), base);
        let mut e = egress();
        e.trust = ether_run_sandboxes::remote::Trust::Pem("another ca".into());
        assert_ne!(print_egress(&e), base);
    }

    #[test]
    fn which_runs_a_node_may_take() {
        let now = 1_000;
        let mut q = a_run(RunState::Queued);
        assert!(claimable(&q, now));
        q.lease_until = now + 1;
        assert!(!claimable(&q, now), "taken; its first commit is on the way");
        q.lease_until = now - 1;
        assert!(
            claimable(&q, now),
            "its node stopped before the first commit"
        );
        let mut r = a_run(RunState::Running);
        r.lease_until = now + 1;
        assert!(!claimable(&r, now), "its node renews the lease");
        r.lease_until = now - 1;
        assert!(claimable(&r, now), "its node stopped");

        let mut w = a_run(RunState::NeedsInput);
        w.lease_until = now - 1;
        assert!(claimable(&w, now), "not parked: its node stopped");
        w.parked = true;
        assert!(!claimable(&w, now), "parked, no answer");
        w.answer = Some("yes".into());
        assert!(claimable(&w, now), "the answer is in");
        w.answer = None;
        w.stop_requested = true;
        assert!(claimable(&w, now), "a Stop is in");
        w.lease_until = now + 1;
        assert!(!claimable(&w, now), "a node holds it");
        for s in [
            RunState::Done,
            RunState::Failed,
            RunState::Stopped,
            RunState::Paused,
        ] {
            assert!(!claimable(&a_run(s), now));
        }
    }

    /// The idle window on the paused clock: a waiting run parks at the end
    /// of `sandbox_idle_ms` (10 min by default), or at once when `place`
    /// wants its slot for a queued run.
    #[tokio::test(start_paused = true)]
    async fn a_waiting_run_parks_after_the_idle_window() {
        let window = Duration::from_secs(600);
        let idle = Idle::default();
        idle.start("run-a");
        tokio::time::advance(Duration::from_secs(60)).await;
        idle.start("run-b");
        let since = |id: &str| idle.since.lock().unwrap()[id];
        tokio::time::advance(Duration::from_secs(530)).await;
        assert!(!park_due(since("run-a"), window, idle.asked("run-a")));
        tokio::time::advance(Duration::from_secs(10)).await;
        assert!(park_due(since("run-a"), window, false), "10 min for run-a");
        assert!(!park_due(since("run-b"), window, false));

        // Out of slots: the oldest waiting run parks first, one at a time.
        assert!(idle.park_oldest());
        assert!(idle.asked("run-a") && !idle.asked("run-b"));
        assert!(!idle.park_oldest(), "one park at a time");
        idle.end("run-a");
        assert!(idle.park_oldest());
        assert!(idle.asked("run-b"));
        assert!(park_due(since("run-b"), window, idle.asked("run-b")));
        idle.end("run-b");
        assert!(!idle.any());
        assert!(!idle.park_oldest(), "nothing to park");
    }

    /// A partial clone broke the first real run on GitHub: the checkout
    /// fetched the files without the token and git asked for a username.
    #[test]
    fn the_workspace_is_a_full_clone_with_the_token() {
        let args = clone_args("http.extraheader=AUTHORIZATION: x", "https://h/r.git", "r");
        assert!(!args.iter().any(|a| a.starts_with("--filter")), "{args:?}");
        assert_eq!(&args[..2], &["-c", "http.extraheader=AUTHORIZATION: x"]);
        assert!(args.contains(&"https://h/r.git"));
    }

    #[test]
    fn plan_marks_the_first_open_item_as_doing() {
        let p = plan_of("Plan:\n- [x] read\n- [ ] edit\n- [ ] test\n");
        let states: Vec<_> = p.iter().map(|x| x.state.as_str()).collect();
        assert_eq!(states, ["done", "doing", "todo"]);
    }

    #[test]
    fn titles_and_slugs() {
        assert_eq!(
            title_of("\n  Retry failed payouts\nmore"),
            "Retry failed payouts"
        );
        assert_eq!(
            ether_runs::slug("Retry failed payouts, please!"),
            "retry-failed-payouts-please"
        );
    }

    fn msg(author: AuthorKind, body: &str, created: u64) -> Message {
        Message {
            id: format!("m{created}"),
            thread: "th-1".into(),
            author,
            author_id: "p-1".into(),
            author_name: "P".into(),
            body: body.into(),
            from: None,
            client_id: None,
            created,
            tools: Vec::new(),
        }
    }

    /// The print of a change is that of its lines, not of where it is.
    #[test]
    fn a_kept_print_is_of_the_change_itself() {
        let at = |blob: &str, line: u32, text: &str| {
            kept_print(&format!(
                "diff --git a/x b/x\nindex {blob}..2 100644\n--- a/x\n+++ b/x\n@@ -{line} +{line} @@\n-a\n+{text}\n"
            ))
        };
        assert_eq!(at("1", 3, "b"), at("7", 9, "b"));
        assert_ne!(at("1", 3, "b"), at("1", 3, "c"));
        // Threads store the print: with another form of it, each kept change
        // looks like a new one, and Ether pushes it. The bytes are escapes, so
        // no replacement in these files can change both the text and the code.
        let stored = "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n\x40\x40 -3 +3 \x40\x40 fn main() {\n-a\n+b\n";
        let print = "6e1c79f639c005647aa1cba0ed0ec9e87b9cffdf85e78a24aef4d25925181bc7";
        assert_eq!(kept_print(stored), print);
    }

    /// The stdio path's tools are the ones of the runner path, in words too:
    /// the agent hears the same on both.
    #[test]
    fn the_tools_for_the_end_of_a_message_are_the_same_on_both_paths() {
        let ts = ether_sandbox::harness::END_EXTENSION;
        for t in ether_run_sandboxes::remote::end_tools() {
            assert!(ts.contains(&format!("name: \"{}\"", t.name)), "{}", t.name);
            assert!(ts.contains(&t.description), "{}", t.description);
            assert!(end_choice(&t.name, &json!({})).is_some());
        }
        assert!(ts.contains(ether_run_sandboxes::remote::KEEP_ANSWER));
        assert!(ts.contains(ether_run_sandboxes::remote::OPEN_PR_ANSWER));
        let c = end_choice("keep_changes", &json!({"reason": " Not yet "})).unwrap();
        assert_eq!(c.what, WhenDone::Keep);
        assert_eq!(c.reason.as_deref(), Some("Not yet"));
        assert_eq!(end_choice("write", &json!({"reason": "x"})), None);
    }

    /// Kept changes in the node's clone, on a branch that moved on: merged,
    /// or conflicts for the agent, or an error with no agent to solve them.
    #[tokio::test]
    async fn kept_changes_go_on_a_branch_that_moved_on() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let commit = [
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.invalid",
            "commit",
            "-qam",
            "x",
        ];
        let file = ws.join("a.txt");
        git(&ws, &["init", "-q"]).await.unwrap();
        git(&ws, &["config", "core.autocrlf", "false"])
            .await
            .unwrap();
        std::fs::write(&file, "1\n2\n3\n4\n5\n6\n7\n8\n9\n").unwrap();
        git(&ws, &["add", "-A"]).await.unwrap();
        git(&ws, &commit).await.unwrap();
        std::fs::write(&file, "one\n2\n3\n4\n5\n6\n7\n8\n9\n").unwrap();
        let text = git(&ws, &["diff", "--binary"]).await.unwrap();
        let patch = tmp.path().join("kept.diff");
        std::fs::write(&patch, &text).unwrap();
        let patch = patch.to_string_lossy().into_owned();

        // Another line changed on the branch.
        std::fs::write(&file, "1\n2\n3\n4\n5\n6\n7\n8\nnine\n").unwrap();
        git(&ws, &commit).await.unwrap();
        assert_eq!(merge_kept(&ws, "app", &patch, &text, true).await, Ok(None));
        let now = std::fs::read_to_string(&file).unwrap();
        assert_eq!(now, "one\n2\n3\n4\n5\n6\n7\n8\nnine\n");

        // The same line changed on the branch.
        git(&ws, &["reset", "-q", "--hard"]).await.unwrap();
        std::fs::write(&file, "uno\n2\n3\n4\n5\n6\n7\n8\nnine\n").unwrap();
        git(&ws, &commit).await.unwrap();
        let e = merge_kept(&ws, "app", &patch, &text, true)
            .await
            .unwrap_err();
        assert!(e.contains("send a message"), "{e}");
        git(&ws, &["reset", "-q", "--hard"]).await.unwrap();
        let note = merge_kept(&ws, "app", &patch, &text, false).await.unwrap();
        assert!(note.as_deref().unwrap().contains("app/a.txt"), "{note:?}");
        let now = std::fs::read_to_string(&file).unwrap();
        assert!(now.contains("uno") && now.contains("one"), "{now}");
    }

    /// Runs and projects from before this field read as they worked then.
    #[test]
    fn stored_runs_with_no_choice_for_their_changes_load() {
        let r = a_run(RunState::Done);
        assert!(r.end_choice.is_none() && r.kept.is_none() && !r.ship_only);
        assert_eq!(WhenDone::default(), WhenDone::OpenPr);
    }

    /// A retry or a move that goes on from the saved session with nothing
    /// new still sends a turn: a continue instruction, never "".
    #[test]
    fn a_resume_with_nothing_new_sends_a_continue_instruction() {
        let msgs = vec![
            msg(AuthorKind::Person, "Fix the build", 10),
            msg(AuthorKind::Agent, "Working on it", 20),
        ];
        // A retry (queued again) from the saved session: all seen.
        assert_eq!(prompt_text(&msgs, 20, true, false, None), CONTINUE_RETRY);
        // The session saw the person's message; the agent's own is in it.
        assert_eq!(prompt_text(&msgs, 10, true, false, None), CONTINUE_RETRY);
        // A run that moved to another node.
        assert_eq!(prompt_text(&msgs, 20, true, true, None), CONTINUE_MOVED);
        assert_eq!(prompt_text(&msgs, 20, false, true, None), CONTINUE_MOVED);
        // A new message, or a note, is the turn.
        let mut more = msgs.clone();
        more.push(msg(AuthorKind::Person, "Also the docs", 30));
        assert_eq!(prompt_text(&more, 20, true, false, None), "Also the docs");
        assert_eq!(
            prompt_text(
                &msgs,
                20,
                true,
                true,
                Some("The answer to your question: yes".into())
            ),
            "The answer to your question: yes"
        );
        // No session: the whole thread.
        assert_eq!(
            prompt_text(&msgs, 0, false, false, None),
            "Fix the build\n\n(Your earlier answer) Working on it"
        );
    }
}
