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
//! - The runner's path on the ACA group: with `ETHER_TEST_ACA_RUNNER=1`, the
//!   group as above with its VNet connection in `ETHER_ACA_TEST_VNET`, the
//!   run image in `ETHER_ACA_TEST_RUNNER_IMAGE` (an OCI image with
//!   `ether-runner`, made into a disk image of the group) and the node's
//!   sandbox listener in `ETHER_ACA_TEST_NODE_URL` (`http://<address>:<port>`
//!   as a sandbox in the VNet reaches it; a running Ether node, which needs
//!   no owner). A sandbox from that image, with the run's egress (only the
//!   node), reaches the node's `/runner` and gets the node's own 401 for an
//!   unknown runner token, `ether-runner` itself gives up on that token,
//!   and a public host is refused. It deletes its sandbox and checks that
//!   none is left.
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
    let img = image(ether::sandbox_image::reference());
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
    let img = image(ether::sandbox_image::reference());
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
            "the suite's listener is on this machine's loopback; the node's listener in the VNet is checked by the_runner_in_an_aca_sandbox_reaches_the_node".into()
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

/// The runner's path on the ACA sandbox group, as far as it goes without a
/// run: see the module documentation.
#[tokio::test]
async fn the_runner_in_an_aca_sandbox_reaches_the_node() {
    if !on("ETHER_TEST_ACA_RUNNER") {
        eprintln!(
            "skipped: set ETHER_TEST_ACA_RUNNER=1, ETHER_ACA_TEST_GROUP, ETHER_ACA_TEST_REGION (or _ENDPOINT), ETHER_ACA_TEST_VNET, ETHER_ACA_TEST_RUNNER_IMAGE and ETHER_ACA_TEST_NODE_URL to run"
        );
        return;
    }
    let need = |k: &str| var(k).unwrap_or_else(|| panic!("set {k}"));
    let mut cfg = AcaConfig::new(
        need("ETHER_ACA_TEST_GROUP"),
        var("ETHER_ACA_TEST_REGION").unwrap_or_default(),
    );
    cfg.endpoint = var("ETHER_ACA_TEST_ENDPOINT");
    cfg.auth = match var("ETHER_ACA_TEST_AUTH").as_deref() {
        Some("managed") => AcaAuth::Managed {
            client_id: var("ETHER_AZURE_CLIENT_ID"),
        },
        _ => AcaAuth::Cli,
    };
    cfg.vnet_connection = Some(need("ETHER_ACA_TEST_VNET"));
    cfg.image = Some(need("ETHER_ACA_TEST_RUNNER_IMAGE"));
    cfg.node_url = Some(need("ETHER_ACA_TEST_NODE_URL"));
    let runs = cfg.runs().expect("the settings for runs");
    let g = AcaGroup::from_config(&cfg).expect("the ACA group");
    // The probe makes the disk image of the run image ready.
    let caps = g.probe().await.expect("probe");
    assert_eq!(caps.images, vec![runs.image.clone()]);

    let deployment = format!("acarun{}", ether::app::random_hex(6));
    let run = "run_runner";
    let route = Route::http(runs.host.clone(), runs.port);
    let spec = SandboxSpec {
        name: sandbox_name(&deployment, run, 1),
        image: runs.image.clone(),
        labels: labels(
            &deployment,
            "space_test",
            run,
            1,
            "node_test",
            SandboxKind::Aca,
        ),
        size: Size::default(),
        // The run's egress: only the node's listener.
        egress: EgressPolicy::only(route),
        env: BTreeMap::from([("ETHER_TEST".to_string(), "1".to_string())]),
        command: Vec::new(),
        reference: None,
    };
    let result = runner_checks(&g, &spec, &runs.runner_url()).await;
    let mine = BTreeMap::from([(LABEL_DEPLOYMENT.to_string(), deployment)]);
    for sb in g.list(&mine).await.expect("list") {
        let _ = g.destroy(&sb.sb).await;
    }
    let left = g.list(&mine).await.expect("list");
    result.expect("the runner's path");
    assert!(left.is_empty(), "sandboxes left: {left:?}");
    eprintln!("aca runner: no sandbox with the test's label is left");
}

async fn runner_checks(g: &AcaGroup, spec: &SandboxSpec, runner_url: &str) -> Result<(), String> {
    let sb = g.create(spec).await.map_err(|e| e.to_string())?;
    let sh = |script: String| {
        let sb = sb.clone();
        async move {
            let out = g
                .exec(&sb, &["bash", "-c", &script])
                .await
                .map_err(|e| e.to_string())?;
            Ok::<String, String>(String::from_utf8_lossy(&out.stdout).trim().to_string())
        }
    };
    // A WebSocket upgrade to the node's `/runner` with a token it does not
    // know: the node itself answers 401 with its own text.
    let upgrade = r#"
const http = require("http");
const u = new URL(process.argv[1].replace(/^ws/, "http"));
const req = http.get({ host: u.hostname, port: u.port, path: u.pathname, timeout: 20000, headers: {
  Connection: "Upgrade", Upgrade: "websocket", "Sec-WebSocket-Version": "13",
  "Sec-WebSocket-Key": "dGhlIHNhbXBsZSBub25jZQ==", Authorization: "Bearer not-a-runner-token" } }, (r) => {
  let b = ""; r.on("data", (d) => (b += d)); r.on("end", () => console.log(`${r.statusCode} ${b}`));
});
req.on("upgrade", (r) => { console.log(`upgraded ${r.statusCode}`); process.exit(0); });
req.on("timeout", () => { console.log("timeout"); req.destroy(); });
req.on("error", (e) => console.log(`error ${e.message}`));
"#;
    let got = sh(format!("node -e '{upgrade}' '{runner_url}'")).await?;
    if got != "401 unknown runner token" {
        return Err(format!(
            "the node's /runner through the run's egress: {got:?}"
        ));
    }
    eprintln!(
        "aca runner: passed the node's /runner answers through the VNet and the egress ({got})"
    );

    // ether-runner itself, with that token: no connection, so it gives up
    // (exit 4) after its break time.
    let runner = format!(
        "ETHER_RUNNER_URL='{runner_url}' ETHER_RUNNER_TOKEN=not-a-runner-token ETHER_RUNNER_RUN=run_x \
         ETHER_RUNNER_EPOCH=1 ETHER_RUNNER_STATE=/tmp/ether-runner ETHER_RUNNER_BREAK_MS=3000 \
         ETHER_RUNNER_BACKOFF_MS=500 timeout 60 ether-runner >/dev/null 2>&1; echo $?"
    );
    let code = sh(runner).await?;
    if code != "4" {
        return Err(format!(
            "ether-runner with an unknown token exited with {code}, not 4"
        ));
    }
    eprintln!(
        "aca runner: passed ether-runner starts in the image and gives up on a token the node does not know"
    );

    // Any other host is refused by the egress.
    let public = r#"
const https = require("https");
const req = https.get({ host: "example.com", path: "/", timeout: 20000 }, (r) => console.log(`${r.statusCode}`));
req.on("timeout", () => { console.log("timeout"); req.destroy(); });
req.on("error", (e) => console.log(`error ${e.code || e.message}`));
"#;
    let other = sh(format!("node -e '{public}'")).await?;
    if other == "200" {
        return Err("a public host passed the run's egress".into());
    }
    eprintln!("aca runner: passed a public host is refused ({other})");
    g.destroy(&sb).await.map_err(|e| e.to_string())?;
    Ok(())
}
