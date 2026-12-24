//! The state of a company's Ether, for its owners: the services (the web
//! app, the gateway), the sandboxes, the store and the problems, in those
//! words (`GET /system`, Settings, "System").
//!
//! A deployment with Microsoft Entra sign-in ([`App::company`]) has no Nodes
//! page: its nodes are the services that the company deployed. Nothing here
//! is stored or measured for this view alone: the services are the mesh's
//! peers with their update records, and the sandbox numbers are in the
//! capacity that each gateway writes every 10 s for dispatch.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::app::App;
use crate::config::Roles;
use crate::model::DEPLOYMENT;
use crate::sandbox::Capacity;
use crate::update::NodeUpdate;

/// The certificate of a service shows as a problem this long before its end.
const CERT_WARN_MS: u64 = 30 * 86_400_000;

/// What a service of the deployment does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ServiceKind {
    /// Serves the web app and the API.
    Web,
    /// Runs the agents.
    Gateway,
    /// One service that does both.
    WebAndGateway,
}

impl From<Roles> for ServiceKind {
    fn from(r: Roles) -> Self {
        match (r.control, r.gateway) {
            (true, true) => ServiceKind::WebAndGateway,
            (false, true) => ServiceKind::Gateway,
            _ => ServiceKind::Web,
        }
    }
}

/// One service of the deployment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SystemService {
    pub name: String,
    /// None for a service that has not said it yet (it just started, or it
    /// runs an older version).
    pub kind: Option<ServiceKind>,
    pub version: Option<String>,
    /// Whether it answers now.
    pub online: bool,
    /// When its certificate ends, in ms. None for a service that has not
    /// said it yet.
    pub cert_expires: Option<u64>,
}

/// The sandboxes of every gateway that is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SandboxCounts {
    /// With a run, or warm for the next message.
    pub running: u32,
    pub suspended: u32,
    /// How many runs can work at the same time.
    pub limit: u32,
}

/// The store, as the service that answers sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SystemStore {
    /// `folder`, `azure` or `s3`.
    pub kind: String,
    /// Every change of this service is saved.
    pub in_sync: bool,
    /// The last save with no error (ms).
    pub last_save: Option<u64>,
    /// Ether encrypts what it saves ([`crate::store_key`]).
    pub encrypted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
pub struct SystemView {
    pub services: Vec<SystemService>,
    /// None while no gateway with sandboxes is on.
    pub sandboxes: Option<SandboxCounts>,
    pub store: SystemStore,
    /// What needs an owner now, in words. Empty: all is well.
    pub problems: Vec<String>,
}

/// The state now. A service that is off holds the answer for
/// [`crate::node::PEER_PING_LIMIT`].
pub async fn view(app: &App) -> SystemView {
    let mesh = app.spaces.mesh();
    let mut problems = Vec::new();
    let reports: Vec<NodeUpdate> = match app.spaces.list(DEPLOYMENT, None).await {
        Ok(l) => l,
        Err(_) => {
            problems.push("The shared data does not answer now.".to_string());
            Vec::new()
        }
    };
    let mut services = vec![SystemService {
        name: app.node_name.clone(),
        kind: Some(app.roles.into()),
        version: Some(app.version.to_string()),
        online: true,
        cert_expires: Some(mesh.cert().expires * 1000),
    }];
    for (p, r) in mesh.ping_peers(crate::node::PEER_PING_LIMIT).await {
        let id = p.id.to_string();
        let report = reports.iter().find(|x| x.id == id);
        services.push(SystemService {
            name: p.name,
            kind: report.and_then(|x| x.service),
            version: report.map(|x| x.version.clone()),
            online: r.is_ok(),
            cert_expires: report.and_then(|x| x.cert_expires),
        });
    }
    services.sort_by_key(|s| match s.kind {
        Some(ServiceKind::Web) => 0,
        Some(ServiceKind::WebAndGateway) => 1,
        Some(ServiceKind::Gateway) => 2,
        None => 3,
    });
    let now = crate::app::now_ms();
    let gateways: Vec<Capacity> = crate::node::capacity_now(app)
        .into_iter()
        .chain(app.board.live(now).into_iter().map(|(_, c)| c))
        .collect();
    let sandboxes = counts(&gateways);
    let health = app.spaces.health();
    problems.extend(service_problems(&services, sandboxes.is_some()));
    if let Some(e) = &health.error {
        problems.push(format!("The last save to the store failed: {e}"));
    }
    problems.extend(cert_problems(&services, app.now()));
    SystemView {
        services,
        sandboxes,
        store: SystemStore {
            kind: app.storage.locations().1.kind().into(),
            in_sync: app.spaces.unshipped().await == 0,
            last_save: health.last_ok,
            encrypted: app.spaces.sealing_on(),
        },
        problems,
    }
}

/// The sandboxes of the gateways that are on, none with no gateway.
fn counts(gateways: &[Capacity]) -> Option<SandboxCounts> {
    let sum = |f: fn(&Capacity) -> u32| gateways.iter().map(f).sum();
    (!gateways.is_empty()).then(|| SandboxCounts {
        running: sum(|c| c.slots.saturating_sub(c.free) + c.idle),
        suspended: sum(|c| c.suspended),
        limit: sum(|c| c.slots),
    })
}

fn service_problems(services: &[SystemService], sandboxes: bool) -> Vec<String> {
    let mut out: Vec<String> = services
        .iter()
        .filter(|s| !s.online)
        .map(|s| format!("{} does not answer.", s.name))
        .collect();
    if !sandboxes {
        out.push("No gateway offers sandboxes now, so agents cannot work.".into());
    }
    let mut versions: Vec<&str> = services
        .iter()
        .filter(|s| s.online)
        .filter_map(|s| s.version.as_deref())
        .collect();
    versions.sort_unstable();
    versions.dedup();
    if versions.len() > 1 {
        out.push(format!(
            "The services run different versions ({}). Deploy the same version to each.",
            versions.join(", ")
        ));
    }
    out
}

/// The certificate of each service that ends soon.
fn cert_problems(services: &[SystemService], now: u64) -> Vec<String> {
    services
        .iter()
        .filter_map(|s| cert_problem(&s.name, s.cert_expires?, now))
        .collect()
}

fn cert_problem(name: &str, expires: u64, now: u64) -> Option<String> {
    if expires <= now {
        return Some(format!("The certificate of {name} expired."));
    }
    let left = expires - now;
    (left <= CERT_WARN_MS).then(|| match left / 86_400_000 {
        0 => format!("The certificate of {name} expires today."),
        1 => format!("The certificate of {name} expires in 1 day."),
        n => format!("The certificate of {name} expires in {n} days."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn service(name: &str, version: &str, online: bool) -> SystemService {
        SystemService {
            name: name.into(),
            kind: None,
            version: Some(version.into()),
            online,
            cert_expires: None,
        }
    }

    #[test]
    fn the_sandboxes_of_every_gateway_add_up() {
        assert_eq!(counts(&[]), None);
        let c = |slots, free, idle, suspended| Capacity {
            slots,
            free,
            idle,
            suspended,
            image_missing: false,
            ..Default::default()
        };
        assert_eq!(
            counts(&[c(4, 2, 1, 3), c(2, 2, 0, 1)]),
            Some(SandboxCounts {
                running: 3,
                suspended: 4,
                limit: 6
            })
        );
    }

    #[test]
    fn the_problems_are_in_plain_words() {
        let ok = [service("web", "1.0.0", true), service("gw", "1.0.0", true)];
        assert!(service_problems(&ok, true).is_empty());
        let bad = [
            service("web", "1.1.0", true),
            service("gw", "1.0.0", true),
            service("gw-2", "0.9.0", false),
        ];
        assert_eq!(
            service_problems(&bad, false),
            [
                "gw-2 does not answer.",
                "No gateway offers sandboxes now, so agents cannot work.",
                "The services run different versions (1.0.0, 1.1.0). Deploy the same version to each.",
            ]
        );
    }

    #[test]
    fn each_service_warns_of_its_own_certificate() {
        const DAY: u64 = 86_400_000;
        let ends = |name, at| SystemService {
            cert_expires: at,
            ..service(name, "1.0.0", true)
        };
        // An older service does not say its end: nothing to warn of.
        let all = [
            ends("web", Some(300 * DAY)),
            ends("gw", Some(105 * DAY)),
            ends("gw-old", None),
        ];
        assert_eq!(
            cert_problems(&all, 100 * DAY),
            ["The certificate of gw expires in 5 days."]
        );
    }

    #[test]
    fn a_record_of_an_older_node_says_no_end_and_warns_of_nothing() {
        let old = r#"{"id":"n1","name":"gw","version":"0.1.0","supervised":false,"state":"idle","checked":1}"#;
        let r: NodeUpdate = serde_json::from_str(old).unwrap();
        assert_eq!((r.service, r.cert_expires), (None, None));
        // A record with no end stays as an older node reads it.
        let raw = serde_json::to_value(&r).unwrap();
        assert!(raw.get("cert_expires").is_none());
    }

    #[test]
    fn a_certificate_warns_30_days_before_its_end() {
        const DAY: u64 = 86_400_000;
        let at = |left| cert_problem("web", 100 * DAY + left, 100 * DAY);
        assert_eq!(at(30 * DAY + 1), None);
        assert_eq!(
            at(30 * DAY).as_deref(),
            Some("The certificate of web expires in 30 days.")
        );
        assert_eq!(
            at(DAY).as_deref(),
            Some("The certificate of web expires in 1 day.")
        );
        assert_eq!(
            at(DAY - 1).as_deref(),
            Some("The certificate of web expires today.")
        );
        assert_eq!(at(0).as_deref(), Some("The certificate of web expired."));
    }
}
