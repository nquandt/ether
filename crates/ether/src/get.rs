//! `/get`: Ether for the computers of its people, from their own Ether.
//!
//! - `/get/install.sh` and `/get/install.ps1`: the install commands. They
//!   get the archive of the computer, check its SHA-256, and let the new
//!   `ether` put itself in place ([`ether_install::client_update`]).
//! - `/get/v<version>/<file>`: the release of this node's own version, in the
//!   layout of a mirror ([`ether_install::update::mirror`]): the manifest, its
//!   signature and the archives.
//!
//! No sign-in: a release is public, and a computer that installs has no
//! session yet. The node gets a file from its update source at the first
//! request, checks it like an update, and keeps it. It serves no other
//! version, so nobody can fill its disk.
//!
//! `ether update` checks the signature again with the keys in the program
//! itself. So it needs no trust in this node. The first install has no
//! program yet: it trusts the address.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{Path, Request, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, HOST, X_CONTENT_TYPE_OPTIONS};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio::sync::Mutex;
use tower_http::services::ServeFile;

use crate::app::App;
use ether_core::facts::Core;
use ether_install::update::{source, stage};
use ether_operations::updates::UpdateSettings;
use ether_release::{Artifact, Manifest};

/// After a failure the node does not ask its source again for this time.
const REST: Duration = Duration::from_secs(30);

/// The release of this version on this node.
#[derive(Default)]
pub struct Shelf {
    state: Mutex<Held>,
}

#[derive(Default)]
struct Held {
    offer: Option<source::Offer>,
    failed: Option<(Instant, String)>,
}

pub fn routes() -> axum::Router<Arc<App>> {
    use axum::routing::get;
    let all = axum::Router::new()
        .route("/install.sh", get(install_sh))
        .route("/install.ps1", get(install_ps1))
        .route("/{version}/{file}", get(file))
        // Not the page of the web app.
        .fallback(nothing);
    axum::Router::new().nest("/get", all)
}

async fn nothing() -> StatusCode {
    StatusCode::NOT_FOUND
}

/// What people see. The reason is in the log: it can name an address inside
/// the company.
const NOT_NOW: &str = "This Ether cannot get its own release now. Its log says why. Try again later, or use https://github.com/nquandt/ether/releases";

fn folder(app: &Core) -> PathBuf {
    app.data_dir.join("get").join(format!("v{}", app.version))
}

impl Shelf {
    /// The release of this version, checked.
    async fn offer(&self, app: &App) -> Result<source::Offer, String> {
        let mut s = self.state.lock().await;
        if let Some(o) = &s.offer {
            return Ok(o.clone());
        }
        rest(&s)?;
        let settings = app.updater.settings(app).await.map_err(|e| e.to_string());
        let got = match settings {
            Ok(settings) => self::offer(app, &settings).await,
            Err(e) => Err(e),
        };
        note(&mut s, &got);
        s.offer = got.as_ref().ok().cloned();
        got
    }

    /// The archive `a` on this disk. One download at a time.
    async fn archive(
        &self,
        app: &App,
        offer: &source::Offer,
        a: &Artifact,
    ) -> Result<PathBuf, String> {
        let path = folder(app).join(name(app, a));
        if path.is_file() {
            return Ok(path);
        }
        let mut s = self.state.lock().await;
        if path.is_file() {
            return Ok(path);
        }
        rest(&s)?;
        let got = async {
            // Only this version stays.
            let all = app.data_dir.join("get");
            for e in std::fs::read_dir(&all).into_iter().flatten().flatten() {
                if e.path() != folder(app) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
            std::fs::create_dir_all(folder(app)).map_err(|e| e.to_string())?;
            let client = app.updater.client();
            stage::download(client, &offer.locate(&a.url), &path, a).await
        }
        .await;
        note(&mut s, &got);
        got.map(|()| path)
    }
}

fn rest(s: &Held) -> Result<(), String> {
    match &s.failed {
        Some((at, why)) if at.elapsed() < REST => Err(why.clone()),
        _ => Ok(()),
    }
}

fn note<T>(s: &mut Held, got: &Result<T, String>) {
    s.failed = got.as_ref().err().map(|why| {
        eprintln!("get: {why}");
        (Instant::now(), why.clone())
    });
}

/// The name that every client uses, whatever the manifest calls the file.
fn name(app: &Core, a: &Artifact) -> String {
    ether_release::archive_name(app.version, &a.target)
}

async fn offer(app: &App, settings: &UpdateSettings) -> Result<source::Offer, String> {
    let client = app.updater.client();
    let from = source::version_folder(&settings.source, &app.updater.upstream, app.version);
    let mut o = source::offer(client, &settings.trusted_keys(), &from).await?;
    if o.manifest.version != app.version {
        return Err(format!(
            "the manifest in {from} is for version {}",
            o.manifest.version
        ));
    }
    // A mirror with a key of its own keeps the first signature. The programs
    // of the people know only that one.
    let upstream = ether_release::upstream_keys();
    if ether_release::verified(&upstream, &o.raw, &o.sig).is_err() {
        let get = async |name: &str| {
            source::fetch(client, &source::join(&from, &format!("{name}.upstream"))).await
        };
        if let (Ok(raw), Ok(sig)) = (
            get(ether_release::MANIFEST).await,
            get(ether_release::SIGNATURE).await,
        ) && let Ok(sig) = String::from_utf8(sig)
            && let Ok(first) = ether_release::verified(&upstream, &raw, &sig)
            && same_files(&first, &o.manifest)
        {
            (o.raw, o.sig) = (raw, sig);
        }
    }
    Ok(o)
}

/// The two manifests name the same archives.
fn same_files(a: &Manifest, b: &Manifest) -> bool {
    a.version == b.version
        && a.artifacts.iter().all(|x| {
            b.artifact(&x.target)
                .is_some_and(|y| x.sha256 == y.sha256 && x.size == y.size)
        })
}

fn not_now() -> Response {
    (StatusCode::BAD_GATEWAY, NOT_NOW).into_response()
}

async fn file(
    State(app): State<Arc<App>>,
    Path((version, file)): Path<(String, String)>,
    req: Request,
) -> Response {
    if version.strip_prefix('v') != Some(app.version) {
        return nothing().await.into_response();
    }
    let known = [ether_release::MANIFEST, ether_release::SIGNATURE].contains(&file.as_str())
        || ether_release::TARGETS
            .iter()
            .any(|t| ether_release::archive_name(app.version, t) == file);
    if !known {
        return nothing().await.into_response();
    }
    let Ok(offer) = app.shelf.offer(&app).await else {
        return not_now();
    };
    let text = |kind: &'static str, body: Vec<u8>| {
        let head = [(CONTENT_TYPE, kind), (CACHE_CONTROL, "no-store")];
        (head, body).into_response()
    };
    if file == ether_release::MANIFEST {
        return text("application/json", offer.raw);
    }
    if file == ether_release::SIGNATURE {
        return text("text/plain; charset=utf-8", offer.sig.into_bytes());
    }
    let mut all = offer.manifest.artifacts.iter();
    let Some(a) = all.find(|a| name(&app, a) == file) else {
        return nothing().await.into_response();
    };
    match app.shelf.archive(&app, &offer, a).await {
        Ok(path) => match ServeFile::new(path).try_call(req).await {
            Ok(r) => ([(X_CONTENT_TYPE_OPTIONS, "nosniff")], r).into_response(),
            Err(_) => not_now(),
        },
        Err(_) => not_now(),
    }
}

/// The address that the computer reached, for the script. None if it has a
/// character that a script must not have.
fn address(app: &Core, h: &HeaderMap) -> Option<String> {
    let base = if app.base_url_set {
        app.base_url.trim_end_matches('/').to_string()
    } else {
        let https = h
            .get("x-forwarded-proto")
            .is_some_and(|v| v.as_bytes() == b"https");
        let host = h.get(HOST)?.to_str().ok()?;
        format!("{}://{host}", if https { "https" } else { "http" })
    };
    let good = |c: char| c.is_ascii_alphanumeric() || ".:/-_[]".contains(c);
    base.chars().all(good).then_some(base)
}

/// The lines `<target> <sha256>` of the archives.
fn sums(app: &Core, m: &Manifest, line: impl Fn(&str, &str) -> String) -> String {
    let known = m
        .artifacts
        .iter()
        .filter(|a| ether_release::TARGETS.contains(&a.target.as_str()));
    known
        .map(|a| line(&name(app, a), &a.sha256.to_ascii_lowercase()))
        .collect()
}

/// A script is an answer with 200 also when it can only say no: `curl -f`
/// would hide the text.
fn script(text: String) -> Response {
    let head = [
        (CONTENT_TYPE, "text/plain; charset=utf-8"),
        (CACHE_CONTROL, "no-store"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
    ];
    (head, text).into_response()
}

async fn install_sh(State(app): State<Arc<App>>, h: HeaderMap) -> Response {
    let (Some(base), Ok(o)) = (address(&app, &h), app.shelf.offer(&app).await) else {
        return script(format!("echo '{NOT_NOW}' >&2\nexit 1\n"));
    };
    let sums = sums(&app, &o.manifest, |n, s| format!("    {n}) sum={s} ;;\n"));
    script(
        include_str!("get/install.sh")
            .replace("@BASE@", &base)
            .replace("@VERSION@", app.version)
            .replace("    @SUMS@\n", &sums),
    )
}

async fn install_ps1(State(app): State<Arc<App>>, h: HeaderMap) -> Response {
    let (Some(base), Ok(o)) = (address(&app, &h), app.shelf.offer(&app).await) else {
        return script(format!("Write-Error '{NOT_NOW}'\n"));
    };
    let sums = sums(&app, &o.manifest, |n, s| format!("        '{n}' = '{s}'\n"));
    script(
        include_str!("get/install.ps1")
            .replace("\r\n", "\n")
            .replace("@BASE@", &base)
            .replace("@VERSION@", app.version)
            .replace("        @SUMS@\n", &sums),
    )
}
