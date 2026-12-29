//! What a sandbox does before the agent works: create, connect, clone, the
//! project's tools and its setup command, each with its time and state. The
//! thread shows them live, and in one line once the sandbox is ready.
//!
//! The run keeps them in one field ([`Start`]), which each new sandbox of the
//! run starts again. The node knows of create and connect; the rest comes
//! from the runner as `setup` frames that say what they are. A runner of an
//! older version does not: the first event of the turn then ends the start.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The start of the run's newest sandbox.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Start {
    /// The number of the run's step that says where it was set up: the
    /// thread shows the start there.
    pub at: u64,
    pub steps: Vec<StartStep>,
    /// When the agent could begin (ms); none while the sandbox starts.
    #[serde(default)]
    pub ready: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StartStep {
    pub what: StartWhat,
    pub state: StartState,
    pub title: String,
    /// When it began and ended (ms).
    pub started: u64,
    #[serde(default)]
    pub ended: Option<u64>,
    /// Its output, or why it failed.
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StartWhat {
    Create,
    /// The kept sandbox of the thread wakes: no create, no clone.
    Wake,
    Connect,
    Clone,
    Tools,
    Command,
    /// From a newer version.
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum StartState {
    Running,
    Done,
    Failed,
    /// The run stopped first.
    Stopped,
}

/// What the runner says ended the start: a `setup` frame with this `what`.
pub const READY: &str = "ready";

/// The kind of a runner's `setup` frame. One that does not say it is of a
/// version that only installed tools.
pub fn what_of(what: Option<&str>) -> StartWhat {
    match what {
        None => StartWhat::Tools,
        Some(w) => serde_json::from_value(w.into()).unwrap_or(StartWhat::Other),
    }
}

/// The title with no time at its end: the step has its own.
fn plain(title: &str) -> &str {
    match title.rsplit_once(" (") {
        Some((t, time))
            if time.starts_with(|c: char| c.is_ascii_digit())
                && (time.ends_with(" s)") || time.ends_with(" ms)")) =>
        {
            t
        }
        _ => title,
    }
}

impl Start {
    /// The start of a sandbox, at the run's step number `at`.
    pub fn new(at: u64) -> Start {
        Start {
            at,
            ..Start::default()
        }
    }

    /// A step begins, goes on, or ends. One that runs already changes; else
    /// it is a new one.
    pub fn set(
        &mut self,
        what: StartWhat,
        state: StartState,
        title: &str,
        detail: Option<String>,
        now: u64,
    ) {
        let i = self
            .steps
            .iter()
            .position(|s| s.what == what && s.state == StartState::Running)
            .unwrap_or_else(|| {
                self.steps.push(StartStep {
                    what,
                    state,
                    title: String::new(),
                    started: now,
                    ended: None,
                    detail: None,
                });
                self.steps.len() - 1
            });
        let s = &mut self.steps[i];
        s.state = state;
        s.title = plain(title).into();
        s.detail = detail;
        s.ended = (state != StartState::Running).then_some(now.max(s.started));
    }

    /// Ends the steps that run, as `state`.
    pub fn end(&mut self, state: StartState, now: u64) {
        for s in &mut self.steps {
            if s.state == StartState::Running {
                s.state = state;
                s.ended = Some(now.max(s.started));
            }
        }
    }

    /// The agent begins. False: it had begun before.
    pub fn ready(&mut self, now: u64) -> bool {
        if self.ready.is_some() {
            return false;
        }
        self.end(StartState::Done, now);
        self.ready = Some(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_step_has_its_state_and_time() {
        let mut s = Start::new(1);
        use StartState::*;
        s.set(StartWhat::Create, Running, "Create the sandbox", None, 10);
        s.set(StartWhat::Create, Done, "Created the sandbox", None, 40);
        s.set(StartWhat::Tools, Running, "Installing go 1", None, 50);
        s.set(
            StartWhat::Tools,
            Running,
            "Installing go 1, again",
            None,
            60,
        );
        s.set(
            StartWhat::Tools,
            Failed,
            "Could not install go 1 (3 min 5 s)",
            Some("x".into()),
            90,
        );
        let l: Vec<_> = s
            .steps
            .iter()
            .map(|s| (s.title.as_str(), s.state, s.started, s.ended))
            .collect();
        assert_eq!(
            l,
            [
                ("Created the sandbox", Done, 10, Some(40)),
                ("Could not install go 1", Failed, 50, Some(90)),
            ]
        );
        assert_eq!(s.ready, None);
        assert!(s.ready(100));
        assert!(!s.ready(200), "it begins one time");
        assert_eq!(s.ready, Some(100));
        // A clock that went back gives no time below zero.
        s.set(StartWhat::Clone, Running, "Clone", None, 300);
        s.end(Stopped, 200);
        assert_eq!((s.steps[2].state, s.steps[2].ended), (Stopped, Some(300)));
    }

    #[test]
    fn only_a_time_leaves_the_title() {
        assert_eq!(plain("Installed go 1 (19 s)"), "Installed go 1");
        assert_eq!(plain("Installed go 1 (850 ms)"), "Installed go 1");
        assert_eq!(plain("Installed it (3 min 5 s)"), "Installed it");
        assert_eq!(plain("Cloned x (dev)"), "Cloned x (dev)");
        assert_eq!(plain("Cloned x (2 parts)"), "Cloned x (2 parts)");
        assert_eq!(what_of(None), StartWhat::Tools);
        assert_eq!(what_of(Some("clone")), StartWhat::Clone);
        assert_eq!(what_of(Some("later")), StartWhat::Other);
    }
}
