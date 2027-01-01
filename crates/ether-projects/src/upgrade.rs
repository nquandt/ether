//! The upgrade of a deployment from before the access checks.

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::model::DEPLOYMENT;
use ether_data::types::{ActsAs, Agent, Deployment, Project};

/// The one-time upgrade to access checks, on the node that leads the
/// deployment space: a run starts only for a project in its agent's
/// `projects` list, so each project that has an agent goes into that
/// list if it is missing. Then the deployment records that it ran, so
/// a project that an owner takes off an agent later stays off.
pub async fn assign_agents(core: &Core) -> Res<()> {
    if !core.spaces.leads(DEPLOYMENT) {
        return Ok(());
    }
    let Some(d) = core
        .spaces
        .get::<Deployment>(DEPLOYMENT, "deployment")
        .await?
    else {
        return Ok(());
    };
    if d.agents_assigned {
        return Ok(());
    }
    let team = d.team_space.as_str();
    for p in core.spaces.every::<Project>(team, None).await? {
        let ActsAs::Agent { agent } = &p.acts_as else {
            continue;
        };
        let Some(mut a) = core.spaces.get::<Agent>(team, agent).await? else {
            continue;
        };
        if a.projects.contains(&p.id) {
            continue;
        }
        a.projects.push(p.id.clone());
        core.spaces.put(team, &a).await?;
        println!("project {}: assigned to agent {} (upgrade)", p.name, a.name);
    }
    core.spaces
        .patch::<Deployment>(
            DEPLOYMENT,
            "deployment",
            serde_json::json!({ "agents_assigned": true }),
        )
        .await?;
    Ok(())
}
