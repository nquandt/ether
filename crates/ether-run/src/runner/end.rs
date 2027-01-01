//! The end of a run, and what becomes of its sandbox.

use super::*;

/// Returns once the person asked run `id` to stop.
pub(super) async fn stop_wanted(app: &Core, space: &str, id: &str) {
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        if let Ok(Some(r)) = app.spaces.get::<Run>(space, id).await
            && r.stop_requested
        {
            return;
        }
    }
}

pub(super) async fn title_of_run(app: &Core, space: &str, thread: &str) -> String {
    app.spaces
        .get::<Thread>(space, thread)
        .await
        .ok()
        .flatten()
        .map(|t| t.title)
        .unwrap_or_else(|| "task".into())
}

impl Job {
    /// Deletes the kept record of the run's sandbox, if it has one. A record
    /// that stays is the keeper's to end: its run is over.
    pub(super) async fn forget_kept(&mut self) {
        if let Some(k) = self.kept.take()
            && let Err(e) = ether_run_sandboxes::kept::delete(self.app(), &k).await
        {
            eprintln!("[{}] the kept record was not removed: {e}", k.id);
        }
    }

    /// The sandbox of a finished run does not stay after all.
    pub(super) async fn end_idle(&mut self, idle: ether_run_sandboxes::remote::Idle, why: &str) {
        ether_data::log::log_line(&format!(
            "[{}] the sandbox is not kept: {why}",
            idle.sb.name
        ));
        self.forget_kept().await;
        idle.conn.send(&ether_runner_protocol::Down::Stop);
        if let Err(e) = idle.group.destroy(&idle.sb).await {
            eprintln!("[{}] the sandbox was not removed: {e}", idle.sb.name);
        }
    }

    /// The end of a run whose sandbox stays: "done" and the idle record are
    /// one write. The run's token, its Git route and its egress key are dead
    /// by now. False: nothing is written, and the sandbox is gone.
    pub(super) async fn done_and_idle(
        &mut self,
        idle: ether_run_sandboxes::remote::Idle,
        done: Value,
    ) -> bool {
        let app = self.r.app.clone();
        let now = app.now();
        let Some((warm_until, until)) = self.windows(idle.layer.ruled(), now) else {
            self.end_idle(idle, "the node stops").await;
            return false;
        };
        let acked = self.acks.as_ref().map_or(0, |a| a.held());
        let mut rec = match &self.kept {
            Some(k) => KeptSandbox {
                node: app.node_id.clone(),
                run: None,
                ready: false,
                acked,
                warm_until,
                until,
                idle: now,
                ..k.clone()
            },
            None => KeptSandbox {
                id: idle.sb.name.clone(),
                space: self.space.clone(),
                thread: self.run.thread.clone(),
                project: self.run.project.clone(),
                agent: agent_of(&self.run),
                person: self.person.clone(),
                origin: self.run.id.clone(),
                since: self.adopt.as_ref().map_or(self.epoch, |a| a.since),
                born: self.run.started,
                print: self.print.clone(),
                node: app.node_id.clone(),
                run: None,
                ready: false,
                acked,
                warm_until,
                until,
                idle: now,
                version: 0,
            },
        };
        let cmd = match &self.kept {
            Some(k) => ether_run_sandboxes::kept::edit(
                k,
                json!({"node": rec.node, "run": null, "ready": false, "acked": acked,
                       "warm_until": warm_until, "until": until, "idle": now}),
            ),
            None => ether_data::model::insert_cmd(&rec),
        };
        // Before the write: the next run of the thread may come at once.
        let place = app.sandboxes.keeper.reserve(&rec);
        let more = self.at_the_end(vec![cmd]).await;
        match self.commit_and(None, done, None, Vec::new(), more).await {
            Ok(out) => {
                if self.kept.take().is_some()
                    && let Some(r) = out.first().and_then(ether_run_sandboxes::kept::edited)
                {
                    rec = r;
                }
            }
            Err(e) => {
                app.sandboxes.keeper.cancel(&rec);
                self.end_idle(idle, &e).await;
                return false;
            }
        }
        idle.conn.ack(acked);
        // A new egress key now, so that it applies when the next run comes.
        // No run has it: it opens nothing.
        let mut failed = None;
        let mut key = None;
        if idle.layer.ruled() {
            let k = ether_sandbox::sandbox::Secret::new(ether_egress::new_key());
            match idle
                .group
                .set_egress(&idle.sb, &idle.layer.policy(Some(&k)))
                .await
            {
                Ok(()) => key = Some((k, tokio::time::Instant::now())),
                Err(e) => failed = Some(format!("its egress key was not changed: {e}")),
            }
        }
        let id = rec.id.clone();
        place.fill(ether_run_sandboxes::kept::Held {
            rec,
            conn: Some(idle.conn),
            keepalive: Some(idle.keepalive),
            key,
            fresh: false,
        });
        if let Some(why) = failed {
            app.sandboxes.keeper.discard(&app, &id, &why).await;
        }
        true
    }

    pub(super) async fn finish(&mut self, res: Result<End, String>) {
        let app = self.r.app.clone();
        let _ = std::fs::remove_dir_all(&self.work);
        self.r.idle_runs.end(&self.run.id);
        if !matches!(res, Ok(End::Done))
            && let Some(idle) = self.idle.take()
        {
            self.end_idle(idle, "its run did not end well").await;
        }
        match res {
            Ok(End::Parked) => {
                // Free the lease and the slot; `place` takes the run again
                // once the answer (or a Stop) is in.
                let activity = self.waiting_activity();
                let _ = self
                    .commit(
                        None,
                        json!({"lease_until": 0, "parked": true, "activity": activity}),
                        None,
                    )
                    .await;
                if let Err(e) =
                    stop_parked(self.app(), &self.app().wake_runs, &self.space, &self.run.id).await
                {
                    self.app().spaces.log_failed("stop of a parked run", &e);
                }
            }
            Ok(End::Fenced) => {
                eprintln!(
                    "run {}: another node took it; this node stopped its sandbox",
                    self.run.id
                );
            }
            Ok(End::Handover) => {
                // Free the lease: another node takes the run at once, in the
                // state that it was in.
                let _ = self
                    .commit(
                        None,
                        json!({"lease_until": 0, "activity": self.r.app.words(
                            "Moving to another node", "Moving to another gateway")}),
                        None,
                    )
                    .await;
                // A released sandbox: its runner dials the stable name now,
                // and the next gateway adopts it with no wait for the lease.
                if let Some(conn) = self.moving.take() {
                    conn.moved(0);
                }
            }
            Ok(End::Done) => {
                let done = json!({"state": RunState::Done, "activity": null, "question": null});
                let kept = match self.idle.take() {
                    Some(idle) => self.done_and_idle(idle, done.clone()).await,
                    None => false,
                };
                if !kept {
                    let more = self.at_the_end(Vec::new()).await;
                    let _ = self.commit_and(None, done, None, Vec::new(), more).await;
                }
                self.stop_helpers().await;
                // The tick does it if this fails.
                if let Err(e) = read_late(&app, &self.space, &self.run.id).await {
                    eprintln!("run {}: a late message: {e}", self.run.id);
                }
            }
            Ok(End::Stopped) => {
                let mut patch = self.end_start(StartState::Stopped);
                patch["state"] = json!(RunState::Stopped);
                patch["activity"] = Value::Null;
                patch["waits_on"] = Value::Null;
                let _ = self
                    .commit(Some((StepKind::Note, "Stopped".into(), None)), patch, None)
                    .await;
                self.thread_patch(json!({"state": ThreadState::Idle, "updated": now_ms()}))
                    .await;
                self.stop_helpers().await;
            }
            Err(e) => {
                eprintln!("run {}: {e}", self.run.id);
                // The same words, whoever found it; and no try can end it.
                let empty = ether_data::failure::is_empty_repo(&e);
                let e = match self.run.repos.as_slice() {
                    [r] if empty => ether_data::failure::empty_repo(&r.name),
                    _ => e,
                };
                let failure = self.failure(&e);
                let mut patch = self.end_start(StartState::Failed);
                patch["tries"] = self.tried(&e);
                if self.run.retries == 0 && !self.no_retry && !empty {
                    merge(
                        &mut patch,
                        &json!({"state": RunState::Queued, "retries": 1, "holder": "",
                        "lease_until": 0, "activity": "Retrying"}),
                    );
                    // Rule: retry a failed step one time by itself.
                    let _ = self
                        .commit(
                            Some((
                                StepKind::Error,
                                "Failed, retrying once".into(),
                                Some(e.clone()),
                            )),
                            patch,
                            None,
                        )
                        .await;
                    return;
                }
                merge(
                    &mut patch,
                    &json!({"state": RunState::Failed, "error": e, "activity": null,
                        "failure": failure, "waits_on": null}),
                );
                let _ = self
                    .commit(
                        Some((StepKind::Error, "Failed".into(), Some(e.clone()))),
                        patch,
                        None,
                    )
                    .await;
                self.thread_patch(json!({"state": ThreadState::Failed, "updated": now_ms()}))
                    .await;
                self.stop_helpers().await;
                // Its parent hears it, not a person.
                if self.run.helper.is_some() {
                    return;
                }
                let thread = app
                    .spaces
                    .get::<Thread>(&self.space, &self.run.thread)
                    .await
                    .ok()
                    .flatten();
                let steps = match self.run.step {
                    1 => "1 step".to_string(),
                    n => format!("{n} steps"),
                };
                let prs: Vec<String> = self
                    .run
                    .repos
                    .iter()
                    .filter_map(|r| r.pr.as_ref())
                    .map(|p| format!("#{}", p.number))
                    .collect();
                let safe = match prs.as_slice() {
                    [] => format!("Saved: {steps}. No PR yet."),
                    [p] => format!("Saved: {steps}. The PR {p} is safe."),
                    l => format!("Saved: {steps}. The PRs {} are safe.", l.join(", ")),
                };
                let item = InboxItem {
                    effect: None,
                    about: None,
                    asker: None,
                    pushed: None,
                    resolved_by_pr: None,
                    id: key_id("ib", &[&self.run.id, "failed", &self.run.step.to_string()]),
                    space: self.space.clone(),
                    kind: InboxKind::Failed,
                    project: self.run.project.clone(),
                    thread: Some(self.run.thread.clone()),
                    run: Some(self.run.id.clone()),
                    agent: agent_of(&self.run),
                    person: thread.as_ref().and_then(Thread::person),
                    title: format!(
                        "{} stopped: {}",
                        self.run.worker,
                        thread.map(|t| t.title).unwrap_or_default()
                    ),
                    body: format!("{e}\n\n{safe}"),
                    options: failure.options(),
                    answer: None,
                    resolved: None,
                    snoozed_until: None,
                    created: now_ms(),
                };
                let _ = app.inbox(item).await;
            }
        }
    }

    /// The commands of the write that ends the run well: `cmds`, the state of
    /// the thread, and then the notice for the person who started it. The next
    /// run can come right after this write, so nothing of the thread follows.
    pub(super) async fn at_the_end(&self, mut cmds: Vec<Cmd>) -> Vec<Cmd> {
        let id = &self.run.thread;
        let thread = self.app().spaces.get::<Thread>(&self.space, id).await;
        if let Ok(Some(t)) = thread
            && t.run.as_ref() == Some(&self.run.id)
        {
            let done = json!({"state": ThreadState::Done, "updated": now_ms()});
            cmds.push(ether_data::model::patch_cmd::<Thread>(id, done));
        }
        let n = Notice::of_run(&self.run, now_ms());
        cmds.extend(n.as_ref().map(ether_data::model::put_cmd));
        cmds
    }

    /// The run ended: its helpers too. What this does not reach, the tick
    /// does (see [`ether_helpers::tick`]).
    pub(super) async fn stop_helpers(&self) {
        if let Err(e) = parent_ended(self.app(), &self.app().wake_runs, &self.run).await {
            eprintln!("[{}] its subagents still work: {e}", self.run.id);
        }
    }

    pub(super) fn failure(&mut self, error: &str) -> Failure {
        Failure::of(
            error,
            self.during.take(),
            self.r.sandbox,
            &self.size,
            &self.limits,
        )
    }

    /// The tries of the run, with this one.
    pub(super) fn tried(&self, error: &str) -> Value {
        let mut l = self.run.tries.clone();
        l.push(FailedTry {
            node: self.app().node_name.clone(),
            error: error.into(),
            step: self.run.step,
            at: now_ms(),
        });
        json!(l)
    }
}
