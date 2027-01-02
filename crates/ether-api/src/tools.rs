//! The tools of an agent, as the node, the runner and the terminal name them.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SEARCH: &str = "ether_tools_search";

pub const CALL: &str = "ether_tool_call";

pub const PROPOSE: &str = "ether_action_propose";

/// The runner puts the bytes of the file in its call.
pub const SAVE: &str = "ether_file_save";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    /// The node's gateway tool that answers this tool (`ether/<route>` on
    /// the gateway, such as `recall`): the runner sends each call as a
    /// `model_call` on that path, which the node answers with the run token
    /// bound to the connection. None: a durable `tool_call` that the run
    /// answers (such as `ask_person`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<String>,
}

/// What a step of a run says about a tool call.
pub fn title(name: &str, args: &Value, done: bool) -> Option<String> {
    let of = |k: &str| {
        let s = args[k].as_str().unwrap_or_default();
        let s: String = s.chars().take(60).collect();
        s.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let (now, was, what) = match name {
        CALL => return title(args["name"].as_str()?, &args["input"], done),
        SEARCH => ("Looking for a tool", "Looked for a tool", of("words")),
        PROPOSE => (
            "Showing the next steps",
            "Showed the next steps",
            String::new(),
        ),
        SAVE => {
            let name = args["name"].as_str().filter(|n| !n.trim().is_empty());
            let name = name.or(args["path"].as_str()).unwrap_or_default();
            let name: String = match name.is_empty() {
                true => String::new(),
                false => crate::file_names::clean_name(name),
            };
            (
                "Saving the file",
                "Saved the file",
                name.chars().take(60).collect(),
            )
        }
        crate::helpers::START | crate::helpers::LEGACY_START => {
            ("Starting a subagent", "Started a subagent", of("title"))
        }
        crate::helpers::WAIT | crate::helpers::LEGACY_WAIT => (
            "Waiting for a subagent",
            "Waited for a subagent",
            String::new(),
        ),
        crate::helpers::MESSAGE | crate::helpers::LEGACY_MESSAGE => (
            "Writing to a subagent",
            "Wrote to a subagent",
            String::new(),
        ),
        crate::helpers::TAKE | crate::helpers::LEGACY_TAKE => (
            "Taking the change of a subagent",
            "Took the change of a subagent",
            String::new(),
        ),
        crate::helpers::STOP | crate::helpers::LEGACY_STOP => {
            ("Stopping a subagent", "Stopped a subagent", String::new())
        }
        "ether_project_list" => (
            "Looking at the projects",
            "Looked at the projects",
            String::new(),
        ),
        "ether_project_read" => ("Reading the project", "Read the project", of("project")),
        "ether_project_create" => (
            "Asking to make a project",
            "Asked to make a project",
            of("name"),
        ),
        "ether_project_archive" => (
            "Asking to archive a project",
            "Asked to archive a project",
            of("project"),
        ),
        "ether_work_list" => (
            "Looking at the work items",
            "Looked at the work items",
            of("project"),
        ),
        "ether_work_read" => ("Reading work item", "Read work item", of("item")),
        "ether_work_create" => ("Adding a work item", "Added a work item", of("title")),
        "ether_work_comment" => ("Commenting on", "Commented on", of("item")),
        "ether_pr_describe" => (
            "Setting the PR title and description for",
            "Set the PR title and description for",
            of("repository"),
        ),
        "ether_thread_list" => (
            "Looking at the threads",
            "Looked at the threads",
            of("project"),
        ),
        "ether_thread_tag" => ("Adding tags", "Added tags", String::new()),
        "ether_thread_read" | "recall_read_thread" => {
            ("Reading a thread", "Read a thread", String::new())
        }
        "ether_run_status" => (
            "Looking how a thread goes",
            "Looked how a thread goes",
            String::new(),
        ),
        "ether_recall_search" | "recall_search" => (
            "Searching the history for",
            "Searched the history for",
            of("q"),
        ),
        "ether_handover" => (
            "Asking to hand over work to",
            "Asked to hand over work to",
            of("project"),
        ),
        "ether_schedule_list" => (
            "Looking at the schedules",
            "Looked at the schedules",
            of("project"),
        ),
        "ether_schedule_create" => (
            "Asking to add a schedule",
            "Asked to add a schedule",
            of("name"),
        ),
        "ether_schedule_delete" => (
            "Asking to delete a schedule",
            "Asked to delete a schedule",
            String::new(),
        ),
        "ether_trigger_list" => (
            "Looking at the triggers",
            "Looked at the triggers",
            of("project"),
        ),
        "ether_trigger_create" => (
            "Asking to add a trigger",
            "Asked to add a trigger",
            of("name"),
        ),
        "ether_trigger_delete" => (
            "Asking to delete a trigger",
            "Asked to delete a trigger",
            String::new(),
        ),
        "ether_deployment_read" => (
            "Looking at this Ether",
            "Looked at this Ether",
            String::new(),
        ),
        _ => return None,
    };
    let verb = if done { was } else { now };
    Some(format!("{verb} {what}").trim_end().to_string())
}

pub fn tool_title(name: &Value, args: &Value, done: bool) -> String {
    if let Some(t) = title(name.as_str().unwrap_or_default(), args, done) {
        return t;
    }
    let path = args["path"].as_str().unwrap_or_default();
    match name.as_str().unwrap_or_default() {
        "write" => format!("{} {path}", if done { "Wrote" } else { "Writing" }),
        "edit" => format!("{} {path}", if done { "Edited" } else { "Editing" }),
        "read" => format!("{} {path}", if done { "Read" } else { "Reading" }),
        "keep_changes" => format!(
            "{} the changes in the thread",
            if done { "Will keep" } else { "Keeping" }
        ),
        "open_pr" => format!("{} the PR", if done { "Will open" } else { "Opening" }),
        "bash" => {
            let c = args["command"].as_str().unwrap_or_default();
            let c: String = c.chars().take(80).collect();
            format!("{} `{c}`", if done { "Ran" } else { "Running" })
        }
        "grep" | "find" | "ls" => format!(
            "Searched {}",
            args["pattern"]
                .as_str()
                .or(args["path"].as_str())
                .unwrap_or("")
        ),
        other => other.to_string(),
    }
}
