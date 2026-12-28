//! The CLI as a client: a person signs in with `ether login` and the client
//! commands (`ether status`, `ether storage`, `ether ticket`) go over the
//! HTTP API with that person's rights, as the web client does.
//!
//! - Sign-in uses device pairing: the CLI asks the node for a pairing
//!   request and shows its code; a signed-in browser approves it; the CLI
//!   picks up the session. The device is "CLI on <host>" in Your devices and
//!   can be signed out from there.
//! - The session token is kept per OS user in `client.json` (Windows
//!   `%APPDATA%\ether`, else `~/.config/ether`), readable by that user only,
//!   never in the node's data folder.
//! - Without a login, a client command falls back to the node's local socket
//!   when the user can read the node's `local.token` (a user-scope install,
//!   or an admin): see [`choose`].
//! - Behind Cloudflare Access, `CF_ACCESS_CLIENT_ID` and
//!   `CF_ACCESS_CLIENT_SECRET` in the environment go along as an Access
//!   service token.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::api::{ApiError, MeInfo, NodesView, PairOutcome, PairStart, PairStatus, VersionInfo};
use crate::storage::{Candidate, CheckReport, MoveState, StorageInfo};

/// The first part of the CLI's user agent: `ether-cli/<version> (<host>)`.
pub const CLI_AGENT: &str = "ether-cli/";
/// The node of a default install on this computer.
pub const DEFAULT_URL: &str = "http://127.0.0.1:4747";
const SESSION_COOKIE: &str = "ether_session";
const PAIR_COOKIE: &str = "ether_pair";
/// How long one wait for the approval lasts (the node allows at most 25 s).
const PAIR_WAIT_SECS: u64 = 25;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// No login for this URL, and no local token to fall back to.
    #[error("not signed in to {0}: run `ether login {0}`")]
    NotSignedIn(String),
    /// The node no longer knows the session.
    #[error(
        "your sign-in to {0} ended (signed out, or not used for 30 days): run `ether login {0}`"
    )]
    SignedOut(String),
    #[error("{message}")]
    Api {
        status: u16,
        code: String,
        message: String,
    },
    #[error("{0}")]
    Other(String),
    #[error(transparent)]
    Http(#[from] reqwest::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

pub type Result<T, E = ClientError> = std::result::Result<T, E>;

// ---- The login file ----

/// One sign-in of the CLI to an Ether.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Login {
    /// The address of the web app and API, without a trailing `/`.
    pub url: String,
    /// The session token (the value of the session cookie).
    pub token: String,
    pub person_id: String,
    pub person: String,
    pub owner: bool,
    /// This device as Your devices shows it: "CLI on <host>".
    pub label: String,
}

/// `client.json`: the logins of this OS user, and the one in use.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ClientFile {
    /// The URL of the login that client commands use without `--url`.
    #[serde(default)]
    pub current: Option<String>,
    #[serde(default)]
    pub logins: Vec<Login>,
}

impl ClientFile {
    /// Where the logins of this OS user live: `%APPDATA%\ether\client.json`
    /// on Windows, `$XDG_CONFIG_HOME/ether/client.json` or
    /// `~/.config/ether/client.json` elsewhere.
    pub fn default_path() -> Option<PathBuf> {
        Some(
            ether_os::folders::config()?
                .join("ether")
                .join("client.json"),
        )
    }

    /// Reads the file; a missing file is no logins.
    pub fn load(path: &Path) -> io::Result<Self> {
        match fs::read(path) {
            Ok(raw) => serde_json::from_slice(&raw).map_err(io::Error::other),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Writes the file so that only this OS user can read it: the folder
    /// 0700 and the file 0600 on Unix; on Windows the folder in the user's
    /// profile is the user's own.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let dir = path
            .parent()
            .ok_or_else(|| io::Error::other("the login file has no folder"))?;
        ether_os::files::make_private_dir(dir)?;
        let bytes = serde_json::to_vec_pretty(self).map_err(io::Error::other)?;
        ether_os::files::replace_private(path, &bytes)
    }

    /// The login for `url`, or the current one.
    pub fn get(&self, url: Option<&str>) -> Option<&Login> {
        let url = match url {
            Some(u) => normalize_url(u),
            None => self.current.clone()?,
        };
        self.logins.iter().find(|l| l.url == url)
    }

    /// Adds or replaces the login for its URL, and makes it current.
    pub fn put(&mut self, login: Login) {
        self.logins.retain(|l| l.url != login.url);
        self.current = Some(login.url.clone());
        self.logins.push(login);
    }

    /// Takes the login for `url` (or the current one) out.
    pub fn remove(&mut self, url: Option<&str>) -> Option<Login> {
        let login = self.get(url)?.clone();
        self.logins.retain(|l| l.url != login.url);
        if self.current.as_deref() == Some(login.url.as_str()) {
            self.current = self.logins.last().map(|l| l.url.clone());
        }
        Some(login)
    }
}

/// `127.0.0.1:4747/` → `http://127.0.0.1:4747`.
pub fn normalize_url(url: &str) -> String {
    let u = url.trim().trim_end_matches('/');
    if u.contains("://") {
        u.to_string()
    } else {
        format!("http://{u}")
    }
}

/// The address of the node of a config: its public address, else its
/// listen address (a wildcard address as the loopback one).
pub fn url_of_config(cfg: &crate::NodeConfig) -> String {
    if let Some(b) = &cfg.base_url {
        return normalize_url(b);
    }
    let http = cfg.http.trim();
    let http = if let Some(port) = http.strip_prefix("0.0.0.0:") {
        format!("127.0.0.1:{port}")
    } else if let Some(port) = http.strip_prefix("[::]:") {
        format!("[::1]:{port}")
    } else {
        http.to_string()
    };
    normalize_url(&http)
}

/// The name of this computer, for the device label.
pub fn host_name() -> String {
    for k in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(h) = std::env::var(k)
            && !h.trim().is_empty()
        {
            return h.trim().to_string();
        }
    }
    if let Ok(h) = fs::read_to_string("/etc/hostname")
        && !h.trim().is_empty()
    {
        return h.trim().to_string();
    }
    String::new()
}

/// The user agent of the CLI on `host`.
pub fn user_agent(host: &str) -> String {
    format!("{CLI_AGENT}{} ({host})", env!("CARGO_PKG_VERSION"))
}

/// A Cloudflare Access service token from `CF_ACCESS_CLIENT_ID` and
/// `CF_ACCESS_CLIENT_SECRET`, when both are set.
pub fn access_from_env() -> Option<(String, String)> {
    let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    Some((env("CF_ACCESS_CLIENT_ID")?, env("CF_ACCESS_CLIENT_SECRET")?))
}

// ---- Which way a client command goes ----

/// Where a client command goes.
#[derive(Debug)]
pub enum Target {
    /// The HTTP API, as the signed-in person.
    Http(Login),
    /// The node's local socket, with the token in its data folder.
    Local(PathBuf),
}

/// Picks the way for a client command:
///
/// 1. `url` given (`--url` or `ETHER_URL`): the login for it, or
///    [`ClientError::NotSignedIn`].
/// 2. `--data` given: the local socket of that data folder.
/// 3. The current login.
/// 4. The local socket of `data`, when this user can read its token.
/// 5. Else [`ClientError::NotSignedIn`].
pub fn choose(
    file: &ClientFile,
    url: Option<&str>,
    data: &Path,
    data_given: bool,
) -> Result<Target> {
    if let Some(u) = url {
        return file
            .get(Some(u))
            .cloned()
            .map(Target::Http)
            .ok_or_else(|| ClientError::NotSignedIn(normalize_url(u)));
    }
    if data_given {
        return Ok(Target::Local(data.to_path_buf()));
    }
    if let Some(l) = file.get(None) {
        return Ok(Target::Http(l.clone()));
    }
    if fs::read(data.join("local.token")).is_ok() {
        return Ok(Target::Local(data.to_path_buf()));
    }
    Err(ClientError::NotSignedIn(DEFAULT_URL.into()))
}

// ---- The HTTP API ----

/// A client of one node's API.
pub struct Api {
    http: reqwest::Client,
    pub base: String,
    token: Option<String>,
    access: Option<(String, String)>,
}

impl Api {
    /// A client for `base` that says it runs on `host`, with a session
    /// token or none.
    pub fn new(base: &str, host: &str, token: Option<String>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(user_agent(host))
            // A redirect is a sign-in page in front of the node (Cloudflare
            // Access, say): report it, do not follow it.
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Api {
            http,
            base: normalize_url(base),
            token,
            access: None,
        })
    }

    /// The client of a login.
    pub fn of(login: &Login, host: &str) -> Result<Self> {
        Api::new(&login.url, host, Some(login.token.clone()))
    }

    /// Sends a Cloudflare Access service token with every request.
    pub fn with_access(mut self, access: Option<(String, String)>) -> Self {
        self.access = access;
        self
    }

    /// A client for the files outside the API, with no session: they are
    /// public.
    pub(crate) fn files_client(&self) -> Result<reqwest::Client> {
        let mut h = reqwest::header::HeaderMap::new();
        if let Some((id, secret)) = &self.access {
            for (k, v) in [
                ("cf-access-client-id", id),
                ("cf-access-client-secret", secret),
            ] {
                let v = v.parse().map_err(|_| {
                    ClientError::Other(format!("{k} has a character that a header cannot have"))
                })?;
                h.insert(k, v);
            }
        }
        Ok(reqwest::Client::builder()
            .user_agent(user_agent(&host_name()))
            .default_headers(h)
            .redirect(reqwest::redirect::Policy::none())
            .build()?)
    }

    async fn raw<B: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
        cookie: Option<String>,
    ) -> Result<reqwest::Response> {
        let mut req = self.request(method, path, cookie);
        if let Some(b) = body {
            req = req.json(b);
        }
        self.checked(req).await
    }

    /// A request with the sign-in of this client.
    pub(crate) fn request(
        &self,
        method: Method,
        path: &str,
        cookie: Option<String>,
    ) -> reqwest::RequestBuilder {
        let mut req = self
            .http
            .request(method, format!("{}/api/v1{path}", self.base));
        let mut cookies: Vec<String> = cookie.into_iter().collect();
        if let Some(t) = &self.token {
            cookies.push(format!("{SESSION_COOKIE}={t}"));
        }
        if !cookies.is_empty() {
            req = req.header(reqwest::header::COOKIE, cookies.join("; "));
        }
        if let Some((id, secret)) = &self.access {
            req = req
                .header("CF-Access-Client-Id", id)
                .header("CF-Access-Client-Secret", secret);
        }
        req
    }

    /// Sends a request, and makes an error of an answer that is none.
    pub(crate) async fn checked(&self, req: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let resp = req.send().await?;
        let status = resp.status();
        if status.is_redirection() {
            return Err(ClientError::Other(format!(
                "{} sends the request to a sign-in page ({status}). Behind Cloudflare Access, set CF_ACCESS_CLIENT_ID and CF_ACCESS_CLIENT_SECRET",
                self.base
            )));
        }
        if status == StatusCode::UNAUTHORIZED && self.token.is_some() {
            return Err(ClientError::SignedOut(self.base.clone()));
        }
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(match serde_json::from_str::<ApiError>(&text) {
                Ok(e) => ClientError::Api {
                    status: status.as_u16(),
                    code: e.code,
                    message: e.message,
                },
                Err(_) => ClientError::Api {
                    status: status.as_u16(),
                    code: String::new(),
                    message: format!("{} answered {status}", self.base),
                },
            });
        }
        Ok(resp)
    }

    pub(crate) async fn json<T: DeserializeOwned, B: Serialize>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<T> {
        let resp = self.raw(method, path, body, None).await?;
        let text = resp.text().await?;
        serde_json::from_str(&text).map_err(|e| {
            ClientError::Other(format!(
                "{} did not answer as an Ether node: {e}",
                self.base
            ))
        })
    }

    pub(crate) async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.json::<T, ()>(Method::GET, path, None).await
    }

    pub async fn me(&self) -> Result<MeInfo> {
        self.get("/me").await
    }

    pub async fn version(&self) -> Result<VersionInfo> {
        self.get("/version").await
    }

    pub async fn nodes(&self) -> Result<NodesView> {
        self.get("/nodes").await
    }

    pub async fn certificates(&self) -> Result<crate::certs::CertsView> {
        self.get("/certificates").await
    }

    pub async fn renew_certificate(&self, cert: ether_mesh::Cert) -> Result<()> {
        let body = crate::certs::Renewal { cert };
        self.json::<crate::certs::CertsView, _>(Method::POST, "/certificates", Some(&body))
            .await
            .map(|_| ())
    }

    pub async fn storage_show(&self) -> Result<StorageInfo> {
        self.get("/deployment/storage").await
    }

    pub async fn storage_test(&self, c: &Candidate) -> Result<CheckReport> {
        self.json(Method::POST, "/deployment/storage/test", Some(c))
            .await
    }

    pub async fn storage_move(&self, c: &Candidate) -> Result<MoveState> {
        self.json(Method::POST, "/deployment/storage/move", Some(c))
            .await
    }

    /// Publishes the issuer key of a new node. Returns the node ID.
    pub async fn storage_trust_key(&self, key: &str) -> Result<String> {
        let v: serde_json::Value = self
            .json(
                Method::POST,
                "/deployment/storage/issuer-keys",
                Some(&serde_json::json!({ "key": key })),
            )
            .await?;
        Ok(v["node"].as_str().unwrap_or_default().to_string())
    }

    /// Ends this session on the node: the device leaves Your devices.
    pub async fn sign_out(&self) -> Result<()> {
        self.raw::<()>(Method::POST, "/sign-out", None, None)
            .await?;
        Ok(())
    }

    /// Asks the node for a pairing request: the CLI shows its code, and a
    /// signed-in browser approves it.
    pub async fn start_pairing(&self) -> Result<Pairing> {
        let resp = self.raw::<()>(Method::POST, "/pair", None, None).await?;
        let cookie = set_cookie(&resp, PAIR_COOKIE)
            .ok_or_else(|| ClientError::Other("the node set no pairing cookie".into()))?;
        let start: PairStart = resp.json().await?;
        Ok(Pairing { start, cookie })
    }
}

/// The value of the cookie `name` that a response sets.
fn set_cookie(resp: &reqwest::Response, name: &str) -> Option<String> {
    resp.headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .filter_map(|h| h.split(';').next()?.split_once('='))
        .find(|(k, v)| k.trim() == name && !v.is_empty())
        .map(|(_, v)| v.trim().to_string())
}

/// A pairing request of the CLI that waits for a signed-in browser.
pub struct Pairing {
    pub start: PairStart,
    /// The request cookie, `<id>.<secret>`: only this CLI can pick up the
    /// session.
    cookie: String,
}

impl Pairing {
    /// The link that opens the request on a signed-in device: the one with
    /// the deployment's public base URL when the node has one (a browser
    /// has its session there, not at the node's local address), else the
    /// address `base` that this CLI reached the node at.
    pub fn link(&self, base: &str) -> String {
        match &self.start.link {
            Some(link) => link.clone(),
            None => format!("{}/pair/{}", normalize_url(base), self.start.id),
        }
    }

    /// Waits until someone answers. An approval gives the login of the
    /// approver; a denial or the end of the request is an error.
    pub async fn wait(&self, api: &Api) -> Result<Login> {
        let cookie = format!("{PAIR_COOKIE}={}", self.cookie);
        loop {
            let resp = api
                .raw::<()>(
                    Method::POST,
                    &format!("/pair/status?wait={PAIR_WAIT_SECS}"),
                    None,
                    Some(cookie.clone()),
                )
                .await?;
            let token = set_cookie(&resp, SESSION_COOKIE);
            let st: PairStatus = resp.json().await?;
            match st.outcome {
                PairOutcome::Pending => continue,
                PairOutcome::SignedIn => {
                    let token = token.ok_or_else(|| {
                        ClientError::Other("the node signed in but sent no session".into())
                    })?;
                    let p = st.person.ok_or_else(|| {
                        ClientError::Other("the node signed in but named no person".into())
                    })?;
                    return Ok(Login {
                        url: api.base.clone(),
                        token,
                        person_id: p.id,
                        person: p.name,
                        owner: p.owner,
                        label: self.start.label.clone(),
                    });
                }
                PairOutcome::Denied => {
                    return Err(ClientError::Other("the sign-in was denied".into()));
                }
                PairOutcome::Expired => {
                    return Err(ClientError::Other(
                        "the sign-in request expired: run `ether login` again".into(),
                    ));
                }
            }
        }
    }

    /// Stops waiting: the request goes.
    pub async fn cancel(&self, api: &Api) -> Result<()> {
        api.raw::<()>(
            Method::DELETE,
            "/pair",
            None,
            Some(format!("{PAIR_COOKIE}={}", self.cookie)),
        )
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login(url: &str, who: &str) -> Login {
        Login {
            url: url.into(),
            token: "t".into(),
            person_id: format!("person-{who}"),
            person: who.into(),
            owner: false,
            label: "CLI on box".into(),
        }
    }

    #[test]
    fn urls_are_normalized() {
        assert_eq!(normalize_url("127.0.0.1:4747/"), "http://127.0.0.1:4747");
        assert_eq!(
            normalize_url(" https://ether.example.com/ "),
            "https://ether.example.com"
        );
    }

    #[test]
    fn the_url_of_a_config_prefers_the_public_address() {
        let mut cfg = crate::NodeConfig::new(
            PathBuf::from("referee"),
            vec!["default".into()],
            crate::NetworkKind::Public,
        );
        assert_eq!(url_of_config(&cfg), "http://127.0.0.1:4747");
        cfg.http = "0.0.0.0:4850".into();
        assert_eq!(url_of_config(&cfg), "http://127.0.0.1:4850");
        cfg.base_url = Some("https://ether.example.com/".into());
        assert_eq!(url_of_config(&cfg), "https://ether.example.com");
    }

    #[test]
    fn logins_are_kept_per_url_with_one_current() {
        let mut f = ClientFile::default();
        f.put(login("http://a", "Ana"));
        f.put(login("http://b", "Ben"));
        assert_eq!(f.get(None).unwrap().person, "Ben");
        assert_eq!(f.get(Some("http://a/")).unwrap().person, "Ana");
        f.put(login("http://a", "Ana 2"));
        assert_eq!(f.logins.len(), 2);
        assert_eq!(f.get(None).unwrap().person, "Ana 2");
        assert_eq!(f.remove(None).unwrap().person, "Ana 2");
        assert_eq!(f.current.as_deref(), Some("http://b"));
        assert!(f.remove(Some("http://a")).is_none());
    }

    #[test]
    fn the_way_of_a_client_command() {
        let tmp = tempfile::TempDir::new().unwrap();
        let data = tmp.path().join("data");
        fs::create_dir_all(&data).unwrap();
        let mut f = ClientFile::default();
        // No login, no readable token: sign in first.
        assert!(matches!(
            choose(&f, None, &data, false),
            Err(ClientError::NotSignedIn(_))
        ));
        // A readable token: the local socket.
        fs::write(data.join("local.token"), "x").unwrap();
        assert!(matches!(
            choose(&f, None, &data, false),
            Ok(Target::Local(_))
        ));
        // A login wins over the token, unless --data names the folder.
        f.put(login("http://a", "Ana"));
        assert!(matches!(
            choose(&f, None, &data, false),
            Ok(Target::Http(_))
        ));
        assert!(matches!(
            choose(&f, None, &data, true),
            Ok(Target::Local(_))
        ));
        // --url needs a login for that URL.
        assert!(matches!(
            choose(&f, Some("http://a"), &data, true),
            Ok(Target::Http(_))
        ));
        assert!(matches!(
            choose(&f, Some("http://other"), &data, false),
            Err(ClientError::NotSignedIn(u)) if u == "http://other"
        ));
    }
}
