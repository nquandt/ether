//! How a run starts, gets an answer and stops, as the store sees it.
//!
//! A run is an object in a space. Who starts one writes it as queued; a node
//! with a free slot finds it there and works on it. An answer and a stop are
//! fields that this node reads. So a person who sends a message, a schedule, a
//! tool of an agent and a removal of a person all start or stop a run with the
//! functions here, and none of them calls the node that works.
//!
//! This crate has no route, no loop and no sandbox. What a node does with a
//! run is in `ether` (`runner.rs`). Something that only the run needs does not
//! belong here.

mod changes;
mod kept;
mod number;
mod spaces;
mod start;
mod stop;

pub use changes::{
    carried, change_of, diff_cmd, diff_entry, diff_key, diff_repos, finished_of, slug,
};
pub use kept::{idle_of, waiting_for};
pub use number::save_new_run;
pub use spaces::spaces_of;
pub use start::{
    actor, continues_pr, late_tick, may_start, open_pr, read_late, repos_of, retry, start_fix,
    start_next, start_run, start_run_once,
};
pub use stop::{answer, parent_ended, request_stop, stop_parked};
