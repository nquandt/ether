//! A `Core` with no node around it.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use ether_bucket::Bucket;
use ether_core::Core;
use ether_core::facts::wall_clock;
use ether_core::people::SESSION_COOKIE;
use ether_core::spaces::{SHIP_GROUP, Spaces};
use ether_data::model::{DEFAULT_SPACE, DEPLOYMENT};
use ether_data::types::Person;
use ether_lease::{MemStore, Role};
use ether_mesh::{Mesh, MeshConfig, Network};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, TrustRoot};
use tempfile::TempDir;
use tokio::sync::{mpsc, watch};

/// When the certificates of the test nodes start, in seconds. Their clock
/// stands still, so no certificate ends during a test.
const T0: u64 = 1_800_000_000;

/// Each [`core()`] leads with a new epoch, so a second one on the same bucket
/// takes over from the first, as the next leader does.
static EPOCH: AtomicU64 = AtomicU64::new(1);

/// A [`Core`] that leads each space that a test asks for. It ends when it is
/// dropped, and its folder goes with it.
///
/// For a store that fails: after [`Spaces::forget`] no node leads the space, and
/// each read and each write of it fails at once with `Unavailable`. A fake that
/// the product calls between two steps can do it there.
pub struct TestCore {
    core: Arc<Core>,
    // Dropped before the folder: the ship loop ends on it.
    _stop: watch::Sender<bool>,
    _dir: TempDir,
}

/// `core.clone()` gives the `Arc<Core>` that the state of a feature holds.
impl std::ops::Deref for TestCore {
    type Target = Arc<Core>;
    fn deref(&self) -> &Arc<Core> {
        &self.core
    }
}

/// Starts a [`Core`] with an empty bucket in memory. `name` is the name of its
/// node: use one that no other test has.
pub async fn core(name: &str) -> TestCore {
    core_on(name, Bucket::Memory(MemStore::new())).await
}

/// [`core()`] of a node that is different in a value: `change` sets it, such as
/// `company`, or the address in the links.
pub async fn core_with(name: &str, change: impl FnOnce(&mut Core)) -> TestCore {
    start(
        name,
        Bucket::Memory(MemStore::new()),
        Duration::ZERO,
        change,
    )
    .await
}

/// [`core()`] on `bucket`: for a test of what is still there after a restart, or
/// of a real folder. It takes the lead from an earlier one on the same bucket.
///
/// The parts are those of a node: a mesh on this computer only, the stores and
/// the ship loop. There is no lease and no wait to group writes, because one
/// node leads and a test writes one thing at a time.
pub async fn core_on(name: &str, bucket: Bucket) -> TestCore {
    start(name, bucket, Duration::ZERO, |_| ()).await
}

/// [`core()`] that groups writes as a real node does. For a test of what happens
/// while a write waits for its ship: with no wait, two requests at the same time
/// can miss each other, and a mistake goes unseen.
pub async fn core_grouped(name: &str) -> TestCore {
    start(name, Bucket::Memory(MemStore::new()), SHIP_GROUP, |_| ()).await
}

async fn start(
    name: &str,
    bucket: Bucket,
    group: Duration,
    change: impl FnOnce(&mut Core),
) -> TestCore {
    let dir = TempDir::new().expect("a temp folder");
    let data_dir = dir.path().join("node");
    let member = membership(&OwnerKey::generate(), &data_dir, "dep-test", name);
    let mesh_cfg = MeshConfig {
        data_dir: data_dir.clone(),
        network: Network::Direct,
    };
    let mesh = Mesh::start(mesh_cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("the mesh starts");
    let mesh = Arc::new(mesh);
    let spaces = Spaces::new(mesh.clone(), bucket, data_dir.join("spaces"));
    let (stop, stopped) = watch::channel(false);
    let epoch = EPOCH.fetch_add(1, Ordering::Relaxed);
    let (want, wanted) = mpsc::unbounded_channel();
    spaces.on_want(want);
    tokio::spawn(lead(spaces.clone(), wanted, epoch, stopped.clone()));
    tokio::spawn(spaces.clone().ship_loop(group, stopped.clone()));
    for space in [DEPLOYMENT, DEFAULT_SPACE] {
        spaces.set_role(space, Role::Leader { epoch }).await;
        assert!(spaces.leads(space), "{name} does not lead {space}");
    }
    let mut core = Core {
        spaces,
        node_id: mesh.id().to_string(),
        node_name: name.into(),
        data_dir,
        base_url: "http://127.0.0.1".into(),
        base_url_set: false,
        version: env!("CARGO_PKG_VERSION"),
        clock: wall_clock(),
        stopped,
        deployment_id: mesh.cert().deployment.clone(),
        company: false,
        refusals: Default::default(),
    };
    change(&mut core);
    TestCore {
        core: Arc::new(core),
        _stop: stop,
        _dir: dir,
    }
}

/// Leads each space at the first request for it, such as a new person's own.
/// One that it led before stays without a leader: a test took it away.
async fn lead(
    spaces: Arc<Spaces>,
    mut wanted: mpsc::UnboundedReceiver<ether_core::spaces::Want>,
    epoch: u64,
    mut stopped: watch::Receiver<bool>,
) {
    let mut led = HashSet::from([DEPLOYMENT, DEFAULT_SPACE].map(String::from));
    loop {
        tokio::select! {
            Some((space, done)) = wanted.recv() => {
                if led.insert(space.clone()) {
                    spaces.set_role(&space, Role::Leader { epoch }).await;
                }
                let _ = done.send(());
            }
            _ = stopped.changed() => return,
        }
    }
}

/// The membership of a test node with its data in `dir`: `owner` lets it into
/// `deployment`, with all spaces. Its certificate starts at 1 800 000 000 s,
/// so give the node a [`ManualWall`] with this time.
pub fn membership(owner: &OwnerKey, dir: &Path, deployment: &str, name: &str) -> Membership {
    let id = ether_mesh::node_id(dir).expect("a node key").to_string();
    let body = CertBody::new(deployment, &id, name, ether_trust::Spaces::All, T0);
    Membership {
        trust: TrustRoot {
            deployment: deployment.into(),
            owners: vec![owner.id()],
        },
        cert: owner.certify(&body),
    }
}

/// A person with a session.
pub struct Someone {
    pub person: Person,
    /// The cookie of the session, as a browser sends it: `name=token`.
    pub cookie: String,
}

impl Someone {
    /// The session credential: the value of the cookie.
    pub fn token(&self) -> &str {
        self.cookie.split_once('=').expect("name=token").1
    }
}

impl std::ops::Deref for Someone {
    type Target = Person;
    fn deref(&self) -> &Person {
        &self.person
    }
}

/// Stores a person who is signed in, as the node does it. The first one also
/// makes the deployment.
pub async fn person(core: &Core, name: &str, owner: bool) -> Someone {
    let person = core.new_person(owner, name, None).await.expect("a person");
    let token = core
        .new_session(&person.id, "A test".into())
        .await
        .expect("a session");
    Someone {
        person,
        cookie: format!("{SESSION_COOKIE}={token}"),
    }
}
