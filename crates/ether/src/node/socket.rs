//! The local socket of a node: the answers to the commands of `ether node`.

use std::io;
use std::sync::Arc;

use ether_core::spaces::describe;
use ether_mesh::Ticket;
use ether_trust::Removal;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::Inner;
use crate::local::{LeaseStatus, LocalRequest, LocalResponse, PeerStatus, Status, serve_one};

impl Inner {
    async fn handle(&self, req: LocalRequest) -> LocalResponse {
        match req {
            LocalRequest::Status => LocalResponse::Status(self.status().await),
            // A company's Ether pairs no computer: its services find each
            // other through the store.
            LocalRequest::Ticket | LocalRequest::Join(_) if self.app.company() => {
                LocalResponse::Error(ether_sign_in::entra_sign_in::JOIN_OFF.into())
            }
            LocalRequest::Ticket => LocalResponse::Ticket(self.mesh.ticket().to_string()),
            LocalRequest::Join(text) => match text.parse::<Ticket>() {
                Err(e) => LocalResponse::Error(e.to_string()),
                Ok(t) => match self.mesh.join(&t).await {
                    Ok(host) => LocalResponse::Joined { through: host.name },
                    Err(e) => LocalResponse::Error(e.to_string()),
                },
            },
            LocalRequest::Claim => match self.app.people.new_claim(true).await {
                Ok((code, link)) => LocalResponse::Claim {
                    // After the first claim the code signs the owner in.
                    sign_in: matches!(self.app.deployment().await, Ok(Some(_))),
                    code,
                    link,
                    local_link: !self.app.base_url_set,
                },
                Err(e) => LocalResponse::Error(e.to_string()),
            },
            LocalRequest::StorageShow => LocalResponse::Storage(Box::new(
                ether_operations::storage::info(&self.app.operations).await,
            )),
            LocalRequest::StorageTest(c) => {
                match ether_operations::storage::test(&c, &self.app.operations.storage.ctx()).await
                {
                    Ok(r) => LocalResponse::StorageTest(r),
                    Err(e) => LocalResponse::Error(e),
                }
            }
            LocalRequest::StorageMove(c) => match self.app.operations.storage.start(&c) {
                Ok(s) => LocalResponse::StorageMove(s),
                Err(e) => LocalResponse::Error(e),
            },
            LocalRequest::StorageTrustKey(text) => {
                match ether_operations::issuer::trust(&self.app.operations, &text).await {
                    Ok(k) => LocalResponse::Trusted { node: k.node },
                    Err(e) => LocalResponse::Error(e),
                }
            }
            LocalRequest::Remove(text) => match text.parse::<Removal>() {
                Err(e) => LocalResponse::Error(e.to_string()),
                Ok(r) => match self.mesh.apply_removals(&[r]) {
                    Ok(new) => LocalResponse::Removed { new },
                    Err(e) => LocalResponse::Error(e.to_string()),
                },
            },
        }
    }

    async fn status(&self) -> Status {
        let cert = self.mesh.cert();
        let peers = self
            .mesh
            .ping_peers(ether_mesh::PEER_PING_LIMIT)
            .await
            .into_iter()
            .map(|(p, r)| PeerStatus {
                id: p.id.to_string(),
                name: p.name,
                problem: r.err().map(|e| e.to_string()),
            })
            .collect();
        let leases = self
            .spaces
            .roles
            .lock()
            .expect("lock")
            .iter()
            .map(|(space, role)| LeaseStatus {
                space: space.clone(),
                role: describe(role),
            })
            .collect();
        Status {
            id: self.mesh.id().to_string(),
            name: cert.name.clone(),
            deployment: cert.deployment.clone(),
            allowed: match &cert.spaces {
                ether_trust::Spaces::All => "all".into(),
                ether_trust::Spaces::Only(list) => list.join(", "),
            },
            cert_expires: cert.expires,
            leases,
            peers,
            removals: self.mesh.removals().len(),
        }
    }
}

pub(super) fn serve(
    socket: &str,
    token: String,
    inner: Arc<Inner>,
    mut stopped: watch::Receiver<bool>,
) -> io::Result<JoinHandle<()>> {
    let mut listener = ether_os::socket::Listener::bind(socket)?;
    Ok(tokio::spawn(async move {
        loop {
            tokio::select! {
                res = listener.accept() => {
                    let stream = match res {
                        Ok(Some(stream)) => stream,
                        Ok(None) => return,
                        Err(_) => continue,
                    };
                    let (inner, token) = (inner.clone(), token.clone());
                    tokio::spawn(async move {
                        let _ = serve_one(stream, &token, |req| async move { inner.handle(req).await }).await;
                    });
                }
                _ = stopped.changed() => return,
            }
        }
    }))
}

pub(super) fn new_token() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the OS random source works");
    b.iter().map(|x| format!("{x:02x}")).collect()
}
