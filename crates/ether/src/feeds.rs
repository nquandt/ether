//! The package feeds of the egress layer from one setting: preset names
//! (`npm`, `rust`, …) and hosts, as `ETHER_EGRESS_FEEDS` gives them.
//!
//! A preset names every host that a package manager, or the toolchain
//! installer in the sandbox image (mise) for that tool, calls to **read**
//! public packages. The gateway follows no redirect, so the host that a
//! download redirects to is in the list too. Each host was checked with a
//! request, and the sandbox image workflow runs real installs through the
//! presets (`sandbox/proof/toolchains.sh`).
//!
//! What is left out on purpose: `aka.ms` (it redirects anywhere, and only
//! channel names such as `LTS` need it: a pinned SDK version does not),
//! and `crates.io` (its API; a build reads the index and
//! `static.crates.io`). GitHub is no feed: public repositories and their
//! releases have their own rule ([`crate::github_public`]).

use crate::config::FeedHost;
use crate::egress_gw;

/// Where mise reads the version lists of its tools.
const MISE_VERSIONS: (&str, Option<&str>) = ("mise-versions.jdx.dev", None);

/// A preset: its name and its hosts, each with the path it is limited to.
pub struct Preset {
    pub name: &'static str,
    pub hosts: &'static [(&'static str, Option<&'static str>)],
}

/// The presets, in the order the docs list them.
pub const PRESETS: &[Preset] = &[
    // The registry of npm and pnpm, and Yarn's name for it (lock files of
    // Yarn 1 have it in each `resolved` URL).
    Preset {
        name: "npm",
        hosts: &[("registry.npmjs.org", None), ("registry.yarnpkg.com", None)],
    },
    // The index and the packages; the CDN is where older clients and some
    // package URLs go.
    Preset {
        name: "nuget",
        hosts: &[("api.nuget.org", None), ("globalcdn.nuget.org", None)],
    },
    // The sparse index and the crate files.
    Preset {
        name: "crates",
        hosts: &[("index.crates.io", None), ("static.crates.io", None)],
    },
    // rustup's script, and rustup itself with the toolchains.
    Preset {
        name: "rust",
        hosts: &[
            ("sh.rustup.rs", None),
            ("static.rust-lang.org", None),
            MISE_VERSIONS,
        ],
    },
    // The SDK archives, the module proxy, and the checksum database. The
    // proxy redirects large files (the toolchains that `go` itself fetches)
    // to its own bucket: only that bucket, not all of Cloud Storage.
    Preset {
        name: "go",
        hosts: &[
            ("dl.google.com", Some("/go/")),
            ("proxy.golang.org", None),
            ("sum.golang.org", None),
            ("storage.googleapis.com", Some("/proxy-golang-org-prod/")),
            MISE_VERSIONS,
        ],
    },
    // `dot.net` redirects to the install script on the builds host, which
    // has the SDKs too.
    Preset {
        name: "dotnet",
        hosts: &[
            ("dot.net", None),
            ("builds.dotnet.microsoft.com", None),
            MISE_VERSIONS,
        ],
    },
    // The index and the files (for pip; the image has Python).
    Preset {
        name: "pypi",
        hosts: &[("pypi.org", None), ("files.pythonhosted.org", None)],
    },
    // The Node.js releases and headers (node-gyp).
    Preset {
        name: "node",
        hosts: &[("nodejs.org", None), MISE_VERSIONS],
    },
    // Debian's mirror, for `apt-get install` in the sandbox image (the main
    // archive and the security updates), and Ubuntu's, for image builds.
    Preset {
        name: "apt",
        hosts: &[
            ("deb.debian.org", None),
            ("archive.ubuntu.com", None),
            ("security.ubuntu.com", None),
            ("ports.ubuntu.com", None),
        ],
    },
    // Alpine's mirror, for `apk add` in image builds.
    Preset {
        name: "alpine",
        hosts: &[("dl-cdn.alpinelinux.org", None)],
    },
    // Container registries, each with the hosts that have its layers. Docker
    // Hub has its tokens on a host of their own.
    Preset {
        name: "docker",
        hosts: &[
            ("registry-1.docker.io", None),
            ("auth.docker.io", None),
            ("production.cloudfront.docker.com", None),
            ("production.cloudflare.docker.com", None),
            (
                "docker-images-prod.6aa30f8b08e16409b46e0173d6de2f56.r2.cloudflarestorage.com",
                None,
            ),
            (
                "docker-images-prod.s3.dualstack.us-east-1.amazonaws.com",
                None,
            ),
        ],
    },
    Preset {
        name: "ghcr",
        hosts: &[
            ("ghcr.io", None),
            ("pkg-containers.githubusercontent.com", None),
        ],
    },
    Preset {
        name: "mcr",
        hosts: &[
            ("mcr.microsoft.com", None),
            ("*.data.mcr.microsoft.com", None),
        ],
    },
    Preset {
        name: "quay",
        hosts: &[("quay.io", None), ("*.quay.io", None)],
    },
];

fn names() -> String {
    PRESETS
        .iter()
        .map(|p| p.name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// The feeds of a comma-separated list of preset names and hosts
/// (`npm,node,packages.example.com,*.feeds.example.com`). `all` is every
/// preset. `none` or an empty list is no feed.
pub fn parse(list: &str) -> Result<Vec<FeedHost>, String> {
    let items: Vec<String> = list
        .split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    if items == ["none"] {
        return Ok(Vec::new());
    }
    let mut out: Vec<FeedHost> = Vec::new();
    if items == ["all"] {
        for (host, path) in PRESETS.iter().flat_map(|p| p.hosts) {
            add(&mut out, host, *path);
        }
        return Ok(out);
    }
    for item in &items {
        if let Some(p) = PRESETS.iter().find(|p| p.name == item) {
            for (host, path) in p.hosts {
                add(&mut out, host, *path);
            }
        } else if !item.contains('.') {
            return Err(format!(
                "{item} is not a preset ({}) and not a host name",
                names()
            ));
        } else {
            check_host(item)?;
            add(&mut out, item, None);
        }
    }
    Ok(out)
}

/// Adds a host once. A host that is given with no path is open in full, also
/// if a preset limits it.
fn add(out: &mut Vec<FeedHost>, host: &str, path: Option<&str>) {
    match out.iter_mut().find(|f| f.host == host) {
        Some(f) => {
            if path.is_none() {
                f.path = None;
            }
        }
        None => out.push(FeedHost {
            host: host.into(),
            path: path.map(String::from),
            upstream: None,
        }),
    }
}

/// A public DNS name, or `*.` and one: no scheme, port, path or address.
pub(crate) fn check_host(h: &str) -> Result<(), String> {
    let name = h.strip_prefix("*.").unwrap_or(h);
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let labels: Vec<&str> = name.split('.').collect();
    let numeric = labels
        .last()
        .is_some_and(|l| l.chars().all(|c| c.is_ascii_digit()));
    if labels.len() < 2 || numeric || !labels.iter().all(|l| label(l)) {
        return Err(format!(
            "{h} is not a host name: give packages.example.com or *.example.com, with no scheme, port or path"
        ));
    }
    if name.ends_with(".localhost") {
        return Err(format!("{h} is a loopback name"));
    }
    if egress_gw::kind_of(name, &[]).is_some() || h == egress_gw::ADO_OLD {
        return Err(format!(
            "{h} is a Git host: it has its own rules and cannot be a feed"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{EgressConfig, NetworkKind, NodeConfig};

    #[test]
    fn a_local_node_opens_the_package_hosts_also_with_an_older_file() {
        let dir = tempfile::tempdir().unwrap();
        let load = |egress: &str| {
            let new = NodeConfig::new(dir.path().to_path_buf(), vec![], NetworkKind::Direct);
            let mut v = serde_json::to_value(new).unwrap();
            v["egress"] = serde_json::from_str(egress).unwrap();
            std::fs::write(dir.path().join("config.json"), v.to_string()).unwrap();
            NodeConfig::load(dir.path())
        };
        let all = parse("all").unwrap();
        for p in PRESETS {
            for f in parse(p.name).unwrap() {
                assert!(all.contains(&f), "{f:?}");
            }
        }
        // The file of an earlier version has an empty list and no `packages`.
        let old = load(r#"{"intercept": true, "bypass": [], "feeds": []}"#).unwrap();
        assert_eq!(old.egress, EgressConfig::local());
        assert_eq!(old.egress.all_feeds().unwrap(), all);
        // Closed by the owner; one preset; a host with its own setting.
        let none = load(r#"{"packages": "none"}"#).unwrap();
        assert!(none.egress.all_feeds().unwrap().is_empty());
        let own = r#"{"packages": "npm", "feeds": [{"host": "registry.npmjs.org", "upstream": "https://mirror.example.com"}]}"#;
        let own = load(own).unwrap().egress.all_feeds().unwrap();
        assert_eq!(hosts(&own), ["registry.npmjs.org", "registry.yarnpkg.com"]);
        assert!(own[0].upstream.is_some());
        let err = load(r#"{"packages": "nmp"}"#).unwrap_err().to_string();
        assert!(
            err.contains("egress.packages") && err.contains("npm"),
            "{err}"
        );
    }

    fn hosts(v: &[FeedHost]) -> Vec<&str> {
        v.iter().map(|f| f.host.as_str()).collect()
    }

    #[test]
    fn presets_and_hosts_make_one_list_without_doubles() {
        let v = parse(" NPM, rust,node ,packages.example.com,*.feeds.example.com,npm").unwrap();
        assert_eq!(
            hosts(&v),
            [
                "registry.npmjs.org",
                "registry.yarnpkg.com",
                "sh.rustup.rs",
                "static.rust-lang.org",
                "mise-versions.jdx.dev",
                "nodejs.org",
                "packages.example.com",
                "*.feeds.example.com",
            ]
        );
    }

    #[test]
    fn nothing_and_none_are_no_feeds() {
        for s in ["", " , ", "none", " None "] {
            assert_eq!(parse(s).unwrap(), vec![], "{s:?}");
        }
    }

    #[test]
    fn a_shared_host_is_limited_to_its_path_unless_it_is_given_itself() {
        let find = |s: &str| {
            parse(s)
                .unwrap()
                .into_iter()
                .find(|f| f.host == "storage.googleapis.com")
                .unwrap()
                .path
        };
        assert_eq!(find("go").as_deref(), Some("/proxy-golang-org-prod/"));
        assert_eq!(find("go,storage.googleapis.com"), None);
        assert_eq!(find("storage.googleapis.com,go"), None);
    }

    #[test]
    fn every_preset_is_valid() {
        for p in PRESETS {
            assert!(!p.name.contains('.'));
            for (h, path) in p.hosts {
                check_host(h).unwrap();
                assert!(path.is_none_or(|p| p.starts_with('/') && p.ends_with('/')));
            }
        }
    }

    #[test]
    fn a_bad_entry_says_what_is_wrong() {
        let err = parse("npm,cargo").unwrap_err();
        assert!(err.contains("cargo") && err.contains("crates"), "{err}");
        // `none` with something else is a mistake, not a feed.
        assert!(parse("none,npm").is_err());
        for bad in [
            "https://packages.example.com",
            "packages.example.com/npm",
            "packages.example.com:8443",
            "10.0.0.1",
            "169.254.169.254",
            "*.com",
            "*.",
            "a..example.com",
            "a.*.example.com",
            "x.localhost",
            "github.com",
            "api.github.com",
            "dev.azure.com",
            "acme.visualstudio.com",
            "*.visualstudio.com",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
