//! What a run saved of its change, for the run after it: the diff object, with
//! one entry for each repository, and the `files` of its `runstate`; and the words in the name of its branch.

use ether_data::model::Cmd;
use ether_data::types::{Run, RunRepo};
use serde_json::{Value, json};

/// The first words of a title, as a part of the name of a branch.
pub fn slug(text: &str) -> String {
    let s: String = text
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let parts: Vec<&str> = s.split('-').filter(|p| !p.is_empty()).take(5).collect();
    parts.join("-")
}

/// The entries of a run's diff object, one for each repository with a saved
/// change. The one text of an older version is that of the run's one
/// repository.
pub fn diff_repos(v: &Value, run: &Run) -> Vec<Value> {
    if let Some(list) = v["repos"].as_array() {
        return list.clone();
    }
    match (v["text"].as_str(), run.repos.first()) {
        (Some(text), Some(r)) => vec![diff_entry(r, text, &v["restore"], &v["start"])],
        _ => Vec::new(),
    }
}

/// `text` is the whole change against the base (for people); `restore` is
/// the change against `start`, the commit that the run started from (for a
/// resume).
pub fn diff_entry(r: &RunRepo, text: &str, restore: &Value, start: &Value) -> Value {
    json!({"key": r.key(), "host": r.host, "name": r.name, "folder": r.folder,
           "text": text, "restore": restore, "start": start})
}

pub fn diff_key(entry: &Value) -> String {
    entry["key"].as_str().unwrap_or_default().to_string()
}

pub fn diff_cmd(run: &str, repos: &[Value]) -> Cmd {
    let mut data = json!({ "repos": repos });
    // The form of v0.1.7, for the nodes that are not updated yet.
    if let [one] = repos {
        for f in ["text", "restore", "start"] {
            data[f] = one[f].clone();
        }
    }
    Cmd::Put {
        kind: "diff".into(),
        id: run.into(),
        parent: None,
        sort: 0,
        data,
    }
}

/// The `files` that the next run of a thread starts with.
///
/// `finished` are the repositories ([`RunRepo::key`]) whose
/// saved change and commits are finished work: their PR is merged or closed.
pub fn carried(state: &Value, finished: &[String]) -> Value {
    match &state["files"] {
        Value::Null => Value::Null,
        f => {
            let mut all: Vec<String> = finished.to_vec();
            all.extend(
                finished_of(state)
                    .into_iter()
                    .filter(|k| !finished.contains(k)),
            );
            json!({"manifest": f["manifest"], "change": f["change"] != json!(false), "finished": all})
        }
    }
}

/// The repositories whose saved change is finished work (see [`carried`]).
pub fn finished_of(state: &Value) -> Vec<String> {
    state["files"]["finished"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| k.as_str().map(String::from))
        .collect()
}

/// Whether the saved change of the repository `key` belongs to the run's
/// branch. In the state of an older version one answer is for all.
pub fn change_of(state: &Value, key: &str) -> bool {
    state["files"]["change"] != json!(false) && !finished_of(state).iter().any(|k| k == key)
}

#[cfg(test)]
mod tests {
    use ether_data::types::{GitHost, RunState};

    use super::*;

    fn a_run(state: RunState) -> Run {
        serde_json::from_value(json!({
            "id": "run-1", "space": "default", "thread": "th-1",
            "acts_as": {"kind": "owner", "person": "p-1"},
            "worker": "Rook", "backend": "be-1", "model": "m", "state": state,
            "step": 0, "plan": [], "holder": "", "holder_name": "",
            "lease_epoch": 1, "lease_until": 0, "spent_cents": 0, "tokens": 0,
            "started": 1, "updated": 1
        }))
        .expect("a run")
    }

    #[test]
    fn the_diff_of_an_older_run_is_that_of_its_repository() {
        let mut run = a_run(RunState::Done);
        run.repos = vec![RunRepo::new(GitHost::Github, "o/a", None)];
        let old = json!({"text": "d", "restore": "r", "start": "s"});
        let new = diff_repos(&old, &run);
        assert_eq!(new.len(), 1);
        assert_eq!(diff_key(&new[0]), "github:o/a");
        assert_eq!(
            (&new[0]["restore"], &new[0]["folder"]),
            (&json!("r"), &json!("a"))
        );
        assert_eq!(diff_repos(&json!({"repos": new}), &run), new);
        assert!(diff_repos(&Value::Null, &run).is_empty());
    }

    #[test]
    fn the_next_run_takes_the_change_only_on_the_same_branch() {
        let st = json!({"session": "x", "files": {"manifest": ["p1"], "change": true}});
        let next = |st: &Value, f: &[&str]| {
            let f: Vec<String> = f.iter().map(|k| k.to_string()).collect();
            json!({"files": carried(st, &f)})
        };
        let on = next(&st, &[]);
        assert!(change_of(&on, "h:o/a") && change_of(&on, "h:o/b"));
        let one = next(&st, &["h:o/a"]);
        assert!(!change_of(&one, "h:o/a") && change_of(&one, "h:o/b"));
        // A run that did nothing on the new branch keeps it so.
        assert!(!change_of(&next(&one, &[]), "h:o/a"));
        // An older version has one answer for all.
        let old = json!({"files": {"manifest": ["p1"], "change": false}});
        assert!(!change_of(&next(&old, &[]), "h:o/a"));
        assert_eq!(carried(&json!({"session": "x"}), &[]), Value::Null);
    }
}
