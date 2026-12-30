//! The operations of a deployment: what its owner sees and does about Ether
//! itself.
//!
//! - **The nodes**: the list with the join ticket, and the system view that a
//!   company has in its place ([`nodes_of`], [`system`]).
//! - **Their certificates** and how they are renewed ([`certs`]).
//! - **The storage**: where the data is, the test of a new place, and the
//!   deployment as an OpenID Connect issuer for a store with no secret
//!   ([`storage`], [`issuer`]).
//! - **The updates**: the settings, what people asked for, and what each node
//!   says of itself ([`updates`]).
//! - **The public address**, for `ether doctor` ([`reach`]).
//!
//! They are one crate because they change together: a certificate goes through
//! the store with the key of the issuer, and the system view shows the store,
//! the certificates and the versions.
//!
//! What starts, moves and stops is not here. The leases move the store to
//! another place (`ether`), and `ether-install` changes the program. This crate
//! asks for that through [`storage::Ctl::on_job`] and [`Updater`].

mod api;
pub mod certs;
pub mod issuer;
pub mod reach;
pub mod storage;
pub mod system;
#[cfg(feature = "testing")]
pub mod testing;
pub mod updates;

use std::sync::{Arc, Mutex};

use ether_bucket::{Bucket, Location};
use ether_core::Core;
use ether_http::{Gate, HasGate};
use ether_sandbox::sandbox::Capacity;
use ether_trust::Wall;
use futures_util::future::BoxFuture;
use tokio::sync::Notify;

pub use api::{ApplyBody, UpdateSettingsPatch, issuer_documents, nodes_of, routes};

/// The sandboxes of the nodes that are on now.
pub trait Sandboxes: Send + Sync {
    /// What this node offers at this moment. Its free slots count the runs of
    /// now, and none is free without the sandbox image. None: it runs no
    /// agents.
    fn mine(&self) -> Option<Capacity>;
    /// What each other node said last, with its node ID, in the order of the
    /// IDs. A node that said nothing for 30 s is off and is not there.
    fn others(&self) -> Vec<(String, Capacity)>;
    /// The runs on this node now.
    fn running(&self) -> usize;
}

/// The updater of this node, for the routes.
pub struct Updater {
    /// Starts its next turn at once: it reads the settings and the asks of
    /// people, and it says when the certificate of this node ends.
    pub wake: Arc<Notify>,
    /// Asks the source now, at this time (ms). It returns when what this node
    /// says of itself is stored, or could not be.
    pub check: Box<dyn Fn(u64) -> BoxFuture<'static, ()> + Send + Sync>,
}

/// What a node gives this crate at its start.
pub struct Parts {
    /// The referee and the bucket of the stores, as in the config.
    pub locations: (Location, Location),
    /// The open referee. A move of the store puts the new one in.
    pub referee: Arc<Mutex<Bucket>>,
    pub issuer: Arc<issuer::Issuer>,
    /// The clock of the certificates.
    pub wall: Arc<dyn Wall>,
    pub sandboxes: Arc<dyn Sandboxes>,
    pub updater: Updater,
    /// What this node does.
    pub service: updates::ServiceKind,
    /// The runs that this node takes at one time.
    pub slots: usize,
}

/// The operations, as one node has them.
pub struct Operations {
    pub core: Arc<Core>,
    gate: Arc<Gate>,
    pub storage: storage::Ctl,
    certs: certs::Ctl,
    pub sandboxes: Arc<dyn Sandboxes>,
    updater: Updater,
    service: updates::ServiceKind,
    slots: usize,
}

impl Operations {
    pub fn new(core: Arc<Core>, gate: Arc<Gate>, p: Parts) -> Arc<Operations> {
        let (referee, bucket) = p.locations;
        let storage = storage::Ctl::new(referee, bucket);
        storage.set_issuer(p.issuer, p.wall);
        Arc::new(Operations {
            core,
            gate,
            storage,
            certs: certs::Ctl::new(p.referee),
            sandboxes: p.sandboxes,
            updater: p.updater,
            service: p.service,
            slots: p.slots,
        })
    }
}

impl HasGate for Operations {
    fn gate(&self) -> &Gate {
        &self.gate
    }
}

impl std::ops::Deref for Operations {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}
