//! The writes in a project that a person does with a route and a run with a
//! tool: a new project and its archive, a work item, a schedule and a trigger. And the
//! answer to a request to join a project, which three features end.
//!
//! The routes and the tools are in different features, and both call the
//! same function here, so a tool has no way around a check of the route. Each
//! function that makes something takes its ID: a call that comes again finds
//! the first one and makes nothing twice. There is no route, no loop and no
//! state here, and nothing that only one feature calls.

mod automation;
mod items;
pub mod join;
mod projects;

pub use automation::{NewSchedule, NewTrigger, assigned, make_schedule, make_trigger};
pub use items::{ItemText, make_item};
pub use projects::{NewProject, NewRepo, archive, assign, make_project, project_repos};
