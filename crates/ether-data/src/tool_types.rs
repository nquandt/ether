//! What the Ether tools take and give, and what the node keeps of them.
//!
//! The input and output schemas of the registry come from these types and
//! from the API's own types (see `ether_tools::registry`). The doc comment of a
//! field is what the model reads about it.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::model::Obj;
use crate::types::{AuthorKind, EventKind, GitHost};

// ---- Inputs ----

#[derive(Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct NoInput {}

#[derive(Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct ProjectListIn {
    /// Also give the archived projects. They are read-only.
    #[serde(default)]
    pub archived: bool,
}

#[derive(Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct ProjectIn {
    /// The project: its name, its short key, its ID, or one of its
    /// repositories (`owner/name`). An agent of a project can leave it out.
    pub project: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
pub struct RepoIn {
    /// Default: github.
    #[serde(default = "github")]
    #[schema(inline)]
    pub host: GitHost,
    /// `owner/name` on GitHub; `project/repo` or `organization/project/repo`
    /// on Azure DevOps.
    pub name: String,
    /// Default: main.
    pub default_branch: Option<String>,
}

fn github() -> GitHost {
    GitHost::Github
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct ProjectCreateIn {
    pub name: String,
    /// A short key for the work items, for example BIL. Default: from the
    /// name.
    pub key: Option<String>,
    /// One to 20 repositories.
    #[schema(inline)]
    pub repos: Vec<RepoIn>,
    /// The agent that works in the project: its name or ID. A team needs one;
    /// in a personal Ether leave it out.
    pub agent: Option<String>,
}

#[derive(Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct WorkListIn {
    /// The project: its name, key, ID or a repository. Leave it out for all
    /// projects that you can read.
    pub project: Option<String>,
    /// Only items in this state: todo, doing, review or done.
    pub state: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct WorkReadIn {
    /// The work item: its key (BIL-12) or its ID.
    pub item: String,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct WorkCreateIn {
    /// The project: its name, key or ID. An agent of a project can leave it
    /// out.
    pub project: Option<String>,
    /// One short line: what must be done.
    pub title: String,
    /// The details: what is wrong or wanted, where, and how to see that it is
    /// done.
    pub body: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct WorkCommentIn {
    /// The work item: its key (BIL-12) or its ID.
    pub item: String,
    pub text: String,
}

#[derive(Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct ThreadListIn {
    /// The project: its name, key, ID or a repository. Leave it out for all
    /// threads that you can read.
    pub project: Option<String>,
    /// Only the threads that work now or wait for a person.
    #[serde(default)]
    pub working: bool,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct ThreadIn {
    /// The thread ID.
    pub thread: String,
    /// The space of the thread, if a result gave it.
    pub space: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct RecallIn {
    /// Words to find, for example: roof cost.
    pub q: String,
    /// From this day, YYYY-MM-DD.
    pub from: Option<String>,
    /// Up to this day, YYYY-MM-DD (included).
    pub to: Option<String>,
    /// Only this project: its name, key or ID.
    pub project: Option<String>,
    /// Kinds, split by commas: message, thread, decision, plan, work_item,
    /// pr.
    pub kind: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct HandoverIn {
    /// The project that does the work: its name, key or ID.
    pub project: String,
    /// An agent that works in the project: its name or ID. Leave it out for the agent of the project.
    pub agent: Option<String>,
    /// The whole task for the agent. The agent sees only this text: write the
    /// goal, the facts that you found, the files or links, and when it is
    /// done. Do not put in private things that the task does not need.
    pub brief: String,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct ScheduleCreateIn {
    /// The project: its name, key or ID.
    pub project: String,
    pub name: String,
    /// The first message of each run.
    pub task: String,
    /// The minutes between two runs (at least 1).
    pub every_minutes: u64,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct TriggerCreateIn {
    /// The project: its name, key or ID.
    pub project: String,
    pub name: String,
    #[schema(inline)]
    pub on: EventKind,
    /// The first message of each run; the event follows it.
    pub task: String,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct DeleteIn {
    /// The project: its name, key or ID.
    pub project: String,
    /// The ID, from the list.
    pub id: String,
}

#[derive(Debug, Default, Deserialize, Serialize, ToSchema)]
pub struct SearchIn {
    /// Words, for example: schedule. Leave it empty for the whole list.
    #[serde(default)]
    pub words: String,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct CallIn {
    /// The name of the tool, from ether_tools_search.
    pub name: String,
    /// The version, from ether_tools_search.
    pub version: Option<u32>,
    /// The input, as the schema of the tool says.
    #[serde(default)]
    #[schema(value_type = Object)]
    pub input: Value,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct ProposeIn {
    /// One to three actions, the best one first.
    #[schema(inline)]
    pub actions: Vec<ProposedAction>,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct ProposedAction {
    /// The words on the button, at most 40 characters: "Ask Rook to fix
    /// BIL-210".
    pub label: String,
    /// The tool that the button calls: ether_handover, ether_work_create,
    /// ether_work_comment, ether_project_create or ether_project_archive.
    pub tool: String,
    /// The input of that tool. ether_handover: project, brief, and agent if
    /// you choose one. ether_work_create: project, title, body.
    /// ether_work_comment: item, text. ether_project_create: name, repos,
    /// agent. ether_project_archive: project.
    #[schema(value_type = Object)]
    pub input: Value,
}

// ---- Outputs ----

#[derive(Debug, Serialize, ToSchema)]
pub struct ProjectBrief {
    pub id: String,
    pub name: String,
    pub key: String,
    /// The repositories, with the host and the default branch.
    pub repos: Vec<String>,
    /// Who works in it: an agent, or the person's Assistant.
    pub works_as: String,
    pub archived: bool,
    pub link: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ProjectList {
    #[schema(inline)]
    pub projects: Vec<ProjectBrief>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ProjectDetail {
    #[serde(flatten)]
    #[schema(inline)]
    pub project: ProjectBrief,
    pub members: Vec<String>,
    /// The work items that are not done.
    pub open_work_items: usize,
    /// The newest threads.
    #[schema(inline)]
    pub threads: Vec<ThreadBrief>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ThreadBrief {
    pub id: String,
    pub space: String,
    pub title: String,
    /// None: the person's own space.
    pub project: Option<String>,
    pub worker: String,
    pub state: String,
    pub updated: String,
    pub prs: Vec<String>,
    pub link: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ThreadList {
    #[schema(inline)]
    pub threads: Vec<ThreadBrief>,
    /// More threads than this list shows.
    pub more: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WorkBrief {
    pub id: String,
    pub key: String,
    pub title: String,
    pub project: String,
    pub state: String,
    pub thread: Option<String>,
    pub updated: String,
    pub link: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WorkList {
    #[schema(inline)]
    pub items: Vec<WorkBrief>,
    pub more: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WorkDetail {
    #[serde(flatten)]
    #[schema(inline)]
    pub item: WorkBrief,
    pub body: String,
    pub prs: Vec<String>,
    #[schema(inline)]
    pub comments: Vec<CommentBrief>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct CommentBrief {
    pub by: String,
    pub at: String,
    pub text: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct RunStatus {
    #[schema(inline)]
    pub thread: ThreadBrief,
    /// queued, running, needs_input, paused, done, failed or stopped; none
    /// if nothing ran in the thread.
    pub run: Option<String>,
    /// What it does now.
    pub activity: Option<String>,
    /// The question that it asks a person.
    pub question: Option<String>,
    pub error: Option<String>,
    /// The plan: `[x]` is done.
    pub plan: Vec<String>,
    /// The end of the last answer.
    pub last_answer: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct DeploymentInfo {
    pub version: String,
    pub this_node: String,
    /// The computers of this Ether; empty if you may not see them.
    #[schema(inline)]
    pub nodes: Vec<NodeBrief>,
    #[schema(inline)]
    pub models: Vec<ModelBrief>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct NodeBrief {
    pub name: String,
    pub online: bool,
    pub problem: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ModelBrief {
    pub name: String,
    pub default_model: String,
    /// Shared, or the person's own.
    pub shared: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FoundTool {
    pub name: String,
    pub version: u32,
    pub about: String,
    #[schema(value_type = Object)]
    pub input: Value,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct FoundTools {
    #[schema(inline)]
    pub tools: Vec<FoundTool>,
}

/// The answer of a write.
#[derive(Debug, Serialize, ToSchema)]
pub struct WriteOut {
    /// `ok`, or `waiting`: nothing is done until the person approves it.
    #[schema(inline)]
    pub result: ToolResult,
    pub text: String,
    /// What it made, as a path of the web app.
    pub link: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ThreadTagIn {
    /// One to three tags to add to the thread of this run.
    pub tags: Vec<String>,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct PrDescribeIn {
    /// A one-line pull request title: up to 256 characters on GitHub and 255
    /// on Azure DevOps.
    pub title: String,
    /// The pull request description (at most 20,000 characters on GitHub and
    /// 4,000 on Azure DevOps after Ether's footer and marker).
    pub description: String,
    /// The repository in this run. Required when it has more than one.
    pub repository: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct FileSaveIn {
    /// The path of the file in the sandbox: from the work folder, or a full
    /// path in the work folder or in the folder for temporary files.
    pub path: String,
    /// The name that the person sees, with its end (`report.html`). Default:
    /// the name of the file. Use the same name again for a new version.
    pub name: Option<String>,
}

// ---- What the node keeps ----

/// How a tool call ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ToolResult {
    Ok,
    /// The run may not do it, or the input does not fit.
    Refused,
    /// Ether could not do it now.
    Error,
    /// A card waits for the person.
    Waiting,
}

/// The record of one tool call of a run, in the space of the run. A write
/// that worked has an ID from its run, tool and input: it is also the first
/// answer, which the same call gets when it runs again.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ToolCall {
    pub id: String,
    pub run: String,
    pub thread: String,
    /// The name of who made the call: the agent, or the Assistant.
    pub worker: String,
    /// The agent that the run acts as.
    #[serde(default)]
    pub agent: Option<String>,
    /// The person that the run acts for.
    #[serde(default)]
    pub person: Option<String>,
    pub tool: String,
    /// 0: no such tool.
    pub version: u32,
    /// SHA-256 of the input (JSON with sorted keys), in hex.
    pub input_sha256: String,
    pub result: ToolResult,
    /// For a write that worked, the answer that the run got.
    #[serde(default)]
    #[schema(ignore)]
    pub answer: Option<Value>,
    /// Why it was refused.
    #[serde(default)]
    pub reason: Option<String>,
    /// How many times the same write came again and got the first answer.
    #[serde(default)]
    pub again: u32,
    pub ms: u64,
    pub created: u64,
}

impl Obj for ToolCall {
    const KIND: &'static str = "toolcall";
    fn id(&self) -> &str {
        &self.id
    }
    fn parent(&self) -> Option<&str> {
        Some(&self.run)
    }
    fn sort(&self) -> i64 {
        self.created as i64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CardState {
    /// A button under an answer: nothing waits for it.
    Proposed,
    /// Waits for the person.
    Waiting,
    Approved,
    Declined,
    /// The person approved it, and it did not work. They can try again.
    Failed,
}

/// One line of a card: what it is, and the exact value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct CardLine {
    pub label: String,
    pub text: String,
}

/// A write that waits for its person: the exact input in words. It is in the
/// person's own space, and only a signed-in request of that person decides
/// it (`POST /cards/{id}`): nothing that a run can call reaches it.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct ToolCard {
    pub id: String,
    pub space: String,
    pub thread: String,
    /// The run that asks; none if the person made the card.
    pub run: Option<String>,
    pub person: String,
    pub tool: String,
    pub tool_version: u32,
    /// The words of the button that opens it, for a proposed action.
    #[serde(default)]
    pub label: Option<String>,
    /// What Approve does, in one line.
    pub title: String,
    pub lines: Vec<CardLine>,
    /// What Approve does, as the node runs it.
    #[schema(ignore)]
    pub action: Value,
    pub state: CardState,
    /// What was done, or why it did not work.
    #[serde(default)]
    pub result: Option<String>,
    /// What it made, as a path of the web app.
    #[serde(default)]
    pub link: Option<String>,
    pub created: u64,
    #[serde(default)]
    pub decided: Option<u64>,
    /// Goes up with each change: two answers at the same time count as one.
    #[serde(default)]
    pub version: u64,
    /// When it went out as a notification (see `ether::push`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed: Option<u64>,
}

impl Obj for ToolCard {
    const KIND: &'static str = "toolcard";
    fn id(&self) -> &str {
        &self.id
    }
    fn parent(&self) -> Option<&str> {
        Some(&self.thread)
    }
    fn sort(&self) -> i64 {
        self.created as i64
    }
}

/// A comment on a work item.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct WorkComment {
    pub id: String,
    /// The work item's ID.
    pub item: String,
    pub project: String,
    pub author: AuthorKind,
    pub author_id: String,
    pub author_name: String,
    pub body: String,
    pub created: u64,
}

impl Obj for WorkComment {
    const KIND: &'static str = "workcomment";
    fn id(&self) -> &str {
        &self.id
    }
    fn parent(&self) -> Option<&str> {
        Some(&self.item)
    }
    fn sort(&self) -> i64 {
        self.created as i64
    }
}

/// Who a run is, for its tools.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    /// The Assistant in a person's own space.
    /// In a sandbox or in a terminal (`ether chat`): the same tools.
    Assistant,
    /// The Assistant in a quick chat: it reads, and proposes buttons.
    QuickChat,
    /// A run of a project: only that project.
    Project,
    /// A run that helps another one: it reads the same as its parent, and
    /// writes nothing.
    Helper,
}
