//! What a node prints at its first start (`ether up` before somebody claims
//! the deployment, and `ether setup`): the parts that it found, one line for
//! each. No secret: a store shows as [`ether_bucket::Location::public`].

use ether_config::config::NodeConfig;
use ether_sandbox::harness::SandboxKind;

/// What each sandbox gets (see `harness::Pi::start`).
const EACH: &str = "each with 2 cores and 4 GB of memory";

/// One checked part: it is ready, its name, and what the node found.
#[derive(Debug, PartialEq, Eq)]
pub struct Check {
    pub ok: bool,
    pub name: &'static str,
    pub text: String,
}

fn sandboxes(kind: SandboxKind, slots: usize, cores: usize) -> Check {
    let check = |ok, text| Check {
        ok,
        name: "Sandboxes",
        text,
    };
    if slots == 0 {
        return check(
            false,
            "none: this node runs no agents now (see the message above)".into(),
        );
    }
    let at_once = format!("{slots} at the same time");
    let text = match kind {
        SandboxKind::Microsandbox => {
            format!("{at_once}, {EACH} · microsandbox, {cores} cores")
        }
        SandboxKind::Aca => format!("{at_once} · Azure Container Apps"),
        SandboxKind::Host => {
            return check(
                false,
                format!("{at_once} · no sandbox: agents work on this computer directly"),
            );
        }
    };
    check(true, text)
}

fn places(cfg: &NodeConfig) -> [Check; 2] {
    let check = |name, text| Check {
        ok: true,
        name,
        text,
    };
    let (store, referee) = (cfg.bucket().public(), cfg.referee.public());
    let same = store == referee;
    [
        check("Store", store),
        check(
            "Referee",
            if same {
                "same as the store".into()
            } else {
                referee
            },
        ),
    ]
}

/// The parts of the node `name`. `slots` is what its sandbox check gave.
pub fn checks(name: &str, cfg: &NodeConfig) -> Vec<Check> {
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut out = vec![
        Check {
            ok: true,
            name: "Node name",
            text: name.into(),
        },
        sandboxes(cfg.sandbox, cfg.slots, cores),
    ];
    out.extend(places(cfg));
    out
}

/// The lines for the terminal.
pub fn lines(version: &str, checks: &[Check]) -> Vec<String> {
    let mut out = vec![format!("Ether {version} · set up this node")];
    for c in checks {
        let mark = if c.ok { '✓' } else { '!' };
        out.push(format!("  {mark} {:<10} {}", c.name, c.text));
    }
    out
}

/// How the node starts with the computer.
pub const SERVICE_HINT: &str =
    "To start Ether with this computer, stop it here and run `ether node install`.";

#[cfg(test)]
mod tests {
    use super::*;
    use ether_bucket::Location;

    #[test]
    fn a_node_with_no_sandbox_says_so() {
        assert!(!sandboxes(SandboxKind::Microsandbox, 0, 8).ok);
        assert!(!sandboxes(SandboxKind::Host, 2, 8).ok);
        let c = sandboxes(SandboxKind::Microsandbox, 2, 8);
        assert!(c.ok && c.text.contains("8 cores"), "{c:?}");
    }

    #[test]
    fn the_lines_show_the_places_and_no_secret() {
        let store: Location = "azure+https://example.blob.core.windows.net/ether?sig=hidden"
            .parse()
            .unwrap();
        let mut cfg = NodeConfig::new(store, vec![], ether_config::config::NetworkKind::Direct);
        let text = lines("1.0.0", &places(&cfg)).join("\n");
        assert_eq!(
            text,
            "Ether 1.0.0 · set up this node\n  ✓ Store      azure+https://example.blob.core.windows.net/ether\n  ✓ Referee    same as the store"
        );
        cfg.bucket = Some("/data/store".parse().unwrap());
        let text = lines("1.0.0", &places(&cfg)).join("\n");
        assert!(text.contains("Referee    azure+https"), "{text}");
        assert!(!text.contains("hidden"));
    }
}
