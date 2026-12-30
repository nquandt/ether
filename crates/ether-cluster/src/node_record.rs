//! Auto-join: the record of each node in the referee, and the nodes that this
//! one takes in from the records of the others.

use std::time::Duration;

use ether_bucket::Bucket;
use ether_lease::{Cond, ObjectStore};
use ether_mesh::Mesh;

/// How often a node writes its record in the referee and reads the others:
/// the capacity in it is live for dispatch (see [`ether_run_sandboxes::dispatch`]).
pub const NODE_RECORD_EVERY: Duration = ether_run_sandboxes::dispatch::RECORD_EVERY;

/// What another node of the deployment needs to call this one, in the
/// referee at `nodes/<node id>.json`: the certificate that the owner signed,
/// and the address. A node whose certificate checks becomes a peer with no
/// `ether join`; a removed or expired certificate is refused.
///
/// It also carries the node's sandbox capacity (slots, free slots, kinds,
/// images, labels, the time of the write), for dispatch across local nodes.
/// A node with slots writes it every 10 s, since the time changes. A record
/// without it (an older node, or a node with no slots) still reads, and
/// dispatch leaves that node out.
#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
struct NodeRecord {
    cert: ether_mesh::Cert,
    addr: ether_mesh::EndpointAddr,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    capacity: Option<ether_sandbox::sandbox::Capacity>,
}

fn record_key(id: &str) -> String {
    format!("nodes/{id}.json")
}

/// Writes this node's record, if it changed.
pub async fn publish(
    referee: &Bucket,
    mesh: &Mesh,
    capacity: Option<ether_sandbox::sandbox::Capacity>,
) -> Result<(), String> {
    let rec = NodeRecord {
        cert: mesh.signed_cert(),
        addr: mesh.addr(),
        capacity,
    };
    let raw = serde_json::to_vec(&rec).map_err(|e| e.to_string())?;
    let key = record_key(&mesh.id().to_string());
    let cond = match referee.get(&key).await.map_err(|e| e.to_string())? {
        Some((old, _))
            if serde_json::from_slice::<NodeRecord>(&old).ok().as_ref() == Some(&rec) =>
        {
            return Ok(());
        }
        Some((_, v)) => Cond::IfMatch(v),
        None => Cond::IfAbsent,
    };
    referee
        .put(&key, &raw, cond)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Makes node `id` a peer from its record, if its certificate checks, and
/// takes in its capacity.
pub async fn find(
    referee: &Bucket,
    mesh: &Mesh,
    board: &ether_run_sandboxes::dispatch::Board,
    id: ether_mesh::EndpointId,
) -> bool {
    // During an update the old process of this node can still lead a space.
    if id == mesh.id() {
        return false;
    }
    let raw = match referee.get(&record_key(&id.to_string())).await {
        Ok(Some((raw, _))) => raw,
        Ok(None) => return false,
        Err(e) => {
            eprintln!("node {}: no record: {e}", id.fmt_short());
            return false;
        }
    };
    let Ok(rec) = serde_json::from_slice::<NodeRecord>(&raw) else {
        return false;
    };
    match mesh.learn(id, &rec.cert, &rec.addr) {
        Ok(_) => {
            board.seen(&id.to_string(), rec.capacity);
            true
        }
        Err(e) => {
            board.seen(&id.to_string(), None);
            eprintln!("node {}: not taken in: {e}", id.fmt_short());
            false
        }
    }
}

/// Takes in every node of the records whose certificate checks.
pub async fn learn_all(
    referee: &Bucket,
    mesh: &Mesh,
    board: &ether_run_sandboxes::dispatch::Board,
) {
    let Ok(keys) = referee.list("nodes/").await else {
        return;
    };
    let me = mesh.id();
    for key in keys {
        let Some(id) = key
            .strip_prefix("nodes/")
            .and_then(|k| k.strip_suffix(".json"))
            .and_then(|k| k.parse::<ether_mesh::EndpointId>().ok())
        else {
            continue;
        };
        if id != me {
            find(referee, mesh, board, id).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nodes of other versions write and read the same records.
    #[test]
    fn the_form_of_a_node_record_stays() {
        let owner = ether_trust::OwnerKey::generate();
        let all = ether_trust::Spaces::All;
        let cert = owner.certify(&ether_trust::CertBody::new("dep", "node", "a node", all, 0));
        let mut key = [0x66u8; 32];
        key[0] = 0x58;
        let id = ether_mesh::EndpointId::from_bytes(&key).expect("a key");
        let addr = ether_mesh::EndpointAddr::new(id);
        let written = serde_json::json!({ "cert": cert, "addr": addr });
        let rec = NodeRecord {
            cert,
            addr,
            capacity: None,
        };
        assert_eq!(serde_json::to_value(&rec).expect("json"), written);
        assert_eq!(record_key("n1"), "nodes/n1.json");

        let mut later = written;
        later["later"] = serde_json::json!(1);
        let back: NodeRecord = serde_json::from_value(later).expect("a later record reads");
        assert!(back == rec);
    }

    #[test]
    fn a_node_record_without_capacity_still_reads() {
        let owner = ether_trust::OwnerKey::generate();
        let cert = owner.certify(&ether_trust::CertBody::new(
            "dep",
            "node",
            "a node",
            ether_trust::Spaces::All,
            0,
        ));
        // The ed25519 base point: a valid public key.
        let mut key = [0x66u8; 32];
        key[0] = 0x58;
        let id = ether_mesh::EndpointId::from_bytes(&key).expect("a key");
        let rec = NodeRecord {
            cert,
            addr: ether_mesh::EndpointAddr::new(id),
            capacity: None,
        };
        let old = serde_json::to_value(&rec).expect("json");
        assert!(old.get("capacity").is_none(), "no field when unknown");
        let back: NodeRecord = serde_json::from_value(old.clone()).expect("an old record reads");
        assert!(back.capacity.is_none());

        let mut with = old;
        with["capacity"] = serde_json::json!({
            "slots": 4, "free": 3, "kinds": ["docker"], "images": ["img"],
            "labels": ["gpu"], "repos": []
        });
        // "docker": the record of a node with an older version.
        let back: NodeRecord = serde_json::from_value(with).expect("a new record reads");
        let c = back.capacity.expect("capacity");
        assert_eq!((c.slots, c.free), (4, 3));
        assert_eq!(
            c.kinds,
            vec![ether_sandbox::harness::SandboxKind::Microsandbox]
        );
        assert_eq!(c.labels, vec!["gpu".to_string()]);
    }
}
