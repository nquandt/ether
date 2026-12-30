//! The Ether CLI: one program with two roles.
//!
//! - The client: `ether login` signs a person in (device pairing, as a new
//!   browser does), and `ether status`, `ether storage` and `ether ticket`
//!   go over the HTTP API with that person's rights. Without a login they
//!   use the local socket of the node when this user can read its token (a
//!   user-scope install, or an admin). See [`ether_client::client`].
//! - The node (the daemon): `ether node setup|run|install|uninstall|doctor|
//!   claim|join|remove|id|up|sandbox-image|status` works on the node of this
//!   computer through its data folder and local socket. The earlier names
//!   (`ether run`, `ether install`, ...) still work: installed services call
//!   `ether --data <dir> run ...`.
//! - Tools: `ether owner` holds the owner key on the owner's computer (never
//!   on a shared node); `ether release` and `ether openapi` are for builds.

use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use crate::local::call;
use crate::{LocalRequest, LocalResponse, Node};
use clap::{Parser, Subcommand, ValueEnum};
use ether_bucket::Location;
use ether_client::client::{self, Api, ClientError, ClientFile, Login, Target};
use ether_config::config::{NetworkKind, NodeConfig, default_data_dir, secure_dir};
use ether_install::client_program::PROGRAM;
use ether_install::install::{self as inst, Account, Env, Options, Scope};
use ether_install::update::Supervisor;
use ether_mesh::{EndpointId, node_id};
use ether_trust::{
    CertBody, Membership, OwnerKey, Recovery, Removals, Spaces, SystemWall, TrustRoot, Wall,
};

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Parser)]
#[command(
    name = "ether",
    version,
    about = "Ether: the client (sign in, status, storage) and the node (ether node ...)",
    after_help = "Node commands: `ether node --help`. The earlier names (`ether run`, `ether install`, `ether claim`, ...) still work."
)]
struct Cli {
    /// The data folder of the node (also `ETHER_DATA`). Default: a folder in
    /// the user's profile. With a client command, it uses that node's local
    /// socket.
    #[arg(long, global = true)]
    data: Option<PathBuf>,
    /// The Ether that client commands talk to (also `ETHER_URL`). Default:
    /// the URL of your last `ether login`.
    #[arg(long, global = true)]
    url: Option<String>,
    #[command(subcommand)]
    cmd: Cmd,
}

/// The node commands that also work without `node` in front, as before.
const NODE_NAMES: &[&str] = &[
    "setup",
    "run",
    "install",
    "uninstall",
    "doctor",
    "service",
    "join",
    "remove",
    "id",
    "claim",
    "up",
    "sandbox-image",
];

/// Puts `node` in front of an earlier node command: `ether --data D run`
/// becomes `ether --data D node run`.
fn with_node_group(args: Vec<std::ffi::OsString>) -> Vec<std::ffi::OsString> {
    let mut i = 1;
    while i < args.len() {
        let a = args[i].to_string_lossy();
        if a == "--data" || a == "--url" {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        if NODE_NAMES.contains(&a.as_ref()) {
            let mut out = args;
            out.insert(i, "node".into());
            return out;
        }
        break;
    }
    args
}

#[derive(Subcommand)]
enum Cmd {
    /// The process that turns speech into text. The node starts it.
    #[command(hide = true)]
    SpeechEngine {
        /// The folder of the engine and the model.
        #[arg(long)]
        dir: PathBuf,
        /// The threads of the model.
        #[arg(long, default_value_t = 4)]
        threads: usize,
    },
    /// Sign in to an Ether as yourself: this computer shows a code, and a
    /// browser where you are signed in approves it. The CLI is then a
    /// device of yours ("CLI on <host>" in Your devices).
    Login {
        /// The address of Ether. Default: `--url`, `ETHER_URL`, the address
        /// of the node on this computer, or http://127.0.0.1:4747.
        url: Option<String>,
    },
    /// Sign the CLI out: the device leaves Your devices.
    Logout,
    /// Who the CLI is signed in as, and where.
    Whoami,
    /// Show the state of the node.
    Status,
    /// Get the version of `ether` that your Ether has, from there. For a
    /// computer that is not a node: a node updates itself.
    Update {
        /// Put this program into the folder (the install script does this).
        #[arg(long, hide = true, value_name = "DIR", requires = "from")]
        into: Option<PathBuf>,
        #[arg(long, hide = true, value_name = "URL")]
        from: Option<String>,
    },
    /// Work with an agent in this terminal, on this computer, with its files
    /// and tools (no sandbox). It uses your models in Ether, and saves the
    /// conversation as a thread in your own space. Needs Node 22.19 or later.
    ///
    /// The session goes on when the terminal closes or when you write
    /// `/detach` in it: `ether chat list` shows it, and `ether chat attach`
    /// opens it again. A first message that is one of these words goes after
    /// `--`.
    #[command(args_conflicts_with_subcommands = true, disable_help_subcommand = true)]
    Chat {
        #[command(subcommand)]
        cmd: Option<ChatCmd>,
        /// The first message.
        message: Option<String>,
        /// Go on with the session of this thread (its ID or its address),
        /// also from another computer. With no thread: choose an earlier
        /// session of this computer.
        #[arg(long, short, num_args = 0..=1, value_name = "THREAD")]
        resume: Option<Option<String>>,
        /// Go on with the newest session of this folder.
        #[arg(long = "continue", short = 'c', conflicts_with = "resume")]
        go_on: bool,
        /// Do not ask before commands, and before changes outside this
        /// folder.
        #[arg(long)]
        auto: bool,
        /// The web app only shows the session: no messages, answers or stop
        /// from there.
        #[arg(long)]
        no_web_control: bool,
        /// The ID of a model backend. Default: your first one.
        #[arg(long)]
        backend: Option<String>,
        /// A model of the backend. Default: its default model.
        #[arg(long)]
        model: Option<String>,
    },
    /// The background process of a session, which `ether chat` starts.
    #[command(hide = true)]
    ChatHolder,
    /// The small process that brings back the sessions of `ether chat`. The
    /// sign-in to the computer and `ether chat` start it.
    #[command(hide = true)]
    ChatStarter,
    /// Where the data lives: show it, test a cloud location, move the store
    /// there (owner only). The credential comes from the environment, never
    /// from the arguments: `ETHER_AZURE_SAS` or `ETHER_AZURE_ACCOUNT_KEY` for
    /// Azure Blob, `ETHER_S3_ACCESS_KEY_ID` and `ETHER_S3_SECRET_ACCESS_KEY`
    /// for R2 and S3.
    Storage {
        #[command(subcommand)]
        cmd: StorageCmd,
    },
    /// Bring the history of a project from another tool into Ether, in three
    /// steps: convert it to a bundle on this computer, review the bundle,
    /// and apply it to a project (docs/import.md).
    Import {
        #[command(subcommand)]
        cmd: ImportCmd,
    },
    /// Print a join ticket of the node, for `ether node join` on a new one.
    Ticket,
    /// The node on this computer (the daemon): set up, run, install, claim,
    /// join. Uses the node's data folder (admins only on a system install).
    Node {
        #[command(subcommand)]
        cmd: NodeCmd,
    },
    /// Print the OpenAPI document of the HTTP API.
    Openapi,
    /// Releases: make the key, list and sign the archives, check a
    /// signature. CI and mirrors use the same commands (docs/updates.md).
    Release {
        #[command(subcommand)]
        cmd: ReleaseCmd,
    },
    /// The owner's device: the owner key, certificates and removals.
    Owner {
        /// The folder of the owner key. Keep it on the owner's computer.
        #[arg(long)]
        dir: PathBuf,
        #[command(subcommand)]
        cmd: OwnerCmd,
    },
}

#[derive(Subcommand)]
enum NodeCmd {
    /// Set up this computer as a node: write the config and make the node key.
    Setup {
        /// The referee: a folder (a local disk or a NAS share), or
        /// `azure+https://<account>.blob.core.windows.net/<container>` or
        /// `s3+https://<endpoint>/<bucket>`. Credentials come from the
        /// environment (see docs/v1-progress.md, "Bucket and referee").
        #[arg(long)]
        referee: Location,
        /// The bucket of the space stores, in the same forms. Default: the
        /// referee.
        #[arg(long)]
        bucket: Option<Location>,
        /// A space to take part in the lease of. Can be given more than once.
        #[arg(long, default_values_t = ["default".to_string()])]
        space: Vec<String>,
        /// How to reach other nodes.
        #[arg(long, value_enum, default_value_t = Net::Public)]
        network: Net,
        /// The address of the web app and the API (default 127.0.0.1:4747).
        /// Use `0.0.0.0:<port>` when a tunnel or proxy on another computer
        /// (or a container port) leads to this node.
        #[arg(long)]
        http: Option<String>,
        /// The public address of the web app, as in `ether up --base-url`.
        #[arg(long)]
        base_url: Option<String>,
        /// The node name to sign (it goes in the `ether owner sign` line
        /// that setup prints). Default: this computer's name. In a container
        /// give one: the host name there is the container ID.
        #[arg(long)]
        name: Option<String>,
    },
    /// Run the node until Ctrl+C (or until the service manager stops it).
    Run {
        /// A new or renewed membership from `ether owner sign`.
        #[arg(long)]
        member: Option<String>,
        /// Run under the Windows service manager. `ether service install` sets this.
        #[arg(long, hide = true)]
        service: bool,
        /// What starts the node again after a self-update: `systemd`,
        /// `launchd`, `task`, or `ether` (the Ether supervisor, with
        /// `--channel`). `ether install` sets this.
        #[arg(long, hide = true)]
        supervisor: Option<String>,
        /// The Ether supervisor's channel (set by the supervisor).
        #[arg(long, hide = true)]
        channel: Option<String>,
        /// The Windows service that runs this process (an app slot of the
        /// supervisor; default `ether`).
        #[arg(long, hide = true)]
        service_name: Option<String>,
        /// Test and demo deployments only: turn on `/api/seed`, which
        /// writes and removes demo data (`scripts/seed-demo.mjs`). Not saved.
        #[arg(long)]
        allow_seed: bool,
        /// Run as the main process of a container (also `ETHER_CONTAINER=1`):
        /// the config from `ETHER_*` variables, the node key from Key Vault
        /// when `ETHER_KEYVAULT_URL` is set, no self-update (the image tag is
        /// the version). See docs/deploy-azure.md.
        #[arg(long)]
        container: bool,
    },
    /// Install the node to start by itself: for you, at your sign-in (user
    /// scope), or for the whole computer, at boot (system scope; admin once).
    /// `--data` is the data folder to install (default: the scope's folder).
    Install {
        #[arg(long, value_enum)]
        scope: ScopeArg,
        /// The public address of the web app, written into the config (see
        /// `ether up --base-url`).
        #[arg(long)]
        base_url: Option<String>,
        /// The address of the web app, written into the config.
        #[arg(long)]
        http: Option<String>,
        /// Windows, system scope: the account of the service.
        #[arg(long, value_enum, default_value_t = AccountArg::Virtual)]
        account: AccountArg,
        /// System scope: copy `msb` from this microsandbox home (a folder
        /// with `bin/msb` and `lib/`) in place of downloading the pinned
        /// release.
        #[arg(long, value_name = "DIR")]
        msb: Option<PathBuf>,
        /// System scope: move a user-scope node (keys, config, store,
        /// referee folder) into the machine data folder. Default folder:
        /// your user-scope data folder. It refuses while that node runs.
        #[arg(long, value_name = "DIR", num_args = 0..=1)]
        from_user: Option<Option<PathBuf>>,
        /// A membership from `ether owner sign`, saved before the node starts.
        #[arg(long)]
        member: Option<String>,
        /// Where updates come from: `upstream` (the GitHub releases of
        /// Ether) or `mirror:<url or folder>`. Used only if the deployment
        /// has no update settings yet; the owner changes them in Settings.
        #[arg(long, value_name = "SOURCE")]
        update_source: Option<String>,
        /// How updates are applied: `notify`, `auto`, `auto:HH:MM-HH:MM`
        /// (a UTC window) or `pinned:<version>`. Used only if the
        /// deployment has no update settings yet.
        #[arg(long, value_name = "POLICY")]
        update_policy: Option<String>,
        /// Only add a release key that the supervisor trusts for updates
        /// (besides the pinned ones), for a deployment that signs its own
        /// mirror. Nothing else changes; no restart.
        #[arg(long, value_name = "PUBLIC_KEY")]
        update_key: Option<String>,
        /// Show every change, and change nothing.
        #[arg(long)]
        print: bool,
    },
    /// Remove the start of the node in a scope. The data folder stays
    /// unless `--purge`.
    Uninstall {
        #[arg(long, value_enum)]
        scope: ScopeArg,
        /// Delete the data folder too (keys, store, referee).
        #[arg(long)]
        purge: bool,
        /// Show every change, and change nothing.
        #[arg(long)]
        print: bool,
    },
    /// Show the scope, where things are, whether sandboxes can run, and how
    /// to fix what is missing.
    Doctor {
        /// The scope to look at. Default: the installed one.
        #[arg(long, value_enum)]
        scope: Option<ScopeArg>,
    },
    /// The earlier form of `ether install` and `ether uninstall`: the system
    /// scope on Windows, the user scope on Linux and macOS.
    #[command(hide = true)]
    Service {
        #[command(subcommand)]
        cmd: ServiceCmd,
    },
    /// Show the state of the running node, over its local socket.
    Status,
    /// Join the mesh through the member node at a ticket's address.
    Join { ticket: String },
    /// Give a removal entry from `ether owner remove` to the running node.
    Remove { entry: String },
    /// Print the node ID (makes the key if needed).
    Id,
    /// Print this node's issuer key, for a store with Entra federation: a
    /// new node publishes it itself through a peer, else give the text to
    /// `ether storage trust-key` as the owner. Needs the membership.
    IssuerKey,
    /// Print a one-time owner code and link. On a new deployment the first
    /// person to use it claims Ether and becomes its owner; after that it is
    /// a sign-in code for the owner, the recovery path when no signed-in
    /// device can approve a new one.
    Claim,
    /// One node on this computer for a try-out: set up, sign and run, with
    /// the owner key and the referee in the data folder.
    Up {
        /// The address of the web app. Default for a new data folder:
        /// 127.0.0.1:4747. Without this flag the node keeps its setting.
        #[arg(long)]
        http: Option<String>,
        /// The name of this node, as other nodes and the Nodes page show it.
        /// Default: this computer's name. In a container give one: the host
        /// name there is the container ID. Given for a node that has a name
        /// already, the node signs itself a certificate with the new name
        /// (only with the owner key in the data folder, as `ether up` makes).
        #[arg(long)]
        name: Option<String>,
        /// Where runs run. Without this flag the node keeps its setting; a
        /// new data folder uses microsandbox.
        #[arg(long, value_enum)]
        sandbox: Option<Sandbox>,
        /// The referee, as in `ether setup`. Without this flag the node keeps
        /// its setting (a folder in the data folder for a new one).
        #[arg(long)]
        referee: Option<Location>,
        /// The bucket, as in `ether setup`. Without this flag the node keeps
        /// its setting (the referee for a new data folder).
        #[arg(long)]
        bucket: Option<Location>,
        /// The public address of the web app, when a tunnel or a proxy is in
        /// front of the node (for example `https://ether.example.com`). It
        /// goes in sign-in links, and an https address makes the cookies
        /// Secure. Without this flag the node keeps its setting.
        #[arg(long)]
        base_url: Option<String>,
        /// Test and demo deployments only: turn on `/api/seed`, which
        /// writes and removes demo data (`scripts/seed-demo.mjs`). Not saved.
        #[arg(long)]
        allow_seed: bool,
    },
    /// Build the sandbox image with Docker, and load it into microsandbox. A node gets its image by itself: use this only for a computer that cannot reach the registry.
    SandboxImage {
        /// Only print the name of the image that this version uses.
        #[arg(long)]
        name: bool,
        /// The image of the Docker engine for the agents, in place of the sandbox image.
        #[arg(long)]
        services: bool,
    },
}

#[derive(Subcommand)]
enum ImportCmd {
    /// Read the sessions of a Claude Code project folder and write a bundle.
    /// Nothing is sent. Secrets of known shapes are taken out.
    ClaudeCode {
        /// The folder of one project, for example
        /// ~/.claude/projects/<project>.
        folder: PathBuf,
        /// The new folder of the bundle.
        #[arg(long)]
        out: PathBuf,
        /// Keep the outputs of the tools. They can hold secrets that the
        /// scan does not know.
        #[arg(long)]
        tool_output: bool,
        /// Keep the pictures in the outputs of the tools.
        #[arg(long)]
        screenshots: bool,
        /// Take out email addresses, GUIDs and possible secrets too.
        #[arg(long)]
        redact_all: bool,
    },
    /// Show what a bundle holds and what the scan found, and write
    /// review.html with every text. Read it before you apply the bundle.
    Review {
        bundle: PathBuf,
        /// Take out email addresses, GUIDs and possible secrets too.
        #[arg(long)]
        redact_all: bool,
    },
    /// Write a reviewed bundle into a project, as you. A second time changes
    /// only what is new.
    Apply {
        bundle: PathBuf,
        #[command(flatten)]
        options: ApplyArgs,
    },
}

#[derive(clap::Args)]
struct ApplyArgs {
    /// The name, the key or the ID of the project. Ether makes it if it is
    /// not there. Default: the name in the bundle.
    #[arg(long)]
    project: Option<String>,
    /// For a new project in a team: the agent that it acts as.
    #[arg(long)]
    agent: Option<String>,
    /// Say what it would do, and change nothing.
    #[arg(long)]
    dry_run: bool,
}

#[derive(Subcommand)]
enum StorageCmd {
    /// Where the store is, whether it is in sync, and the last move.
    Show,
    /// Test a location: write, conditional write, list, read, delete and a
    /// lease, under a temporary prefix.
    Test {
        /// `azure+https://<account>.blob.core.windows.net/<container>[/<prefix>]`,
        /// `s3+https://<endpoint>/<bucket>[/<prefix>][?region=<region>]` or a
        /// folder.
        location: String,
    },
    /// Move the store (the bucket and the referee) to a location: test it,
    /// pause writes, copy everything, switch, resume. A failed move leaves
    /// the old store in use.
    Move {
        location: String,
        /// Start the move and return; `ether storage show` shows its state.
        #[arg(long)]
        no_wait: bool,
    },
    /// Publish the issuer key of a new node (from `ether issuer-key` on that
    /// node), when it could not publish it itself. For a store with Entra
    /// federation.
    TrustKey { key: String },
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Install and start the service.
    Install {
        /// A membership from `ether owner sign`, saved before the service starts.
        #[arg(long)]
        member: Option<String>,
        /// Show what would change, and change nothing.
        #[arg(long)]
        print: bool,
    },
    /// Stop and remove the service. The data folder stays.
    Uninstall {
        #[arg(long)]
        print: bool,
    },
}

#[derive(Subcommand)]
enum ReleaseCmd {
    /// Make a release key pair. Writes the private key to
    /// `<out>/ether-release.key` (only you can read it) and the public key to
    /// `<out>/ether-release.pub`, and prints the public key only.
    Keygen {
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
    },
    /// Write `ether-release.json` into a folder of release archives: one
    /// entry per target archive found there, with its SHA-256 and size.
    Manifest {
        #[arg(long, value_name = "DIR")]
        dir: PathBuf,
        /// Default: the version of this build.
        #[arg(long)]
        version: Option<String>,
        /// RFC 3339. Default: now.
        #[arg(long)]
        published: Option<String>,
        /// The release notes. Default: the GitHub release of the tag.
        #[arg(long)]
        notes_url: Option<String>,
    },
    /// Sign a manifest: writes `<manifest>.sig` next to it.
    Sign {
        #[arg(long, value_name = "FILE")]
        manifest: PathBuf,
        /// The private key file (the seed in base64).
        #[arg(long, value_name = "FILE", conflicts_with = "key_env")]
        key: Option<PathBuf>,
        /// The environment variable that holds the private key (CI).
        #[arg(long, value_name = "VAR")]
        key_env: Option<String>,
    },
    /// Check the signature of a manifest with the pinned keys and any
    /// `--key`, and print what it lists.
    Verify {
        #[arg(long, value_name = "FILE")]
        manifest: PathBuf,
        /// Default: `<manifest>.sig`.
        #[arg(long, value_name = "FILE")]
        sig: Option<PathBuf>,
        /// One more trusted public key (base64). Can be given more than once.
        #[arg(long)]
        key: Vec<String>,
        /// Trust only the `--key` keys, not the keys pinned in this build.
        #[arg(long)]
        no_upstream: bool,
    },
    /// Copy one release into a mirror folder after checking its signature
    /// and archives: `<to>/v<version>/`, and `stable.json` and
    /// `preview.json` move to it if it is newer. Serve the folder over
    /// HTTPS or give its path to the nodes (`--update-source mirror:<url>`).
    Mirror {
        #[arg(long)]
        version: String,
        #[arg(long, value_name = "DIR")]
        to: PathBuf,
        /// Another mirror (URL or folder) to copy from. Default: the
        /// GitHub releases of Ether.
        #[arg(long, value_name = "URL")]
        from: Option<String>,
        /// Sign the copy with your key (a file from `ether release keygen`),
        /// after checking the first signature. The nodes then need your
        /// public key in their trusted keys.
        #[arg(long, value_name = "FILE")]
        sign_key: Option<PathBuf>,
        /// One more trusted public key (base64) for the source. Can be
        /// given more than once.
        #[arg(long)]
        key: Vec<String>,
    },
}

#[derive(Subcommand)]
enum OwnerCmd {
    /// Make a new deployment: an owner key and a recovery key.
    Init,
    /// Take over as owner on a new device with the recovery key.
    Recover {
        #[arg(long)]
        recovery: Recovery,
    },
    /// Sign a certificate for a node, and print its membership.
    Sign {
        /// The node ID, from `ether id` or `ether setup`.
        #[arg(long)]
        node: EndpointId,
        #[arg(long)]
        name: String,
        /// A space that the node may serve or lead. Leave out for all spaces.
        #[arg(long)]
        space: Vec<String>,
    },
    /// Renew the certificates that end within 30 days. Sign in to the
    /// deployment first, with `ether login`. Each node takes its new
    /// certificate by itself.
    Renew {
        /// Only this node, by its ID or its name, also when its certificate
        /// does not end soon or ended already.
        #[arg(long)]
        node: Option<String>,
    },
    /// Remove a node, and print the removal entry to give to a member node.
    Remove {
        #[arg(long)]
        node: EndpointId,
    },
}

#[derive(Subcommand)]
enum ChatCmd {
    /// The sessions that are open on this computer, also without a window.
    List,
    /// Open a window on an open session. One that is open elsewhere closes.
    Attach {
        /// The ID from `ether chat list`, or the thread. Default: the newest
        /// session.
        id: Option<String>,
    },
    /// End an open session. Its last messages go to its thread first.
    Kill {
        /// The ID from `ether chat list`, or the thread.
        id: String,
    },
    /// Whether your sessions go on by themselves after a restart of this
    /// computer: show it, or turn it on or off.
    Startup { set: Option<OnOff> },
    /// Whether you can start a session on this computer from the web app:
    /// show it, or turn it on for some folders, or off.
    Web {
        #[command(subcommand)]
        cmd: Option<WebCmd>,
    },
}

#[derive(Subcommand)]
enum WebCmd {
    /// Permit it in these folders, and in those from before. Only you can
    /// start there, and the agent asks before commands.
    On {
        #[arg(required_unless_present = "below")]
        folders: Vec<PathBuf>,
        /// Permit it in each folder below this one, also in new ones. Hidden
        /// folders are left out.
        #[arg(long, value_name = "FOLDER")]
        below: Vec<PathBuf>,
    },
    /// Permit it nowhere.
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum OnOff {
    On,
    Off,
}

#[derive(Clone, Copy, ValueEnum)]
enum ScopeArg {
    /// For you: no admin rights; starts at your sign-in.
    User,
    /// For the computer: admin once; a system service that starts at boot.
    System,
}

impl From<ScopeArg> for Scope {
    fn from(s: ScopeArg) -> Scope {
        match s {
            ScopeArg::User => Scope::User,
            ScopeArg::System => Scope::System,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum AccountArg {
    /// The virtual account `NT SERVICE\ether`.
    Virtual,
    /// LocalSystem.
    System,
}

#[derive(Clone, Copy, ValueEnum)]
enum Sandbox {
    /// A microsandbox microVM per run (the default).
    // A start command of an older version may still say "docker".
    #[value(alias = "docker")]
    Microsandbox,
    /// Pi as a plain process on this computer, with no sandbox.
    Host,
}

#[derive(Clone, Copy, ValueEnum)]
enum Net {
    /// Public iroh relays and address lookup.
    Public,
    /// Direct addresses only (one local network).
    Direct,
}

/// The stack of the command: the start of a node in a debug build needs more
/// than the 1 MB that Windows gives the main thread.
const STACK: usize = 8 << 20;

/// The whole program, with the arguments of this process.
pub fn main() {
    let cli = Cli::parse_from(with_node_group(std::env::args_os().collect()));
    if let Cmd::SpeechEngine { dir, threads } = &cli.cmd {
        // The node reads why from the output.
        let ok = ether_dictation::run_engine(dir, *threads).is_ok();
        std::process::exit(if ok { 0 } else { 1 });
    }
    let command = std::thread::Builder::new()
        .name("ether".into())
        .stack_size(STACK)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("the runtime starts")
                .block_on(run_cli(cli))
                .map_err(|e| e.to_string())
        })
        .expect("a thread starts");
    match command.join() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
        // The thread said why.
        Err(_) => std::process::exit(101),
    }
}

async fn run_cli(cli: Cli) -> Res {
    let data_arg = cli
        .data
        .or_else(|| ether_config::container::data_dir(&ether_config::container::process_env));
    let data_flag = data_arg.as_deref().map(std::path::absolute).transpose()?;
    let data = std::path::absolute(data_arg.unwrap_or_else(default_data_dir))?;
    let url = cli
        .url
        .or_else(|| std::env::var("ETHER_URL").ok())
        .filter(|u| !u.trim().is_empty());
    let way = |file: &ClientFile| client::choose(file, url.as_deref(), &data, data_flag.is_some());
    match cli.cmd {
        Cmd::Node { cmd } => run_node(cmd, data, data_flag).await,
        Cmd::SpeechEngine { .. } => unreachable!("main runs it"),
        Cmd::Login { url: arg } => {
            let target = arg
                .or(url.clone())
                .map(|u| ether_data::util::normalize_url(&u))
                .unwrap_or_else(|| default_url(&data));
            login(&target).await
        }
        Cmd::Logout => logout(url.as_deref()).await,
        Cmd::Whoami => whoami(way(&client_file()?)).await,
        Cmd::Status => status(way(&client_file()?)?).await,
        Cmd::Update {
            into: Some(dir),
            from,
        } => Ok(ether_install::client_update::into(&dir, &from.unwrap_or_default()).await?),
        Cmd::Update { .. } => {
            let url = match url {
                Some(u) => u,
                None => match client_file()?.get(None) {
                    Some(l) => l.url.clone(),
                    None => return Err("sign in with `ether login <address>` first".into()),
                },
            };
            let api = Api::new(&url, &client::host_name(), None)?;
            let api = api.with_access(client::access_from_env());
            Ok(ether_install::client_update::run(&api).await?)
        }
        Cmd::Chat { cmd: Some(cmd), .. } => Ok(match cmd {
            ChatCmd::List => ether_client::chat_window::list().await,
            ChatCmd::Attach { id } => ether_client::chat_window::attach_to(id.as_deref()).await,
            ChatCmd::Kill { id } => ether_client::chat_window::kill(&id).await,
            ChatCmd::Startup { set: None } => ether_client::chat_startup::show(),
            ChatCmd::Startup { set: Some(set) } => {
                ether_client::chat_startup::turn(matches!(set, OnOff::On), &PROGRAM).await
            }
            ChatCmd::Web { cmd: None } => ether_client::chat_web::show(),
            ChatCmd::Web {
                cmd: Some(WebCmd::Off),
            } => ether_client::chat_web::off().await,
            ChatCmd::Web {
                cmd: Some(WebCmd::On { folders, below }),
            } => match way(&client_file()?)? {
                Target::Http(login) => {
                    ether_client::chat_web::on(&login, &folders, &below, &PROGRAM).await
                }
                Target::Local(_) => Err("sign in with `ether login` first, then try again".into()),
            },
        }?),
        Cmd::ChatHolder => Ok(ether_client::chat_holder::run().await?),
        Cmd::ChatStarter => Ok(ether_client::chat_starter::run().await?),
        Cmd::Chat {
            cmd: None,
            message,
            resume,
            go_on,
            auto,
            no_web_control,
            backend,
            model,
        } => match way(&client_file()?)? {
            Target::Http(login) => {
                let options = ether_client::chat::Options {
                    resume,
                    go_on,
                    auto,
                    no_web_control,
                    backend,
                    model,
                    message,
                };
                Ok(ether_client::chat::run(login, client::host_name(), options, &PROGRAM).await?)
            }
            Target::Local(_) => Err(
                "a session belongs to a person: sign in with `ether login`, then try again".into(),
            ),
        },
        Cmd::Storage { cmd } => storage(way(&client_file()?)?, cmd).await,
        Cmd::Import {
            cmd: ImportCmd::Apply { bundle, options },
        } => match way(&client_file()?)? {
            Target::Http(login) => import_apply(&api_of(&login)?, &bundle, options).await,
            Target::Local(_) => Err(
                "an import needs to know who you are: sign in with `ether login`, then try again"
                    .into(),
            ),
        },
        Cmd::Import { cmd } => import(cmd),
        Cmd::Ticket => ticket(way(&client_file()?)?).await,
        Cmd::Release {
            cmd:
                ReleaseCmd::Mirror {
                    version,
                    to,
                    from,
                    sign_key,
                    key,
                },
        } => release_mirror(version, to, from, sign_key, key).await,
        Cmd::Release { cmd } => release(cmd),
        Cmd::Owner {
            dir,
            cmd: OwnerCmd::Renew { node },
        } => match way(&client_file()?)? {
            Target::Http(login) => owner_renew(&dir, &api_of(&login)?, node.as_deref()).await,
            Target::Local(_) => {
                Err("sign in to the deployment with `ether login`, then try again".into())
            }
        },
        Cmd::Owner { dir, cmd } => owner(&dir, cmd),
        Cmd::Openapi => {
            println!("{}", crate::api::openapi_json());
            Ok(())
        }
    }
}

async fn run_node(cmd: NodeCmd, data: PathBuf, data_flag: Option<PathBuf>) -> Res {
    if matches!(
        cmd,
        NodeCmd::Install { .. } | NodeCmd::Uninstall { .. } | NodeCmd::Service { .. }
    ) && ether_config::container::enabled(false, &ether_config::container::process_env)
    {
        return Err(
            "this is a container (ETHER_CONTAINER): the platform starts the node; there is no service to install".into(),
        );
    }
    match cmd {
        NodeCmd::Status => local_status(&data).await,
        NodeCmd::Setup {
            referee,
            bucket,
            space,
            network,
            http,
            base_url,
            name,
        } => setup(&data, referee, bucket, space, network, http, base_url, name).await,
        NodeCmd::Run {
            member,
            service,
            supervisor,
            channel,
            service_name,
            allow_seed,
            container,
        } => {
            crate::seed::allow(allow_seed);
            if ether_config::container::enabled(container, &ether_config::container::process_env) {
                ether_install::update::set_supervisor(Supervisor::Image);
                return run_container(&data, member).await;
            }
            let sup = match supervisor {
                Some(s) => s.parse::<Supervisor>()?,
                None => Supervisor::None,
            };
            if sup == Supervisor::Ether {
                let channel = channel.ok_or("--supervisor ether needs --channel")?;
                ether_install::supervised::set_channel(&channel);
            }
            if service {
                let sup = if sup == Supervisor::Ether {
                    sup
                } else {
                    Supervisor::Scm
                };
                ether_install::update::set_supervisor(sup);
                let name =
                    service_name.unwrap_or_else(|| ether_install::install::SERVICE_NAME.into());
                return crate::service::run_as_service(data, name, sup);
            }
            ether_install::update::set_supervisor(sup);
            run(&data, member, sup, None).await
        }
        NodeCmd::Install {
            scope,
            base_url,
            http,
            account,
            msb,
            from_user,
            member,
            update_source,
            update_policy,
            update_key,
            print,
        } => {
            let mut o = Options::new(scope.into());
            o.update_key = update_key;
            if update_source.is_some() || update_policy.is_some() {
                let seed = ether_operations::updates::UpdateSeed {
                    source: update_source
                        .as_deref()
                        .map(ether_operations::updates::parse_source)
                        .transpose()?,
                    policy: update_policy
                        .as_deref()
                        .map(ether_operations::updates::parse_policy)
                        .transpose()?,
                };
                seed.settings().check()?;
                o.update_seed = Some(seed);
            }
            o.data = data_flag;
            o.base_url = base_url;
            o.http = http;
            o.account = match account {
                AccountArg::Virtual => Account::Virtual,
                AccountArg::System => Account::System,
            };
            o.msb = msb.map(std::path::absolute).transpose()?;
            o.from_user = match from_user {
                None => None,
                Some(None) => Some(default_data_dir()),
                Some(Some(d)) => Some(std::path::absolute(d)?),
            };
            o.member = member;
            install(o, print).await
        }
        NodeCmd::Uninstall {
            scope,
            purge,
            print,
        } => {
            let mut o = Options::new(scope.into());
            o.data = data_flag;
            o.purge = purge;
            let plan = inst::uninstall_plan(&Env::current()?, &o);
            if print {
                print!("{plan}");
                return Ok(());
            }
            ether_client::chat_startup::uninstall().await;
            inst::apply::apply(&plan).await?;
            println!("the node no longer starts in the {} scope", o.scope);
            Ok(())
        }
        NodeCmd::Doctor { scope } => {
            let facts =
                inst::doctor::gather(&Env::current()?, scope.map(Into::into), data_flag).await;
            print!("{}", inst::doctor::report(&facts));
            Ok(())
        }
        NodeCmd::Service { cmd } => {
            let scope = if ether_os::Os::current() == ether_os::Os::Windows {
                Scope::System
            } else {
                Scope::User
            };
            eprintln!(
                "note: `ether service` is now `ether install --scope {scope}` and `ether uninstall --scope {scope}`"
            );
            let mut o = Options::new(scope);
            o.data = data_flag;
            match cmd {
                ServiceCmd::Install { member, print } => {
                    o.member = member;
                    install(o, print).await
                }
                ServiceCmd::Uninstall { print } => {
                    let plan = inst::uninstall_plan(&Env::current()?, &o);
                    if print {
                        print!("{plan}");
                        return Ok(());
                    }
                    ether_client::chat_startup::uninstall().await;
                    inst::apply::apply(&plan).await?;
                    Ok(())
                }
            }
        }
        NodeCmd::Join { ticket } => answer(call(&data, LocalRequest::Join(ticket)).await?),
        NodeCmd::Remove { entry } => answer(call(&data, LocalRequest::Remove(entry)).await?),
        NodeCmd::Id => {
            println!("{}", node_id(&data)?);
            Ok(())
        }
        NodeCmd::IssuerKey => {
            println!("{}", ether_operations::issuer::offer(&data)?);
            Ok(())
        }
        NodeCmd::Claim => answer(call(&data, LocalRequest::Claim).await?),
        NodeCmd::Up {
            http,
            sandbox,
            referee,
            bucket,
            base_url,
            name,
            allow_seed,
        } => {
            crate::seed::allow(allow_seed);
            let o = UpOptions {
                http,
                sandbox,
                referee,
                bucket,
                base_url,
                name,
            };
            up(&data, o).await
        }
        NodeCmd::SandboxImage {
            name: true,
            services,
        } => {
            let name = match services {
                true => ether_sandbox::services_image::image().to_string(),
                false => ether_sandbox::sandbox_image::reference().to_string(),
            };
            println!("{name}");
            Ok(())
        }
        NodeCmd::SandboxImage {
            name: false,
            services: true,
        } => {
            let msb_home = NodeConfig::load(&data).ok().and_then(|c| c.msb_home);
            ether_sandbox::services_image::get_image(
                &data.join("services-build"),
                msb_home.as_deref(),
            )
            .await?;
            println!(
                "microsandbox has {}",
                ether_sandbox::services_image::image()
            );
            Ok(())
        }
        NodeCmd::SandboxImage {
            name: false,
            services: false,
        } => {
            let msb_home = NodeConfig::load(&data).ok().and_then(|c| c.msb_home);
            let msb_home = msb_home.as_deref();
            ether_sandbox::harness::build_image(&data.join("sandbox-build")).await?;
            println!("built {}", ether_sandbox::sandbox_image::reference());
            if ether_sandbox::harness::msb_state(msb_home).await.is_ok() {
                ether_sandbox::harness::load_image_into_msb(&data.join("sandbox-build"), msb_home)
                    .await?;
                println!(
                    "loaded {} into microsandbox",
                    ether_sandbox::sandbox_image::reference()
                );
            }
            Ok(())
        }
    }
}

fn answer(resp: LocalResponse) -> Res {
    match resp {
        LocalResponse::Ticket(t) => println!("{t}"),
        LocalResponse::Joined { through } => println!("joined through {through}"),
        LocalResponse::Removed { new } => println!("{new} new removal entries"),
        LocalResponse::Status(s) => println!("{s:?}"),
        LocalResponse::Claim {
            code,
            link,
            sign_in: false,
            local_link,
        } => {
            println!("Claim this Ether. The first person who claims it is the owner.");
            println!("Code: {code}");
            println!("Open: {link}");
            if local_link {
                println!("{}", crate::node::LOCAL_LINK_NOTE);
            }
            println!("The code works one time, for 10 minutes.");
        }
        LocalResponse::Claim {
            code,
            link,
            sign_in: true,
            local_link,
        } => {
            println!("Sign-in code for the owner: {code}");
            println!("Open: {link}");
            if local_link {
                println!("{}", crate::node::LOCAL_LINK_NOTE);
            }
            println!("Or on the sign-in page choose \"Enter a code\".");
            println!("The code works one time, for 10 minutes.");
            println!(
                "A device where you are signed in can also approve a new one: open Ether on the new device."
            );
        }
        LocalResponse::Storage(s) => print_storage(&s),
        LocalResponse::StorageTest(r) => print_test(r)?,
        LocalResponse::StorageMove(m) => {
            println!("moving to {}: {}", m.to.unwrap_or_default(), m.step)
        }
        LocalResponse::Trusted { node } => println!("published the issuer key of {node}"),
        LocalResponse::Error(e) => return Err(e.into()),
    }
    Ok(())
}

fn print_test(r: ether_api::storage::CheckReport) -> Res {
    println!("{} ({})", r.location, r.kind);
    for p in &r.passed {
        println!("  ok: {p}");
    }
    for n in &r.notes {
        println!("  note: {n}");
    }
    match r.error {
        None => {
            println!("The location works for Ether.");
            Ok(())
        }
        Some(e) => Err(e.into()),
    }
}

fn print_storage(s: &ether_api::storage::StorageInfo) {
    println!("store: {} ({})", s.location, s.kind);
    if let Some(c) = &s.credential {
        println!("credential: {c}");
    }
    if let Some(e) = &s.entra {
        println!(
            "entra: {}{}{}",
            e.mode,
            e.tenant_id
                .as_ref()
                .map(|t| format!(", tenant {t}"))
                .unwrap_or_default(),
            e.client_id
                .as_ref()
                .map(|c| format!(", client {c}"))
                .unwrap_or_default()
        );
        if let (Some(i), Some(sub), Some(aud)) = (&e.issuer, &e.subject, &e.audience) {
            println!("  federated credential: issuer {i}, subject {sub}, audience {aud}");
        }
    }
    if s.referee != s.location {
        println!("referee: {} ({})", s.referee, s.referee_kind);
    }
    if s.only_here {
        println!(
            "Your data is only on this computer. Add cloud storage: ether storage move <location>"
        );
    }
    println!("nodes in the mesh: {}", s.nodes);
    match (&s.ship_error, s.in_sync) {
        (Some(e), _) => println!("last ship failed: {e}"),
        (None, true) => println!("in sync"),
        (None, false) => println!("writes waiting to ship"),
    }
    let m = &s.moving;
    if m.state != "idle" {
        println!(
            "move to {}: {} ({}; {} of {} objects)",
            m.to.clone().unwrap_or_default(),
            m.state,
            m.step,
            m.copied,
            m.total
        );
        if let Some(e) = &m.error {
            println!("  error: {e}");
            println!("  the old store is still in use");
        }
        for w in &m.warnings {
            println!("  warning: {w}");
        }
    }
}

/// A location from the command line, with its credential from the
/// environment.
fn candidate(location: String) -> Res<ether_api::storage::Candidate> {
    use ether_api::storage::{AzureAuthMode, Candidate, Credential};
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let loc: Location = location.parse()?;
    let credential = match loc {
        Location::Folder(_) => None,
        Location::Azure(_) => match (
            env("ETHER_AZURE_SAS"),
            env("ETHER_AZURE_ACCOUNT_KEY"),
            env("ETHER_AZURE_AUTH"),
        ) {
            (Some(sas), _, _) => Some(Credential::AzureSas { sas }),
            (None, Some(account_key), _) => Some(Credential::AzureKey { account_key }),
            // Entra, unless the URL already says how (`?auth=`).
            (None, None, Some(mode)) if loc.azure_entra().is_none() => Some(Credential::Entra {
                mode: match mode.as_str() {
                    "managed" => AzureAuthMode::Managed,
                    "federated" => AzureAuthMode::Federated,
                    other => {
                        return Err(format!(
                            "ETHER_AZURE_AUTH is {other}: give managed or federated"
                        )
                        .into());
                    }
                },
                tenant_id: env("ETHER_AZURE_TENANT_ID"),
                client_id: env("ETHER_AZURE_CLIENT_ID"),
            }),
            _ => None,
        },
        Location::S3(_) => match (
            env("ETHER_S3_ACCESS_KEY_ID"),
            env("ETHER_S3_SECRET_ACCESS_KEY"),
        ) {
            (Some(access_key_id), Some(secret_access_key)) => Some(Credential::S3 {
                access_key_id,
                secret_access_key,
            }),
            _ => None,
        },
    };
    let location = match loc {
        Location::Folder(p) => std::path::absolute(p)?.display().to_string(),
        other => other.to_string(),
    };
    Ok(Candidate {
        location,
        credential,
    })
}

/// The logins of this OS user.
fn client_file() -> Res<ClientFile> {
    Ok(ClientFile::load(&client_path()?)?)
}

fn client_path() -> Res<PathBuf> {
    ClientFile::default_path()
        .ok_or_else(|| "no folder for the login file: set APPDATA (Windows) or HOME".into())
}

/// The client of a login, with the Cloudflare Access token of the
/// environment.
fn api_of(login: &Login) -> Res<Api> {
    Ok(Api::of(login, &client::host_name())?.with_access(client::access_from_env()))
}

/// The address of the node on this computer: from its config (the user
/// one, then the system one) when this user can read it, else the default.
fn default_url(data: &Path) -> String {
    let system = Env::current()
        .ok()
        .map(|env| inst::layout(&env, &Options::new(Scope::System)).data);
    for dir in std::iter::once(data.to_path_buf()).chain(system) {
        if let Ok(cfg) = NodeConfig::load(&dir) {
            return ether_config::config::url_of_config(&cfg);
        }
    }
    client::DEFAULT_URL.to_string()
}

async fn login(url: &str) -> Res {
    let api = Api::new(url, &client::host_name(), None)?.with_access(client::access_from_env());
    let p = api.start_pairing().await?;
    let mins = p.start.expires.saturating_sub(ether_data::util::now_ms()) / 60_000;
    println!("Sign in to {url} as {}.", p.start.label);
    println!("Approve it in a browser where you are signed in to Ether:");
    println!("  open {}", p.link(url));
    println!("  or answer the prompt \"A new device wants to sign in as you\".");
    println!(
        "Code: {} (check that the browser shows the same code)",
        p.start.code
    );
    println!(
        "The request expires in about {} min. Waiting... (Ctrl+C stops)",
        mins.max(1)
    );
    let login = tokio::select! {
        r = p.wait(&api) => r?,
        _ = tokio::signal::ctrl_c() => {
            let _ = p.cancel(&api).await;
            return Err("stopped: the sign-in request is cancelled".into());
        }
    };
    let path = client_path()?;
    let mut file = ClientFile::load(&path)?;
    file.put(login.clone());
    file.save(&path)?;
    println!(
        "Signed in as {}{} to {}.",
        login.person,
        if login.owner { " (owner)" } else { "" },
        login.url
    );
    println!(
        "This computer is \"{}\" in Your devices; sign it out there or with `ether logout`.",
        login.label
    );
    Ok(())
}

async fn logout(url: Option<&str>) -> Res {
    let path = client_path()?;
    let mut file = ClientFile::load(&path)?;
    let Some(login) = file.remove(url) else {
        return Err(match url {
            Some(u) => format!("not signed in to {}", ether_data::util::normalize_url(u)).into(),
            None => "not signed in".into(),
        });
    };
    // The login goes from this computer in any case; the node ends the
    // session when it can be reached.
    file.save(&path)?;
    match api_of(&login)?.sign_out().await {
        Ok(()) | Err(ClientError::SignedOut(_)) => {
            println!("Signed out of {}.", login.url);
            Ok(())
        }
        Err(e) => Err(format!(
            "the login is gone from this computer, but {} did not end the session ({e}): sign \"{}\" out in Your devices",
            login.url, login.label
        )
        .into()),
    }
}

async fn whoami(way: Result<Target, ClientError>) -> Res {
    match way? {
        Target::Http(login) => {
            let me = api_of(&login)?.me().await?;
            println!(
                "{}{} at {} ({})",
                me.person.name,
                if me.person.owner { " (owner)" } else { "" },
                login.url,
                me.deployment.name
            );
            println!("device: {}", login.label);
        }
        Target::Local(dir) => {
            println!(
                "not signed in; client commands use the node in {} with its local token",
                dir.display()
            );
        }
    }
    Ok(())
}

/// `ether node status`: the state of the node, over its local socket.
async fn local_status(data: &Path) -> Res {
    match call(data, LocalRequest::Status).await? {
        LocalResponse::Status(s) => {
            println!("{} ({})", s.name, s.id);
            println!("deployment {}, spaces allowed: {}", s.deployment, s.allowed);
            println!("certificate expires at unix time {}", s.cert_expires);
            for l in s.leases {
                println!("space {}: {}", l.space, l.role);
            }
            for p in s.peers {
                match p.problem {
                    None => println!("peer {}: online", p.name),
                    Some(why) => println!("peer {}: not reachable: {why}", p.name),
                }
            }
            println!("{} removal entries", s.removals);
            Ok(())
        }
        other => answer(other),
    }
}

async fn status(way: Target) -> Res {
    let login = match way {
        Target::Local(dir) => return local_status(&dir).await,
        Target::Http(l) => l,
    };
    let api = api_of(&login)?;
    let v = api.version().await?;
    let n = api.nodes().await?;
    println!(
        "Ether {} at {} (signed in as {})",
        v.version, login.url, login.person
    );
    println!("deployment {}", n.deployment_id);
    for node in &n.nodes {
        let mut line = format!("node {}", node.name);
        if node.this_node {
            line.push_str(" (answers this URL)");
        }
        match &node.problem {
            None if node.online => line.push_str(": online"),
            None => line.push_str(": offline"),
            Some(why) => line.push_str(&format!(": not reachable: {why}")),
        }
        if !node.leads.is_empty() {
            line.push_str(&format!("; leads {}", node.leads.join(", ")));
        }
        if let (Some(r), Some(s)) = (node.running, node.slots) {
            line.push_str(&format!("; runs {r} of {s}"));
        }
        println!("{line}");
    }
    Ok(())
}

async fn ticket(way: Target) -> Res {
    match way {
        Target::Local(dir) => answer(call(&dir, LocalRequest::Ticket).await?),
        Target::Http(login) => {
            println!("{}", api_of(&login)?.nodes().await?.ticket);
            Ok(())
        }
    }
}

fn import(cmd: ImportCmd) -> Res {
    use ether_client::import::{claude_code, review};
    match cmd {
        ImportCmd::ClaudeCode {
            folder,
            out,
            tool_output,
            screenshots,
            redact_all,
        } => {
            let o = claude_code::Options {
                tool_output,
                screenshots,
                redact_all,
            };
            let (bundle, found) = claude_code::convert(&folder, o, ether_data::util::now_ms())?;
            bundle.save(&out)?;
            review::begin(&out, found)?;
            println!("wrote the bundle {}", out.display());
            println!("next: ether import review {}", out.display());
        }
        ImportCmd::Review { bundle, redact_all } => {
            print!("{}", review::review(&bundle, redact_all)?);
            println!();
            println!("read every text in {}", bundle.join(review::PAGE).display());
            println!("then: ether import apply {} --dry-run", bundle.display());
        }
        ImportCmd::Apply { .. } => unreachable!("it needs the client"),
    }
    Ok(())
}

async fn import_apply(api: &Api, bundle: &Path, a: ApplyArgs) -> Res {
    use ether_client::import::{apply, review};
    let b = review::reviewed(bundle)?;
    let o = apply::Options {
        project: a.project,
        agent: a.agent,
        dry_run: a.dry_run,
    };
    let r = apply::apply(api, &b, &o, &mut |s| println!("{s}")).await?;
    let new = if r.new_project { " (new)" } else { "" };
    println!();
    match o.dry_run {
        true => println!(
            "Nothing changed. An apply to {}{new} would do this:",
            r.project
        ),
        false => println!("Imported into {}{new}:", r.project),
    }
    println!("  threads: {}", r.threads);
    for (what, c) in [
        ("messages", r.messages),
        ("files", r.files),
        ("work items", r.items),
    ] {
        println!(
            "  {what}: {} added, {} changed, {} the same",
            c.added, c.changed, c.same
        );
    }
    for s in &r.skipped {
        println!("  left out: {s}");
    }
    Ok(())
}

/// The storage of the deployment, over the API or the local socket.
enum StorageWay {
    Http(Api),
    Local(PathBuf),
}

impl StorageWay {
    async fn show(&self) -> Res<ether_api::storage::StorageInfo> {
        match self {
            StorageWay::Http(api) => Ok(api.storage_show().await?),
            StorageWay::Local(dir) => match call(dir, LocalRequest::StorageShow).await? {
                LocalResponse::Storage(s) => Ok(*s),
                LocalResponse::Error(e) => Err(e.into()),
                _ => Err("unexpected answer".into()),
            },
        }
    }
}

async fn storage(way: Target, cmd: StorageCmd) -> Res {
    let way = match way {
        Target::Http(l) => StorageWay::Http(api_of(&l)?),
        Target::Local(d) => StorageWay::Local(d),
    };
    match cmd {
        StorageCmd::Show => print_storage(&way.show().await?),
        StorageCmd::TrustKey { key } => match &way {
            StorageWay::Http(api) => {
                let node = api.storage_trust_key(&key).await?;
                println!("published the issuer key of {node}");
            }
            StorageWay::Local(dir) => answer(call(dir, LocalRequest::StorageTrustKey(key)).await?)?,
        },
        StorageCmd::Test { location } => {
            let c = candidate(location)?;
            match &way {
                StorageWay::Http(api) => print_test(api.storage_test(&c).await?)?,
                StorageWay::Local(dir) => answer(call(dir, LocalRequest::StorageTest(c)).await?)?,
            }
        }
        StorageCmd::Move { location, no_wait } => {
            let c = candidate(location)?;
            match &way {
                StorageWay::Http(api) => {
                    let m = api.storage_move(&c).await?;
                    println!("moving to {}: {}", m.to.unwrap_or_default(), m.step);
                }
                StorageWay::Local(dir) => answer(call(dir, LocalRequest::StorageMove(c)).await?)?,
            }
            if no_wait {
                return Ok(());
            }
            let mut last = String::new();
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let s = way.show().await?;
                let m = &s.moving;
                if m.step != last {
                    println!("{} ({} of {} objects)", m.step, m.copied, m.total);
                    last = m.step.clone();
                }
                if m.state != "running" {
                    for w in &m.warnings {
                        println!("warning: {w}");
                    }
                    return match &m.error {
                        None => {
                            println!("Done: the store is at {}", s.location);
                            Ok(())
                        }
                        Some(e) => Err(format!("{e}; the old store is still in use").into()),
                    };
                }
            }
        }
    }
    Ok(())
}

/// Keeps the credential of a cloud referee (from its URL or the environment)
/// in `storage.key`, so the config holds no secret and the node finds it
/// when a service manager starts it without that environment.
fn keep_credential(data: &Path, referee: Location) -> Res<Location> {
    let keys = ether_api::storage::Keys::from_env(&referee);
    let bare: Location = keys.location.parse()?;
    if !keys.env.is_empty() {
        fs::create_dir_all(data)?;
        ether_operations::storage::save_keys(data, &keys)?;
        println!(
            "Kept the storage credential in {}",
            data.join(ether_operations::storage::KEY_FILE).display()
        );
    }
    Ok(bare)
}

async fn install(o: Options, print: bool) -> Res {
    let env = Env::current()?;
    let plan = inst::install_plan(&env, &o)?;
    if print {
        print!("{plan}");
        return Ok(());
    }
    inst::apply::apply(&plan).await?;
    if o.update_key.is_some() {
        return Ok(());
    }
    println!("the node is installed in the {} scope", o.scope);
    println!("check it with: ether doctor --scope {}", o.scope);
    Ok(())
}

#[allow(clippy::too_many_arguments)] // one per flag of `ether setup`
async fn setup(
    data: &Path,
    referee: Location,
    bucket: Option<Location>,
    spaces: Vec<String>,
    network: Net,
    http: Option<String>,
    base_url: Option<String>,
    name: Option<String>,
) -> Res {
    if let Some(warning) = secure_dir(data)? {
        eprintln!("warning: {warning}");
    }
    let name = ether_install::folder::node_name(name, |k| std::env::var(k).ok());
    let network = match network {
        Net::Public => NetworkKind::Public,
        Net::Direct => NetworkKind::Direct,
    };
    let referee = keep_credential(data, referee)?;
    let mut cfg = NodeConfig::new(referee, spaces, network);
    cfg.bucket = bucket;
    if let Some(h) = http {
        cfg.http = h;
    }
    cfg.base_url = base_url.map(|u| u.trim_end_matches('/').to_string());
    cfg.save(data)?;
    let id = node_id(data)?;
    // `check_slots` changes the slots of this start only: not saved.
    if let Some(note) = crate::node_group::check_slots(&mut cfg).await {
        eprintln!("{note}");
    }
    print_checks(&name, &cfg);
    println!("Data folder: {}", data.display());
    println!("Node ID: {id}");
    println!();
    println!("Next steps:");
    println!("1. On the owner's computer, sign a certificate for this node:");
    println!("   ether owner --dir <owner folder> sign --node {id} --name {name}");
    println!("2. On this computer, start the node with the membership that step 1 prints:");
    println!("   ether run --member <membership>");
    println!(
        "3. To join other nodes, run `ether ticket` on a member node, then `ether join <ticket>` here."
    );
    Ok(())
}

/// What the node found at its first start.
fn print_checks(name: &str, cfg: &NodeConfig) {
    let checks = crate::first_start::checks(name, cfg);
    for line in crate::first_start::lines(env!("CARGO_PKG_VERSION"), &checks) {
        println!("{line}");
    }
    println!();
}

async fn run(
    data: &Path,
    member: Option<String>,
    sup: Supervisor,
    vault_key: Option<ether_core::checkpoint::CheckpointKey>,
) -> Res {
    ether_install::update::mark_process_start();
    let began = std::time::Instant::now();
    let mut cfg = NodeConfig::load(data)?;
    cfg.vault_checkpoint_key = vault_key;
    if ether_install::update::startup(&cfg, sup) {
        ether_install::update::exit_for_restart(&cfg, sup, None);
    }
    let checked = std::time::Instant::now();
    if let Some(note) = crate::node_group::check_slots(&mut cfg).await {
        eprintln!("{note}");
    }
    eprintln!(
        "start: the sandbox check took {} ms",
        checked.elapsed().as_millis()
    );
    let member = member.map(|m| m.parse::<Membership>()).transpose()?;
    // Under the Ether supervisor: the session first (it asks the app to
    // stop on it), then the node with the listeners the supervisor holds.
    let sup_stop = ether_install::supervised::open_session(sup)?;
    let node = Node::start(data, &cfg, member, SystemWall).await?;
    let name = node.mesh().name().to_string();
    println!(
        "{name}: running, node {}; serving {} ms after the process started",
        node.mesh().id(),
        began.elapsed().as_millis()
    );
    // One wait for the signal: one that comes while the node hands over to
    // a newer copy counts too.
    let mut signal = std::pin::pin!(ether_os::process::stop_signal());
    let mut newer = false;
    let restart = tokio::select! {
        r = &mut signal => {
            r?;
            false
        }
        _ = node.restart_requested() => true,
        _ = ether_install::supervised::stopped(sup_stop) => false,
        _ = node.handover_asked(), if matches!(sup, Supervisor::Image) => {
            newer = true;
            false
        }
    };
    let stop_began = ether_data::util::now_ms();
    node.stop().await;
    if newer {
        println!("{name}: handed over, leases released; waits for the stop of the platform");
        let _ = tokio::time::timeout(ether_cluster::handover::IDLE, signal).await;
    }
    if restart {
        println!("{name}: stopped, leases released; restarting into the new version");
        ether_install::update::exit_for_restart(&cfg, sup, Some(stop_began));
    }
    println!("{name}: stopped, leases released");
    Ok(())
}

/// `ether node run --container`: the config from the environment, the node
/// key (and membership) from Key Vault if set, then the node in the
/// foreground with no self-update.
async fn run_container(data: &Path, member: Option<String>) -> Res {
    use ether_config::container::{self, KeyVaultSettings, KeyWrite, process_env};
    use ether_sign_in::key_vault::KeyVault;
    if let Some(warning) = secure_dir(data)? {
        eprintln!("warning: {warning}");
    }
    let cfg = container::config_from_env(&process_env)?;
    cfg.save(data)?;
    let mut member = member.or_else(|| process_env("ETHER_MEMBERSHIP"));
    let mut vault_key = None;
    match KeyVaultSettings::from_env(&process_env)? {
        Some(kv) => {
            let vault = KeyVault::managed(&kv.url, &process_env);
            let secrets = container::load_node_secrets(&vault, &kv).await?;
            match container::install_node_key(data, &secrets.key)? {
                KeyWrite::New | KeyWrite::Same => {}
                KeyWrite::Replaced => ether_data::log::log_line(
                    "container: the node key in Key Vault replaced a different key on the container's disk",
                ),
            }
            if member.is_none() {
                member = secrets.membership;
            }
            vault_key = secrets.checkpoint_key;
            ether_data::log::log_line(&format!(
                "container: node key from Key Vault (secret {})",
                kv.node_key
            ));
        }
        None => eprintln!(
            "warning: no ETHER_KEYVAULT_URL: the node key is on the container's disk and a new container gets a new node identity"
        ),
    }
    run(data, member, Supervisor::Image, vault_key).await
}

/// The flags of `ether up` that belong in `config.json`. A flag that is
/// given replaces the saved value, also for a data folder that has one; a
/// flag that is left out keeps it.
#[derive(Default)]
struct UpFlags {
    http: Option<String>,
    sandbox: Option<ether_sandbox::harness::SandboxKind>,
    referee: Option<Location>,
    bucket: Option<Location>,
    base_url: Option<String>,
}

/// Puts the given flags into the config. Returns one line per value that
/// changed, for the log; a flag equal to the saved value changes nothing.
/// The lines never hold a storage secret.
fn apply_up_flags(cfg: &mut NodeConfig, f: UpFlags) -> Vec<String> {
    let mut changed = Vec::new();
    if let Some(h) = f.http
        && h != cfg.http
    {
        changed.push(format!("http: {} -> {h}", cfg.http));
        cfg.http = h;
    }
    if let Some(s) = f.sandbox
        && s != cfg.sandbox
    {
        changed.push(format!("sandbox: {:?} -> {s:?}", cfg.sandbox).to_lowercase());
        cfg.sandbox = s;
    }
    if let Some(r) = f.referee
        && r != cfg.referee
    {
        changed.push(format!("referee: {:?} -> {r:?}", cfg.referee));
        cfg.referee = r;
    }
    if let Some(b) = f.bucket
        && Some(&b) != cfg.bucket.as_ref()
    {
        changed.push(format!("bucket: {:?} -> {b:?}", cfg.bucket()));
        cfg.bucket = Some(b);
    }
    if let Some(u) = f.base_url {
        let u = u.trim_end_matches('/').to_string();
        if Some(&u) != cfg.base_url.as_ref() {
            let old = cfg.base_url.as_deref().unwrap_or("(none)");
            changed.push(format!("base_url: {old} -> {u}"));
            cfg.base_url = Some(u);
        }
    }
    changed
}

/// The flags of `ether up`.
struct UpOptions {
    http: Option<String>,
    sandbox: Option<Sandbox>,
    referee: Option<Location>,
    bucket: Option<Location>,
    base_url: Option<String>,
    name: Option<String>,
}

async fn up(data: &Path, o: UpOptions) -> Res {
    let UpOptions {
        http,
        sandbox,
        referee,
        bucket,
        base_url,
        name,
    } = o;
    if let Some(warning) = secure_dir(data)? {
        eprintln!("warning: {warning}");
    }
    let owner_dir = data.join("owner");
    let sandbox = sandbox.map(|s| match s {
        Sandbox::Microsandbox => ether_sandbox::harness::SandboxKind::Microsandbox,
        Sandbox::Host => ether_sandbox::harness::SandboxKind::Host,
    });
    let referee = referee.map(|r| keep_credential(data, r)).transpose()?;
    let flags = UpFlags {
        http,
        sandbox,
        referee,
        bucket,
        base_url,
    };
    let mut cfg = match NodeConfig::load(data) {
        Ok(mut cfg) => {
            // An existing data folder: a flag given now updates the saved config.
            let changed = apply_up_flags(&mut cfg, flags);
            if !changed.is_empty() {
                cfg.save(data)?;
                for line in &changed {
                    println!("Saved to config.json: {line}");
                }
            }
            cfg
        }
        Err(_) => {
            let mut cfg = NodeConfig::new(
                data.join("referee"),
                vec!["default".into()],
                NetworkKind::Public,
            );
            apply_up_flags(&mut cfg, flags);
            cfg.save(data)?;
            cfg
        }
    };
    // A try-out may start with no container. Each container is checked
    // once (the bucket is the referee by default): one that is there is
    // fine; one that is missing is made if the credential can. A SAS for
    // one container cannot make it; the node then reports what is missing.
    let mut seen = Vec::new();
    for loc in [&cfg.referee, cfg.bucket()] {
        match loc {
            Location::Folder(dir) => fs::create_dir_all(dir)?,
            _ if seen.contains(&loc.public()) => {}
            _ => {
                seen.push(loc.public());
                match loc.open()?.ensure_container().await {
                    Ok(_) => {}
                    Err(e) => eprintln!(
                        "warning: the container of {} is not there and this node could not make it: {e}",
                        loc.public()
                    ),
                }
            }
        }
    }
    let member_path = data.join("member.json");
    let member = if !member_path.exists() {
        if !owner_dir.join("owner.key").exists() {
            owner_init(&owner_dir, data, std::io::stdout().is_terminal())?;
            println!(
                "The owner key is in {}. For a real deployment, keep it on your own computer only.",
                owner_dir.display()
            );
        }
        let name = ether_install::folder::node_name(name, |k| std::env::var(k).ok());
        Some(self_sign(&owner_dir, data, &name, Spaces::All)?)
    } else if let Some(name) = name {
        let current: Membership = serde_json::from_slice(&fs::read(&member_path)?)?;
        let body = current.cert.body_unchecked()?;
        if body.name == name {
            None
        } else if owner_dir.join("owner.key").exists() {
            println!("{}: renamed to {name}", body.name);
            Some(self_sign(&owner_dir, data, &name, body.spaces)?)
        } else {
            eprintln!(
                "note: this node is {} in its certificate; to rename it, the owner signs a new one: `ether owner sign --node {} --name {name}`",
                body.name, body.node
            );
            None
        }
    } else {
        None
    };
    match cfg.sandbox {
        ether_sandbox::harness::SandboxKind::Microsandbox => {
            match ether_sandbox::harness::msb_state(cfg.msb_home.as_deref()).await {
                Ok(true) => {}
                Ok(false) => {
                    println!("Loading the sandbox image into microsandbox (one time)...");
                    if let Err(e) = ether_sandbox::sandbox_image::get(
                        cfg.sandbox,
                        &data.join("sandbox-build"),
                        cfg.msb_home.as_deref(),
                    )
                    .await
                    {
                        eprintln!(
                            "This node cannot run sandboxes yet: the sandbox image is missing ({e}). It serves and leads, and tries again to get the image."
                        );
                        cfg.sandbox_image_missing = true;
                    }
                }
                Err(e) => {
                    eprintln!(
                        "This node cannot run sandboxes: {e}. It serves and leads, and runs no agents. `ether doctor` says how to fix it. Then restart the node."
                    );
                    cfg.slots = 0;
                }
            }
        }
        ether_sandbox::harness::SandboxKind::Host => eprintln!(
            "warning: runs use no sandbox (--sandbox host). The agent can read and change this computer's files. Use this only for tests."
        ),
        ether_sandbox::harness::SandboxKind::Aca => {
            if let Err(e) = ether_sandbox::harness::aca_state(cfg.aca.as_ref()).await {
                eprintln!(
                    "This node cannot run agents on the ACA sandbox group: {e}. It serves and leads, and runs no agents."
                );
                cfg.slots = 0;
            }
        }
    }
    let node = Node::start(data, &cfg, member, SystemWall).await?;
    let name = node.mesh().name().to_string();
    println!("{name}: running at {}", node.app().base_url);
    let note = (!node.app().base_url_set).then_some(crate::node::LOCAL_LINK_NOTE);
    // Wait for the deployment space, then print a claim link if nobody owns
    // the deployment yet. With Entra sign-in there is no claim: the
    // deployment's Entra groups own it.
    if node.app().entra.is_some() {
        println!(
            "Sign-in: Microsoft Entra ID (set by the deployment). Members of the admin group are owners, members of the users group are members; claim codes are off."
        );
    }
    for _ in 0..if node.app().entra.is_some() { 0 } else { 50 } {
        match node.app().deployment().await {
            Ok(Some(_)) => break,
            Ok(None) => {
                print_checks(&name, &cfg);
                let (code, link) = node.app().new_claim(true).await?;
                println!("Claim this deployment: open {link}");
                if let Some(note) = note {
                    println!("{note}");
                }
                println!("(code {code}, one time, 10 minutes; `ether claim` makes a new one)");
                println!("{}", crate::first_start::SERVICE_HINT);
                break;
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
        }
    }
    ether_os::process::stop_signal().await?;
    node.stop().await;
    println!("{name}: stopped, leases released");
    Ok(())
}

fn owner(dir: &Path, cmd: OwnerCmd) -> Res {
    let wall = SystemWall;
    match cmd {
        OwnerCmd::Init => owner_init(dir, dir, std::io::stdout().is_terminal())?,
        OwnerCmd::Recover { recovery } => {
            fs::create_dir_all(dir)?;
            ether_os::files::write_private_new(
                &dir.join("owner.key"),
                &recovery.key()?.to_bytes(),
            )?;
            fs::write(
                dir.join("trust.json"),
                serde_json::to_vec_pretty(&recovery.trust)?,
            )?;
            println!("owner of deployment {}", recovery.trust.deployment);
        }
        OwnerCmd::Sign { node, name, space } => {
            let (key, trust) = load_owner(dir)?;
            let spaces = if space.is_empty() {
                Spaces::All
            } else {
                Spaces::Only(space)
            };
            let body = CertBody::new(
                &trust.deployment,
                &node.to_string(),
                &name,
                spaces,
                wall.unix(),
            );
            println!(
                "{}",
                Membership {
                    cert: key.certify(&body),
                    trust
                }
            );
        }
        OwnerCmd::Remove { node } => {
            let (key, trust) = load_owner(dir)?;
            let now = wall.unix();
            let entry = key.remove(&trust.deployment, &node.to_string(), now);
            // Kept here too: `renew` then never signs for this node again.
            let mut gone = removed_nodes(dir)?;
            gone.prune(now);
            gone.merge(&trust, std::slice::from_ref(&entry), now);
            fs::write(dir.join(REMOVED_FILE), serde_json::to_vec_pretty(&gone)?)?;
            println!("{entry}");
        }
        OwnerCmd::Renew { .. } => unreachable!("it needs the client"),
    }
    Ok(())
}

/// The nodes that this owner removed, in the folder of the owner key.
const REMOVED_FILE: &str = "removed.json";

fn removed_nodes(dir: &Path) -> Res<Removals> {
    match fs::read(dir.join(REMOVED_FILE)) {
        Ok(raw) => Ok(serde_json::from_slice(&raw)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Removals::default()),
        Err(e) => Err(e.into()),
    }
}

async fn owner_renew(dir: &Path, api: &Api, node: Option<&str>) -> Res {
    use ether_data::util::day_of as day;
    use ether_operations::certs::pick;
    let (key, trust) = load_owner(dir)?;
    let now = SystemWall.unix();
    let all = api.certificates().await?.nodes;
    let picked = pick(&all, node, now)?;
    for c in &picked.ended {
        println!(
            "{}: ended on {}. To renew it: --node {}. If the node is gone, remove it.",
            c.name,
            day(c.expires),
            c.node
        );
    }
    if picked.renew.is_empty() {
        println!("no certificate ends within 30 days");
    }
    let gone = removed_nodes(dir)?;
    for c in picked.renew {
        if gone.contains(&c.node) {
            println!("{}: not renewed, you removed this node", c.name);
            continue;
        }
        let cert = key.renew(&trust, &c.cert, now)?;
        let until = cert.signed(&trust)?.expires * 1000;
        api.renew_certificate(cert).await?;
        println!("{}: renewed until {}", c.name, day(until));
    }
    Ok(())
}

fn release(cmd: ReleaseCmd) -> Res {
    use ether_install::release as rel;
    use ether_release::SigningKey;
    match cmd {
        ReleaseCmd::Mirror { .. } => unreachable!("handled in run_cli"),
        ReleaseCmd::Keygen { out } => {
            fs::create_dir_all(&out)?;
            let key_path = out.join("ether-release.key");
            let pub_path = out.join("ether-release.pub");
            if key_path.exists() || pub_path.exists() {
                return Err(format!("{} has a key already", out.display()).into());
            }
            let (key, seed) = SigningKey::generate();
            ether_os::files::write_user_only(&key_path, format!("{seed}\n").as_bytes())?;
            drop(seed);
            fs::write(&pub_path, format!("{}\n", key.public()))?;
            println!("{}", key.public());
            eprintln!(
                "The private key is in {}; only you can read it. Keep it off shared computers.",
                key_path.display()
            );
            Ok(())
        }
        ReleaseCmd::Manifest {
            dir,
            version,
            published,
            notes_url,
        } => {
            let version = version.unwrap_or_else(|| ether_release::VERSION.to_string());
            let published = published.unwrap_or_else(rel::now_rfc3339);
            let notes_url = notes_url.unwrap_or_else(|| {
                format!("https://github.com/nquandt/ether/releases/tag/v{version}")
            });
            let m = ether_release::build_manifest(&dir, &version, &published, &notes_url)?;
            let path = dir.join(ether_release::MANIFEST);
            fs::write(&path, m.to_bytes())?;
            for a in &m.artifacts {
                println!("{} {} {} bytes", a.target, a.sha256, a.size);
            }
            println!("wrote {}", path.display());
            Ok(())
        }
        ReleaseCmd::Sign {
            manifest,
            key,
            key_env,
        } => {
            let text = match (key, key_env) {
                (Some(f), _) => fs::read_to_string(f)?,
                (None, Some(v)) => std::env::var(&v).map_err(|_| format!("{v} is not set"))?,
                (None, None) => return Err("give --key or --key-env".into()),
            };
            let key = SigningKey::from_text(&text)?;
            drop(text);
            let bytes = fs::read(&manifest)?;
            ether_release::Manifest::parse(&bytes)?;
            let sig_path = sig_path(&manifest);
            fs::write(&sig_path, format!("{}\n", key.sign(&bytes)))?;
            println!("signed with {}; wrote {}", key.public(), sig_path.display());
            Ok(())
        }
        ReleaseCmd::Verify {
            manifest,
            sig,
            key,
            no_upstream,
        } => {
            let mut keys = if no_upstream {
                vec![]
            } else {
                ether_release::upstream_keys()
            };
            for k in key {
                keys.push(k.parse()?);
            }
            let bytes = fs::read(&manifest)?;
            let sig = fs::read_to_string(sig.unwrap_or_else(|| sig_path(&manifest)))?;
            let signer = ether_release::verify(&keys, &bytes, &sig)?;
            let m = ether_release::Manifest::parse(&bytes)?;
            println!("ether {} ({}), signed by {signer}", m.version, m.channel);
            for a in &m.artifacts {
                println!("{} {} {} bytes", a.target, a.url, a.size);
            }
            Ok(())
        }
    }
}

async fn release_mirror(
    version: String,
    to: PathBuf,
    from: Option<String>,
    sign_key: Option<PathBuf>,
    key: Vec<String>,
) -> Res {
    let mut keys = ether_release::upstream_keys();
    for k in key {
        keys.push(k.parse()?);
    }
    let sign_key = match sign_key {
        Some(f) => Some(ether_release::SigningKey::from_text(&fs::read_to_string(
            f,
        )?)?),
        None => None,
    };
    let client = reqwest::Client::builder()
        .user_agent(concat!("ether/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let from = from.map(|f| {
        if ether_install::update::source::is_http(&f) {
            f
        } else {
            std::path::absolute(&f)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(f)
        }
    });
    let m = ether_install::update::mirror::mirror(
        &client,
        from.as_deref(),
        &ether_install::update::source::Upstream::default(),
        &version,
        &to,
        &keys,
        sign_key.as_ref(),
    )
    .await?;
    for a in &m.offer.manifest.artifacts {
        println!("{} {} {} bytes", a.target, a.sha256, a.size);
    }
    if let Some(k) = m.signed_by {
        println!("signed again with {k}");
    }
    for p in &m.pointers {
        println!("{p} now names {version}");
    }
    println!("wrote {}", m.folder.display());
    Ok(())
}

/// `<manifest>.sig`.
fn sig_path(manifest: &Path) -> PathBuf {
    let mut s = manifest.as_os_str().to_owned();
    s.push(".sig");
    PathBuf::from(s)
}

/// Makes the owner key in `dir`, and a recovery key. On a terminal the
/// recovery key is printed. Else the output goes to a log (a service, a
/// container, a job), which would keep it: the key goes to a file in `keep`
/// that only this user can read, and only its path is printed.
fn owner_init(dir: &Path, keep: &Path, terminal: bool) -> Res {
    fs::create_dir_all(dir)?;
    let key = OwnerKey::generate();
    let recovery = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: ether_trust::new_deployment_id(),
        owners: vec![key.id(), recovery.id()],
    };
    ether_os::files::write_private_new(&dir.join("owner.key"), &key.to_bytes())?;
    fs::write(dir.join("trust.json"), serde_json::to_vec_pretty(&trust)?)?;
    println!("deployment {}", trust.deployment);
    let text = Recovery::new(trust.clone(), &recovery).to_string();
    print!(
        "{}",
        ether_install::folder::show_recovery(&text, &trust.deployment, keep, terminal)?
    );
    Ok(())
}

/// A membership for the node in `data`, signed with the owner key in
/// `owner_dir` (the try-out of `ether up`).
fn self_sign(owner_dir: &Path, data: &Path, name: &str, spaces: Spaces) -> Res<Membership> {
    let (key, trust) = load_owner(owner_dir)?;
    let id = node_id(data)?;
    let body = CertBody::new(
        &trust.deployment,
        &id.to_string(),
        name,
        spaces,
        SystemWall.unix(),
    );
    Ok(Membership {
        cert: key.certify(&body),
        trust,
    })
}

fn load_owner(dir: &Path) -> Res<(OwnerKey, TrustRoot)> {
    let key = OwnerKey::from_bytes(&fs::read(dir.join("owner.key"))?)?;
    let trust: TrustRoot = serde_json::from_slice(&fs::read(dir.join("trust.json"))?)?;
    if !trust.owners.contains(&key.id()) {
        return Err("owner.key is not an owner key of this deployment".into());
    }
    Ok((key, trust))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether_sandbox::harness::SandboxKind;

    fn saved() -> NodeConfig {
        let mut cfg = NodeConfig::new(
            PathBuf::from("referee"),
            vec!["default".into()],
            NetworkKind::Public,
        );
        cfg.sandbox = SandboxKind::Microsandbox;
        cfg
    }

    fn parse(args: &[&str]) -> Cli {
        let args = args.iter().map(std::ffi::OsString::from).collect();
        Cli::try_parse_from(with_node_group(args)).expect("parses")
    }

    #[test]
    fn a_word_of_chat_is_a_command_only_when_it_stands_alone() {
        let chat = |args: &[&str]| match parse(&[&["ether", "chat"], args].concat()).cmd {
            Cmd::Chat {
                cmd,
                message,
                resume,
                auto,
                ..
            } => (cmd, message, resume, auto),
            _ => panic!("no chat"),
        };
        let message = |args: &[&str]| {
            let (cmd, m, ..) = chat(args);
            assert!(cmd.is_none(), "{args:?}");
            m
        };
        assert!(matches!(chat(&["list"]).0, Some(ChatCmd::List)));
        assert!(matches!(
            chat(&["attach"]).0,
            Some(ChatCmd::Attach { id: None })
        ));
        assert!(matches!(chat(&["kill", "ab12"]).0, Some(ChatCmd::Kill { id }) if id == "ab12"));
        assert!(matches!(
            chat(&["startup", "off"]).0,
            Some(ChatCmd::Startup {
                set: Some(OnOff::Off)
            })
        ));
        assert!(matches!(chat(&["web"]).0, Some(ChatCmd::Web { cmd: None })));
        assert!(matches!(
            chat(&["web", "on", "a", "b c"]).0,
            Some(ChatCmd::Web { cmd: Some(WebCmd::On { folders, .. }) }) if folders.len() == 2
        ));
        assert!(matches!(
            chat(&["web", "on", "--below", "~/repos"]).0,
            Some(ChatCmd::Web { cmd: Some(WebCmd::On { folders, below }) })
                if folders.is_empty() && below.len() == 1
        ));
        assert_eq!(message(&[]), None);
        for m in ["list the files", "lst", "help", "Kill it"] {
            assert_eq!(message(&[m]).as_deref(), Some(m));
        }
        assert_eq!(message(&["--", "list"]).as_deref(), Some("list"));
        assert_eq!(message(&["--auto", "list"]).as_deref(), Some("list"));
        // The forms from before.
        let (_, m, resume, _) = chat(&["fix it", "--resume", "th_1"]);
        assert_eq!(m.as_deref(), Some("fix it"));
        assert_eq!(resume, Some(Some("th_1".into())));
        assert_eq!(chat(&["--resume"]).2, Some(None));
        assert!(chat(&["-c", "--auto"]).3);
    }

    #[test]
    fn the_command_lines_of_installed_services_still_parse() {
        // Windows service (sc.exe binPath), Task Scheduler, systemd, launchd.
        let cases: [(&[&str], Option<&str>, bool); 4] = [
            (
                &[
                    "ether",
                    "--data",
                    r"C:\ProgramData\ether",
                    "run",
                    "--service",
                ],
                None,
                true,
            ),
            (
                &["ether", "--data", "/x", "run", "--supervisor", "task"],
                Some("task"),
                false,
            ),
            (
                &[
                    "ether",
                    "--data",
                    "/var/lib/ether",
                    "run",
                    "--supervisor",
                    "systemd",
                ],
                Some("systemd"),
                false,
            ),
            (
                &["ether", "--data=/d", "run", "--supervisor", "launchd"],
                Some("launchd"),
                false,
            ),
        ];
        for (args, sup, svc) in cases {
            let cli = parse(args);
            assert!(cli.data.is_some(), "{args:?}");
            match cli.cmd {
                Cmd::Node {
                    cmd:
                        NodeCmd::Run {
                            supervisor,
                            service,
                            member: None,
                            allow_seed: false,
                            container: false,
                            ..
                        },
                } => {
                    assert_eq!(supervisor.as_deref(), sup, "{args:?}");
                    assert_eq!(service, svc, "{args:?}");
                }
                _ => panic!("{args:?} is not `node run`"),
            }
        }
    }

    #[test]
    fn node_run_takes_the_container_flag() {
        match parse(&["ether", "node", "run", "--container"]).cmd {
            Cmd::Node {
                cmd: NodeCmd::Run { container, .. },
            } => assert!(container),
            _ => panic!("not `node run`"),
        }
    }

    #[test]
    fn the_earlier_node_command_names_still_parse() {
        let node = |args: &[&str]| match parse(args).cmd {
            Cmd::Node { cmd } => cmd,
            _ => panic!("{args:?} is not a node command"),
        };
        assert!(matches!(
            node(&["ether", "install", "--scope", "system"]),
            NodeCmd::Install { .. }
        ));
        assert!(matches!(
            node(&["ether", "uninstall", "--scope", "user", "--purge"]),
            NodeCmd::Uninstall { purge: true, .. }
        ));
        assert!(matches!(node(&["ether", "doctor"]), NodeCmd::Doctor { .. }));
        assert!(matches!(node(&["ether", "claim"]), NodeCmd::Claim));
        assert!(matches!(node(&["ether", "id"]), NodeCmd::Id));
        assert!(matches!(
            node(&["ether", "join", "t"]),
            NodeCmd::Join { .. }
        ));
        assert!(matches!(
            node(&["ether", "remove", "e"]),
            NodeCmd::Remove { .. }
        ));
        assert!(matches!(
            node(&["ether", "up", "--http", "127.0.0.1:4850"]),
            NodeCmd::Up { .. }
        ));
        assert!(matches!(
            node(&["ether", "sandbox-image"]),
            NodeCmd::SandboxImage {
                name: false,
                services: false
            }
        ));
        assert!(matches!(
            node(&["ether", "service", "install"]),
            NodeCmd::Service { .. }
        ));
        assert!(matches!(
            node(&["ether", "setup", "--referee", "/r"]),
            NodeCmd::Setup { .. }
        ));
        // The new form is the same command.
        assert!(matches!(
            node(&["ether", "node", "run"]),
            NodeCmd::Run { .. }
        ));
        assert!(matches!(
            node(&["ether", "node", "status"]),
            NodeCmd::Status
        ));
    }

    #[test]
    fn client_commands_stay_client_commands() {
        let cli = parse(&["ether", "--url", "https://e.example", "storage", "show"]);
        assert_eq!(cli.url.as_deref(), Some("https://e.example"));
        assert!(matches!(
            cli.cmd,
            Cmd::Storage {
                cmd: StorageCmd::Show
            }
        ));
        assert!(matches!(parse(&["ether", "status"]).cmd, Cmd::Status));
        assert!(matches!(parse(&["ether", "ticket"]).cmd, Cmd::Ticket));
        assert!(matches!(parse(&["ether", "whoami"]).cmd, Cmd::Whoami));
        assert!(matches!(parse(&["ether", "logout"]).cmd, Cmd::Logout));
        assert!(matches!(
            parse(&["ether", "login", "http://h:1"]).cmd,
            Cmd::Login { url: Some(_) }
        ));
        // A value that looks like a command name is not one.
        let cli = parse(&["ether", "--url", "run", "status"]);
        assert!(matches!(cli.cmd, Cmd::Status));
        assert!(matches!(
            parse(&["ether", "owner", "--dir", "o", "init"]).cmd,
            Cmd::Owner { .. }
        ));
    }

    #[test]
    fn up_flags_given_for_an_existing_config_replace_the_saved_values() {
        let mut cfg = saved();
        let changed = apply_up_flags(
            &mut cfg,
            UpFlags {
                http: Some("127.0.0.1:4850".into()),
                sandbox: Some(SandboxKind::Host),
                base_url: Some("https://ether.example.com/".into()),
                bucket: Some(Location::Folder(PathBuf::from("bucket"))),
                ..UpFlags::default()
            },
        );
        assert_eq!(cfg.http, "127.0.0.1:4850");
        assert_eq!(cfg.sandbox, SandboxKind::Host);
        assert_eq!(cfg.base_url.as_deref(), Some("https://ether.example.com"));
        assert_eq!(cfg.bucket, Some(Location::Folder(PathBuf::from("bucket"))));
        assert_eq!(
            changed,
            [
                "http: 127.0.0.1:4747 -> 127.0.0.1:4850",
                "sandbox: microsandbox -> host",
                "bucket: referee -> bucket",
                "base_url: (none) -> https://ether.example.com",
            ]
        );
    }

    #[test]
    fn a_start_command_of_an_older_version_with_docker_means_microsandbox() {
        let cli = parse(&["ether", "up", "--sandbox", "docker"]);
        assert!(matches!(
            cli.cmd,
            Cmd::Node {
                cmd: NodeCmd::Up {
                    sandbox: Some(Sandbox::Microsandbox),
                    ..
                }
            }
        ));
    }

    #[test]
    fn up_flags_left_out_or_equal_keep_the_saved_config() {
        let mut cfg = saved();
        cfg.http = "127.0.0.1:4850".into();
        assert!(apply_up_flags(&mut cfg, UpFlags::default()).is_empty());
        let same = UpFlags {
            http: Some("127.0.0.1:4850".into()),
            sandbox: Some(SandboxKind::Microsandbox),
            referee: Some(Location::Folder(PathBuf::from("referee"))),
            ..UpFlags::default()
        };
        assert!(apply_up_flags(&mut cfg, same).is_empty());
        assert_eq!(cfg.http, "127.0.0.1:4850");
        assert_eq!(cfg.sandbox, SandboxKind::Microsandbox);
    }

    #[test]
    fn up_flag_lines_hold_no_storage_secret() {
        let mut cfg = saved();
        let referee: Location = "azure+https://acct.blob.core.windows.net/c?sv=1&sig=secret"
            .parse()
            .unwrap();
        let changed = apply_up_flags(
            &mut cfg,
            UpFlags {
                referee: Some(referee),
                ..UpFlags::default()
            },
        );
        assert_eq!(changed.len(), 1);
        assert!(!changed[0].contains("secret"), "{}", changed[0]);
    }
}
