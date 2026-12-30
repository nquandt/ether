//! The work that a node does each few seconds for its features. Each feature
//! gives a function; [`of`] says how often it runs, and [`run`] runs it. Each
//! one goes by itself, so a slow answer of a Git host or of a push service
//! holds no other one, and no run that waits for a slot.

use std::sync::Arc;
use std::time::Duration;

use ether_core::spaces::{Res, SpaceError};
use ether_data::util::now_ms;
use futures_util::FutureExt;
use futures_util::future::{BoxFuture, join_all};
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tokio::time::MissedTickBehavior;

use crate::app::App;

/// How often a node looks for new work, if nothing wakes it.
const TURN: Duration = Duration::from_secs(2);
/// No interval of a test is shorter.
const QUICKEST: Duration = Duration::from_millis(50);
/// How often it does the work that can wait.
const SLOW_TURN: Duration = Duration::from_secs(30);

/// One work of a feature. The first turn comes at the start, and never two at
/// the same time.
pub struct Tick {
    /// For the log.
    pub name: &'static str,
    pub every: Duration,
    /// Starts a turn at once.
    pub wake: Option<Arc<Notify>>,
    /// At a stop of the node, a turn that has begun comes to its end. Else it
    /// is dropped: what it waits for can take long.
    pub ends: bool,
    pub turn: Box<dyn Fn() -> BoxFuture<'static, Res<()>> + Send + Sync>,
}

/// The interval of the work that must be quick: tests set a short `pr_poll`.
pub fn turn(pr_poll: Duration) -> Duration {
    TURN.min(pr_poll).max(QUICKEST)
}

/// Runs `ticks` until `stop`. A drop of this future ends them all.
pub async fn run(ticks: Vec<Tick>, stop: watch::Receiver<bool>) {
    join_all(ticks.into_iter().map(|t| run_one(t, stop.clone()))).await;
}

async fn run_one(t: Tick, mut stop: watch::Receiver<bool>) {
    let mut timer = tokio::time::interval(t.every);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    // A set, so that a panic ends only its turn, and a drop ends the turn too.
    let mut turns = JoinSet::new();
    loop {
        let woken = async {
            match &t.wake {
                Some(w) => w.notified().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = timer.tick() => {}
            // The next turn is a whole interval after this one.
            _ = woken => timer.reset(),
            _ = stop.wait_for(|s| *s) => return,
        }
        turns.spawn((t.turn)());
        let res = if t.ends {
            turns.join_next().await
        } else {
            tokio::select! {
                res = turns.join_next() => res,
                _ = stop.wait_for(|s| *s) => return,
            }
        };
        if let Some(Ok(Err(e))) = res
            && !matches!(e, SpaceError::Unavailable(_))
        {
            eprintln!("{}: {e}", t.name);
        }
    }
}

/// The work of the features on this node. `scheduler`: the settings let it do
/// what only one node of the deployment does.
pub fn of(app: &Arc<App>, scheduler: bool, pr_poll: Duration) -> Vec<Tick> {
    let tick = |name, every, ends, turn: fn(Arc<App>) -> BoxFuture<'static, Res<()>>| {
        let app = app.clone();
        Tick {
            name,
            every,
            wake: None,
            ends,
            turn: Box::new(move || turn(app.clone())),
        }
    };
    let mut all = vec![
        Tick {
            wake: Some(app.wake_prs.clone()),
            ..tick("PR loop", pr_poll.max(QUICKEST), true, |app| {
                async move {
                    if let Err(e) = app.pr_watch.tick().await {
                        app.spaces.log_failed("PR loop", &e);
                    }
                    Ok(())
                }
                .boxed()
            })
        },
        tick("helpers", SLOW_TURN, true, |app| {
            async move {
                let spaces = ether_runs::spaces_of(&app).await?;
                ether_helpers::tick(&app.helpers, &spaces).await
            }
            .boxed()
        }),
        tick("late messages", SLOW_TURN, true, |app| {
            async move {
                let spaces = ether_runs::spaces_of(&app).await?;
                ether_runs::late_tick(&app, &spaces).await
            }
            .boxed()
        }),
        // Quick chats close 24 h after their last message, on the leader of
        // each personal space.
        tick("quick chats", SLOW_TURN, true, |app| {
            async move {
                ether_threads::quick::sweep(&app, app.now())
                    .await
                    .map(|_| ())
            }
            .boxed()
        }),
    ];
    if scheduler {
        all.extend([
            // It sends, and then writes what went out: a drop between the two
            // sends the same notification again after the next start.
            Tick {
                wake: Some(app.runs.wake_notifications.clone()),
                ..tick("notifications", turn(pr_poll), true, |app| {
                    async move { app.notifications.tick(app.now()).await }.boxed()
                })
            },
            tick("schedules", SLOW_TURN, true, |app| {
                async move {
                    ether_automation::triggers::tick(&app.automation, now_ms())
                        .await
                        .map(|_| ())
                }
                .boxed()
            }),
            tick("work items", SLOW_TURN, false, |app| {
                async move { ether_automation::work_source::tick(&app.automation, now_ms()).await }
                    .boxed()
            }),
        ]);
    }
    all
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use tokio::sync::mpsc;
    use tokio::time::Instant;

    use super::*;

    /// A tick that tells each turn, and then waits for `slow`.
    fn told(
        name: &'static str,
        every: u64,
        ends: bool,
        slow: Duration,
    ) -> (Tick, mpsc::UnboundedReceiver<(u64, bool)>) {
        let (tx, rx) = mpsc::unbounded_channel();
        let start = Instant::now();
        let turn = move || {
            let tx = tx.clone();
            async move {
                let _ = tx.send((start.elapsed().as_secs(), false));
                tokio::time::sleep(slow).await;
                let _ = tx.send((start.elapsed().as_secs(), true));
                Ok(())
            }
            .boxed()
        };
        let t = Tick {
            name,
            every: Duration::from_secs(every),
            wake: None,
            ends,
            turn: Box::new(turn),
        };
        (t, rx)
    }

    /// The times of the first `n` turns, in seconds. The clock is the one of
    /// the test: it jumps to the next timer.
    async fn starts(rx: &mut mpsc::UnboundedReceiver<(u64, bool)>, n: usize) -> Vec<u64> {
        let mut out = Vec::new();
        while out.len() < n {
            let (at, end) = rx.recv().await.unwrap();
            if !end {
                out.push(at);
            }
        }
        out
    }

    #[tokio::test(start_paused = true)]
    async fn each_tick_keeps_its_interval_also_next_to_a_slow_one() {
        let (_tx, stop) = watch::channel(false);
        let (quick, mut q) = told("quick", 2, true, Duration::ZERO);
        let (late, mut l) = told("late", 30, true, Duration::ZERO);
        let (slow, mut s) = told("slow", 2, true, Duration::from_secs(45));
        let _all = tokio::spawn(run(vec![slow, quick, late], stop));
        assert_eq!(starts(&mut q, 6).await, [0, 2, 4, 6, 8, 10]);
        assert_eq!(starts(&mut l, 3).await, [0, 30, 60]);
        assert_eq!(starts(&mut s, 3).await, [0, 45, 90], "one at a time");
    }

    #[tokio::test(start_paused = true)]
    async fn a_wake_starts_a_turn_at_once() {
        let (_tx, stop) = watch::channel(false);
        let (mut t, mut rx) = told("woken", 100, true, Duration::ZERO);
        let wake = Arc::<Notify>::default();
        t.wake = Some(wake.clone());
        let _all = tokio::spawn(run(vec![t], stop));
        assert_eq!(starts(&mut rx, 1).await, [0]);
        tokio::time::sleep(Duration::from_secs(10)).await;
        wake.notify_one();
        assert_eq!(starts(&mut rx, 2).await, [10, 110]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_stop_ends_every_tick_and_drops_only_what_may_be_dropped() {
        let (tx, stop) = watch::channel(false);
        let (idle, mut i) = told("idle", 30, true, Duration::ZERO);
        let (ends, mut e) = told("ends", 30, true, Duration::from_secs(20));
        let (dropped, mut d) = told("dropped", 30, false, Duration::from_secs(20));
        let all = tokio::spawn(run(vec![idle, ends, dropped], stop));
        for rx in [&mut i, &mut e, &mut d] {
            assert_eq!(starts(rx, 1).await, [0]);
        }
        tx.send(true).unwrap();
        all.await.unwrap();
        // The senders went with the ticks, so each list has its end.
        assert_eq!(e.recv().await, Some((20, true)));
        assert_eq!((e.recv().await, d.recv().await), (None, None));
    }

    #[tokio::test(start_paused = true)]
    async fn a_turn_that_fails_or_panics_ends_no_later_one() {
        let (_tx, stop) = watch::channel(false);
        let n = Arc::new(Mutex::new(0));
        let (seen, mut rx) = mpsc::unbounded_channel();
        let turn = move || {
            let (n, seen) = (n.clone(), seen.clone());
            async move {
                let now = {
                    let mut n = n.lock().unwrap();
                    *n += 1;
                    *n
                };
                seen.send(now).unwrap();
                match now {
                    1 => panic!("a panic that the test asked for"),
                    2 => Err(SpaceError::Refused("no".into())),
                    _ => Ok(()),
                }
            }
            .boxed()
        };
        let t = Tick {
            name: "a test",
            every: Duration::from_secs(1),
            wake: None,
            ends: true,
            turn: Box::new(turn),
        };
        let _all = tokio::spawn(run(vec![t], stop));
        for want in 1..=3 {
            assert_eq!(rx.recv().await, Some(want));
        }
    }
}
