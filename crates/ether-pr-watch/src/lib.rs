//! The PRs of the runs after their end: the leader of a space reads them again,
//! and shows their state, checks and reviews. A failed check or a new comment
//! starts a run that fixes it ([`PrWatch::tick`]).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use ether_core::Core;
use ether_core::spaces::Res;
use ether_data::model::{DEPLOYMENT, Query};
use ether_data::types::*;
use ether_data::util::{is_seed, key_id, now_ms, review_pr_inbox_id};
use ether_git::hosts::Host;
use ether_identity::Credentials;
use ether_runs::{spaces_of, start_fix};
use serde_json::{Value, json};

/// Ether fixes a PR by itself at most this many times.
const MAX_FIX_RUNS: u32 = 3;

/// The watch over the PRs of this node.
pub struct PrWatch {
    core: Arc<Core>,
    /// Who acts on a Git host, and with which credential.
    credentials: Arc<Credentials>,
    /// Spaces whose Review items have been checked in this process. Each
    /// item carries a durable marker, so after a restart the scan skips items
    /// that were already handled.
    backfilled: Mutex<HashSet<String>>,
}

impl std::ops::Deref for PrWatch {
    type Target = Core;
    fn deref(&self) -> &Core {
        &self.core
    }
}

impl PrWatch {
    pub fn new(core: Arc<Core>, credentials: Arc<Credentials>) -> Arc<PrWatch> {
        Arc::new(PrWatch {
            core,
            credentials,
            backfilled: Mutex::new(HashSet::new()),
        })
    }

    /// The PR loop: on the leader of a space, watch the PRs of finished
    /// runs. A failed check or a new review comment goes back to the thread,
    /// and a new run in the same thread pushes a fix to the same PR. One fix
    /// run is for all the PRs of the thread that need one now.
    pub async fn tick(&self) -> Res<()> {
        let app = self;
        for space in spaces_of(app).await? {
            if !app.spaces.leads(&space) {
                continue;
            }
            if let Err(e) = self.backfill_review_items(&space).await {
                eprintln!("PR loop Inbox backfill: {e}");
            }
            let threads = app
                .spaces
                .first_q::<Thread>(
                    &space,
                    Query::List {
                        kind: "thread".into(),
                        parent: None,
                        after: None,
                        after_id: None,
                        limit: Some(200),
                        desc: true,
                    },
                )
                .await?;
            // A helper has no PR.
            for t in threads.into_iter().filter(|t| t.helper.is_none()) {
                let Some(run_id) = &t.run else { continue };
                let Some(run) = app.spaces.get::<Run>(&space, run_id).await? else {
                    continue;
                };
                // A seeded PR card has a demo number: never ask the Git host.
                if is_seed(&run.id) {
                    continue;
                }
                if let Err(e) = self.watch_prs(&space, &t, &run).await {
                    eprintln!("PR loop: {e}");
                }
            }
        }
        Ok(())
    }

    /// Reads the PRs of a finished run again, now: their state (merged,
    /// closed, reopened), head (a push from outside) and branch, then their
    /// checks and reviews. For tests and for a PR event.
    pub async fn check_pr(&self, space: &str, thread: &str) -> Result<(), String> {
        let app = self;
        let t = app
            .spaces
            .get::<Thread>(space, thread)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("no such thread")?;
        let Some(run_id) = &t.run else { return Ok(()) };
        let Some(run) = app
            .spaces
            .get::<Run>(space, run_id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        self.backfill_review_items(space).await?;
        self.watch_prs(space, &t, &run).await
    }

    /// Resolves old Review items from the PR state already saved with their
    /// run. New items have a marker, so the scan runs once per space here and
    /// only once per item across restarts.
    async fn backfill_review_items(&self, space: &str) -> Result<(), String> {
        if !self.backfilled.lock().unwrap().insert(space.to_string()) {
            return Ok(());
        }
        let result = async {
            let items = self
                .spaces
                .every::<InboxItem>(space, None)
                .await
                .map_err(|e| e.to_string())?;
            let mut runs = HashMap::<String, Option<Run>>::new();
            let mut threads = HashMap::<String, Option<Thread>>::new();
            for item in items
                .into_iter()
                .filter(|i| i.kind == InboxKind::Review && i.resolved_by_pr.is_none())
            {
                let mut pr = None;
                if let Some(run_id) = &item.run {
                    if !runs.contains_key(run_id) {
                        let run = self
                            .spaces
                            .get::<Run>(space, run_id)
                            .await
                            .map_err(|e| e.to_string())?;
                        runs.insert(run_id.clone(), run);
                    }
                    pr = runs
                        .get(run_id)
                        .and_then(|run| run.as_ref())
                        .and_then(|run| {
                            run.repos
                                .iter()
                                .filter_map(|r| r.pr.as_ref())
                                .find(|pr| review_pr_inbox_id(space, &pr.url) == item.id)
                                .cloned()
                        });
                }
                if pr.is_none()
                    && let Some(thread_id) = &item.thread
                {
                    if !threads.contains_key(thread_id) {
                        let thread = self
                            .spaces
                            .get::<Thread>(space, thread_id)
                            .await
                            .map_err(|e| e.to_string())?;
                        threads.insert(thread_id.clone(), thread);
                    }
                    pr = threads
                        .get(thread_id)
                        .and_then(|t| t.as_ref())
                        .and_then(|t| {
                            t.prs
                                .iter()
                                .find(|pr| review_pr_inbox_id(space, &pr.url) == item.id)
                                .cloned()
                        });
                }
                let Some(pr) = pr else { continue };
                let terminal = matches!(pr.state.as_str(), "merged" | "closed");
                let resolved_by_pr = terminal && item.resolved.is_none();
                let mut patch = json!({"resolved_by_pr": resolved_by_pr});
                if resolved_by_pr {
                    patch["resolved"] = json!(now_ms());
                }
                self.spaces
                    .patch::<InboxItem>(space, &item.id, patch)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        .await;
        if result.is_err() {
            self.backfilled.lock().unwrap().remove(space);
        }
        result
    }

    /// Keeps the Review item in step with this PR, without overriding a
    /// resolution a person made while the PR was open.
    async fn sync_review_item(&self, space: &str, pr: &PrRef) -> Result<(), String> {
        let id = review_pr_inbox_id(space, &pr.url);
        let Some(item) = self
            .spaces
            .get::<InboxItem>(space, &id)
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let terminal = matches!(pr.state.as_str(), "merged" | "closed");
        let mut patch = serde_json::Map::new();
        if terminal && item.resolved.is_none() {
            patch.insert("resolved".into(), json!(now_ms()));
            patch.insert("resolved_by_pr".into(), json!(true));
        } else if !terminal && item.resolved_by_pr == Some(true) {
            if item.resolved.is_some() {
                patch.insert("resolved".into(), Value::Null);
            }
            patch.insert("resolved_by_pr".into(), json!(false));
        } else if item.resolved_by_pr.is_none() {
            patch.insert("resolved_by_pr".into(), json!(false));
        }
        if !patch.is_empty() {
            self.spaces
                .patch::<InboxItem>(space, &id, Value::Object(patch))
                .await
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    /// Reads the PR of each repository of `run`, and starts one fix run for
    /// what they need. A PR that cannot be read does not stop the others.
    async fn watch_prs(&self, space: &str, t: &Thread, run: &Run) -> Result<(), String> {
        let mut errors = Vec::new();
        let mut notes = Vec::new();
        let mut patches = Vec::new();
        for r in &run.repos {
            let Some(pr) = r.pr.as_ref().filter(|p| watched(run, p)) else {
                continue;
            };
            match self.watch_pr(space, t, run, r, pr).await {
                Ok(Some((note, mut patch))) => {
                    patch["host"] = json!(r.host);
                    patch["name"] = json!(r.name);
                    notes.push(note);
                    patches.push(patch);
                }
                Ok(None) => {}
                Err(e) => errors.push(format!("{}: {e}", pr.url)),
            }
        }
        if !notes.is_empty() {
            self.fix(space, t, run, &notes.join("\n\n"), json!(patches))
                .await?;
        }
        match errors.is_empty() {
            true => Ok(()),
            false => Err(errors.join("; ")),
        }
    }

    /// Starts the fix run of `run`'s thread with `note`; `patches` has what
    /// it answers, for each repository.
    async fn fix(
        &self,
        space: &str,
        t: &Thread,
        run: &Run,
        note: &str,
        patches: Value,
    ) -> Result<(), String> {
        let app = self;
        // An agent goes on with its PR also when the person who started the
        // thread has left.
        let starter = match &run.acts_as {
            ActsAs::Agent { .. } => None,
            ActsAs::Owner { .. } => Some(
                app.spaces
                    .get::<Person>(DEPLOYMENT, &t.created_by)
                    .await
                    .map_err(|e| e.to_string())?
                    .ok_or("the thread's person is gone")?,
            ),
        };
        // The message and the fix run have IDs made from what they answer
        // (the failed commit or the newest comment): if this stops half
        // way, the next check makes only what is missing.
        let what = patches.to_string();
        app.system_message_once(space, &t.id, &key_id("msg", &[&run.id, &what]), note)
            .await
            .map_err(|e| e.to_string())?;
        let new = start_fix(
            app,
            starter.as_ref(),
            space,
            &t.id,
            key_id("run", &[&run.id, &what]),
        )
        .await
        .map_err(|e| e.to_string())?;
        let patch = json!({"repos": {"set": patches}});
        let mut fixed = patch.clone();
        fixed["fix_runs"] = json!(run.fix_runs + 1);
        app.spaces
            .patch::<Run>(space, &new.id, fixed)
            .await
            .map_err(|e| e.to_string())?;
        app.spaces
            .patch::<Run>(space, &run.id, patch)
            .await
            .map_err(|e| e.to_string())
    }

    /// Reads one PR and records how it is now. What the agent must fix in
    /// it, if something is new, with the fields that say what it answers.
    async fn watch_pr(
        &self,
        space: &str,
        t: &Thread,
        run: &Run,
        r: &RunRepo,
        pr: &PrRef,
    ) -> Result<Option<(String, Value)>, String> {
        let app = self;
        let repo = r.name.clone();
        // The acting identity of the run: its sandbox is gone.
        let name = Some(repo.as_str());
        let (_, _, host) =
            ether_identity::connections::git_conn(&app.credentials, r.host, &run.acts_as, name)
                .await
                .map_err(|e| e.to_string())?;
        let (pull, checks, reviews, branch) = match &host {
            Host::Github(gh) => {
                let pull = gh.pull(&repo, pr.number).await.map_err(|e| e.0)?;
                let checks = gh.checks(&repo, &pull.head.sha).await.map_err(|e| e.0)?;
                let reviews = gh.reviews(&repo, pr.number).await.map_err(|e| e.0)?;
                let branch = gh.branch_exists(&repo, &pr.branch).await.map_err(|e| e.0)?;
                (pull, checks, reviews, branch)
            }
            Host::Ado(a) => {
                let pull = a.pull(&repo, pr.number).await.map_err(|e| e.0)?;
                let checks = a.checks(&repo, pr.number).await.map_err(|e| e.0)?;
                let reviews = a.reviews(&repo, pr.number).await.map_err(|e| e.0)?;
                let branch = a.branch_exists(&repo, &pr.branch).await.map_err(|e| e.0)?;
                (pull, checks, reviews, branch)
            }
        };
        // Anybody can comment on and review a PR of a public repository: only
        // what trusted authors wrote counts.
        let project = match &run.project {
            Some(p) => {
                let d = app.deployment().await.map_err(|e| e.to_string())?;
                let team = d.map(|d| d.team_space).unwrap_or_default();
                app.spaces
                    .get::<Project>(&team, p)
                    .await
                    .map_err(|e| e.to_string())?
            }
            None => None,
        };
        let (named, people) = match project {
            Some(p) => (p.trusted_authors, p.members),
            None => (Vec::new(), vec![t.created_by.clone()]),
        };
        let check =
            ether_identity::authors::Check::new(&app.credentials, &host, &repo, &named, &people)
                .await
                .map_err(|e| e.to_string())?;
        let judged =
            ether_identity::authors::judge(&check, reviews, r.seen_comment, pr.review).await;
        let mut next = pr.clone();
        next.state = if pull.merged_at.is_some() {
            "merged".into()
        } else {
            pull.state.clone()
        };
        next.branch_deleted = !branch;
        next.private = pull.private().or(next.private);
        if !pull.head.sha.is_empty() {
            // A head that Ether did not push: someone pushed or force-pushed
            // to the branch. The next run starts from it (it fetches the
            // branch), and a fix for the old head is not needed.
            if pr.head.as_ref().is_some_and(|h| *h != pull.head.sha) {
                next.outside_push = true;
            }
            next.head = Some(pull.head.sha.clone());
        }
        next.checks = if !checks.failed.is_empty() {
            Checks::Failed
        } else if checks.pending > 0 {
            Checks::Pending
        } else if checks.passed > 0 {
            Checks::Passed
        } else {
            Checks::None
        };
        // Ether worked on the failed checks until they passed.
        let mut tries = r.ci_tries;
        if next.outside_push {
            tries = 0;
        } else if next.checks == Checks::Passed && tries > 0 {
            next.ci_fixed = Some(CiFixed {
                at: now_ms(),
                tries,
            });
            tries = 0;
        }
        next.failed_checks = checks.failed.clone();
        next.check_counts = checks.counts();
        if let Some(at) = &pull.merged_at {
            next.merged_at = pr
                .merged_at
                .or_else(|| ether_data::util::ms_of_iso(at))
                .or_else(|| Some(now_ms()));
        }
        self.sync_review_item(space, &next).await?;
        let fresh = judged.fresh;
        next.review_comments = judged.count;
        next.outside_comments = judged.outside;
        next.review = judged.review;
        if next.state != pr.state
            || next.checks != pr.checks
            || next.check_counts != pr.check_counts
            || next.failed_checks != pr.failed_checks
            || next.review_comments != pr.review_comments
            || next.outside_comments != pr.outside_comments
            || next.review != pr.review
            || next.head != pr.head
            || next.outside_push != pr.outside_push
            || next.branch_deleted != pr.branch_deleted
            || tries != r.ci_tries
        {
            app.spaces
                .patch::<Run>(
                    space,
                    &run.id,
                    one_repo(r.host, &r.name, json!({"pr": next, "ci_tries": tries})),
                )
                .await
                .map_err(|e| e.to_string())?;
            app.spaces
                .patch::<Thread>(space, &t.id, one_pr(&next))
                .await
                .map_err(|e| e.to_string())?;
            if let Some(w) = &t.work_item {
                let team = app
                    .deployment()
                    .await
                    .ok()
                    .flatten()
                    .map(|d| d.team_space)
                    .unwrap_or_default();
                if let Ok(Some(item)) = app.spaces.get::<WorkItem>(&team, w).await {
                    let mut patch = one_pr(&next);
                    patch["state"] = json!(match item.source.as_ref().filter(|s| s.live) {
                        // The outside tool says when it is done.
                        Some(s) => {
                            let open = (next.state == "open").then(|| next.clone());
                            let others =
                                item.prs.iter().filter(|p| !p.is_of(next.host, &next.repo));
                            let prs: Vec<PrRef> = others.cloned().chain(open).collect();
                            ether_data::work_source::shown(s.column, true, &prs)
                        }
                        None => item_state(&item.prs, &next),
                    });
                    let _ = app.spaces.patch::<WorkItem>(&team, w, patch).await;
                }
            }
        }
        // A fix would push the changes that the thread keeps with it.
        if next.state != "open"
            || next.branch_deleted
            || !pr.auto_fix
            || run.kept.is_some()
            || run.fix_runs >= MAX_FIX_RUNS
        {
            return Ok(None);
        }
        // Which PR, when the run has several repositories.
        let the_pr = match run.repos.len() {
            1 => "the PR".to_string(),
            _ => format!("the PR in {}", r.name),
        };
        let mut note = None;
        let mut patch = json!({});
        if !checks.failed.is_empty()
            && checks.pending == 0
            && r.fixed_sha.as_deref() != Some(&pull.head.sha)
        {
            note = Some(format!(
                "CI failed on {the_pr} ({}). Fix it and push to the same branch.\n\n{}",
                checks
                    .failed
                    .iter()
                    .map(|n| ether_git::events::one_line(n))
                    .collect::<Vec<_>>()
                    .join(", "),
                ether_identity::authors::as_data(&checks.details)
            ));
            patch["fixed_sha"] = json!(pull.head.sha);
            patch["ci_tries"] = json!(tries + 1);
        } else if !fresh.is_empty() {
            let mut text = format!(
                "New review comments on {the_pr}. Answer them with a fix on the same branch.\n",
            );
            for c in &fresh {
                match (&c.path, c.line) {
                    (Some(p), Some(l)) => {
                        text.push_str(&format!("\n- {} on {p}:{l}: {}", c.name, c.body))
                    }
                    (Some(p), None) => text.push_str(&format!("\n- {} on {p}: {}", c.name, c.body)),
                    _ => text.push_str(&format!("\n- {}: {}", c.name, c.body)),
                }
            }
            note = Some(text);
            patch["seen_comment"] = json!(fresh.iter().map(|c| c.id).max().unwrap_or(0));
        }
        Ok(note.map(|n| (n, patch)))
    }
}

/// The state of a work item whose PRs are `prs`, with `next` as it is now:
/// done when each is merged or closed, and at least one is merged.
fn item_state(prs: &[PrRef], next: &PrRef) -> ItemState {
    let all = || {
        prs.iter()
            .filter(|p| !p.is_of(next.host, &next.repo))
            .chain([next])
    };
    match all().all(|p| p.state != "open") && all().any(|p| p.state == "merged") {
        true => ItemState::Done,
        false => ItemState::Review,
    }
}

/// The PR loop reads this PR: the run is finished and the PR is not merged.
/// A closed PR is read too, so a reopen is seen.
fn watched(run: &Run, pr: &PrRef) -> bool {
    pr.state != "merged"
        && !(pr.state == "closed" && pr.branch_deleted)
        && !matches!(
            run.state,
            RunState::Queued | RunState::Running | RunState::NeedsInput
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pr(repo: &str, state: &str) -> PrRef {
        serde_json::from_value(json!({
            "host": "github", "repo": repo, "number": 1, "url": format!("https://h/{repo}/1"),
            "title": "T", "branch": "ether/x", "state": state, "checks": "none",
            "failed_checks": [], "review_comments": 0, "auto_fix": true
        }))
        .expect("a PR")
    }

    #[test]
    fn a_work_item_is_done_when_all_its_prs_are() {
        let two = [pr("o/a", "open"), pr("o/b", "open")];
        assert_eq!(item_state(&two, &pr("o/a", "merged")), ItemState::Review);
        let two = [pr("o/a", "merged"), pr("o/b", "open")];
        assert_eq!(item_state(&two, &pr("o/b", "closed")), ItemState::Done);
        let two = [pr("o/a", "closed"), pr("o/b", "open")];
        assert_eq!(item_state(&two, &pr("o/b", "closed")), ItemState::Review);
        assert_eq!(item_state(&[], &pr("o/a", "merged")), ItemState::Done);
    }
}
