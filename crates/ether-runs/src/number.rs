//! The number of a run. It comes from a counter of its project (or of the
//! personal space), in the same write as the run: two runs never have the same
//! number, and no number is lost. A run that a node of an older version started
//! has none.

use ether_core::Core;
use ether_core::spaces::{Res, SpaceError};
use ether_data::model::{CHANGED, Cmd, Obj, Query, insert_cmd, put_cmd};
use ether_data::types::Run;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// The next run number of a project or of a personal space. Its ID is the
/// project's, or the space's.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct RunCount {
    id: String,
    next: u64,
    #[serde(default)]
    version: u64,
}

impl Obj for RunCount {
    const KIND: &'static str = "runcount";
    fn id(&self) -> &str {
        &self.id
    }
    fn sort(&self) -> i64 {
        0
    }
}

/// Stores a new run with its number. With `once`, a run that is stored
/// already is refused. `more` goes into the same write.
pub async fn save_new_run(
    app: &Core,
    space: &str,
    run: &mut Run,
    once: bool,
    more: Vec<Cmd>,
) -> Res<()> {
    let scope = run.project.clone().unwrap_or_else(|| space.to_string());
    loop {
        let count = match app.spaces.get::<RunCount>(space, &scope).await? {
            Some(c) => c,
            None => {
                // The runs from before the numbers count too, so the first
                // number says about how many runs there were.
                let old = app
                    .spaces
                    .query(
                        space,
                        Query::List {
                            kind: Run::KIND.into(),
                            parent: run.project.clone(),
                            after: None,
                            after_id: None,
                            limit: Some(i64::MAX),
                            desc: true,
                        },
                    )
                    .await?;
                RunCount {
                    id: scope.clone(),
                    next: old.as_array().map_or(0, |a| a.len() as u64) + 1,
                    version: 0,
                }
            }
        };
        run.number = Some(count.next);
        let mut cmds = vec![
            Cmd::CheckThreadProject {
                id: run.thread.clone(),
                project: run.project.clone(),
            },
            Cmd::Ensure {
                kind: RunCount::KIND.into(),
                id: scope.clone(),
                parent: None,
                sort: 0,
                data: serde_json::to_value(&count).expect("objects serialize"),
            },
            Cmd::Edit {
                kind: RunCount::KIND.into(),
                id: scope.clone(),
                patch: json!({"next": count.next + 1}),
                version: Some(count.version),
            },
            match once {
                true => insert_cmd(run),
                false => put_cmd(run),
            },
        ];
        cmds.extend(more.iter().cloned());
        let cmd = Cmd::Batch {
            cmds,
            effects: Vec::new(),
        };
        match app.spaces.write(space, cmd).await {
            Ok(_) => return Ok(()),
            // Another run took this number: that one started, so this ends.
            Err(SpaceError::Refused(why)) if why.contains(CHANGED) => {}
            Err(e) => return Err(e),
        }
    }
}
