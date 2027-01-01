//! Where runs are.

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::Person;

/// The spaces with runs that this node may serve: the team space and each
/// person's space.
pub async fn spaces_of(app: &Core) -> Res<Vec<String>> {
    let Some(d) = app.deployment().await? else {
        return Ok(Vec::new());
    };
    let mut out = vec![d.team_space];
    // A personal space only on a node that its person opted in. A company's
    // servers serve everyone's space, and nobody opts them in.
    let me = &app.node_id;
    for p in app.spaces.every::<Person>(DEPLOYMENT, None).await? {
        if app.company() || p.opted_in(me) {
            out.push(p.space);
        }
    }
    let mesh = app.spaces.mesh();
    out.retain(|s| mesh.allows(s));
    Ok(out)
}
