//! A sandbox that starts when a person begins to type, before the first
//! message of a new chat (design, `docs/design/remote-runner.md`, section
//! 15). It is a cache: with no message, or with one that needs another
//! sandbox, it goes, and the run starts as always.
//!
//! It has no rights. No run exists, so no run token does; its runner has no
//! stage; its egress key belongs to no run. All of this comes with the run
//! that takes it ([`ether_run_sandboxes::kept::Keeper::pick`]).

use super::*;

impl Runner {
    /// Starts the sandbox for the first message of `person` in `thread`,
    /// which has no ID yet. An error: this person may not start a run there.
    /// The group makes the sandbox in the background.
    pub async fn wait_for(
        self: &Arc<Self>,
        person: &Person,
        thread: &Thread,
        project: Option<&Project>,
    ) -> Result<(), String> {
        let app = self.app.clone();
        let space = thread.space.clone();
        let text = |e: SpaceError| e.to_string();
        let (acts_as, backend, model, worker) =
            actor(&app, Some(person), &space, thread, None, None)
                .await
                .map_err(text)?;
        let now = app.now();
        let run = Run {
            repos: repos_of(project, thread, None).0,
            ..Run::queued(
                new_id("warm"),
                thread,
                acts_as,
                worker,
                backend.id,
                model,
                now,
            )
        };
        // Only to work out what the first run would ask for.
        let (_tx, stop) = tokio::sync::watch::channel(false);
        let mut job = Job::new(self.clone(), space.clone(), run, 1, stop);
        let deployment = app.deployment().await.map_err(text)?;
        let deployment = deployment.ok_or("no deployment")?;
        job.limits = deployment.sandbox_limits;
        if let ActsAs::Agent { agent } = &job.run.acts_as {
            let agent = app.spaces.get::<Agent>(&deployment.team_space, agent).await;
            job.agent = agent.map_err(text)?;
        }
        job.person = person.id.clone();
        job.sandbox_settings(project);
        let Some((group, kind, command)) = job.remote_kind() else {
            return Ok(());
        };
        let egress = job.sandbox_egress(kind).await?;
        let until = app.sandboxes.keeper.waits_until(now);
        let rec = KeptSandbox {
            id: ether_sandbox::sandbox::sandbox_name(&self.deployment, &job.run.id, 1),
            space,
            thread: String::new(),
            project: job.run.project.clone(),
            agent: agent_of(&job.run),
            person: person.id.clone(),
            origin: job.run.id.clone(),
            since: 1,
            born: now,
            print: job.print_of(kind, &command, project, egress.as_ref()),
            node: app.node_id.clone(),
            run: None,
            ready: false,
            acked: 0,
            warm_until: until,
            until,
            idle: now,
            version: 0,
        };
        // A guess takes only memory that nobody needs.
        if let Some(free) = group.free_memory().await
            && !app.sandboxes.slots.fits(free, job.size.memory_mib)
        {
            return Ok(());
        }
        let Some(place) = app.sandboxes.keeper.wait_for(&app.sandboxes, &rec) else {
            return Ok(());
        };
        let (image, listener) = job.image_and_listener(kind);
        let spec = ether_run_sandboxes::remote::RemoteSpec {
            app: None,
            group,
            kind,
            image,
            command,
            deployment: self.deployment.clone(),
            node: self.node_id.clone(),
            space: rec.space.clone(),
            run: rec.origin.clone(),
            epoch: rec.since,
            identity: ether_identity::sandbox::label(&job.run.acts_as),
            listener,
            token_in_env: kind == SandboxKind::Aca,
            gateway_token: String::new(),
            runner_token: String::new(),
            adopt: None,
            acks: Default::default(),
            files: None,
            stage: Default::default(),
            size: job.size,
            docker: job.docker,
            finished: Vec::new(),
            egress,
        };
        app.sandboxes.slots.starts(&rec.id, job.size.memory_mib);
        tokio::spawn(create(app, spec, rec, place));
        Ok(())
    }
}

/// Makes the sandbox, and fills its place with it.
async fn create(
    app: Arc<Runs>,
    mut spec: ether_run_sandboxes::remote::RemoteSpec,
    rec: KeptSandbox,
    place: ether_run_sandboxes::kept::Reserved,
) {
    let made = async {
        let (r, id) = (&rec, &rec.id);
        spec.runner_token = ether_runner_link::token::issue(
            &app.runner_link,
            &spec.deployment,
            &r.space,
            &r.origin,
            id,
            r.since,
        )
        .await
        .map_err(|e| format!("no runner token: {e}"))?;
        // The record first: with it, a crash leaves nothing that the checks
        // of the keeper do not find.
        app.spaces
            .write(&r.space, ether_data::model::insert_cmd(r))
            .await
            .map_err(|e| e.to_string())?;
        let conn = ether_run_sandboxes::kept::no_rights(&app, r);
        let keepalive = Remote::prepare(&spec).await?;
        Ok::<_, String>((conn, keepalive))
    };
    let made = made.await;
    app.sandboxes.slots.started(&rec.id);
    match made {
        Ok((conn, keepalive)) => {
            ether_data::log::log_line(&format!("[{}] waits for a first message", rec.id));
            place.fill(ether_run_sandboxes::kept::Held {
                key: spec.egress.map(|e| (e.key, tokio::time::Instant::now())),
                rec,
                conn: Some(conn),
                keepalive: Some(keepalive),
                fresh: true,
            });
        }
        Err(e) => {
            ether_data::log::log_line(&format!("[{}] no sandbox waits: {e}", rec.id));
            // A run that waits for the place starts its own sandbox now.
            app.sandboxes.keeper.cancel(&rec);
            drop(place);
            app.sandboxes
                .keeper
                .drop_rec(&app, &rec, "it did not start")
                .await;
        }
    }
}
