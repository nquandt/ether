//! Docker for an agent: the services VM of a sandbox starts at the first
//! connection, and the node joins the two.
//!
//! The node, its listener, the egress proxies and the tokens are real. The
//! sandbox group is the fake one, and the test plays both VMs: each dials
//! through its own egress proxy, which adds its token, as in a real VM.
//! `an_agent_uses_docker_in_a_real_sandbox` has both real VMs (ignored: it
//! needs `msb` and the network; the workflow `sandbox-image.yml` runs it).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::Request;
use ether::Node;
use ether_data::types::BackendKind;
use ether_egress as egress_gw;
use ether_egress::settings::{EgressConfig, FeedHost};
use ether_mesh::node_id;
use ether_run_sandboxes::remote::{Acks, Listener, Remote, RemoteSpec, SandboxEgress, Trust};
use ether_run_tokens::{self as run_tokens, Route as GwRoute};
use ether_runner_protocol::{Stage, StageSetup};
use ether_sandbox::harness::SandboxKind;
use ether_sandbox::sandbox::egress::{EgressProxy, RuledCall};
use ether_sandbox::sandbox::fake::FakeGroup;
use ether_sandbox::sandbox::{
    self, LABEL_SERVES, SandboxGroup, SandboxRef, SandboxState, Secret, Size,
};
use ether_trust::{CertBody, ManualWall, Membership, OwnerKey, Spaces, TrustRoot};
use futures_util::{SinkExt, StreamExt};
use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};

use crate::test_node;

const T0: u64 = 1_800_000_000;
/// The guard of a wait that must end.
const GUARD: Duration = Duration::from_secs(20);

type Ws = WebSocketStream<TcpStream>;

async fn start(tmp: &TempDir) -> Node {
    let owner = OwnerKey::generate();
    let trust = TrustRoot {
        deployment: "dep-1".into(),
        owners: vec![owner.id()],
    };
    let dir = tmp.path().join("node-1");
    let id = node_id(&dir).unwrap().to_string();
    let body = CertBody::new("dep-1", &id, "node-1", Spaces::All, T0);
    let member = Membership {
        trust,
        cert: owner.certify(&body),
    };
    let mut cfg = test_node::config(tmp.path().join("referee"), vec!["default".into()]);
    cfg.slots = 0;
    Node::start(&dir, &cfg, Some(member), ManualWall::new(T0))
        .await
        .expect("node starts")
}

fn route() -> GwRoute {
    GwRoute {
        kind: BackendKind::Echo,
        upstream: String::new(),
        secret: None,
        provider: None,
        backend: "be-test".into(),
        person: None,
        azure: None,
        recall: None,
    }
}

async fn spec(node: &Node, group: Arc<dyn SandboxGroup>, run: &str, token: &str) -> RemoteSpec {
    run_tokens::open(token, route());
    let name = sandbox::sandbox_name("dep-1", run, 1);
    let runner_token =
        ether_runner_link::token::issue(&node.app().runner_link, "dep-1", "default", run, &name, 1)
            .await
            .unwrap();
    RemoteSpec {
        app: Some(node.app().sandboxes.clone()),
        group,
        kind: SandboxKind::Microsandbox,
        image: "ether-sandbox:fake".into(),
        command: Vec::new(),
        deployment: "dep-1".into(),
        node: node.app().node_id.clone(),
        space: "default".into(),
        run: run.into(),
        epoch: 1,
        identity: "person:p-test".into(),
        listener: Listener::Local(node.gateway()),
        token_in_env: false,
        gateway_token: token.into(),
        runner_token,
        adopt: None,
        acks: Arc::new(Acks::default()),
        files: None,
        stage: Stage::default(),
        size: Size::default(),
        docker: Some(Size::default()),
        egress: Some(SandboxEgress {
            ruled: vec!["packages.example.test".into()],
            bypass: vec![],
            github: "none".into(),
            key: Secret::new(egress_gw::new_key()),
            trust: Trust::Pem("-----BEGIN CERTIFICATE-----".into()),
            rewrite_to: None,
        }),
        finished: Vec::new(),
    }
}

/// Dials the node from a VM: through its proxy, with the node in `Host`.
async fn dial(
    env: &BTreeMap<String, String>,
    node: &Node,
    path: &str,
) -> Result<Ws, (u16, String)> {
    let proxy = env[sandbox::EGRESS_ENV].strip_prefix("http://").unwrap();
    let tcp = TcpStream::connect(proxy).await.unwrap();
    let req = format!("ws://{}{path}", node.gateway())
        .into_client_request()
        .unwrap();
    match tokio::time::timeout(GUARD, tokio_tungstenite::client_async(req, tcp))
        .await
        .expect("an answer in time")
    {
        Ok((ws, _)) => Ok(ws),
        Err(Error::Http(r)) => Err((
            r.status().as_u16(),
            String::from_utf8_lossy(r.body().as_deref().unwrap_or_default()).into_owned(),
        )),
        Err(e) => panic!("{path}: {e}"),
    }
}

async fn next(ws: &mut Ws) -> Option<Message> {
    match tokio::time::timeout(GUARD, ws.next())
        .await
        .expect("a message in time")
    {
        Some(Ok(Message::Close(_)) | Err(_)) | None => None,
        Some(Ok(m)) => Some(m),
    }
}

/// The ID that the node writes on the line for a connection.
async fn asked(line: &mut Ws) -> String {
    let m = next(line).await.expect("the line is open");
    let v: serde_json::Value = serde_json::from_slice(&m.into_data()).unwrap();
    v["open"].as_str().unwrap().to_string()
}

/// Waits until the group has the sandbox `name`, and gives its environment.
async fn env_of(g: &FakeGroup, name: &str) -> BTreeMap<String, String> {
    tokio::time::timeout(GUARD, async {
        loop {
            if let Some(e) = g.env(name) {
                return e;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the services VM is made")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_connection_starts_the_services_vm_and_the_node_joins_the_two() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4));
    let token = "services-test-token-1";
    let r = Remote::start(spec(&node, g.clone(), "run-svc-1", token).await)
        .await
        .unwrap();
    let sb = SandboxRef {
        name: r.sandbox().into(),
        kind: SandboxKind::Microsandbox,
    };
    let vm = sandbox::services_of(&sb).unwrap();
    // A run that never uses Docker has no services VM.
    assert_eq!(g.names(), std::slice::from_ref(&sb.name));
    let own = g.env(&sb.name).unwrap();

    let connect = dial(&own, &node, "/docker");
    let play = async {
        let env = env_of(&g, &vm.name).await;
        assert_eq!(
            env["ETHER_SERVICES_URL"],
            format!("ws://{}", node.gateway())
        );
        // No token is in the VM: its egress adds it.
        assert!(!env.values().any(|v| v.contains("ert1.")), "{env:?}");
        let mut line = dial(&env, &node, "/services").await.unwrap();
        let id = asked(&mut line).await;
        // Nobody else can take the connection, and nobody can take it twice.
        let path = format!("/services/stream/{id}");
        assert_eq!(dial(&own, &node, &path).await.unwrap_err().0, 403);
        let s = dial(&env, &node, &path).await.unwrap();
        assert_eq!(dial(&env, &node, &path).await.unwrap_err().0, 404);
        (env, line, s)
    };
    let (a, (env, mut line, mut b)) = tokio::join!(connect, play);
    let mut a = a.unwrap();
    let made = g.inspect(&vm).await.unwrap().unwrap();
    assert_eq!(made.label(LABEL_SERVES), Some(sb.name.as_str()));
    assert_eq!(
        made.image.as_deref(),
        Some(ether_sandbox::services_image::image())
    );

    // Bytes go both ways; one half ends, and the other still goes on.
    let part = vec![7u8; 64 * 1024];
    a.send(Message::Binary(part.clone().into())).await.unwrap();
    a.send(Message::Text("end".into())).await.unwrap();
    assert_eq!(next(&mut b).await.unwrap().into_data(), part);
    assert!(next(&mut b).await.unwrap().is_text());
    b.send(Message::Binary("answer".into())).await.unwrap();
    assert_eq!(next(&mut a).await.unwrap().into_data(), "answer");
    b.send(Message::Text("end".into())).await.unwrap();
    assert!(next(&mut a).await.unwrap().is_text());
    assert!(next(&mut a).await.is_none());
    assert!(next(&mut b).await.is_none());

    // The next connection uses the same VM. A cut at one end reaches the
    // other.
    let (a, b) = tokio::join!(dial(&own, &node, "/docker"), async {
        let id = asked(&mut line).await;
        dial(&env, &node, &format!("/services/stream/{id}")).await
    });
    drop(b.unwrap());
    assert!(next(&mut a.unwrap()).await.is_none());
    assert_eq!(g.creates(), 2);

    // Each VM has only its own way in.
    assert_eq!(dial(&own, &node, "/services").await.unwrap_err().0, 403);
    assert_eq!(dial(&env, &node, "/docker").await.unwrap_err().0, 409);

    // Docker ends with the run.
    drop(r);
    let (status, why) = dial(&own, &node, "/docker").await.unwrap_err();
    assert_eq!(status, 409);
    assert!(why.contains("not available"), "{why}");
    run_tokens::finish(token).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_project_with_docker_off_has_no_way_to_it() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4));
    for (run, docker) in [("run-svc-on", true), ("run-svc-off", false)] {
        let mut spec = spec(&node, g.clone(), run, &format!("token-{run}")).await;
        spec.docker = docker.then(Size::default);
        let r = Remote::start(spec).await.unwrap();
        let own = g.env(r.sandbox()).unwrap();
        // The runner makes the Docker socket only with this name.
        assert_eq!(own.contains_key("ETHER_DOCKER"), docker);
        if !docker {
            let creates = g.creates();
            assert_eq!(dial(&own, &node, "/docker").await.unwrap_err().0, 409);
            assert_eq!(g.creates(), creates);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_services_vm_that_slept_or_ended_serves_the_next_run() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4));
    let r = Remote::start(spec(&node, g.clone(), "run-svc-2", "services-test-token-2").await)
        .await
        .unwrap();
    let sb = SandboxRef {
        name: r.sandbox().into(),
        kind: SandboxKind::Microsandbox,
    };
    let vm = sandbox::services_of(&sb).unwrap();
    let own = g.env(&sb.name).unwrap();
    for (state, creates) in [
        (None, 2),
        (Some(SandboxState::Suspended), 2),
        (Some(SandboxState::Stopped), 3),
        // It runs, and takes no new rules: it is of no use.
        (Some(SandboxState::Running), 4),
    ] {
        match state {
            Some(SandboxState::Suspended) => g.stop(&vm).await.unwrap(),
            Some(s) => {
                g.destroy(&vm).await.unwrap();
                g.insert(&vm.name, BTreeMap::new(), s);
            }
            None => {}
        }
        let ask = dial(&own, &node, "/docker");
        let play = async {
            // The way in is not the subject here: the VM has its token.
            tokio::time::timeout(GUARD, async {
                loop {
                    let i = g.inspect(&vm).await.unwrap();
                    if g.creates() == creates && i.is_some_and(|i| i.state == SandboxState::Running)
                    {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("the services VM runs");
            let token = ether_runner_link::token::issue(
                &node.app().runner_link,
                "dep-1",
                "default",
                "x",
                &vm.name,
                1,
            )
            .await
            .unwrap();
            let to = async |path: &str| {
                let mut req = format!("ws://{}{path}", node.gateway())
                    .into_client_request()
                    .unwrap();
                req.headers_mut()
                    .insert("authorization", format!("Bearer {token}").parse().unwrap());
                let tcp = TcpStream::connect(node.gateway()).await.unwrap();
                tokio_tungstenite::client_async(req, tcp).await.unwrap().0
            };
            let mut line = to("/services").await;
            let id = asked(&mut line).await;
            (to(&format!("/services/stream/{id}")).await, line)
        };
        let (a, b) = tokio::join!(ask, play);
        assert!(a.is_ok(), "{state:?}");
        assert_eq!(g.creates(), creates, "{state:?}");
        // The VM ends: the node has no line of it once the connection ends.
        let (_, mut line) = b;
        line.close(None).await.unwrap();
        tokio::time::timeout(GUARD, async {
            while line.next().await.is_some_and(|m| m.is_ok()) {}
        })
        .await
        .expect("the node closes the line");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_services_vm_does_not_start_after_the_run_ended() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let g = Arc::new(FakeGroup::new(SandboxKind::Microsandbox, 4));
    let r = Remote::start(spec(&node, g.clone(), "run-svc-4", "services-test-token-4").await)
        .await
        .unwrap();
    let name = r.sandbox().to_string();
    let own = g.env(&name).unwrap();
    // The download of the image is slow; the run ends in that time.
    let slow = g.images.write().await;
    let (got, ()) = tokio::join!(dial(&own, &node, "/docker"), async {
        tokio::time::timeout(GUARD, async {
            while g.image_asks.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the start begins");
        drop(r);
        drop(slow);
    });
    let (status, why) = got.unwrap_err();
    assert_eq!(status, 502);
    assert!(why.contains("ended"), "{why}");
    assert_eq!(g.names(), [name], "no services VM without its run");
    assert_eq!(g.creates(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_key_of_a_services_vm_opens_only_package_hosts() {
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let feed = axum::Router::new().fallback(|| async { "a package" });
    tokio::spawn(async move { axum::serve(l, feed).await.unwrap() });
    let egress = ether::egress::gateway(
        node.app(),
        "dep-1",
        EgressConfig {
            feeds: vec![FeedHost {
                host: "packages.example.test".into(),
                path: None,
                upstream: Some(base),
            }],
            ..Default::default()
        },
    );
    let token = "services-test-token-3";
    run_tokens::open(token, route());
    let (own, svc) = (egress_gw::new_key(), egress_gw::new_key());
    assert!(run_tokens::bind_egress(token, &own, "sb-3"));
    // Only next to the sandbox of the run.
    assert!(!run_tokens::bind_services(token, &svc, "sb-4-svc", "sb-4"));
    assert!(run_tokens::bind_services(token, &svc, "sb-3-svc", "sb-3"));
    let send = async |sandbox: &str, key: &str, host: &str| {
        let call = RuledCall {
            sandbox: sandbox.into(),
            key: Some(Secret::new(key.to_string())),
            host: host.into(),
            plain: false,
        };
        let req = Request::builder()
            .uri("/acme/app")
            .body(axum::body::Body::empty())
            .unwrap();
        let (head, body) = egress.serve_ruled(call, req).await.into_parts();
        let body = axum::body::to_bytes(body, 1 << 16).await.unwrap();
        (
            head.status.as_u16(),
            String::from_utf8_lossy(&body).into_owned(),
        )
    };
    assert_eq!(
        send("sb-3-svc", &svc, "packages.example.test").await,
        (200, "a package".into())
    );
    for host in ["github.com", "api.github.com", "dev.azure.com"] {
        let (status, why) = send("sb-3-svc", &svc, host).await;
        assert_eq!(status, 403, "{host}");
        assert!(why.contains("only registries and package hosts"), "{why}");
    }
    // A key is good only from its own VM.
    let (status, why) = send("sb-3", &svc, "packages.example.test").await;
    assert_eq!(status, 403, "{why}");
    let (status, why) = send("sb-3-svc", &own, "packages.example.test").await;
    assert_eq!(status, 403, "{why}");
    run_tokens::finish(token).await;
    assert_eq!(send("sb-3-svc", &svc, "packages.example.test").await.0, 403);
}

/// Both images in microsandbox, with the real runner, the real egress layer
/// and the real package hosts. The setup command of the "project" is
/// `services/proof/engine.sh`: what an agent does with Docker.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs msb with both images, and the network"]
async fn an_agent_uses_docker_in_a_real_sandbox() {
    let proof = include_str!("../../../services/proof/engine.sh").replace("\r\n", "\n");
    let tmp = TempDir::new().unwrap();
    let node = start(&tmp).await;
    let names: Vec<_> = ether_egress::settings::feeds::PRESETS
        .iter()
        .map(|p| p.name)
        .collect();
    let cfg = EgressConfig {
        feeds: ether_egress::settings::feeds::parse(&names.join(",")).unwrap(),
        ..Default::default()
    };
    let egress = ether::egress::gateway(node.app(), "dep-1", cfg.clone());
    let proxy = EgressProxy::new();
    assert!(proxy.set_hooks(egress.clone()));
    let home = std::env::var_os("ETHER_TEST_MSB_HOME").map(Into::into);
    let g = Arc::new(sandbox::LocalGroup::new(
        vec![(
            SandboxKind::Microsandbox,
            Arc::new(sandbox::msb::MsbGroup::new(home, vec![], proxy, 4)) as Arc<dyn SandboxGroup>,
        )],
        4,
    ));
    let token = "services-test-token-4";
    let run = format!("run-svc-{}", egress_gw::new_key()[..8].to_lowercase());
    let mut s = spec(&node, g.clone(), &run, token).await;
    s.image = ether_sandbox::sandbox_image::reference().into();
    s.command = vec!["ether-runner".into()];
    s.egress = Some(SandboxEgress {
        ruled: ether_egress::settings::ruled::ruled_hosts(&cfg),
        bypass: vec![],
        github: "none".into(),
        key: Secret::new(egress_gw::new_key()),
        trust: Trust::Pem(egress.ca().await.unwrap().cert_pem().to_string()),
        rewrite_to: None,
    });
    s.stage = Stage {
        work: ether_run_sandboxes::remote::folders(SandboxKind::Microsandbox)
            .0
            .into(),
        model: "echo".into(),
        api: "openai-completions".into(),
        setup: Some(StageSetup {
            command: format!(
                // A file: `docker exec` reads the input of the script.
                "cat > /tmp/engine.sh <<'PROOF'\n{proof}\nPROOF\nbash /tmp/engine.sh"
            ),
            limit_ms: 240_000,
        }),
        ..Default::default()
    };
    let sb = SandboxRef {
        name: sandbox::sandbox_name("dep-1", &run, 1),
        kind: SandboxKind::Microsandbox,
    };
    let ended = async {
        let mut r = Remote::start(s).await?;
        while let Some(v) = r.next().await {
            println!("{v}");
            let text = v["detail"].as_str().unwrap_or("no detail").to_string();
            if v["state"] == "failed" || v["type"] == "error" {
                return Err(text);
            }
            if v["what"] == "command" && v["state"] == "done" {
                let whole = text
                    .lines()
                    .last()
                    .is_some_and(|l| l.starts_with("== done"));
                return if whole { Ok(()) } else { Err(text) };
            }
        }
        Err(r.exit_reason())
    };
    let ended = tokio::time::timeout(Duration::from_secs(300), ended).await;
    g.destroy(&sb).await.unwrap();
    run_tokens::finish(token).await;
    if let Err(e) = ended.expect("the proof ends") {
        panic!("{e}");
    }
}
