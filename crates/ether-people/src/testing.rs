//! For tests only (the feature `testing`): a fake of [`Leaving`], and what each
//! `Leaving` must do. A test of `ether` runs the same checks with a real node,
//! so they are here and not in `tests/`.

use std::sync::{Arc, Mutex};

use ether_core::Core;
use ether_core::facts::refused;
use ether_core::spaces::Res;
use ether_data::types::{InboxItem, InboxKind, Run, RunState, Thread};
use futures_util::future::BoxFuture;
use serde_json::json;

use crate::Leaving;

/// A fake of [`Leaving`]. Its runs and its requests are objects of the `Core`,
/// as in a node; its model sign-ins are a list.
pub struct FakeLeaving {
    core: Arc<Core>,
    signing_in: Mutex<Vec<String>>,
}

impl FakeLeaving {
    pub fn new(core: Arc<Core>) -> Arc<FakeLeaving> {
        Arc::new(FakeLeaving {
            core,
            signing_in: Mutex::default(),
        })
    }

    /// `person` starts to sign in at a model provider.
    pub fn sign_in(&self, person: &str) {
        self.signing_in.lock().unwrap().push(person.into());
    }

    /// Whether that sign-in still waits.
    pub fn signs_in(&self, person: &str) -> bool {
        self.signing_in.lock().unwrap().iter().any(|p| p == person)
    }

    async fn stop(&self, space: &str, run: &str) -> Res<()> {
        let spaces = &self.core.spaces;
        let r = spaces.get::<Run>(space, run).await?;
        let r = r.ok_or_else(|| refused("no such run"))?;
        let free = r.state == RunState::Queued && r.lease_until < self.core.now();
        let state = if free { RunState::Stopped } else { r.state };
        let patch = json!({ "stop_requested": true, "state": state });
        spaces.patch::<Run>(space, run, patch).await
    }

    async fn close(&self, space: &str, project: &str, person: &str) -> Res<()> {
        let spaces = &self.core.spaces;
        for i in spaces.every::<InboxItem>(space, None).await? {
            let theirs = i.kind == InboxKind::Join
                && i.asker.as_deref() == Some(person)
                && i.project.as_deref() == Some(project);
            if theirs && i.resolved.is_none() {
                let patch = json!({ "resolved": self.core.now() });
                spaces.patch::<InboxItem>(space, &i.id, patch).await?;
            }
        }
        Ok(())
    }
}

impl Leaving for FakeLeaving {
    fn forget_model_sign_in(&self, person: &str) {
        self.signing_in.lock().unwrap().retain(|p| p != person);
    }

    fn stop_run<'a>(&'a self, space: &'a str, run: &'a str) -> BoxFuture<'a, Res<()>> {
        Box::pin(self.stop(space, run))
    }

    fn close_join_request<'a>(
        &'a self,
        space: &'a str,
        project: &'a str,
        person: &'a str,
    ) -> BoxFuture<'a, Res<()>> {
        Box::pin(self.close(space, project, person))
    }
}

/// Stores a run of `person` in `space`, with its thread. `id` names both.
pub async fn add_run(core: &Core, space: &str, id: &str, person: &str, state: RunState) {
    let lease_until = match state {
        RunState::Running => core.now() + 60 * 60 * 1000,
        _ => 0,
    };
    let run: Run = serde_json::from_value(json!({
        "id": id, "space": space, "thread": id, "project": null,
        "acts_as": {"kind": "owner", "person": person}, "worker": "Assistant",
        "backend": "", "model": "echo", "state": state, "step": 0, "plan": [],
        "holder": "", "holder_name": "", "lease_epoch": 0, "lease_until": lease_until,
        "repos": [], "spent_cents": 0, "tokens": 0, "question": null, "error": null,
        "activity": null, "started": 1, "updated": 1,
    }))
    .expect("a run");
    let thread: Thread = serde_json::from_value(json!({
        "id": id, "space": space, "project": null, "title": id, "created_by": person,
        "worker": "Assistant", "state": "running", "run": id, "work_item": null,
        "prs": [], "created": 1, "updated": 1,
    }))
    .expect("a thread");
    core.spaces.insert(space, &thread).await.expect("written");
    core.spaces.insert(space, &run).await.expect("written");
}

/// What [`leaving_contract`] needs of the deployment.
pub struct LeavingWorld<'a> {
    pub core: &'a Core,
    /// A space with projects.
    pub space: &'a str,
    /// Two people, and a project that neither of them is a member of.
    pub people: [&'a str; 2],
    pub project: &'a str,
    /// This person starts to sign in at a model provider, and does not finish.
    pub sign_in: &'a (dyn Fn(&'a str) -> BoxFuture<'a, ()> + Sync),
    /// Whether that sign-in still waits.
    pub signs_in: &'a (dyn Fn(&str) -> bool + Sync),
    /// This person asks to join the project. Gives the ID of the Inbox item.
    pub ask_to_join: &'a (dyn Fn(&'a str) -> BoxFuture<'a, String> + Sync),
}

/// Checks the promises of [`Leaving`]. It fails at the first one that
/// `leaving` does not keep.
pub async fn leaving_contract(leaving: &dyn Leaving, w: LeavingWorld<'_>) {
    let [ana, ben] = w.people;
    for p in [ana, ben] {
        (w.sign_in)(p).await;
        assert!((w.signs_in)(p), "a sign-in waits");
    }
    for _ in 0..2 {
        leaving.forget_model_sign_in(ben);
        assert!(!(w.signs_in)(ben), "his sign-in does not wait any more");
        assert!((w.signs_in)(ana), "hers does");
    }

    let run = async |id: &str| {
        let r = w.core.spaces.get::<Run>(w.space, id).await.unwrap();
        let r = r.expect("the run is there");
        (r.state, r.stop_requested)
    };
    use RunState::{Done, Queued, Running, Stopped};
    let runs = [
        ("leaving-queued", Queued),
        ("leaving-works", Running),
        ("leaving-done", Done),
        ("leaving-other", Queued),
    ];
    for (id, state) in runs {
        add_run(w.core, w.space, id, ben, state).await;
    }
    for _ in 0..2 {
        for id in ["leaving-queued", "leaving-works", "leaving-done"] {
            leaving.stop_run(w.space, id).await.unwrap();
        }
        let queued = run("leaving-queued").await.0;
        assert_eq!(queued, Stopped, "no node had it: it stopped at once");
        let works = run("leaving-works").await;
        assert_eq!(works, (Running, true), "its node sees the request");
        let done = run("leaving-done").await.0;
        assert_eq!(done, Done, "a run that ended stays as it is");
        let other = run("leaving-other").await;
        assert_eq!(other, (Queued, false), "nobody asked this one");
    }
    let none = leaving.stop_run(w.space, "leaving-none").await;
    let refused = matches!(none, Err(ether_core::spaces::SpaceError::Refused(_)));
    assert!(refused, "no such run: {none:?}");

    let close = async |p: &str| {
        let r = leaving.close_join_request(w.space, w.project, p).await;
        r.unwrap();
    };
    close(ben).await;
    let hers = (w.ask_to_join)(ana).await;
    let his = (w.ask_to_join)(ben).await;
    let item = async |id: &str| {
        let i = w.core.spaces.get::<InboxItem>(w.space, id).await.unwrap();
        i.expect("the request is there")
    };
    close(ben).await;
    let closed = item(&his).await;
    assert!(closed.resolved.is_some(), "his request is closed");
    assert_eq!(closed.answer, None, "nobody answered it");
    close(ben).await;
    let again = item(&his).await.resolved;
    assert_eq!(again, closed.resolved, "the second time changes nothing");
    assert_eq!(item(&hers).await.resolved, None, "her request is open");
}
