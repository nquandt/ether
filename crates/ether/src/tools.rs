//! The Ether tools of a run ([`ether_tools`]) with the tools of the run
//! itself, and what they need of the other features.

use std::sync::Arc;

use axum::response::Response;
use ether_api::tools::Tool;
use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::tool_types::{NodeBrief, Who};
use ether_data::types::Run;
use ether_operations::Operations;
use ether_tools::{Saved, registry};
use futures_util::future::BoxFuture;
use serde_json::Value;

/// The [`ether_tools::SaveFile`] of a node.
pub struct Files(pub Arc<Core>);

impl ether_tools::SaveFile for Files {
    fn save<'a>(&'a self, run: &'a Run, input: &'a Value) -> BoxFuture<'a, Res<Saved>> {
        Box::pin(async move {
            let ether_files::Saved { text, link } = ether_files::save(&self.0, run, input).await?;
            Ok(Saved { text, link })
        })
    }
}

/// The [`ether_tools::Computers`] of a node.
pub struct Computers(pub Arc<Operations>);

impl ether_tools::Computers for Computers {
    fn list(&self) -> BoxFuture<'_, Vec<NodeBrief>> {
        Box::pin(async move {
            let nodes = match ether_operations::nodes_of(&self.0).await {
                Ok(v) => v.nodes,
                // A company's servers are not a person's computers.
                Err(_) => Vec::new(),
            };
            nodes
                .into_iter()
                .map(|n| NodeBrief {
                    name: n.name,
                    online: n.online,
                    problem: n.problem,
                })
                .collect()
        })
    }
}

/// The tools as the model gateway calls them.
pub struct Calls(pub Arc<ether_tools::Tools>);

impl ether_model_gateway::RunTools for Calls {
    fn serve<'a>(
        &'a self,
        run: Option<&'a (String, String)>,
        name: &'a str,
        input: &'a [u8],
    ) -> BoxFuture<'a, Response> {
        Box::pin(ether_tools::serve(&self.0, run, name, input))
    }
}

/// All tools of a run as the node sends them to the runner: the question to
/// the person, the end of the message (with a repository), and the registry.
/// The first three have no route: they pause the run or change its end, so
/// the runner sends them as a durable `tool_call`, as before the registry.
pub fn for_run(who: Who, repos: bool) -> Vec<Tool> {
    let mut t = vec![ether_run_sandboxes::remote::ask_person_tool()];
    if who == Who::Helper {
        t[0].description =
            "Ask the agent that gave you the task a question, and wait for the answer. \
                            Use ask_person only when you cannot go on without it."
                .into();
    } else if repos {
        t.extend(ether_run_sandboxes::remote::end_tools());
    }
    t.extend(registry::core(who));
    t
}

/// The tools of the runs, for [`ether_run`].
pub const OF_RUNS: ether_run::Tools = ether_run::Tools {
    list: for_run,
    rules: registry::rules,
};

#[cfg(test)]
mod tests {
    use super::*;

    /// It asks its parent, and has no way to end with a PR.
    #[test]
    fn a_helper_asks_and_opens_no_pr() {
        let helper: Vec<String> = for_run(Who::Helper, true)
            .into_iter()
            .map(|t| t.name)
            .collect();
        assert_eq!(helper[0], "ask_person");
        for no in [
            "open_pr",
            "keep_changes",
            "ether_file_save",
            ether_api::helpers::START,
        ] {
            assert!(!helper.contains(&no.to_string()), "{no}");
        }
    }
}
