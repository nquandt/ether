//! The start of a run: which sandbox it gets, with what, and what the person
//! sees of it.

use super::*;

/// Whom and what a sandbox works for, in its fingerprint.
pub(super) fn print_for(
    run: &Run,
    person: &str,
    agent: Option<&Agent>,
    project: Option<&Project>,
) -> Value {
    json!({
        "space": run.space,
        "thread": run.thread,
        "person": person,
        "acts_as": run.acts_as,
        "agent_id": agent.map(|a| &a.agent_id),
        "project": project.map(|p| json!({
            "id": p.id, "repos": p.repos,
            "acts_as": p.acts_as, "git": p.git, "needs": p.needs,
        })),
        // Each in its own folder.
        "repos": run.repos.iter().map(|r| json!([r.host, r.name, r.folder])).collect::<Vec<_>>(),
    })
}

/// The egress policy of a sandbox, in its fingerprint: all but the key,
/// which each run has its own of.
pub(super) fn print_egress(e: &ether_run_sandboxes::remote::SandboxEgress) -> Value {
    json!([
        e.ruled,
        e.bypass,
        e.github,
        format!("{:?}", e.trust),
        format!("{:?}", e.rewrite_to)
    ])
}

impl Job {
    /// The image and the node's address for a sandbox of `kind`.
    pub(super) fn image_and_listener(
        &self,
        kind: SandboxKind,
    ) -> (String, ether_run_sandboxes::remote::Listener) {
        match (kind, &self.r.aca_runs) {
            (SandboxKind::Aca, Some(a)) => (
                a.image.clone(),
                ether_run_sandboxes::remote::Listener::At {
                    host: a.host.clone(),
                    port: a.port,
                    tls: a.tls,
                },
            ),
            _ => (
                ether_run_sandboxes::remote::image_of(kind),
                ether_run_sandboxes::remote::Listener::Local(self.r.listener),
            ),
        }
    }

    /// The fingerprint of the sandbox that this run would make: a kept one
    /// is used again only if its own is equal. Everything that decides what
    /// is in a sandbox, what it may reach, and for whom.
    pub(super) fn print_of(
        &self,
        kind: SandboxKind,
        command: &[String],
        project: Option<&Project>,
        egress: Option<&ether_run_sandboxes::remote::SandboxEgress>,
    ) -> String {
        let (image, listener) = self.image_and_listener(kind);
        // A local address is one node's, and so are the sandboxes behind it:
        // they end with the node. A shared group has the gateway's name.
        let listener = match listener {
            ether_run_sandboxes::remote::Listener::Local(_) => "local".to_string(),
            at => format!("{at:?}"),
        };
        ether_run_sandboxes::kept::print(&json!({
            "node": [env!("CARGO_PKG_VERSION"), ether_runner_protocol::VERSIONS],
            "deployment": self.r.deployment,
            "for": print_for(&self.run, &self.person, self.agent.as_ref(), project),
            "kind": kind,
            "image": image,
            "command": command,
            "listener": listener,
            "egress": egress.map(print_egress),
            "size": self.size,
            "docker": self.docker,
            "setup": self.setup,
        }))
    }

    /// The windows of the run's sandbox if it goes idle at `now`.
    pub(super) fn windows(&self, ruled: bool, now: u64) -> Option<(u64, u64)> {
        let born = self.kept.as_ref().map_or(self.run.started, |k| k.born);
        self.app()
            .sandboxes
            .keeper
            .windows(&self.app().sandboxes, born, ruled, now)
    }

    /// Brings the kept sandbox to this run. An error is what `run_inner`
    /// returns: the end of the run, or a second go with a new sandbox.
    pub(super) async fn reuse(
        &mut self,
        spec: ether_run_sandboxes::remote::RemoteSpec,
        held: ether_run_sandboxes::kept::Held,
        note: Option<String>,
        lost: &mut tokio::sync::watch::Receiver<bool>,
    ) -> Result<Remote, Result<End, String>> {
        let app = self.r.app.clone();
        let rec = held.rec.clone();
        let fresh = held.fresh;
        let mut stop = self.stop.clone();
        let r = tokio::select! {
            r = Remote::reuse(spec, held) => r.map_err(Err),
            _ = stop.wait_for(|s| *s) => Err(Ok(End::Handover)),
            _ = lost.wait_for(|l| *l) => Err(Ok(End::Fenced)),
            _ = stop_wanted(&app, &self.space, &self.run.id) => Err(Ok(End::Stopped)),
        };
        let why = match r {
            Ok(r) => {
                let step = (
                    StepKind::Setup,
                    match (app.company(), fresh) {
                        (true, true) => "Set up the sandbox".to_string(),
                        (false, true) => format!("Set up on {}", app.node_name),
                        (true, false) => "Continued in the same sandbox".to_string(),
                        (false, false) => {
                            format!("Continued in the same sandbox on {}", app.node_name)
                        }
                    },
                    note,
                );
                let ready = ether_run_sandboxes::kept::edit(&rec, json!({"ready": true}));
                let title = "Woke the thread's sandbox";
                let mut woke = match fresh {
                    // Its runner is there, and tells the rest.
                    true => self.created(),
                    false => self.start_step(StartWhat::Wake, StartState::Done, title, None),
                };
                woke["activity"] = json!("Working");
                match self
                    .commit_and(Some(step), woke, None, Vec::new(), vec![ready])
                    .await
                {
                    Ok(out) => {
                        self.kept = out.first().and_then(ether_run_sandboxes::kept::edited);
                        return Ok(r);
                    }
                    Err(e) => Err(e),
                }
            }
            Err(e) => e,
        };
        run_tokens::finish(&self.token).await;
        let end = match why {
            Ok(end) => {
                app.sandboxes
                    .keeper
                    .drop_rec(&app, &rec, "its run ended")
                    .await;
                Ok(end)
            }
            Err(e) => {
                app.sandboxes.keeper.drop_rec(&app, &rec, &e).await;
                self.again = true;
                Err(e)
            }
        };
        Err(end)
    }

    /// The egress layer of the run's sandbox: on a local group when the
    /// node's proxy sends the ruled hosts to the egress gateway (with the
    /// deployment CA), on the ACA group when `aca.egress_gateway` names the gateway.
    pub(super) async fn sandbox_egress(
        &self,
        kind: SandboxKind,
    ) -> Result<Option<ether_run_sandboxes::remote::SandboxEgress>, String> {
        let Some(eg) = &self.r.egress else {
            return Ok(None);
        };
        let cfg = eg.config();
        let mut rewrite_to = None;
        let trust = match kind {
            SandboxKind::Aca => {
                let Some(to) = self
                    .r
                    .aca_runs
                    .as_ref()
                    .and_then(|a| a.egress_gateway.clone())
                else {
                    return Ok(None);
                };
                rewrite_to = Some(to);
                ether_run_sandboxes::remote::Trust::File(
                    ether_run_sandboxes::remote::ACA_EGRESS_CA_FILE.into(),
                )
            }
            _ => {
                if !(self.r.egress_local && cfg.intercept) {
                    return Ok(None);
                }
                let ca = eg
                    .ca()
                    .await
                    .map_err(|e| format!("the deployment's egress CA: {e}"))?;
                ether_run_sandboxes::remote::Trust::Pem(ca.cert_pem().to_string())
            }
        };
        // First, as on ACA the first rule that matches wins.
        let mut ruled = self
            .r
            .app
            .private_feeds
            .hosts(self.run.project.as_deref())
            .await
            .map_err(|e| format!("the private feeds: {e}"))?;
        for h in ether_egress::settings::ruled::ruled_hosts(cfg) {
            if !ruled.contains(&h) {
                ruled.push(h);
            }
        }
        Ok(Some(ether_run_sandboxes::remote::SandboxEgress {
            ruled,
            bypass: cfg.bypass.clone(),
            github: cfg.github.to_string(),
            key: ether_sandbox::sandbox::Secret::new(ether_egress::new_key()),
            trust,
            rewrite_to,
        }))
    }

    /// The sandbox group, kind and runner command for a run through the
    /// runner, or none for the stdio path: the node has no group, or its
    /// kind does not run the runner yet (see [`runner_command`]). The stdio
    /// path has one repository at most.
    #[allow(clippy::type_complexity)]
    pub(super) fn remote_kind(
        &self,
    ) -> Option<(
        Arc<dyn ether_sandbox::sandbox::SandboxGroup>,
        SandboxKind,
        Vec<String>,
    )> {
        let group = self.r.group.clone()?;
        if self.r.sandbox == SandboxKind::Aca && self.r.aca_runs.is_none() {
            return None;
        }
        // Several repositories and a setup command need the runner, also
        // where nothing else does.
        let runner = self.run.repos.len() > 1 || self.setup.is_some();
        let image = self.r.sandbox == SandboxKind::Microsandbox;
        let command = runner_command(self.r.sandbox, &self.r.app.data_dir)
            .or_else(|| (image && runner).then(|| vec!["ether-runner".into()]))?;
        Some((group, self.r.sandbox, command))
    }

    /// The person whose history this run may search: only the Assistant in
    /// the person's own space (no project, acting as the person).
    pub(super) async fn recall_person(&self) -> Option<String> {
        if self.run.project.is_some() {
            return None;
        }
        let ActsAs::Owner { person } = &self.run.acts_as else {
            return None;
        };
        let p = self
            .app()
            .spaces
            .get::<Person>(ether_data::model::DEPLOYMENT, person)
            .await
            .ok()
            .flatten()?;
        (p.space == self.space).then_some(p.id)
    }

    /// The rules of a quick chat, if the run's thread is one.
    pub(super) async fn quick_rules(&self) -> Option<String> {
        let t = self
            .app()
            .spaces
            .get::<Thread>(&self.space, &self.run.thread)
            .await
            .ok()
            .flatten()?;
        ether_data::quick::rules(&t)
    }

    /// What the project sets for this run's sandbox.
    pub(super) fn sandbox_settings(&mut self, project: Option<&Project>) {
        let own = project.map(|p| p.sandbox.clone()).unwrap_or_default();
        self.size = own.size(self.run.more_room.as_ref(), &self.limits);
        self.docker = own.docker_size(&self.limits);
        self.setup = own.setup.clone().map(|command| StageSetup {
            command,
            limit_ms: own.setup_limit_ms(&self.limits),
        });
    }

    /// A new sandbox: its start begins with nothing. With no turn to come,
    /// the run has none.
    pub(super) fn begin_start(&mut self) {
        self.run.start = (!self.run.ship_only).then(|| Start::new(self.run.step + 1));
    }

    /// Whether the agent waits for the sandbox.
    pub(super) fn starting(&self) -> bool {
        self.run.start.as_ref().is_some_and(|s| s.ready.is_none())
    }

    /// The patch with the run's start.
    pub(super) fn start_patch(&self) -> Value {
        match &self.run.start {
            Some(s) => json!({"start": s}),
            None => json!({}),
        }
    }

    pub(super) fn start_step(
        &mut self,
        what: StartWhat,
        state: StartState,
        title: &str,
        detail: Option<String>,
    ) -> Value {
        if let Some(s) = &mut self.run.start {
            s.set(what, state, title, detail, now_ms());
        }
        self.start_patch()
    }

    /// The sandbox is made; its runner dials now.
    pub(super) fn created(&mut self) -> Value {
        self.start_step(
            StartWhat::Create,
            StartState::Done,
            "Created the sandbox",
            None,
        );
        self.start_step(
            StartWhat::Connect,
            StartState::Running,
            "Waiting for the sandbox to connect",
            None,
        )
    }

    /// A reattached run whose sandbox was still starting.
    pub(super) fn start_there(&mut self) -> Value {
        let now = now_ms();
        let Some(s) = self.run.start.as_mut().filter(|s| s.ready.is_none()) else {
            return json!({});
        };
        let first = |s: &&mut ether_data::start_steps::StartStep| {
            matches!(
                s.what,
                StartWhat::Create | StartWhat::Connect | StartWhat::Wake
            ) && s.state == StartState::Running
        };
        for x in s.steps.iter_mut().filter(first) {
            x.state = StartState::Done;
            x.ended = Some(now.max(x.started));
        }
        self.start_patch()
    }

    /// The agent begins: the patch, if it had not begun.
    pub(super) fn start_ready(&mut self) -> Option<Value> {
        let s = self.run.start.as_mut()?;
        s.ready(now_ms()).then(|| self.start_patch())
    }

    pub(super) fn end_start(&mut self, state: StartState) -> Value {
        match self.run.start.as_mut() {
            Some(s) if s.ready.is_none() => s.end(state, now_ms()),
            _ => return json!({}),
        }
        self.start_patch()
    }
}
