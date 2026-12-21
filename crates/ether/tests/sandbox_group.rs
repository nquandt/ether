//! The sandbox-group conformance suite against each group.
//!
//! - The fake group: always.
//! - The host group: with `ETHER_TEST_HOST_GROUP=1` (needs `node` on the
//!   PATH).
//! - The Docker group: with `ETHER_TEST_DOCKER_GROUP=1` (needs Docker and
//!   the sandbox image, `ETHER_TEST_IMAGE` or the default tag).
//! - The microsandbox group: with `ETHER_TEST_MSB_GROUP=1` (needs `msb`;
//!   `ETHER_TEST_MSB_HOME` for its home, and the image as above).
//! - The ACA sandbox group: with `ETHER_TEST_ACA_GROUP=1`, the group's
//!   resource ID in `ETHER_ACA_TEST_GROUP` and its region in
//!   `ETHER_ACA_TEST_REGION` (or the host in `ETHER_ACA_TEST_ENDPOINT`).
//!   Optional: `ETHER_ACA_TEST_AUTH` (`cli`, the default, or `managed` with
//!   `ETHER_AZURE_CLIENT_ID`), `ETHER_ACA_TEST_IMAGE` (default
//!   `public:ubuntu`), `ETHER_ACA_TEST_VNET` (the group's VNet connection).
//!   The caller needs "Container Apps SandboxGroup Data Owner" on the group.
//!   It makes sandboxes labelled with a deployment of its own and deletes
//!   them all; the last step lists by that label and fails if any is left.
//!
//! Without its variable a test passes at once and says it skipped: CI never
//! depends on Docker or microsandbox.

use ether::sandbox::conformance::{self, Env, Report};
use ether::sandbox::egress::EgressProxy;
use ether::sandbox::fake::FakeGroup;
use std::collections::BTreeMap;

use ether::sandbox::aca::{AcaAuth, AcaConfig, AcaGroup};
use ether::sandbox::{
    EgressPolicy, LABEL_DEPLOYMENT, LABEL_RUN, Route, SandboxGroup, SandboxKind, SandboxRef,
    SandboxSpec, Secret, Size, docker, host, labels, msb, sandbox_name,
};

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
        egress_skip: None,
        read_file: Env::node_reader(),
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

fn var(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

#[tokio::test]
async fn the_aca_group_conforms() {
    if !on("ETHER_TEST_ACA_GROUP") {
        eprintln!(
            "skipped: set ETHER_TEST_ACA_GROUP=1, ETHER_ACA_TEST_GROUP and ETHER_ACA_TEST_REGION to run"
        );
        return;
    }
    let group =
        var("ETHER_ACA_TEST_GROUP").expect("set ETHER_ACA_TEST_GROUP to the group's resource ID");
    let mut cfg = AcaConfig::new(group, var("ETHER_ACA_TEST_REGION").unwrap_or_default());
    cfg.endpoint = var("ETHER_ACA_TEST_ENDPOINT");
    cfg.auth = match var("ETHER_ACA_TEST_AUTH").as_deref() {
        Some("managed") => AcaAuth::Managed {
            client_id: var("ETHER_AZURE_CLIENT_ID"),
        },
        _ => AcaAuth::Cli,
    };
    cfg.vnet_connection = var("ETHER_ACA_TEST_VNET");
    let g = AcaGroup::from_config(&cfg).expect("the ACA group");
    let e = Env {
        // The image's own command: a public disk image runs its own init.
        command: Vec::new(),
        egress_skip: Some(if g.has_vnet() {
            "the suite's listener is on this machine's loopback; a VNet group needs a listener on a private address of its VNet (not built)".into()
        } else {
            "the group has no VNet connection, so a sandbox cannot reach a listener of the node; the public egress check below covers the policy".into()
        }),
        // A public disk image has no Node.
        read_file: vec!["cat".into()],
        ..env(
            SandboxKind::Aca,
            var("ETHER_ACA_TEST_IMAGE").unwrap_or_else(|| "public:ubuntu".into()),
            None,
        )
    };
    let r = conformance::run(&g, &e).await;
    let extra = aca_checks(&g, &e).await;
    // Whatever failed: nothing of this test may stay in the group.
    let mine = BTreeMap::from([(LABEL_DEPLOYMENT.to_string(), e.deployment.clone())]);
    for sb in g.list(&mine).await.expect("list") {
        let _ = g.destroy(&sb.sb).await;
    }
    let left = g.list(&mine).await.expect("list");
    show("aca", &r.expect("conformance"));
    extra.expect("ACA checks");
    assert!(left.is_empty(), "sandboxes left: {left:?}");
    eprintln!("aca: no sandbox with the test's label is left");
}

/// What the shared suite cannot check on ACA without a VNet: two creates of
/// one name at once leave one sandbox, and the egress policy on the public
/// side (plain HTTP to an allowed host passes, another host is refused,
/// and the transform's value is not in the sandbox).
async fn aca_checks(g: &AcaGroup, e: &Env<'_>) -> Result<(), String> {
    let spec = |run: &str, egress: EgressPolicy| SandboxSpec {
        name: sandbox_name(&e.deployment, run, 1),
        image: e.image.clone(),
        labels: labels(
            &e.deployment,
            "space_test",
            run,
            1,
            &e.node,
            SandboxKind::Aca,
        ),
        size: Size {
            cpu_milli: 1000,
            memory_mib: 2048,
            disk_mib: None,
            pids: None,
        },
        egress,
        env: BTreeMap::from([("ETHER_TEST".to_string(), "1".to_string())]),
        command: Vec::new(),
        reference: None,
    };

    // Two creates of one name at the same time.
    let race = spec("run_race", EgressPolicy::deny_all());
    let (a, b) = tokio::join!(g.create(&race), g.create(&race));
    let (a, b) = (a.map_err(|e| e.to_string())?, b.map_err(|e| e.to_string())?);
    if a != b {
        return Err(format!("two creates of one name: {a:?} and {b:?}"));
    }
    let by_run = BTreeMap::from([
        (LABEL_DEPLOYMENT.to_string(), e.deployment.clone()),
        (LABEL_RUN.to_string(), "run_race".to_string()),
    ]);
    let found = g.list(&by_run).await.map_err(|e| e.to_string())?;
    if found.len() != 1 {
        return Err(format!(
            "two creates of one name left {} sandboxes",
            found.len()
        ));
    }
    g.destroy(&a).await.map_err(|e| e.to_string())?;
    eprintln!("aca: passed two creates of one name leave one sandbox");

    // Egress on the public side.
    let token = format!("tok-{}", ether::app::random_hex(12));
    let allowed = Route::http("example.com", 80);
    let policy = EgressPolicy::only(allowed.clone()).with_header(
        allowed,
        "X-Ether-Probe",
        Secret::new(token.clone()),
    );
    let sb = g
        .create(&spec("run_egress", policy))
        .await
        .map_err(|e| e.to_string())?;
    let status = |host: &'static str| {
        let sb: SandboxRef = sb.clone();
        async move {
            let script = "exec 3<>/dev/tcp/$1/80 || exit 9; printf 'GET / HTTP/1.1\\r\\nHost: %s\\r\\nConnection: close\\r\\n\\r\\n' \"$1\" >&3; head -c 12 <&3";
            let out = g
                .exec(&sb, &["timeout", "30", "bash", "-c", script, "probe", host])
                .await
                .map_err(|e| e.to_string())?;
            Ok::<String, String>(String::from_utf8_lossy(&out.stdout).into_owned())
        }
    };
    let ok = status("example.com").await?;
    if !ok.starts_with("HTTP/1.1 200") {
        return Err(format!("plain HTTP to the allowed host: {ok:?}"));
    }
    let other = status("example.org").await?;
    if other.contains(" 200") {
        return Err(format!("plain HTTP to another host passed: {other:?}"));
    }
    let envs = g.exec(&sb, &["env"]).await.map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&envs.stdout);
    if !text.contains("ETHER_TEST=1") {
        return Err("the sandbox's environment has no ETHER_TEST".into());
    }
    if text.contains(&token) {
        return Err("the transform's value is in the sandbox's environment".into());
    }
    g.set_egress(&sb, &EgressPolicy::deny_all())
        .await
        .map_err(|e| e.to_string())?;
    let after = status("example.com").await?;
    if after.contains(" 200") {
        return Err(format!("set_egress to deny did not hold: {after:?}"));
    }
    g.destroy(&sb).await.map_err(|e| e.to_string())?;
    eprintln!(
        "aca: passed egress on the public side (an allowed http host with scheme http, another host refused, the header value not in the sandbox, set_egress to deny)"
    );
    Ok(())
}
