//! The sandbox-group conformance suite against each group.
//!
//! - The fake group: always.
//! - The host group: with `ETHER_TEST_HOST_GROUP=1` (needs `node` on the
//!   PATH).
//! - The Docker group: with `ETHER_TEST_DOCKER_GROUP=1` (needs Docker and
//!   the sandbox image, `ETHER_TEST_IMAGE` or the default tag).
//! - The microsandbox group: with `ETHER_TEST_MSB_GROUP=1` (needs `msb`;
//!   `ETHER_TEST_MSB_HOME` for its home, and the image as above).
//!
//! Without its variable a test passes at once and says it skipped: CI never
//! depends on Docker or microsandbox.

use ether::sandbox::conformance::{self, Env, Report};
use ether::sandbox::egress::EgressProxy;
use ether::sandbox::fake::FakeGroup;
use ether::sandbox::{SandboxKind, docker, host, msb};

fn on(var: &str) -> bool {
    std::env::var(var).is_ok_and(|v| v == "1")
}

fn image(default: &str) -> String {
    std::env::var("ETHER_TEST_IMAGE").unwrap_or_else(|_| default.to_string())
}

fn env(kind: SandboxKind, image: String, host_alias: Option<&str>) -> Env<'static> {
    Env {
        deployment: format!("conf{}", ether::app::random_hex(6)),
        node: "node_conformance".into(),
        kind,
        image,
        command: vec!["sleep".into(), "600".into()],
        faults: None,
        host_alias: host_alias.map(str::to_string),
    }
}

fn show(name: &str, r: &Report) {
    eprintln!("{name}: passed {:?}", r.passed);
    for (check, why) in &r.skipped {
        eprintln!("{name}: skipped {check}: {why}");
    }
}

#[tokio::test]
async fn the_fake_group_conforms() {
    let g = FakeGroup::new(SandboxKind::Docker, 4);
    let mut e = env(SandboxKind::Docker, "ether-sandbox:fake".into(), None);
    e.faults = Some(&g);
    let r = conformance::run(&g, &e).await.expect("conformance");
    show("fake", &r);
    assert!(g.names().is_empty());
}

#[tokio::test]
async fn the_host_group_conforms() {
    if !on("ETHER_TEST_HOST_GROUP") {
        eprintln!("skipped: set ETHER_TEST_HOST_GROUP=1 to run");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let g = host::HostGroup::new(dir.path().join("sandboxes"), EgressProxy::new(), 4);
    let e = Env {
        // The host kind runs the command on this machine: a long-lived
        // Node process in the place of `sleep`, which Windows does not have.
        command: vec![
            "node".into(),
            "-e".into(),
            "setTimeout(() => {}, 600000)".into(),
        ],
        ..env(SandboxKind::Host, String::new(), None)
    };
    let r = conformance::run(&g, &e).await.expect("conformance");
    show("host", &r);
}

#[tokio::test]
async fn the_docker_group_conforms() {
    if !on("ETHER_TEST_DOCKER_GROUP") {
        eprintln!("skipped: set ETHER_TEST_DOCKER_GROUP=1 to run");
        return;
    }
    let img = image(ether::harness::IMAGE);
    let e = env(
        SandboxKind::Docker,
        img.clone(),
        Some("host.docker.internal"),
    );
    let g = docker::DockerGroup::new(docker::DockerOpts {
        deployment: e.deployment.clone(),
        node: e.node.clone(),
        images: vec![img.clone()],
        forwarder_image: img,
        proxy: EgressProxy::new(),
        slots: 4,
    });
    let r = conformance::run(&g, &e).await;
    g.teardown().await.expect("teardown");
    show("docker", &r.expect("conformance"));
}

#[tokio::test]
async fn the_microsandbox_group_conforms() {
    if !on("ETHER_TEST_MSB_GROUP") {
        eprintln!("skipped: set ETHER_TEST_MSB_GROUP=1 to run");
        return;
    }
    let img = image(ether::harness::IMAGE_REGISTRY);
    let home = std::env::var_os("ETHER_TEST_MSB_HOME").map(Into::into);
    let g = msb::MsbGroup::new(home, vec![img.clone()], EgressProxy::new(), 4);
    let e = env(
        SandboxKind::Microsandbox,
        img,
        Some("host.microsandbox.internal"),
    );
    let r = conformance::run(&g, &e).await.expect("conformance");
    show("microsandbox", &r);
}
