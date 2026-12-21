//! The Ether CLI.
//!
//! - `ether setup` writes the node config and makes the node key.
//! - `ether run` runs the node: the mesh, the leases and the local socket.
//! - `ether install`, `ether uninstall` and `ether doctor` install the node
//!   to start by itself, in the user scope or the system scope.
//! - `ether status`, `ether ticket`, `ether join` and `ether remove` talk to
//!   the running node over its local socket.
//! - `ether owner` stands in for the owner's device until the web client
//!   exists (build step 8). Run it on the owner's computer, never on a shared
//!   node: it holds the owner key.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use ether::install::{self as inst, Account, Env, Options, Scope};
use ether::local::call;
use ether::update::Supervisor;
use ether::{
    LocalRequest, LocalResponse, NetworkKind, Node, NodeConfig, default_data_dir, secure_dir,
};
use ether_bucket::Location;
use ether_mesh::{EndpointId, node_id};
use ether_trust::{CertBody, Membership, OwnerKey, Recovery, Spaces, SystemWall, TrustRoot, Wall};

type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Parser)]
#[command(name = "ether", version, about = "The Ether node")]
struct Cli {
    /// The data folder of the node. Default: a folder in the user's profile.
    #[arg(long, global = true)]
    data: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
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
        /// `launchd` or `task`. `ether install` sets this.
        #[arg(long, hide = true)]
        supervisor: Option<String>,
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
    /// Show the state of the running node.
    Status,
    /// Where the data lives: show it, test a cloud location, move the store
    /// there. The credential comes from the environment, never from the
    /// arguments: `ETHER_AZURE_SAS` or `ETHER_AZURE_ACCOUNT_KEY` for Azure
    /// Blob, `ETHER_S3_ACCESS_KEY_ID` and `ETHER_S3_SECRET_ACCESS_KEY` for R2
    /// and S3.
    Storage {
        #[command(subcommand)]
        cmd: StorageCmd,
    },
    /// Print a join ticket for the running node.
    Ticket,
    /// Join the mesh through the member node at a ticket's address.
    Join { ticket: String },
    /// Give a removal entry from `ether owner remove` to the running node.
    Remove { entry: String },
    /// Print the node ID (makes the key if needed).
    Id,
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
        /// Where runs run. Without this flag the node keeps its setting; a
        /// new data folder uses microsandbox if it runs here, else Docker.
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
    },
    /// Build the sandbox image with Docker, and load it into microsandbox.
    SandboxImage,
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
    /// Remove a node, and print the removal entry to give to a member node.
    Remove {
        #[arg(long)]
        node: EndpointId,
    },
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
    /// A microsandbox microVM per run (the default where `msb` runs).
    Microsandbox,
    /// A Docker container per run.
    Docker,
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

#[tokio::main]
async fn main() {
    if let Err(e) = run_cli(Cli::parse()).await {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

async fn run_cli(cli: Cli) -> Res {
    let data_flag = cli.data.as_deref().map(std::path::absolute).transpose()?;
    let data = std::path::absolute(cli.data.unwrap_or_else(default_data_dir))?;
    match cli.cmd {
        Cmd::Setup {
            referee,
            bucket,
            space,
            network,
            http,
            base_url,
        } => setup(&data, referee, bucket, space, network, http, base_url),
        Cmd::Run {
            member,
            service,
            supervisor,
        } => {
            if service {
                ether::update::set_supervisor(Supervisor::Scm);
                return run_service(data);
            }
            let sup = match supervisor {
                Some(s) => s.parse::<Supervisor>()?,
                None => Supervisor::None,
            };
            ether::update::set_supervisor(sup);
            run(&data, member, sup).await
        }
        Cmd::Install {
            scope,
            base_url,
            http,
            account,
            msb,
            from_user,
            member,
            update_source,
            update_policy,
            print,
        } => {
            let mut o = Options::new(scope.into());
            if update_source.is_some() || update_policy.is_some() {
                let seed = ether::update::UpdateSeed {
                    source: update_source
                        .as_deref()
                        .map(ether::update::parse_source)
                        .transpose()?,
                    policy: update_policy
                        .as_deref()
                        .map(ether::update::parse_policy)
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
        Cmd::Uninstall {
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
            inst::apply::apply(&plan).await?;
            println!("the node no longer starts in the {} scope", o.scope);
            Ok(())
        }
        Cmd::Doctor { scope } => {
            let facts =
                inst::doctor::gather(&Env::current()?, scope.map(Into::into), data_flag).await;
            print!("{}", inst::doctor::report(&facts));
            Ok(())
        }
        Cmd::Service { cmd } => {
            let scope = if cfg!(windows) {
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
                    inst::apply::apply(&plan).await?;
                    Ok(())
                }
            }
        }
        Cmd::Status => match call(&data, LocalRequest::Status).await? {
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
        },
        Cmd::Storage { cmd } => storage(&data, cmd).await,
        Cmd::Ticket => answer(call(&data, LocalRequest::Ticket).await?),
        Cmd::Join { ticket } => answer(call(&data, LocalRequest::Join(ticket)).await?),
        Cmd::Remove { entry } => answer(call(&data, LocalRequest::Remove(entry)).await?),
        Cmd::Id => {
            println!("{}", node_id(&data)?);
            Ok(())
        }
        Cmd::Owner { dir, cmd } => owner(&dir, cmd),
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
        Cmd::Claim => answer(call(&data, LocalRequest::Claim).await?),
        Cmd::Up {
            http,
            sandbox,
            referee,
            bucket,
            base_url,
        } => up(&data, http, sandbox, referee, bucket, base_url).await,
        Cmd::SandboxImage => {
            let msb_home = NodeConfig::load(&data).ok().and_then(|c| c.msb_home);
            let msb_home = msb_home.as_deref();
            ether::harness::build_image(&data.join("sandbox-build")).await?;
            println!("built {}", ether::harness::IMAGE);
            if ether::harness::msb_state(msb_home).await.is_ok() {
                ether::harness::load_image_into_msb(&data.join("sandbox-build"), msb_home).await?;
                println!("loaded {} into microsandbox", ether::harness::IMAGE);
            }
            Ok(())
        }
        Cmd::Openapi => {
            println!("{}", ether::api::openapi_json());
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
        } => {
            println!("Claim this Ether. The first person who claims it is the owner.");
            println!("Code: {code}");
            println!("Open: {link}");
            println!("The code works one time, for 10 minutes.");
        }
        LocalResponse::Claim {
            code,
            link,
            sign_in: true,
        } => {
            println!("Sign-in code for the owner: {code}");
            println!("Open: {link}");
            println!("Or on the sign-in page choose \"Enter a code\".");
            println!("The code works one time, for 10 minutes.");
            println!(
                "A device where you are signed in can also approve a new one: open Ether on the new device."
            );
        }
        LocalResponse::Storage(s) => print_storage(&s),
        LocalResponse::StorageTest(r) => {
            println!("{} ({})", r.location, r.kind);
            for p in &r.passed {
                println!("  ok: {p}");
            }
            for n in &r.notes {
                println!("  note: {n}");
            }
            match r.error {
                None => println!("The location works for Ether."),
                Some(e) => return Err(e.into()),
            }
        }
        LocalResponse::StorageMove(m) => {
            println!("moving to {}: {}", m.to.unwrap_or_default(), m.step)
        }
        LocalResponse::Error(e) => return Err(e.into()),
    }
    Ok(())
}

fn print_storage(s: &ether::storage::StorageInfo) {
    println!("store: {} ({})", s.location, s.kind);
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
fn candidate(location: String) -> Res<ether::storage::Candidate> {
    use ether::storage::{Candidate, Credential};
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let loc: Location = location.parse()?;
    let credential = match loc {
        Location::Folder(_) => None,
        Location::Azure(_) => match (env("ETHER_AZURE_SAS"), env("ETHER_AZURE_ACCOUNT_KEY")) {
            (Some(sas), _) => Some(Credential::AzureSas { sas }),
            (None, Some(account_key)) => Some(Credential::AzureKey { account_key }),
            (None, None) => None,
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

async fn storage(data: &Path, cmd: StorageCmd) -> Res {
    match cmd {
        StorageCmd::Show => answer(call(data, LocalRequest::StorageShow).await?),
        StorageCmd::Test { location } => {
            answer(call(data, LocalRequest::StorageTest(candidate(location)?)).await?)
        }
        StorageCmd::Move { location, no_wait } => {
            answer(call(data, LocalRequest::StorageMove(candidate(location)?)).await?)?;
            if no_wait {
                return Ok(());
            }
            let mut last = String::new();
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let LocalResponse::Storage(s) = call(data, LocalRequest::StorageShow).await? else {
                    return Err("unexpected answer".into());
                };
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
}

/// Keeps the credential of a cloud referee (from its URL or the environment)
/// in `storage.key`, so the config holds no secret and the node finds it
/// when a service manager starts it without that environment.
fn keep_credential(data: &Path, referee: Location) -> Res<Location> {
    let keys = ether::storage::Keys::from_env(&referee);
    let bare: Location = keys.location.parse()?;
    if !keys.env.is_empty() {
        fs::create_dir_all(data)?;
        ether::storage::save_keys(data, &keys)?;
        println!(
            "Kept the storage credential in {}",
            data.join(ether::storage::KEY_FILE).display()
        );
    }
    Ok(bare)
}

/// Waits for Ctrl+C, or for SIGTERM from systemd or launchd.
async fn stop_signal() -> io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            r = tokio::signal::ctrl_c() => r,
            _ = term.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

#[cfg(windows)]
fn run_service(data: PathBuf) -> Res {
    ether::service::windows::run_as_service(data)
}

#[cfg(not(windows))]
fn run_service(_data: PathBuf) -> Res {
    Err("--service is for the Windows service manager only".into())
}

async fn install(o: Options, print: bool) -> Res {
    let env = Env::current()?;
    let plan = inst::install_plan(&env, &o)?;
    if print {
        print!("{plan}");
        return Ok(());
    }
    inst::apply::apply(&plan).await?;
    println!("the node is installed in the {} scope", o.scope);
    println!("check it with: ether doctor --scope {}", o.scope);
    Ok(())
}

fn setup(
    data: &Path,
    referee: Location,
    bucket: Option<Location>,
    spaces: Vec<String>,
    network: Net,
    http: Option<String>,
    base_url: Option<String>,
) -> Res {
    if let Some(warning) = secure_dir(data)? {
        eprintln!("warning: {warning}");
    }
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
    println!("Data folder: {}", data.display());
    println!("Node ID: {id}");
    println!();
    println!("Next steps:");
    println!("1. On the owner's computer, sign a certificate for this node:");
    println!("   ether owner --dir <owner folder> sign --node {id} --name <node name>");
    println!("2. On this computer, start the node with the membership that step 1 prints:");
    println!("   ether run --member <membership>");
    println!(
        "3. To join other nodes, run `ether ticket` on a member node, then `ether join <ticket>` here."
    );
    Ok(())
}

async fn run(data: &Path, member: Option<String>, sup: Supervisor) -> Res {
    let mut cfg = NodeConfig::load(data)?;
    if ether::update::startup(&cfg, sup) {
        ether::update::exit_for_restart(&cfg, sup);
    }
    if let Some(note) = ether::harness::check_slots(&mut cfg).await {
        eprintln!("{note}");
    }
    let member = member.map(|m| m.parse::<Membership>()).transpose()?;
    let node = Node::start(data, &cfg, member, SystemWall).await?;
    let name = node.mesh().name().to_string();
    println!("{name}: running, node {}", node.mesh().id());
    let restart = tokio::select! {
        r = stop_signal() => {
            r?;
            false
        }
        _ = node.restart_requested() => true,
    };
    node.stop().await;
    if restart {
        println!("{name}: stopped, leases released; restarting into the new version");
        ether::update::exit_for_restart(&cfg, sup);
    }
    println!("{name}: stopped, leases released");
    Ok(())
}

/// The flags of `ether up` that belong in `config.json`. A flag that is
/// given replaces the saved value, also for a data folder that has one; a
/// flag that is left out keeps it.
#[derive(Default)]
struct UpFlags {
    http: Option<String>,
    sandbox: Option<ether::harness::SandboxKind>,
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

async fn up(
    data: &Path,
    http: Option<String>,
    sandbox: Option<Sandbox>,
    referee: Option<Location>,
    bucket: Option<Location>,
    base_url: Option<String>,
) -> Res {
    if let Some(warning) = secure_dir(data)? {
        eprintln!("warning: {warning}");
    }
    let owner_dir = data.join("owner");
    let sandbox = sandbox.map(|s| match s {
        Sandbox::Microsandbox => ether::harness::SandboxKind::Microsandbox,
        Sandbox::Docker => ether::harness::SandboxKind::Docker,
        Sandbox::Host => ether::harness::SandboxKind::Host,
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
            if sandbox.is_none() && ether::harness::msb_state(None).await.is_err() {
                cfg.sandbox = ether::harness::SandboxKind::Docker;
            }
            apply_up_flags(&mut cfg, flags);
            cfg.save(data)?;
            cfg
        }
    };
    for loc in [&cfg.referee, cfg.bucket()] {
        match loc {
            Location::Folder(dir) => fs::create_dir_all(dir)?,
            // A try-out may start with no container. A SAS for one container
            // cannot make it; the node then reports what is missing.
            _ => {
                if let Err(e) = loc.open()?.create_if_missing().await {
                    eprintln!("warning: could not make the container of {loc:?}: {e}");
                }
            }
        }
    }
    let member = if !data.join("member.json").exists() {
        if !owner_dir.join("owner.key").exists() {
            owner(&owner_dir, OwnerCmd::Init)?;
            println!(
                "The owner key is in {}. For a real deployment, keep it on your own computer only.",
                owner_dir.display()
            );
        }
        let (key, trust) = load_owner(&owner_dir)?;
        let id = node_id(data)?;
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "this computer".into());
        let body = CertBody::new(
            &trust.deployment,
            &id.to_string(),
            &host,
            Spaces::All,
            SystemWall.unix(),
        );
        Some(Membership {
            cert: key.certify(&body),
            trust,
        })
    } else {
        None
    };
    match cfg.sandbox {
        ether::harness::SandboxKind::Microsandbox => {
            match ether::harness::msb_state(cfg.msb_home.as_deref()).await {
                Ok(true) => {}
                Ok(false) => {
                    println!("Loading the sandbox image into microsandbox (one time)...");
                    if let Err(e) = ether::harness::load_image_into_msb(
                        &data.join("sandbox-build"),
                        cfg.msb_home.as_deref(),
                    )
                    .await
                    {
                        eprintln!(
                            "This node cannot run sandboxes yet: the sandbox image is missing ({e}). It is built with Docker for now. It serves and leads, and runs no agents."
                        );
                        cfg.slots = 0;
                    }
                }
                Err(e) => {
                    eprintln!(
                        "This node cannot run sandboxes: {e}. It serves and leads, and runs no agents. Run `msb doctor`, or use `--sandbox docker`."
                    );
                    cfg.slots = 0;
                }
            }
        }
        ether::harness::SandboxKind::Docker => match ether::harness::docker_state().await {
            Ok(true) => {}
            Ok(false) => {
                println!("Building the sandbox image (one time)...");
                ether::harness::build_image(&data.join("sandbox-build")).await?;
            }
            Err(e) => {
                // No sandbox, no runs: the node still serves and leads.
                eprintln!(
                    "This node cannot run sandboxes: {e}. It serves and leads, and runs no agents. Start Docker (or Podman with a Docker-compatible socket), then restart the node."
                );
                cfg.slots = 0;
            }
        },
        ether::harness::SandboxKind::Host => eprintln!(
            "warning: runs use no sandbox (--sandbox host). The agent can read and change this computer's files. Use this only for tests."
        ),
    }
    let node = Node::start(data, &cfg, member, SystemWall).await?;
    let name = node.mesh().name().to_string();
    println!("{name}: running at {}", node.app().base_url);
    // Wait for the deployment space, then print a claim link if nobody owns
    // the deployment yet.
    for _ in 0..50 {
        match node.app().deployment().await {
            Ok(Some(_)) => break,
            Ok(None) => {
                let (code, link) = node.app().new_claim(true).await?;
                println!("Claim this deployment: open {link}");
                println!("(code {code}, one time, 10 minutes; `ether claim` makes a new one)");
                break;
            }
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(200)).await,
        }
    }
    stop_signal().await?;
    node.stop().await;
    println!("{name}: stopped, leases released");
    Ok(())
}

fn owner(dir: &Path, cmd: OwnerCmd) -> Res {
    let wall = SystemWall;
    match cmd {
        OwnerCmd::Init => {
            fs::create_dir_all(dir)?;
            let key = OwnerKey::generate();
            let recovery = OwnerKey::generate();
            let trust = TrustRoot {
                deployment: ether_trust::new_deployment_id(),
                owners: vec![key.id(), recovery.id()],
            };
            write_private(&dir.join("owner.key"), &key.to_bytes())?;
            fs::write(dir.join("trust.json"), serde_json::to_vec_pretty(&trust)?)?;
            println!("deployment {}", trust.deployment);
            println!("Save this recovery key now. Ether shows it one time only:");
            println!("{}", Recovery::new(trust, &recovery));
        }
        OwnerCmd::Recover { recovery } => {
            fs::create_dir_all(dir)?;
            write_private(&dir.join("owner.key"), &recovery.key()?.to_bytes())?;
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
            println!(
                "{}",
                key.remove(&trust.deployment, &node.to_string(), wall.unix())
            );
        }
    }
    Ok(())
}

fn release(cmd: ReleaseCmd) -> Res {
    use ether::release::{self as rel, SigningKey};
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
            rel::write_private(&key_path, format!("{seed}\n").as_bytes())?;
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
            let version = version.unwrap_or_else(|| rel::VERSION.to_string());
            let published = published.unwrap_or_else(rel::now_rfc3339);
            let notes_url = notes_url.unwrap_or_else(|| {
                format!("https://github.com/nquandt/ether/releases/tag/v{version}")
            });
            let m = rel::build_manifest(&dir, &version, &published, &notes_url)?;
            let path = dir.join(rel::MANIFEST);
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
            ether::release::Manifest::parse(&bytes)?;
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
                rel::upstream_keys()
            };
            for k in key {
                keys.push(k.parse()?);
            }
            let bytes = fs::read(&manifest)?;
            let sig = fs::read_to_string(sig.unwrap_or_else(|| sig_path(&manifest)))?;
            let signer = rel::verify(&keys, &bytes, &sig)?;
            let m = rel::Manifest::parse(&bytes)?;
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
    let mut keys = ether::release::upstream_keys();
    for k in key {
        keys.push(k.parse()?);
    }
    let sign_key = match sign_key {
        Some(f) => Some(ether::release::SigningKey::from_text(&fs::read_to_string(
            f,
        )?)?),
        None => None,
    };
    let client = reqwest::Client::builder()
        .user_agent(concat!("ether/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let from = from.map(|f| {
        if ether::update::source::is_http(&f) {
            f
        } else {
            std::path::absolute(&f)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or(f)
        }
    });
    let m = ether::update::mirror::mirror(
        &client,
        from.as_deref(),
        &ether::update::source::Upstream::default(),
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

fn load_owner(dir: &Path) -> Res<(OwnerKey, TrustRoot)> {
    let key = OwnerKey::from_bytes(&fs::read(dir.join("owner.key"))?)?;
    let trust: TrustRoot = serde_json::from_slice(&fs::read(dir.join("trust.json"))?)?;
    if !trust.owners.contains(&key.id()) {
        return Err("owner.key is not an owner key of this deployment".into());
    }
    Ok((key, trust))
}

/// Writes a new file that only the current user can read (mode 0600).
fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)?.write_all(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ether::harness::SandboxKind;

    fn saved() -> NodeConfig {
        let mut cfg = NodeConfig::new(
            PathBuf::from("referee"),
            vec!["default".into()],
            NetworkKind::Public,
        );
        cfg.sandbox = SandboxKind::Docker;
        cfg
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
                "sandbox: docker -> host",
                "bucket: referee -> bucket",
                "base_url: (none) -> https://ether.example.com",
            ]
        );
    }

    #[test]
    fn up_flags_left_out_or_equal_keep_the_saved_config() {
        let mut cfg = saved();
        cfg.http = "127.0.0.1:4850".into();
        assert!(apply_up_flags(&mut cfg, UpFlags::default()).is_empty());
        let same = UpFlags {
            http: Some("127.0.0.1:4850".into()),
            sandbox: Some(SandboxKind::Docker),
            referee: Some(Location::Folder(PathBuf::from("referee"))),
            ..UpFlags::default()
        };
        assert!(apply_up_flags(&mut cfg, same).is_empty());
        assert_eq!(cfg.http, "127.0.0.1:4850");
        assert_eq!(cfg.sandbox, SandboxKind::Docker);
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
