//! The outbox of a node: it takes the effects of the spaces that the node
//! leads, as the person or the agent that each one names.

use ether_data::effects::{self, OpenPr};
use ether_data::model::{Cmd, DEFAULT_SPACE as TEAM};
use ether_data::types::{ActsAs, GitHost};
use ether_git::hosts::GitHosts;
use ether_identity::Credentials;
use ether_outbox::{Effect, NodeSpace, Outbox, drain_led, list, pr_comes};
use ether_testkit::{core, person};

#[tokio::test]
async fn a_node_tries_the_effects_of_the_spaces_that_it_leads() {
    let core = core("outbox-node-1").await;
    let ana = person(&core, "Ana", true).await;
    let credentials = Credentials::new(core.clone(), GitHosts::default(), None, true);
    let state = Outbox::new(core.clone(), credentials);
    let pr = OpenPr {
        host: GitHost::Github,
        acts_as: ActsAs::Owner {
            person: ana.id.clone(),
        },
        repo: "acme/app".into(),
        branch: "ether/notes".into(),
        base: "main".into(),
        title: "Notes".into(),
        body: "Notes".into(),
        run: "run-1".into(),
        thread: "th-1".into(),
        worker: "Ana".into(),
        project: None,
        agent: None,
        person: Some(ana.id.clone()),
        team: None,
        work_item: None,
        source: None,
    };
    let write = Cmd::Batch {
        cmds: Vec::new(),
        effects: vec![effects::open_pr(&pr, &ana.space, core.now())],
    };
    core.spaces.write(&ana.space, write).await.unwrap();

    // It waits for its person, and for no other run, person or space.
    let comes =
        async |space: &str, run: &str, who: &str| pr_comes(&core, space, run, who).await.unwrap();
    assert!(comes(&ana.space, "run-1", &ana.id).await);
    assert!(!comes(&ana.space, "run-2", &ana.id).await);
    assert!(!comes(&ana.space, "run-1", "p-ben").await);
    assert!(!comes(TEAM, "run-1", &ana.id).await);

    // Ana connected no GitHub: the effect stays, with the reason.
    drain_led(&state).await;
    let io = NodeSpace {
        app: state.clone(),
        space: ana.space.clone(),
    };
    let all: Vec<Effect> = list(&io, None).await.unwrap();
    assert_eq!((all.len(), all[0].attempts), (1, 1), "{all:?}");
    assert_eq!(all[0].state, "to_do");
    assert!(all[0].last_error.is_some(), "{all:?}");
    assert!(comes(&ana.space, "run-1", &ana.id).await);
}
