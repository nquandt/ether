//! The move of the store to a new place. It is here and not in
//! `ether-operations`: it changes the settings of the node, and stops and
//! starts its leases.

use std::sync::Arc;

use ether_bucket::Bucket;
use ether_cluster::leases::{lease_keys, retire_record};
use ether_lease::{ObjectStore, Role};

use super::Inner;

impl Inner {
    /// Moves the store (the bucket and the referee) to `job.to`. See
    /// [`Inner::try_move`]; this keeps the state for polling.
    pub(super) async fn move_store(self: &Arc<Self>, job: ether_operations::storage::Job) {
        let res = self.try_move(job).await;
        self.app.operations.storage.update(|s| {
            s.finished = Some(ether_data::util::now_ms());
            match res {
                Ok(()) => {
                    s.state = "done".into();
                    s.step = "the store is in its new place".into();
                }
                Err(e) => {
                    s.state = "failed".into();
                    s.error = Some(e);
                }
            }
        });
    }

    /// The move. Until the config is switched, a failure leaves the old
    /// store in use, as it was. One leader at a time throughout:
    ///
    /// 1. The new location passes the connection test and has no store yet;
    ///    no other node is online, and this node leads every lease that is
    ///    not released.
    /// 2. Writes pause (the gate): the led spaces snapshot to the old bucket.
    /// 3. Every object of the old referee and bucket is copied to the new
    ///    location and read back.
    /// 4. The credential (`storage.key`) and then `config.json` switch.
    /// 5. Each lease on the old referee is retired by its leader with a
    ///    conditional write ([`Elector::retire`]): no node takes it again,
    ///    so the old store never gets a second leader.
    /// 6. The node leases the spaces on the new referee: the copied records
    ///    name this node, so it takes them at once with a higher epoch and
    ///    restores each space from the copied snapshot. Writes resume.
    async fn try_move(self: &Arc<Self>, job: ether_operations::storage::Job) -> Result<(), String> {
        use ether_operations::storage;
        let step = |s: &str| {
            let s = s.to_string();
            self.app.operations.storage.update(move |m| m.step = s);
        };
        let (old_referee_loc, old_bucket_loc) = self.app.operations.storage.locations();
        if job.to.public() == old_bucket_loc.public() && job.to.public() == old_referee_loc.public()
        {
            return Err("the store is there already".into());
        }
        let new = job
            .keys
            .open(&job.to, &self.app.operations.storage.ctx())
            .map_err(|e| e.to_string())?;
        let mut passed = Vec::new();
        let mut notes = Vec::new();
        let cred = storage::CredKind::of(&job.to, &job.keys);
        storage::check(&new, cred, &mut passed, &mut notes)
            .await
            .map_err(|e| format!("the new location failed the test: {e}"))?;
        if !new
            .list("spaces/")
            .await
            .map_err(|e| e.to_string())?
            .is_empty()
        {
            return Err(
                "the new location holds an Ether store already: pick an empty container or a new prefix"
                    .into(),
            );
        }
        step("checking the other nodes");
        for p in self.mesh.peers() {
            if self.mesh.ping(p.id).await.is_ok() {
                return Err(format!(
                    "{} is online: stop the other nodes first, move, then set them up with the new location",
                    p.name
                ));
            }
        }
        let referee = self.leases.referee();
        let me = self.mesh.id().to_string();
        let (joins, leased) = self.leases.hold_joins().await;
        let roles = self.spaces.roles.lock().expect("lock").clone();
        for space in &leased {
            if !matches!(roles.get(space), Some(Role::Leader { .. })) {
                return Err(format!(
                    "this node does not lead space {space} now; try again when it does"
                ));
            }
        }
        let lease_keys = lease_keys(&referee).await?;
        for (key, rec) in &lease_keys {
            if rec.holder != me && !rec.released && rec.moved.is_none() {
                return Err(format!(
                    "{key} is held by node {}: stop it, or wait until this node takes over",
                    rec.holder
                ));
            }
        }

        step("pausing writes");
        let _gate = self.spaces.gate.write().await;
        step("saving a snapshot of each space");
        self.spaces.snapshot_all().await?;

        step("copying");
        let bucket = self.spaces.bucket();
        let mut plan: Vec<(Bucket, Vec<String>)> = Vec::new();
        let rk = referee.list("").await.map_err(|e| e.to_string())?;
        let same = old_bucket_loc.public() == old_referee_loc.public();
        let bk = if same {
            Vec::new()
        } else {
            bucket.list("").await.map_err(|e| e.to_string())?
        };
        let total = (rk.len() + bk.len()) as u64;
        self.app.operations.storage.update(|m| m.total = total);
        plan.push((referee.clone(), rk));
        if !same {
            plan.push((bucket.clone(), bk));
        }
        let mut base = 0u64;
        let mut copied: Vec<String> = Vec::new();
        for (from, keys) in &plan {
            let app = self.app.clone();
            let res = storage::copy(from, &new, keys, |n| {
                app.operations.storage.update(|m| m.copied = base + n);
            })
            .await;
            copied.extend(keys.iter().cloned());
            if let Err(e) = res {
                // Take back what this move wrote, so a new try finds the
                // location empty.
                for k in &copied {
                    let _ = new.delete(k).await;
                }
                return Err(e);
            }
            base += keys.len() as u64;
        }

        step("switching the config");
        let dir = self.app.data_dir.clone();
        storage::save_keys(&dir, &job.keys).map_err(|e| format!("save the credential: {e}"))?;
        if dir.join("config.json").exists() {
            let mut cfg = ether_config::config::NodeConfig::load(&dir)
                .map_err(|e| format!("read config: {e}"))?;
            cfg.referee = job.to.clone();
            cfg.bucket = None;
            cfg.save(&dir).map_err(|e| format!("save config: {e}"))?;
        }

        // From here on the new store is the store: what fails is a warning.
        let warn = |w: String| {
            eprintln!("storage move: {w}");
            self.app
                .operations
                .storage
                .update(move |m| m.warnings.push(w));
        };
        step("retiring the old leases");
        let to = job.to.public();
        self.leases.retire(&to, warn).await;
        // The leases that no task of this node held (released ones).
        for (key, _) in lease_keys {
            if let Err(e) = retire_record(&referee, &key, &to).await {
                warn(format!("{key}: retire: {e}"));
            }
        }

        step("starting on the new store");
        self.leases.switch(new, joins);
        self.app
            .operations
            .storage
            .set_locations(job.to.clone(), job.to.clone());
        for space in leased {
            if let Err(e) = self.leases.lease(space.clone()).await {
                warn(format!("{space}: lease on the new store: {e}"));
            }
        }
        for n in notes {
            warn(n);
        }
        Ok(())
    }
}
