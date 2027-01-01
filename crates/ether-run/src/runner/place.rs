//! Which run this node takes, and when a waiting one gives its slot away.

use super::*;
use ether_data::model::Query;

/// Whether a node may take run `r` at `now`: queued, or its node stopped
/// (the lease ran out). A taken run stays queued until its first commit, so
/// the lease counts there too: a slow start is not a free run. A parked run that waits on a question waits with
/// no node until the answer or a Stop comes.
pub(super) fn claimable(r: &Run, now: u64) -> bool {
    match r.state {
        RunState::Queued | RunState::Running => r.lease_until < now,
        RunState::NeedsInput => {
            r.lease_until < now && (!r.parked || r.answer.is_some() || r.stop_requested)
        }
        _ => false,
    }
}

/// Whether a run that has waited on a question since `since` parks now: the
/// idle window is over, or `place` asked for its slot.
pub(super) fn park_due(since: tokio::time::Instant, window: Duration, asked: bool) -> bool {
    asked || since.elapsed() >= window
}

/// What a run takes of this node.
pub(super) enum Takes {
    /// The sandbox that it has already.
    Adopts(ether_run_sandboxes::remote::Adopt),
    /// Memory for a new one, in MiB. 0: one that is there, or not known.
    Memory(u64),
}

impl Runner {
    /// Places runs on this node while it has free slots. At a stop, each run
    /// hands over: it saves its session and frees its lease, so another node
    /// resumes it at once. This ends when the runs have handed over; a drop of
    /// it aborts the runs too.
    pub async fn run(self: Arc<Self>, mut stop: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(self.turn);
        let mut jobs = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                // A runner of a sandbox that outlived its gateway dialed
                // this node: place now, so it is adopted at once.
                _ = self.app.wake_runs.notified() => {
                    self.app.wake_notifications.notify_one();
                }
                _ = stop.changed() => {
                    while jobs.join_next().await.is_some() {}
                    self.app.sandboxes.keeper.drain(&self.app).await;
                    return;
                }
            }
            while jobs.try_join_next().is_some() {}
            if let Err(e) = self.place(&mut jobs, &stop).await
                && !matches!(e, SpaceError::Unavailable(_))
            {
                eprintln!("runner: {e}");
            }
        }
    }

    pub(super) async fn spaces(&self) -> Res<Vec<String>> {
        ether_runs::spaces_of(&self.app).await
    }

    pub(super) async fn place(
        self: &Arc<Self>,
        jobs: &mut tokio::task::JoinSet<()>,
        stop: &tokio::sync::watch::Receiver<bool>,
    ) -> Res<()> {
        // A node that waits to update takes no new runs; a node with no
        // gateway role takes none at all.
        if self.app.sandboxes.draining() || !self.app.sandboxes.gateway {
            return Ok(());
        }
        let full = || self.app.sandboxes.slots.full();
        let mut short = false;
        for space in self.spaces().await? {
            // A full node still reads the runs if it leads the space (the
            // queued reasons) or has an idle run to park for a queued one.
            let leads = self.app.spaces.leads(&space);
            if full() && !leads && !self.idle_runs.any() {
                continue;
            }
            let q = Query::List {
                kind: "run".into(),
                parent: None,
                after: None,
                after_id: None,
                limit: Some(100),
                desc: true,
            };
            let runs = match self.app.spaces.first_q::<Run>(&space, q).await {
                Ok(r) => r,
                Err(SpaceError::Unavailable(_)) => continue,
                Err(e) => return Err(e),
            };
            // The run leases are on the app clock (the wall clock; tests set
            // it), the same clock as the renewals in `Job::run`.
            let now = self.app.now();
            let mine = self.app.sandboxes.slots.board.mine();
            let others = self.app.sandboxes.slots.board.live(now);
            for r in runs.into_iter().rev() {
                // A seeded run is for display only (see `ether::seed`).
                if is_seed(&r.id) {
                    continue;
                }
                if !claimable(&r, now) {
                    // A parked run that waits for helpers comes back when its
                    // wait is over, as the store says.
                    let waits = r.parked && r.waits_on.is_some() && r.lease_until < now;
                    if !waits
                        || !r.state.active()
                        || ether_helpers::wait_end(&self.app, &r).await?.is_none()
                    {
                        continue;
                    }
                }
                if leads && r.state == RunState::Queued {
                    self.note_waiting(&space, &r, mine.as_ref(), &others).await;
                }
                // A run whose sandbox still runs in this node's group moves
                // by reattach: the owner is the gateway of the sandbox's
                // group, and the sandbox has its slot already.
                let adopt = self.adoptable(&r).await;
                if let Some(a) = adopt {
                    self.take(jobs, stop, &space, r, now, Takes::Adopts(a))
                        .await;
                    continue;
                }
                // The claim rule (see `ether_run_sandboxes::dispatch`). A node whose
                // capacity is not known takes any run, as before.
                let claim = match &mine {
                    Some(m) => {
                        let repos: Vec<String> = r.repos.iter().map(|x| x.name.clone()).collect();
                        let want = ether_run_sandboxes::dispatch::Want {
                            needs: &r.needs,
                            prefer: r.prefer_node.as_deref(),
                            repos: &repos,
                            since: r.started.max(r.lease_until),
                        };
                        ether_run_sandboxes::dispatch::claim(
                            &self.app.node_id,
                            m,
                            &others,
                            &want,
                            now,
                        )
                    }
                    None => ether_run_sandboxes::dispatch::Claim::Take,
                };
                if claim != ether_run_sandboxes::dispatch::Claim::Take {
                    continue;
                }
                if full() {
                    // Out of slots, and no other live node has one for this
                    // run: the run that has waited longest on a question
                    // parks, and its slot goes to this run.
                    let elsewhere = others.iter().any(|(_, c)| {
                        c.free > 0 && ether_run_sandboxes::dispatch::qualifies(c, &r.needs)
                    });
                    if !elsewhere {
                        self.idle_runs.park_oldest();
                    }
                    continue;
                }
                let Some(mib) = self.memory_for(&space, &r).await else {
                    // The run that has waited longest on a question parks,
                    // and its sandbox goes.
                    self.idle_runs.park_oldest();
                    short = true;
                    continue;
                };
                self.take(jobs, stop, &space, r, now, Takes::Memory(mib))
                    .await;
            }
        }
        self.app.sandboxes.slots.set_memory_short(short);
        Ok(())
    }

    /// The memory that run `r` takes from this computer, in MiB, or none if
    /// it is not there. The idle sandboxes go for it, the oldest first. With
    /// no other sandbox of Ether here a run always starts: a wrong number
    /// must not stop all work.
    async fn memory_for(&self, space: &str, r: &Run) -> Option<u64> {
        let Some(group) = &self.group else {
            return Some(0);
        };
        let Some(mut free) = group.free_memory().await else {
            return Some(0);
        };
        let s = &self.app.sandboxes;
        let person = match &r.acts_as {
            ActsAs::Owner { person } => Some(person.as_str()),
            _ => None,
        };
        if s.keeper.has_one_for(space, &r.thread, person) {
            return Some(0);
        }
        let d = self.app.deployment().await.ok().flatten();
        let (limits, team) = d
            .map(|d| (d.sandbox_limits, d.team_space))
            .unwrap_or_default();
        let project = match &r.project {
            Some(p) => self.app.spaces.get::<Project>(&team, p).await.ok()?,
            None => None,
        };
        let own = project.map(|p| p.sandbox).unwrap_or_default();
        let mib = own.size(r.more_room.as_ref(), &limits).memory_mib;
        loop {
            if s.slots.fits(free, mib) || (s.slots.running() == 0 && s.keeper.count() == (0, 0)) {
                return Some(mib);
            }
            if !s
                .keeper
                .give_oldest(&self.app, "a run needs its memory")
                .await
            {
                return None;
            }
            free = group.free_memory().await?;
        }
    }

    /// Takes run `r` at the next epoch and runs it: in a new sandbox, or in
    /// one that is there.
    pub(super) async fn take(
        self: &Arc<Self>,
        jobs: &mut tokio::task::JoinSet<()>,
        stop: &tokio::sync::watch::Receiver<bool>,
        space: &str,
        r: Run,
        now: u64,
        takes: Takes,
    ) {
        // A node that stops frees its runs for the others. The list that `r`
        // comes from can show that already: taken again here, the run would
        // only hand over a second time.
        if *stop.borrow() {
            return;
        }
        let take = Cmd::RunTake {
            id: r.id.clone(),
            node: self.app.node_id.clone(),
            now,
            ttl: self.run_lease.as_millis() as u64,
        };
        let Ok(epoch) = self.app.spaces.write(space, take).await else {
            return;
        };
        let epoch = epoch.as_u64().unwrap_or(0);
        let slot = self.app.sandboxes.slots.take(&r.id);
        let adopt = match takes {
            Takes::Adopts(a) => Some(a),
            Takes::Memory(mib) => {
                self.app.sandboxes.slots.starts(&r.id, mib);
                None
            }
        };
        let me = self.clone();
        let space = space.to_string();
        let stop = stop.clone();
        jobs.spawn(async move {
            let app = me.app.clone();
            let mut job = Job::new(me, space.clone(), r, epoch, stop);
            job.adopt = adopt;
            let res = job.run().await;
            job.finish(res).await;
            app.sandboxes
                .keeper
                .run_ended(slot, &job.run.runner_sandbox);
            // A free slot, for a helper or for a parent whose wait is over.
            if job.run.helper.is_some() || job.run.waits_on.is_some() {
                app.wake_runs.notify_one();
            }
        });
    }

    /// The sandbox of run `r` to adopt, if it still runs where this node
    /// reaches it: in a shared group (it outlived its gateway), or one that
    /// this node made (the node restarted). A sandbox that is gone or
    /// stopped is none: the run restages from its checkpoint.
    pub(super) async fn adoptable(&self, r: &Run) -> Option<ether_run_sandboxes::remote::Adopt> {
        if r.runner_sandbox.is_empty()
            || !matches!(r.state, RunState::Running | RunState::NeedsInput)
            || r.parked
        {
            return None;
        }
        let group = self.group.as_ref()?;
        let sb = ether_sandbox::sandbox::SandboxRef {
            name: r.runner_sandbox.clone(),
            kind: self.sandbox,
        };
        let info = group.inspect(&sb).await.ok().flatten()?;
        if info.state != ether_sandbox::sandbox::SandboxState::Running {
            return None;
        }
        let shared = self.app.sandboxes.slots.group_shared();
        if !shared
            && !info
                .label(ether_sandbox::sandbox::LABEL_NODE)
                .is_some_and(|l| {
                    l == self.app.node_id
                        || l == ether_sandbox::sandbox::label_value(&self.app.node_id)
                })
        {
            return None;
        }
        // A sandbox that an earlier run of the thread made: the kept record
        // says whether this run has it for sure.
        let made = info.label(ether_sandbox::sandbox::LABEL_RUN)?;
        let origin = if made == r.id || made == ether_sandbox::sandbox::label_value(&r.id) {
            None
        } else {
            let k = self
                .app
                .spaces
                .get::<KeptSandbox>(&r.space, &sb.name)
                .await
                .ok()
                .flatten()?;
            if k.run.as_deref() != Some(r.id.as_str()) || !k.ready {
                return None;
            }
            Some(k.origin)
        };
        Some(ether_run_sandboxes::remote::Adopt {
            sandbox: sb.name,
            since: info.epoch()?,
            origin,
        })
    }

    /// On the leader of the space: write why no node takes the queued run
    /// `r`, from the live node records (this node's capacity included), if
    /// it changed.
    pub(super) async fn note_waiting(
        &self,
        space: &str,
        r: &Run,
        mine: Option<&ether_sandbox::sandbox::Capacity>,
        others: &[(String, ether_sandbox::sandbox::Capacity)],
    ) {
        let mut all = others.to_vec();
        if let Some(m) = mine {
            all.push((
                self.app.node_id.clone(),
                self.app.sandboxes.slots.now(m.clone()),
            ));
        }
        let why = ether_run_sandboxes::dispatch::reason(&all, &r.needs, self.app.company());
        if why == r.waiting {
            return;
        }
        let _ = self
            .app
            .spaces
            .patch::<Run>(space, &r.id, json!({ "waiting": why }))
            .await;
    }
}
