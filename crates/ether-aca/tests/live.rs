//! A test against a real ACA sandbox group. Ignored by default; it makes
//! and deletes one sandbox.
//!
//! ```text
//! ETHER_ACA_TEST_GROUP=/subscriptions/<sub>/resourceGroups/<rg>/providers/Microsoft.App/sandboxGroups/<name> \
//! ETHER_ACA_TEST_REGION=<region> \
//! cargo test -p ether-aca --test live -- --ignored --nocapture
//! ```
//!
//! Optional:
//!
//! - `ETHER_ACA_TEST_ENDPOINT`: the data-plane host (default: the regional
//!   host of `ETHER_ACA_TEST_REGION`, else the global host).
//! - `ETHER_ACA_TEST_AUTH`: `cli` (default; the Azure CLI's account) or
//!   `managed` (with `ETHER_AZURE_CLIENT_ID` for a user-assigned identity).
//! - `ETHER_ACA_TEST_API_VERSION`: another data-plane API version.
//! - `ETHER_ACA_TEST_IMAGE`: a public disk image name (default `ubuntu`).
//!
//! The caller needs "Container Apps SandboxGroup Data Owner" on the group.

use std::time::Duration;

use ether_aca::auth::{AzureCli, managed};
use ether_aca::model::{CreateSandbox, SandboxSource, SandboxState, ShellCommand};
use ether_aca::{AcaClient, DEFAULT_ENDPOINT, GroupId, regional_endpoint};
use ether_bucket::CachedToken;
use ether_bucket::token::system_clock;

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

#[tokio::test]
#[ignore = "needs a real ACA sandbox group: set ETHER_ACA_TEST_GROUP"]
async fn create_exec_list_delete_on_a_real_group() {
    let Some(group) = env("ETHER_ACA_TEST_GROUP") else {
        panic!("set ETHER_ACA_TEST_GROUP to the sandbox group's resource ID");
    };
    let group = GroupId::parse(&group).unwrap();
    let endpoint = env("ETHER_ACA_TEST_ENDPOINT").unwrap_or_else(|| {
        env("ETHER_ACA_TEST_REGION")
            .map(|r| regional_endpoint(&r))
            .unwrap_or_else(|| DEFAULT_ENDPOINT.into())
    });
    let clock = system_clock();
    let token = match env("ETHER_ACA_TEST_AUTH").as_deref().unwrap_or("cli") {
        "managed" => CachedToken::new(
            managed(env("ETHER_AZURE_CLIENT_ID"), env, clock.clone()),
            clock,
        ),
        _ => CachedToken::new(
            AzureCli {
                clock: clock.clone(),
            },
            clock,
        ),
    };
    let mut c = AcaClient::new(&endpoint, &group, token).unwrap();
    if let Some(v) = env("ETHER_ACA_TEST_API_VERSION") {
        c = c.with_api_version(v);
    }

    let mark = format!(
        "t{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
    );
    let mut req = CreateSandbox {
        sources_ref: Some(SandboxSource::public_image(
            env("ETHER_ACA_TEST_IMAGE").unwrap_or_else(|| "ubuntu".into()),
        )),
        ..Default::default()
    };
    req.labels.insert("ether-test".into(), mark.clone());
    let sb = c.create(&req).await.unwrap();
    eprintln!("created {} ({:?})", sb.id, sb.state);

    // From here on, delete the sandbox whatever happens.
    let outcome = async {
        let s = c
            .wait_for_state(
                &sb.id,
                &[SandboxState::Running],
                Duration::from_secs(300),
                Duration::from_secs(3),
            )
            .await?;
        eprintln!("running in {:?}", s.region);
        let r = c
            .exec_shell(&sb.id, &ShellCommand::new("echo ether"))
            .await?;
        assert_eq!((r.exit_code, r.stdout.trim()), (0, "ether"), "{r:?}");
        let found = c.list(&[("ether-test", mark.as_str())]).await?;
        assert_eq!(
            found.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            [sb.id.as_str()]
        );
        Ok::<_, ether_aca::AcaError>(())
    }
    .await;

    let deleted = c.delete(&sb.id).await;
    if deleted.is_ok() {
        c.wait_deleted(&sb.id, Duration::from_secs(300), Duration::from_secs(3))
            .await
            .unwrap();
    }
    outcome.unwrap();
    deleted.unwrap();
}
