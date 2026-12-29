//! The doctor's side of the check of the public address: it asks `GET /reach`
//! at the address (the node's side is in the crate `ether`, `reach.rs`) and
//! says what it found. It reads the deployment's ID from the data folder, so
//! no node has to run on this computer.

use std::net::IpAddr;
use std::ops::Not;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::{StatusCode, Url};

use ether_data::util::{random_hex, sha256_hex};

/// How long the doctor waits for one answer. Longer than the node keeps
/// the stream open, so a proxy
/// that keeps the stream back is seen as that and not as "no answer".
const WAIT: Duration = Duration::from_secs(20);
/// The answer of a node of `deployment` to the caller's random value.
pub fn answer(deployment: &str, nonce: &str) -> String {
    sha256_hex(&format!("ether-reach/1:{deployment}:{nonce}"))
}

/// What the doctor found at the public address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    /// This Ether answers, and events come at once.
    Good,
    /// `base_url` is not an address of a web page.
    BadUrl,
    /// The name is not in DNS.
    NoName(String),
    /// A certificate that this computer does not trust, or no TLS at all.
    Tls(String),
    /// Nothing answers there.
    NoAnswer(String),
    /// A redirect: most often a sign-in page in front of Ether. The doctor
    /// has no session there, so it cannot look behind it.
    InFront(String),
    /// An HTTP server that is not an Ether, or one that this Ether's proxy
    /// does not reach.
    NotEther(u16),
    /// An Ether of an earlier version, without this check.
    Older(String),
    /// An Ether of another deployment.
    Other,
    /// The answer is right, but a proxy keeps the event stream back.
    Buffered,
}

impl Reach {
    /// For the line of the report.
    pub fn say(&self) -> String {
        match self {
            Reach::Good => "works from this computer".into(),
            Reach::BadUrl => "not a web address".into(),
            Reach::NoName(host) => format!("{host} is not in DNS"),
            Reach::Tls(_) => "the TLS certificate is not good".into(),
            Reach::NoAnswer(_) => "no answer".into(),
            Reach::InFront(host) => {
                format!("{host} asks for a sign-in first, so the rest is not checked")
            }
            Reach::NotEther(status) => format!("something else answers (HTTP {status})"),
            Reach::Older(v) => format!("Ether {v} answers; it is too old for the full check"),
            Reach::Other => "another Ether answers".into(),
            Reach::Buffered => "works, but events come late".into(),
        }
    }

    /// What is wrong at `url` and how to correct it, if something is.
    pub fn advice(&self, url: &str) -> Option<String> {
        let wrong = match self {
            Reach::Good | Reach::InFront(_) | Reach::Older(_) => return None,
            Reach::BadUrl => "it is not a web address. Give it as https://ether.example.com: ether install --base-url <address>".into(),
            Reach::NoName(host) => format!(
                "{host} is not in DNS. Make the DNS record at your DNS or tunnel provider. If you made it just now, wait some minutes"
            ),
            Reach::Tls(why) => format!(
                "the TLS certificate is not good: {why}. Browsers show a warning in place of Ether. Correct the certificate of the proxy or tunnel"
            ),
            Reach::NoAnswer(why) => format!(
                "nothing answers there: {why}. Check that the proxy or tunnel runs and that a firewall lets it through"
            ),
            Reach::NotEther(status) => format!(
                "something answers with HTTP {status}, but not Ether. Check that the node runs and that the proxy or tunnel sends every path to the address of the node (`http` in config.json)"
            ),
            Reach::Other => "an Ether of another deployment answers. Send the proxy or tunnel to this node, or correct the address: ether install --base-url <address>".into(),
            Reach::Buffered => "the proxy keeps the event stream back, so pages show changes late. Turn off response buffering for it (nginx: proxy_buffering off)".into(),
        };
        Some(format!("the public address {url}: {wrong}"))
    }
}

/// Whether only this computer can open `url`.
pub fn only_here(url: &str) -> bool {
    Url::parse(url).is_ok_and(|u| {
        let host = bare_host(&u);
        host == "localhost"
            || host.ends_with(".localhost")
            || host.parse::<IpAddr>().is_ok_and(|a| a.is_loopback())
    })
}

/// The host of `url`, an IPv6 address without its brackets.
fn bare_host(url: &Url) -> &str {
    let host = url.host_str().unwrap_or_default();
    host.trim_start_matches('[').trim_end_matches(']')
}

/// Checks the public address `base` of the deployment with the ID
/// `deployment`.
pub async fn check(base: &str, deployment: &str) -> Reach {
    let Some(url) = Url::parse(base).ok().filter(|u| {
        matches!(u.scheme(), "http" | "https") && u.host_str().is_some_and(|h| !h.is_empty())
    }) else {
        return Reach::BadUrl;
    };
    let port = url.port_or_known_default().unwrap_or(443);
    let name = bare_host(&url);
    if name.parse::<IpAddr>().is_err()
        && tokio::net::lookup_host((name, port))
            .await
            .is_ok_and(|mut a| a.next().is_some())
            .not()
    {
        return Reach::NoName(name.into());
    }
    let http = reqwest::Client::builder()
        .user_agent("ether-doctor")
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(WAIT)
        .build()
        .expect("the HTTP client builds");
    let nonce = random_hex(16);
    let at = |path: &str| format!("{}/api/v1/{path}", base.trim_end_matches('/'));
    let resp = match http.get(at(&format!("reach?nonce={nonce}"))).send().await {
        Ok(r) => r,
        Err(e) => return no_answer(&e),
    };
    let status = resp.status();
    if status.is_redirection() {
        return in_front(&url, &resp);
    }
    let kind = resp.headers().get("content-type");
    let events = kind.is_some_and(|t| t.as_bytes().starts_with(b"text/event-stream"));
    if !status.is_success() || !events {
        return older(&http, &at("version"), status).await;
    }
    read(resp, &answer(deployment, &nonce)).await
}

/// Reads the stream up to its first event. A proxy that keeps the answer back
/// gives the first event only with the end.
async fn read(resp: reqwest::Response, want: &str) -> Reach {
    let mut text = String::new();
    let mut body = resp.bytes_stream();
    while let Some(part) = body.next().await {
        let Ok(part) = part else { break };
        text.push_str(&String::from_utf8_lossy(&part));
        if text.len() > 4096 {
            return Reach::NotEther(200);
        }
        if !text.contains("\n\n") {
            continue;
        }
        return match text.contains(want) {
            false => Reach::Other,
            true if text.contains("event: end") => Reach::Buffered,
            true => Reach::Good,
        };
    }
    // The head came and no event: the proxy holds the events, or cut them.
    Reach::Buffered
}

fn in_front(url: &Url, resp: &reqwest::Response) -> Reach {
    let to = resp.headers().get("location").and_then(|l| l.to_str().ok());
    let to = to.and_then(|l| url.join(l).ok());
    let host = to.and_then(|u| u.host_str().map(String::from));
    Reach::InFront(host.unwrap_or_else(|| "a proxy".into()))
}

/// Not the stream: an Ether of an earlier version, or something else.
async fn older(http: &reqwest::Client, url: &str, status: StatusCode) -> Reach {
    let version = async {
        let v: serde_json::Value = http.get(url).send().await.ok()?.json().await.ok()?;
        v.get("node")?;
        Some(v["version"].as_str()?.chars().take(40).collect())
    };
    match version.await {
        Some(v) => Reach::Older(v),
        None => Reach::NotEther(status.as_u16()),
    }
}

fn no_answer(e: &reqwest::Error) -> Reach {
    // The cause is the innermost error: "invalid peer certificate: Expired".
    let mut why = e.to_string();
    let mut tls = false;
    let mut next = std::error::Error::source(e);
    while let Some(c) = next {
        why = c.to_string();
        // "corrupt message": the answer is plain HTTP.
        tls |= ["certificate", "corrupt message", "TLS", "tls"]
            .iter()
            .any(|w| why.contains(w));
        // An `io::Error` holds the error of TLS and does not give it as its
        // source.
        next = c.source();
    }
    let why: String = why.chars().filter(|c| !c.is_control()).take(200).collect();
    if tls {
        Reach::Tls(why)
    } else if e.is_timeout() {
        Reach::NoAnswer("no answer in time".into())
    } else {
        Reach::NoAnswer(why)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_needs_the_deployment_and_the_nonce() {
        let a = answer("dep-1", "n1");
        assert_ne!(a, answer("dep-2", "n1"));
        assert_ne!(a, answer("dep-1", "n2"));
        assert!(!a.contains("dep-1"));
    }

    #[test]
    fn an_address_of_this_computer_is_not_public() {
        for u in [
            "http://localhost:4747",
            "http://127.0.0.1:4747",
            "http://[::1]:4747",
        ] {
            assert!(only_here(u), "{u}");
        }
        for u in [
            "https://ether.example.com",
            "http://192.168.1.4:4747",
            "http://localhost.example.com",
            "nothing",
        ] {
            assert!(!only_here(u), "{u}");
        }
    }

    #[test]
    fn a_good_address_and_a_sign_in_page_need_no_correction() {
        for r in [
            Reach::Good,
            Reach::InFront("login.example.com".into()),
            Reach::Older("0.1.21".into()),
        ] {
            assert_eq!(r.advice("https://e.example"), None);
        }
        let a = Reach::NoName("e.example".into()).advice("https://e.example");
        assert!(a.unwrap().contains("e.example is not in DNS"));
    }
}
