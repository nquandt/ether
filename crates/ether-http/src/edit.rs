//! The save of an edit form.

use ether_core::Core;
use ether_core::spaces::SpaceError;
use serde::Serialize;
use serde_json::Value;

use crate::fail::{Fail, bad, changed};

/// The fields of `after` that differ from `before`, as a merge patch.
fn changed_fields<T: Serialize>(before: &T, after: &T) -> Value {
    let (b, a) = (
        serde_json::to_value(before).expect("objects serialize"),
        serde_json::to_value(after).expect("objects serialize"),
    );
    let mut patch = serde_json::Map::new();
    if let Some(a) = a.as_object() {
        for (k, v) in a {
            if k != "version" && b.get(k) != Some(v) {
                patch.insert(k.clone(), v.clone());
            }
        }
        // A field that the form cleared (an `Option` that is no longer
        // serialized) is cleared in the store too.
        for k in b.as_object().map(|b| b.keys()).into_iter().flatten() {
            if k != "version" && !a.contains_key(k) {
                patch.insert(k.clone(), Value::Null);
            }
        }
    }
    Value::Object(patch)
}

/// Saves an edit form: only the fields that the form changed, and the
/// object's `version` goes up. With `version` (what the form opened at), an
/// object that changed since is not saved: 409 `changed` with the current
/// object. Without one (an older client) the last write wins.
pub async fn save_edit<T: ether_data::model::Obj>(
    app: &Core,
    space: &str,
    before: &T,
    after: &T,
    version: Option<u64>,
) -> Result<T, Fail> {
    use ether_data::model::Cmd;
    let cmd = Cmd::Batch {
        cmds: vec![
            // An object that is not stored yet (its defaults) is stored first.
            Cmd::Ensure {
                kind: T::KIND.into(),
                id: before.id().into(),
                parent: before.parent().map(String::from),
                sort: before.sort(),
                data: serde_json::to_value(before).expect("objects serialize"),
            },
            Cmd::Edit {
                kind: T::KIND.into(),
                id: before.id().into(),
                patch: changed_fields(before, after),
                version,
            },
        ],
        effects: Vec::new(),
    };
    match app.spaces.write(space, cmd).await {
        Ok(v) => serde_json::from_value(v[1].clone()).map_err(|e| bad(e.to_string())),
        Err(SpaceError::Refused(w)) if w.contains(ether_data::model::CHANGED) => {
            let now = app
                .spaces
                .query(space, ether_data::model::get_q::<T>(before.id()))
                .await?;
            Err(changed(now))
        }
        Err(e) => Err(e.into()),
    }
}
