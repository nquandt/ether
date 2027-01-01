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
//! releases have their own rule ([`super::github`]).

use ether_git::hosts::check_feed_host;

use super::FeedHost;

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
    // The index and the files (for pip; the image has Python), and uv with
    // the Pythons that it installs.
    Preset {
        name: "pypi",
        hosts: &[
            ("pypi.org", None),
            ("files.pythonhosted.org", None),
            ("astral.sh", None),
            ("releases.astral.sh", None),
        ],
    },
    // The Node.js releases and headers (node-gyp).
    Preset {
        name: "node",
        hosts: &[("nodejs.org", None), MISE_VERSIONS],
    },
    // The JDKs of mise, Maven Central under both of its names, Maven itself,
    // and the Gradle wrapper (its download goes on to public GitHub) with its
    // plugins. Google's Maven repository is not here: it redirects to
    // `dl.google.com`, which `go` limits to another path.
    Preset {
        name: "java",
        hosts: &[
            ("mise-java.jdx.dev", None),
            ("download.java.net", None),
            ("repo.maven.apache.org", None),
            ("repo1.maven.org", None),
            ("archive.apache.org", Some("/dist/maven/")),
            ("services.gradle.org", None),
            ("plugins.gradle.org", None),
            ("plugins-artifacts.gradle.org", None),
            MISE_VERSIONS,
        ],
    },
    // The gems with their index, and the source of Ruby.
    Preset {
        name: "ruby",
        hosts: &[
            ("rubygems.org", None),
            ("index.rubygems.org", None),
            ("cache.ruby-lang.org", None),
            MISE_VERSIONS,
        ],
    },
    // Composer and its index. The packages are archives on public GitHub.
    Preset {
        name: "php",
        hosts: &[
            ("repo.packagist.org", None),
            ("packagist.org", None),
            ("getcomposer.org", None),
        ],
    },
    // Deno, its modules, and JSR with its npm form.
    Preset {
        name: "deno",
        hosts: &[
            ("dl.deno.land", None),
            ("deno.land", None),
            ("jsr.io", None),
            ("npm.jsr.io", None),
            MISE_VERSIONS,
        ],
    },
    // The browsers of Playwright. Its builds of Chrome for Testing are not
    // here: they redirect to `storage.googleapis.com`, which `go` limits to
    // another path.
    Preset {
        name: "playwright",
        hosts: &[
            ("cdn.playwright.dev", None),
            ("playwright.download.prss.microsoft.com", None),
        ],
    },
    // Terraform and OpenTofu: the registries, and the releases with the
    // providers of HashiCorp. Other providers are on public GitHub.
    Preset {
        name: "terraform",
        hosts: &[
            ("registry.terraform.io", None),
            ("releases.hashicorp.com", None),
            ("registry.opentofu.org", None),
            MISE_VERSIONS,
        ],
    },
    // kubectl and the other programs of Kubernetes, and Helm.
    Preset {
        name: "kubernetes",
        hosts: &[("dl.k8s.io", None), ("get.helm.sh", None), MISE_VERSIONS],
    },
    // The Linux packages of Microsoft (PowerShell, the Azure CLI, the ODBC
    // drivers), and Bicep.
    Preset {
        name: "microsoft",
        hosts: &[
            ("packages.microsoft.com", None),
            ("downloads.bicep.azure.com", None),
        ],
    },
    // The official documentation that an agent reads most. Only sites of the
    // projects themselves. The one of Node.js is in `node`.
    Preset {
        name: "docs",
        hosts: &[
            ("doc.rust-lang.org", None),
            ("docs.rs", None),
            ("go.dev", None),
            ("pkg.go.dev", None),
            ("docs.python.org", None),
            ("developer.mozilla.org", None),
            ("learn.microsoft.com", None),
            ("www.typescriptlang.org", None),
            ("react.dev", None),
            ("vite.dev", None),
            ("docs.npmjs.com", None),
            ("docs.docker.com", None),
            ("docs.github.com", None),
            ("kubernetes.io", None),
            ("developer.hashicorp.com", None),
            ("www.postgresql.org", None),
            ("www.sqlite.org", None),
        ],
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

fn items(list: &str) -> Vec<String> {
    list.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// The preset names named by a package setting. `all` names every preset;
/// hosts in the setting are not presets.
pub fn selected_presets(list: &str) -> Result<Vec<&'static str>, String> {
    parse(list)?;
    let items = items(list);
    Ok(PRESETS
        .iter()
        .filter(|preset| items == ["all"] || items.iter().any(|item| item == preset.name))
        .map(|preset| preset.name)
        .collect())
}

/// The explicit hosts named beside presets in a package setting.
pub fn explicit_hosts(list: &str) -> Result<Vec<String>, String> {
    parse(list)?;
    let items = items(list);
    Ok(items
        .into_iter()
        .filter(|item| item != "all" && item != "none")
        .filter(|item| !PRESETS.iter().any(|preset| preset.name == item))
        .collect())
}

/// The feeds of a comma-separated list of preset names and hosts
/// (`npm,node,packages.example.com,*.feeds.example.com`). `all` is every
/// preset. `none` or an empty list is no feed.
pub fn parse(list: &str) -> Result<Vec<FeedHost>, String> {
    let items = items(list);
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
            check_feed_host(item)?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
                check_feed_host(h).unwrap();
                assert!(path.is_none_or(|p| p.starts_with('/') && p.ends_with('/')));
            }
        }
    }

    /// A host has one path in the settings: the first preset would win, and
    /// the other one would not work.
    #[test]
    fn presets_that_share_a_host_agree_on_its_path() {
        let mut seen = std::collections::HashMap::new();
        for p in PRESETS {
            for (h, path) in p.hosts {
                let first = *seen.entry(h).or_insert(path);
                assert_eq!(first, path, "{h} in {}", p.name);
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
