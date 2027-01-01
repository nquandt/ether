//! The leases of the personal spaces: a node takes part only in those of the
//! people who opted it in.

use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Person;

use crate::leases::Leases;

impl Leases {
    /// For each person: whether this node may hold their personal space (the
    /// certificate allows it, and the person opted this node in); joins the
    /// lease of those, and leaves the others.
    ///
    /// With Entra sign-in (`company`) this node is one of the company's
    /// servers: it may hold everyone's space, and nobody opts it in.
    ///
    /// The upgrade from before the opt-in: a person with no list yet keeps
    /// their space where it is. The node that leads it records itself as
    /// the opted-in node, once; until then any node that the certificate
    /// allows may hold it, as before.
    pub async fn sync_people(&self, company: bool) -> Res<()> {
        let people = self.spaces.every::<Person>(DEPLOYMENT, None).await?;
        let me = self.mesh.id().to_string();
        for p in people {
            let allowed = self.mesh.allows(&p.space);
            let may = allowed && (company || p.opted_in(&me));
            if !company && p.space_nodes.is_none() && allowed && self.spaces.leads(&p.space) {
                self.spaces
                    .patch::<Person>(
                        DEPLOYMENT,
                        &p.id,
                        serde_json::json!({ "space_nodes": [me] }),
                    )
                    .await?;
                println!(
                    "space {}: recorded this node as opted in (upgrade)",
                    p.space
                );
            }
            self.spaces.set_personal(&p.space, may);
            if may {
                if let Err(e) = self.lease(p.space.clone()).await {
                    eprintln!("{}: lease failed: {e}", p.space);
                }
            } else if ether_core::spaces::is_personal(&p.space) {
                // The opt-in is about personal spaces only. A space of the
                // node's config stays: the next request would join it again,
                // and the node would leave it again, without end.
                self.leave(&p.space).await;
            }
        }
        Ok(())
    }
}
