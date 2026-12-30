//! Azure OpenAI with the managed identity of the node, direct to Foundry and
//! through an Azure AI Gateway, against a fake Azure on loopback.

use std::sync::Arc;

use ether_data::types::AzureMode;
use ether_testkit::Client;
use ether_testkit::fake_azure::{Azure, FOUNDRY, GATEWAY, LIFE};
use serde_json::{Value, json};

use crate::World;

const COGNITIVE: &str = "https://cognitiveservices.azure.com";
const AI_GATEWAY: &str = "https://ai.gateway.azure.com";

/// A fake Azure that the models of `w` use.
async fn azure(w: &World) -> Arc<Azure> {
    Azure::start(|e, id, now, url| w.hosts.azure.set_fake(e, id, now, url)).await
}

/// The message of a refused POST /backends.
async fn refused(c: &mut Client, body: Value) -> String {
    let (s, v) = c.send("POST", "/backends", Some(body.clone())).await;
    assert!(s.is_client_error(), "{body}: {s} {v}");
    v.to_string()
}

fn direct(model: &str) -> Value {
    json!({"name": "Luna", "kind": "azure_openai", "azure": "foundry", "base_url": FOUNDRY,
        "models": [model], "default_model": model, "catalog": {model: "gpt-6-luna"}})
}

fn through_gateway(alias: &str) -> Value {
    json!({"name": "Luna", "kind": "azure_openai", "azure": "ai_gateway", "base_url": GATEWAY,
        "models": [alias], "default_model": alias, "catalog": {alias: "gpt-6-luna"}})
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_connects_a_shared_azure_model_without_a_key() {
    let w = World::new("azure-connect").await;
    let az = azure(&w).await;
    let mut ana = w.client(&w.ana);

    // Direct to Foundry: the name is a known one, so there is no choice.
    let mut b = direct("gpt-6-luna");
    b["catalog"] = json!({});
    let b = ana.ok("POST", "/backends", Some(b)).await;
    assert_eq!(b["base_url"], format!("{FOUNDRY}/openai/v1"));
    assert_eq!(b["azure"], "foundry");
    assert_eq!(b["catalog"], json!({"gpt-6-luna": "gpt-6-luna"}));
    assert_eq!(
        (&b["has_secret"], &b["person"]),
        (&json!(false), &Value::Null)
    );
    assert_eq!(az.asked(), [COGNITIVE]);

    // Through the gateway, with an alias and the full URL of its catalog.
    let mut g = through_gateway("support/assistant");
    g["base_url"] = format!("{GATEWAY}/default/models/openai/v1/responses").into();
    let g = ana.ok("POST", "/backends", Some(g)).await;
    assert_eq!(g["base_url"], format!("{GATEWAY}/default/models/openai/v1"));
    assert_eq!(g["azure"], "ai_gateway");
    assert_eq!(g["catalog"], json!({"support/assistant": "gpt-6-luna"}));
    assert_eq!(az.asked(), [COGNITIVE, AI_GATEWAY]);

    // Refused before any call to Azure.
    let calls = az.calls().len();
    assert_eq!(calls, 2);
    let with = |k: &str, v: Value| {
        let mut b = direct("fast");
        b[k] = v;
        b
    };
    for (body, why) in [
        (with("azure", Value::Null), "choose the connection"),
        (with("base_url", Value::Null), "not a URL"),
        (
            with("base_url", json!(GATEWAY)),
            "Azure AI Gateway, not of a Foundry",
        ),
        (
            with("base_url", json!("https://evil.example.com")),
            "not the address of a Foundry",
        ),
        (
            with("azure", json!("ai_gateway")),
            "Foundry resource, not of an Azure AI Gateway",
        ),
        (with("secret", json!("sk-1")), "takes no API key"),
        (with("personal", json!(true)), "a model of your own"),
        (
            with("catalog", json!({})),
            "choose which Azure OpenAI model fast is",
        ),
        (with("catalog", json!({"fast": "claude-9"})), "choose which"),
        (with("default_model", json!("")), "deployment name"),
    ] {
        let said = refused(&mut ana, body.clone()).await;
        assert!(said.contains(why), "{body}: {said}");
    }
    let mut ben = w.client(&w.ben);
    let said = refused(&mut ben, direct("fast")).await;
    assert!(said.contains("only an owner"), "{said}");
    assert_eq!(az.calls().len(), calls);

    // The answers of Azure say what to do.
    for (body, why) in [
        (direct("nope"), vec!["(404)", "Check the deployment name"]),
        (
            direct("denied"),
            vec!["(403)", "data action", "Cognitive Services OpenAI User"],
        ),
        (
            through_gateway("denied"),
            vec!["(403)", "AI Gateway Models User"],
        ),
        (
            through_gateway("nope"),
            vec!["(404)", "lists the Responses API"],
        ),
        (direct("broken"), vec!["(500)", "The backend failed."]),
        (direct("moved"), vec!["redirect (307)"]),
    ] {
        let said = refused(&mut ana, body.clone()).await;
        for w in why {
            assert!(said.contains(w), "{body}: {said}");
        }
        assert!(!said.contains("az-token"), "{said}");
    }
    // The gateway's failures never became a direct call.
    let paths: Vec<String> = az.calls()[calls..].iter().map(|c| c.path.clone()).collect();
    let (f, g) = (
        "/openai/v1/responses",
        "/default/models/openai/v1/responses",
    );
    assert_eq!(paths, [f, f, g, g, f, f]);

    // Nothing of a refused one is kept.
    let list = ana.ok("GET", "/backends", None).await;
    assert_eq!(list.as_array().unwrap().len(), 2);
    let known = ana.ok("GET", "/azure-models", None).await;
    assert!(known.as_array().unwrap().contains(&json!("gpt-6-luna")));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_with_no_managed_identity_says_so() {
    let w = World::new("azure-no-identity").await;
    let az = azure(&w).await;
    let mut ana = w.client(&w.ana);
    az.state.lock().unwrap().no_identity = true;
    let said = refused(&mut ana, direct("gpt-6-luna")).await;
    assert!(said.contains("no Azure token"), "{said}");
    assert!(said.contains("Identity not found"), "{said}");
    assert!(az.calls().is_empty());
}

/// The token goes to the service that it is for, and to no other place.
#[tokio::test]
async fn a_token_is_used_until_it_ends_or_is_refused() {
    let w = World::new("azure-token").await;
    let az = azure(&w).await;
    let send = async |mode, base: &str, model: &str| {
        let body = json!({"model": model, "input": "hi", "store": false}).to_string();
        w.hosts.azure.send(mode, base, body).await
    };
    for (mode, base, model, audience) in [
        (AzureMode::Foundry, FOUNDRY, "fast", COGNITIVE),
        (
            AzureMode::AiGateway,
            GATEWAY,
            "support/assistant",
            AI_GATEWAY,
        ),
    ] {
        let status = async |model| send(mode, base, model).await.unwrap().status().as_u16();
        let before = az.asked().len();
        assert_eq!(status(model).await, 200);
        assert_eq!(status(model).await, 200);
        assert_eq!(az.asked()[before..], [audience]);
        az.state.lock().unwrap().now += LIFE;
        assert_eq!(status(model).await, 200);
        assert_eq!(az.asked()[before..], [audience, audience]);
        // The answer comes as it is, and the next call has a new token.
        assert_eq!(status("refused").await, 401);
        assert_eq!(status(model).await, 200);
        assert_eq!(az.asked()[before..], [audience; 3]);

        let e = send(mode, base, "moved").await.unwrap_err();
        assert!(e.contains("redirect (307)") && !e.contains("az-token"));
        assert!(az.calls().iter().all(|c| c.path != "/stolen"));
        let calls = az.calls().len();
        let evil = "https://evil.example.com/openai/v1";
        assert!(send(mode, evil, model).await.is_err());
        assert_eq!(az.calls().len(), calls);
    }
}
