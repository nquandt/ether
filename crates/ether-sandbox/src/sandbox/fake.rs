//! The fake sandbox group: in memory, with the capabilities set per test and
//! faults on demand. Its egress goes through the real [`EgressProxy`], one
//! listener per sandbox, so the conformance suite checks the same policy
//! code that the local groups use.
//!
//! `exec` knows three commands, the ones the conformance suite sends:
//! the probe ([`conformance::PROBE_JS`]), the environment
//! ([`conformance::ENV_JS`]) and a file read ([`conformance::READ_JS`]).
//! Anything else exits with 127.
//!
//! With [`FakeGroup::with_idle_suspend`] it suspends a sandbox as the ACA
//! group does: after the interval with no exec or keepalive (on tokio's
//! clock, so a test with a paused clock is exact), it reads as `Stopped`.

use std::collections::{BTreeMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};

use super::conformance::{self, ENV_JS, PROBE_JS, READ_JS};
use super::egress::EgressProxy;
use super::*;

struct FakeBox {
    labels: BTreeMap<String, String>,
    state: SandboxState,
    unknown: bool,
    size: Size,
    image: String,
    env: BTreeMap<String, String>,
    files: BTreeMap<String, Vec<u8>>,
    /// The last exec or keepalive (or the create).
    touched: tokio::time::Instant,
}

#[derive(Default)]
struct FakeState {
    boxes: BTreeMap<String, FakeBox>,
    create_faults: VecDeque<GroupError>,
    creates: u32,
    destroys: u32,
    keepalives: u32,
    out_of_memory: bool,
    memory: Option<u64>,
}

/// See the module documentation.
pub struct FakeGroup {
    caps: Capabilities,
    kind: SandboxKind,
    proxy: Arc<EgressProxy>,
    state: Mutex<FakeState>,
    /// The idle suspend, as on ACA. None: no sandbox suspends by itself.
    idle: Option<Duration>,
    /// A test that holds this for writing makes the download of the services
    /// image slow.
    pub images: tokio::sync::RwLock<()>,
    /// How often a start asked for that image.
    pub image_asks: std::sync::atomic::AtomicU32,
}

impl FakeGroup {
    /// A fake of `kind` with every optional operation, and `slots` slots.
    pub fn new(kind: SandboxKind, slots: u32) -> FakeGroup {
        FakeGroup::with_caps(
            kind,
            Capabilities {
                kinds: vec![kind],
                images: vec!["ether-sandbox:fake".into()],
                max_sandboxes: slots,
                shared: false,
                needs_keepalive: false,
                suspend: true,
                snapshot: false,
                exec: true,
                set_egress: true,
                stage_file: true,
                transform_on_upgrade: true,
            },
        )
    }

    pub fn with_caps(kind: SandboxKind, caps: Capabilities) -> FakeGroup {
        FakeGroup {
            caps,
            kind,
            proxy: EgressProxy::new(),
            state: Mutex::new(FakeState::default()),
            idle: None,
            images: Default::default(),
            image_asks: Default::default(),
        }
    }

    /// A sandbox with no exec or keepalive for `idle` suspends (reads as
    /// `Stopped`), and a run calls `keepalive` every third of it.
    pub fn with_idle_suspend(mut self, idle: Duration) -> FakeGroup {
        self.idle = Some(idle);
        self.caps.needs_keepalive = true;
        self
    }

    /// The memory of the computer, in MiB: all sandboxes share it.
    pub fn set_memory(&self, mib: u64) {
        self.state.lock().expect("lock").memory = Some(mib);
    }

    /// Each sandbox that stops from now on ran out of memory.
    pub fn run_out_of_memory(&self) {
        self.state.lock().expect("lock").out_of_memory = true;
    }

    /// How many `keepalive` calls the group got.
    pub fn keepalives(&self) -> u32 {
        self.state.lock().expect("lock").keepalives
    }

    /// Suspends each running sandbox that was idle for the interval.
    fn settle(&self, st: &mut FakeState) {
        let Some(idle) = self.idle else { return };
        let now = tokio::time::Instant::now();
        for b in st.boxes.values_mut() {
            if b.state == SandboxState::Running && now.duration_since(b.touched) >= idle {
                b.state = SandboxState::Stopped;
            }
        }
    }

    /// How many sandboxes `create` made (not counting idempotent repeats).
    pub fn creates(&self) -> u32 {
        self.state.lock().expect("lock").creates
    }

    /// How many sandboxes `destroy` removed.
    pub fn destroys(&self) -> u32 {
        self.state.lock().expect("lock").destroys
    }

    /// The names of the sandboxes now.
    pub fn names(&self) -> Vec<String> {
        self.state
            .lock()
            .expect("lock")
            .boxes
            .keys()
            .cloned()
            .collect()
    }

    /// The environment of a sandbox, with its egress proxy.
    pub fn env(&self, name: &str) -> Option<BTreeMap<String, String>> {
        let st = self.state.lock().expect("lock");
        st.boxes.get(name).map(|b| b.env.clone())
    }

    /// Puts a file into the sandbox, as a program in it does.
    pub fn put_file(&self, name: &str, path: &str, data: &[u8]) {
        let mut st = self.state.lock().expect("lock");
        let b = st.boxes.get_mut(name).expect("the sandbox is there");
        b.files.insert(path.into(), data.to_vec());
    }

    /// Adds a sandbox as another node (or an earlier run of this one) left
    /// it, with no proxy listener.
    pub fn insert(&self, name: &str, labels: BTreeMap<String, String>, state: SandboxState) {
        self.state.lock().expect("lock").boxes.insert(
            name.to_string(),
            FakeBox {
                labels,
                state,
                unknown: state == SandboxState::Unknown,
                size: Size::default(),
                image: "ether-sandbox:fake".into(),
                env: BTreeMap::new(),
                files: BTreeMap::new(),
                touched: tokio::time::Instant::now(),
            },
        );
    }

    fn info(&self, name: &str, b: &FakeBox) -> SandboxInfo {
        SandboxInfo {
            sb: SandboxRef {
                name: name.to_string(),
                kind: self.kind,
            },
            labels: b.labels.clone(),
            state: if b.unknown {
                SandboxState::Unknown
            } else {
                b.state
            },
            size: Some(b.size),
            image: Some(b.image.clone()),
        }
    }
}

impl conformance::Faults for FakeGroup {
    fn fail_next_create(&self, e: GroupError) {
        self.state.lock().expect("lock").create_faults.push_back(e);
    }

    fn set_unknown(&self, name: &str) {
        if let Some(b) = self.state.lock().expect("lock").boxes.get_mut(name) {
            b.unknown = true;
        }
    }
}

#[async_trait::async_trait]
impl SandboxGroup for FakeGroup {
    async fn out_of_memory(&self, _sb: &SandboxRef) -> bool {
        self.state.lock().expect("lock").out_of_memory
    }

    /// What the test set, without the sandboxes that are there.
    async fn free_memory(&self) -> Option<u64> {
        let st = self.state.lock().expect("lock");
        let used: u64 = st.boxes.values().map(|b| b.size.memory_mib).sum();
        st.memory.map(|m| m.saturating_sub(used))
    }

    async fn probe(&self) -> Result<Capabilities, GroupError> {
        Ok(self.caps.clone())
    }

    async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError> {
        let sb = SandboxRef {
            name: spec.name.clone(),
            kind: self.kind,
        };
        {
            let mut st = self.state.lock().expect("lock");
            if let Some(e) = st.create_faults.pop_front() {
                return Err(e);
            }
            if st.boxes.contains_key(&spec.name) {
                return Ok(sb);
            }
            let live = st
                .boxes
                .values()
                .filter(|b| b.state != SandboxState::Stopped)
                .count();
            if live as u32 >= self.caps.max_sandboxes {
                return Err(GroupError::Quota(format!(
                    "{} sandboxes",
                    self.caps.max_sandboxes
                )));
            }
        }
        let addr = self
            .proxy
            .open(
                &spec.name,
                spec.egress.clone(),
                IpAddr::V4(Ipv4Addr::LOCALHOST),
            )
            .await
            .map_err(|e| GroupError::Other(e.to_string()))?;
        let mut env = spec.env.clone();
        env.insert(EGRESS_ENV.into(), format!("http://{addr}"));
        let mut st = self.state.lock().expect("lock");
        if st.boxes.contains_key(&spec.name) {
            return Ok(sb);
        }
        st.creates += 1;
        st.boxes.insert(
            spec.name.clone(),
            FakeBox {
                labels: spec.labels.clone(),
                state: SandboxState::Running,
                unknown: false,
                size: spec.size,
                image: spec.image.clone(),
                env,
                files: BTreeMap::new(),
                touched: tokio::time::Instant::now(),
            },
        );
        Ok(sb)
    }

    async fn destroy(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        self.proxy.close(&sb.name);
        let mut st = self.state.lock().expect("lock");
        if st.boxes.remove(&sb.name).is_some() {
            st.destroys += 1;
        }
        Ok(())
    }

    async fn list(
        &self,
        labels: &BTreeMap<String, String>,
    ) -> Result<Vec<SandboxInfo>, GroupError> {
        let mut st = self.state.lock().expect("lock");
        self.settle(&mut st);
        Ok(st
            .boxes
            .iter()
            .filter(|(_, b)| has_labels(&b.labels, labels))
            .map(|(n, b)| self.info(n, b))
            .collect())
    }

    fn has_services(&self, _kind: SandboxKind) -> bool {
        true
    }

    async fn services_image(&self, _: SandboxKind, _: &std::path::Path) -> Result<(), GroupError> {
        self.image_asks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _there = self.images.read().await;
        Ok(())
    }

    async fn inspect(&self, sb: &SandboxRef) -> Result<Option<SandboxInfo>, GroupError> {
        let mut st = self.state.lock().expect("lock");
        self.settle(&mut st);
        Ok(st.boxes.get(&sb.name).map(|b| self.info(&sb.name, b)))
    }

    async fn stop(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        if !self.caps.suspend {
            return Err(GroupError::Unsupported("stop"));
        }
        let mut st = self.state.lock().expect("lock");
        let b = st.boxes.get_mut(&sb.name).ok_or(GroupError::Gone)?;
        b.state = SandboxState::Suspended;
        Ok(())
    }

    async fn resume(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        if !self.caps.suspend {
            return Err(GroupError::Unsupported("resume"));
        }
        let mut st = self.state.lock().expect("lock");
        let b = st.boxes.get_mut(&sb.name).ok_or(GroupError::Gone)?;
        b.state = SandboxState::Running;
        b.touched = tokio::time::Instant::now();
        Ok(())
    }

    async fn exec(&self, sb: &SandboxRef, argv: &[&str]) -> Result<ExecOutput, GroupError> {
        if !self.caps.exec {
            return Err(GroupError::Unsupported("exec"));
        }
        let (env, files) = {
            let mut st = self.state.lock().expect("lock");
            self.settle(&mut st);
            let b = st.boxes.get_mut(&sb.name).ok_or(GroupError::Gone)?;
            if b.state != SandboxState::Running {
                return Err(GroupError::Other("the sandbox is not running".into()));
            }
            b.touched = tokio::time::Instant::now();
            (b.env.clone(), b.files.clone())
        };
        let ok = |stdout: Vec<u8>| ExecOutput {
            code: 0,
            stdout,
            stderr: Vec::new(),
        };
        match argv {
            ["node", "-e", js, mode, target, path] if *js == PROBE_JS => {
                let proxy = env
                    .get(EGRESS_ENV)
                    .map(|u| u.trim_start_matches("http://").to_string())
                    .unwrap_or_default();
                let r = conformance::probe(&proxy, mode, target, path).await;
                let mut line =
                    serde_json::to_vec(&r).map_err(|e| GroupError::Other(e.to_string()))?;
                line.push(b'\n');
                Ok(ok(line))
            }
            ["node", "-e", js] if *js == ENV_JS => Ok(ok(
                serde_json::to_vec(&env).map_err(|e| GroupError::Other(e.to_string()))?
            )),
            ["tail", _, _, path] | ["node", "-e", READ_JS, path] => match files.get(*path) {
                Some(b) => Ok(ok(b.clone())),
                None => Ok(ExecOutput {
                    code: 1,
                    stdout: Vec::new(),
                    stderr: b"no such file".to_vec(),
                }),
            },
            _ => Ok(ExecOutput {
                code: 127,
                stdout: Vec::new(),
                stderr: b"not found".to_vec(),
            }),
        }
    }

    /// Resets the idle timer of a running sandbox. Like the ACA call, it
    /// does not wake a suspended one.
    async fn keepalive(&self, sb: &SandboxRef) -> Result<(), GroupError> {
        let mut st = self.state.lock().expect("lock");
        st.keepalives += 1;
        self.settle(&mut st);
        let b = st.boxes.get_mut(&sb.name).ok_or(GroupError::Gone)?;
        if b.state != SandboxState::Running {
            return Err(GroupError::Other("the sandbox is not running".into()));
        }
        b.touched = tokio::time::Instant::now();
        Ok(())
    }

    fn keepalive_every(&self, _kind: SandboxKind) -> Option<Duration> {
        self.idle.map(|i| (i / 3).max(Duration::from_millis(1)))
    }

    async fn set_egress(&self, sb: &SandboxRef, p: &EgressPolicy) -> Result<(), GroupError> {
        if !self.caps.set_egress {
            return Err(GroupError::Unsupported("set_egress"));
        }
        match self.proxy.set_policy(&sb.name, p.clone()) {
            Ok(true) => Ok(()),
            Ok(false) => Err(GroupError::Gone),
            Err(e) => Err(GroupError::Other(e)),
        }
    }

    async fn stage_file(
        &self,
        sb: &SandboxRef,
        path: &str,
        bytes: &[u8],
    ) -> Result<(), GroupError> {
        if !self.caps.stage_file {
            return Err(GroupError::Unsupported("stage_file"));
        }
        let mut st = self.state.lock().expect("lock");
        let b = st.boxes.get_mut(&sb.name).ok_or(GroupError::Gone)?;
        b.files.insert(path.to_string(), bytes.to_vec());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(faults: Option<&'a dyn conformance::Faults>) -> conformance::Env<'a> {
        conformance::Env {
            deployment: format!("test{}", ether_data::util::random_hex(4)),
            node: "node_a".into(),
            kind: SandboxKind::Microsandbox,
            image: "ether-sandbox:fake".into(),
            command: vec!["sleep".into(), "600".into()],
            faults,
            host_alias: None,
            egress_skip: None,
            read_file: conformance::Env::node_reader(),
        }
    }

    #[tokio::test]
    async fn the_fake_group_passes_the_conformance_suite() {
        let g = FakeGroup::new(SandboxKind::Microsandbox, 8);
        let report = conformance::run(&g, &env(Some(&g)))
            .await
            .expect("conformance");
        let skipped: Vec<_> = report.skipped.iter().map(|(n, _)| *n).collect();
        assert_eq!(skipped, ["egress: no way out but the proxy"]);
        assert!(report.passed.len() >= 12, "{:?}", report.passed);
        assert!(g.names().is_empty());
    }

    #[tokio::test]
    async fn a_fake_with_no_optional_operations_passes_with_skips() {
        let g = FakeGroup::with_caps(
            SandboxKind::Host,
            Capabilities {
                kinds: vec![SandboxKind::Host],
                max_sandboxes: 4,
                ..Capabilities::default()
            },
        );
        let report = conformance::run(
            &g,
            &conformance::Env {
                kind: SandboxKind::Host,
                ..env(None)
            },
        )
        .await
        .expect("conformance");
        let skipped: Vec<_> = report.skipped.iter().map(|(n, _)| *n).collect();
        assert!(skipped.contains(&"egress"), "{skipped:?}");
        assert!(skipped.contains(&"stop and resume"));
        assert!(skipped.contains(&"RateLimited is passed up"));
    }

    #[tokio::test]
    async fn the_suite_catches_a_group_that_drops_the_header() {
        // A fake whose policy loses its transforms: the suite must fail.
        struct Leaky(FakeGroup);
        #[async_trait::async_trait]
        impl SandboxGroup for Leaky {
            async fn probe(&self) -> Result<Capabilities, GroupError> {
                self.0.probe().await
            }
            async fn create(&self, spec: &SandboxSpec) -> Result<SandboxRef, GroupError> {
                let mut s = spec.clone();
                s.egress.transform.clear();
                self.0.create(&s).await
            }
            async fn destroy(&self, sb: &SandboxRef) -> Result<(), GroupError> {
                self.0.destroy(sb).await
            }
            async fn list(
                &self,
                l: &BTreeMap<String, String>,
            ) -> Result<Vec<SandboxInfo>, GroupError> {
                self.0.list(l).await
            }
            async fn inspect(&self, sb: &SandboxRef) -> Result<Option<SandboxInfo>, GroupError> {
                self.0.inspect(sb).await
            }
            async fn exec(&self, sb: &SandboxRef, a: &[&str]) -> Result<ExecOutput, GroupError> {
                self.0.exec(sb, a).await
            }
        }
        let g = Leaky(FakeGroup::new(SandboxKind::Microsandbox, 8));
        let err = conformance::run(&g, &env(None))
            .await
            .expect_err("must fail");
        assert!(err.contains("header transform"), "{err}");
        assert!(g.0.names().is_empty(), "cleaned up after a failure");
    }

    #[tokio::test]
    async fn create_past_the_cap_is_a_quota_error() {
        let g = FakeGroup::new(SandboxKind::Host, 1);
        let e = env(None);
        let mk = |run: &str| SandboxSpec {
            name: sandbox_name(&e.deployment, run, 1),
            image: "i".into(),
            labels: labels(&e.deployment, "s", run, 1, "n", SandboxKind::Host),
            size: Size::default(),
            egress: EgressPolicy::deny_all(),
            env: BTreeMap::new(),
            command: Vec::new(),
            reference: None,
            data_disk: None,
        };
        g.create(&mk("r1")).await.expect("first");
        assert!(matches!(
            g.create(&mk("r2")).await,
            Err(GroupError::Quota(_))
        ));
        // The same name again is not a second sandbox.
        g.create(&mk("r1")).await.expect("again");
        assert_eq!(g.creates(), 1);
    }
}
