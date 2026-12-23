//! Azure OpenAI models with the managed identity of the node: no API key.
//!
//! One backend kind (`azure_openai`) with two connections ([`AzureMode`]):
//! direct to a Foundry resource, or through an Azure AI Gateway. Both use the
//! Responses API of Azure OpenAI v1, the same transport and the same token
//! cache. The connection decides which hosts the endpoint may have and which
//! resource the token is for; there is no setting for the resource. A token
//! therefore goes only to a host of the service that it is for:
//!
//! - [`endpoint`] takes only an `https` URL on a host of the connection. The
//!   gateway checks the stored endpoint again for each run.
//! - The client follows no redirects.
//! - A gateway connection never falls back to the direct one, or to a key.
//!
//! The token is the node's own (`ETHER_AZURE_CLIENT_ID` picks a
//! user-assigned identity). It does not depend on the sign-in of a person or
//! on an agent's Agent ID, and it never enters a sandbox.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use ether_bucket::entra::{Managed, ManagedEndpoint};
use ether_bucket::token::{CachedToken, Clock, system_clock};
use serde_json::{Value, json};

use crate::types::AzureMode;

/// The path of the one model endpoint, after the base of [`endpoint`].
pub const RESPONSES: &str = "responses";

/// The base path of Azure OpenAI v1 on a Foundry resource.
const FOUNDRY_BASE: &str = "/openai/v1";
/// The base path that an Azure AI Gateway gives its models by default.
const GATEWAY_BASE: &str = "/default/models/openai/v1";

const FOUNDRY_HOSTS: [&str; 3] = [
    ".openai.azure.com",
    ".services.ai.azure.com",
    ".cognitiveservices.azure.com",
];
const GATEWAY_HOST: &str = ".ai.gateway.azure.com";

impl AzureMode {
    /// The resource of the managed identity token.
    pub fn resource(self) -> &'static str {
        match self {
            AzureMode::Foundry => "https://cognitiveservices.azure.com",
            AzureMode::AiGateway => "https://ai.gateway.azure.com",
        }
    }

    /// Whether `host` belongs to the service that [`Self::resource`] names.
    fn owns(self, host: &str) -> bool {
        let label = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        };
        match self {
            AzureMode::Foundry => FOUNDRY_HOSTS
                .iter()
                .any(|h| host.strip_suffix(h).is_some_and(label)),
            // A gateway name, with or without a region part.
            AzureMode::AiGateway => host
                .strip_suffix(GATEWAY_HOST)
                .is_some_and(|name| name.split('.').all(label)),
        }
    }
}

/// The API base of the endpoint that a person gives: the bare host, the base,
/// or the full URL of the Responses API. The error says what to enter.
pub fn endpoint(mode: AzureMode, url: &str) -> Result<String, String> {
    let example = match mode {
        AzureMode::Foundry => "https://<resource>.openai.azure.com",
        AzureMode::AiGateway => {
            "https://<gateway>.ai.gateway.azure.com/default/models/openai/v1/responses"
        }
    };
    let refuse = |why: &str| Err(format!("{why}: enter it as {example}"));
    let given = url.trim();
    let Ok(u) = reqwest::Url::parse(given) else {
        return refuse("the endpoint is not a URL");
    };
    if u.scheme() != "https" || u.port().is_some() {
        return refuse("the endpoint must be https, on the normal port");
    }
    if !u.username().is_empty() || u.password().is_some() {
        return refuse("the endpoint must have no user name or password");
    }
    if u.query().is_some() || u.fragment().is_some() {
        return refuse("the endpoint must have no query");
    }
    let host = u.host_str().unwrap_or_default();
    if !mode.owns(host) {
        let other = match mode {
            AzureMode::Foundry => AzureMode::AiGateway,
            AzureMode::AiGateway => AzureMode::Foundry,
        };
        return refuse(match (other.owns(host), mode) {
            (true, AzureMode::Foundry) => {
                "this is the address of an Azure AI Gateway, not of a Foundry resource"
            }
            (true, AzureMode::AiGateway) => {
                "this is the address of a Foundry resource, not of an Azure AI Gateway"
            }
            (false, AzureMode::Foundry) => "this is not the address of a Foundry resource",
            (false, AzureMode::AiGateway) => "this is not the address of an Azure AI Gateway",
        });
    }
    let path = u.path().trim_end_matches('/');
    if path.ends_with("/chat/completions") || path.ends_with("/messages") {
        return refuse("Ether uses the Responses API here, and this is the URL of another API");
    }
    let base = path.strip_suffix("/responses").unwrap_or(path);
    let base = match (mode, base) {
        (AzureMode::Foundry, "" | "/openai" | FOUNDRY_BASE) => FOUNDRY_BASE,
        (AzureMode::Foundry, _) => return refuse("the endpoint has an unknown path"),
        (AzureMode::AiGateway, "") => GATEWAY_BASE,
        // The path of an alias comes from the gateway's catalog.
        (AzureMode::AiGateway, p)
            if p.ends_with("/v1")
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/-_.".contains(&b))
                && !p[1..].split('/').any(|s| s.is_empty()) =>
        {
            p
        }
        (AzureMode::AiGateway, _) => return refuse("the endpoint has an unknown path"),
    };
    Ok(format!("https://{host}{base}"))
}

/// A JSON value with each key once in an object. A body with a key twice
/// could mean one thing here and another thing at the service.
struct Once(Value);

impl<'de> serde::Deserialize<'de> for Once {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Once;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_bool<E>(self, v: bool) -> Result<Once, E> {
                Ok(Once(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Once, E> {
                Ok(Once(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Once, E> {
                Ok(Once(v.into()))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Once, E> {
                Ok(Once(v.into()))
            }
            fn visit_str<E>(self, v: &str) -> Result<Once, E> {
                Ok(Once(v.into()))
            }
            fn visit_unit<E>(self) -> Result<Once, E> {
                Ok(Once(Value::Null))
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<Once, A::Error> {
                let mut out = Vec::new();
                while let Some(Once(v)) = a.next_element()? {
                    out.push(v);
                }
                Ok(Once(Value::Array(out)))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<Once, A::Error> {
                let mut out = serde_json::Map::new();
                while let Some((k, Once(v))) = a.next_entry::<String, Once>()? {
                    if out.contains_key(&k) {
                        return Err(serde::de::Error::custom("a key is there twice"));
                    }
                    out.insert(k, v);
                }
                Ok(Once(Value::Object(out)))
            }
        }
        d.deserialize_any(V)
    }
}

/// Whether a run may send `body`. All runs share the node's identity, so a
/// run gets only the models of its backend, and nothing that the service
/// keeps for later or fetches from another place: that would go around the
/// network rules of the sandbox.
pub fn allowed(models: &[String], body: &[u8]) -> Result<(), String> {
    let Once(v) =
        serde_json::from_slice(body).map_err(|e| format!("the request is not good JSON: {e}"))?;
    let model = v["model"].as_str().unwrap_or_default();
    if !models.iter().any(|m| m == model) {
        return Err(format!("{model:?} is not a model of this backend"));
    }
    if v["store"] != json!(false) {
        return Err("Ether lets the service store nothing: send \"store\": false".into());
    }
    for k in [
        "background",
        "previous_response_id",
        "conversation",
        "prompt",
    ] {
        if !matches!(v[k], Value::Null | Value::Bool(false)) {
            return Err(format!("Ether does not pass on {k}"));
        }
    }
    tools(&v["tools"])?;
    parts(&v["input"])
}

/// Only tools that run in the sandbox.
fn tools(v: &Value) -> Result<(), String> {
    for t in v.as_array().into_iter().flatten() {
        if !matches!(t["type"].as_str(), Some("function" | "custom")) {
            return Err(format!(
                "Ether does not pass on a tool of the type {}: the service would run it",
                t["type"]
            ));
        }
    }
    Ok(())
}

/// Only content that is in the request itself.
fn parts(v: &Value) -> Result<(), String> {
    match v {
        Value::Array(a) => a.iter().try_for_each(parts),
        Value::Object(o) => o.iter().try_for_each(|(k, v)| match k.as_str() {
            // The definitions of tools hold names of any kind.
            "tools" => tools(v),
            "file_url" | "file_id" if !v.is_null() => Err(format!("Ether does not pass on {k}")),
            "image_url" if !v.is_null() && !v.as_str().is_some_and(|s| s.starts_with("data:")) => {
                Err("Ether passes on an image only as a data: URL".into())
            }
            "type" if v == "item_reference" => {
                Err("Ether does not pass on a reference to a stored item".into())
            }
            _ => parts(v),
        }),
        _ => Ok(()),
    }
}

/// Where the tokens and (in a test) the services are.
struct Setup {
    tokens: [CachedToken; 2],
    /// In a test: the address in place of `https://<host>`.
    upstream: Option<String>,
}

/// The connection to Azure of this node: the client and the tokens.
pub struct AzureModels {
    http: reqwest::Client,
    setup: Mutex<Arc<Setup>>,
}

impl Default for AzureModels {
    fn default() -> Self {
        Self::from_env(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
    }
}

impl AzureModels {
    /// The managed identity of `env`: `IDENTITY_ENDPOINT` on Container Apps,
    /// else the metadata service of the machine.
    pub fn from_env(env: impl Fn(&str) -> Option<String>) -> Self {
        AzureModels {
            // No redirects: the token is only for the host of the endpoint.
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .read_timeout(crate::gateway::SILENCE)
                .build()
                .expect("the HTTP client builds"),
            setup: Mutex::new(Arc::new(setup(
                ManagedEndpoint::from_env(&env),
                env("ETHER_AZURE_CLIENT_ID"),
                system_clock(),
                None,
            ))),
        }
    }

    /// Uses a fake identity endpoint, a clock (Unix seconds) and a fake
    /// service. For tests.
    pub fn set_fake(
        &self,
        identity: ManagedEndpoint,
        client_id: Option<String>,
        clock: Clock,
        upstream: &str,
    ) {
        *self.setup.lock().expect("lock") =
            Arc::new(setup(identity, client_id, clock, Some(upstream.into())));
    }

    /// Calls the Responses API at `base` (from [`endpoint`]) and gives the
    /// answer as it comes. The error is for a person, with no token in it.
    pub async fn send(
        &self,
        mode: AzureMode,
        base: &str,
        body: impl Into<reqwest::Body>,
    ) -> Result<reqwest::Response, String> {
        // Checked at each call: the token goes only to its own service.
        let base = endpoint(mode, base)?;
        let setup = self.setup.lock().expect("lock").clone();
        let tokens = &setup.tokens[mode as usize];
        let token = tokens.get().await.map_err(|e| {
            format!("Ether has no Azure token for this model, so it did not call it ({e})")
        })?;
        let url = match &setup.upstream {
            Some(fake) => {
                let path = base.split_once("//").and_then(|(_, r)| r.split_once('/'));
                format!("{fake}/{}/{RESPONSES}", path.map_or("", |(_, p)| p))
            }
            None => format!("{base}/{RESPONSES}"),
        };
        let resp = self
            .http
            .post(url)
            .header("content-type", "application/json")
            .bearer_auth(&token)
            .body(body)
            .send()
            .await
            .map_err(|e| format!("the Azure endpoint does not answer: {}", e.without_url()))?;
        if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
            // The answer goes back as it is; the next call gets a new token.
            tokens.forget(&token);
        }
        if resp.status().is_redirection() {
            return Err(format!(
                "the Azure endpoint answered with a redirect ({}), and Ether does not follow it",
                resp.status().as_u16()
            ));
        }
        Ok(resp)
    }

    /// Asks the model for a few words, before the backend is saved: this
    /// finds a wrong name, a missing role, and an alias with no Responses API.
    pub async fn check(&self, mode: AzureMode, base: &str, model: &str) -> Result<(), String> {
        // 16 is the least that the Responses API takes.
        let body = json!({"model": model, "input": "Reply with OK.", "max_output_tokens": 16, "store": false});
        let asked = async {
            let resp = self.send(mode, base, body.to_string()).await?;
            let status = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            Ok::<_, String>((status, text))
        };
        let (status, text) = tokio::time::timeout(Duration::from_secs(60), asked)
            .await
            .map_err(|_| "the model did not answer in 60 seconds".to_string())??;
        if (200..300).contains(&status) {
            return Ok(());
        }
        let hint = match (status, mode) {
            (401 | 403, AzureMode::Foundry) => {
                "Give the node's managed identity the role Cognitive Services OpenAI User on the Foundry resource. A new role can take some minutes."
            }
            (401 | 403, AzureMode::AiGateway) => {
                "Give the node's managed identity the role AI Gateway Models User on the alias, and check that the gateway's own identity may use the Foundry resource. A new role can take some minutes."
            }
            (404, AzureMode::Foundry) => "Check the deployment name.",
            (404, AzureMode::AiGateway) => {
                "Check the alias, and that its page in the gateway's catalog lists the Responses API."
            }
            (429, _) => "The model has no free quota now. Try again later.",
            _ => "",
        };
        let said = said(&text);
        Err([
            format!("{model} answered with an error ({status})."),
            said,
            hint.into(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" "))
    }
}

fn setup(
    endpoint: ManagedEndpoint,
    client_id: Option<String>,
    clock: Clock,
    upstream: Option<String>,
) -> Setup {
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .expect("the HTTP client builds");
    let token = |mode: AzureMode| {
        CachedToken::new(
            Managed {
                http: http.clone(),
                endpoint: endpoint.clone(),
                client_id: client_id.clone(),
                resource: Some(mode.resource().into()),
                clock: clock.clone(),
            },
            clock.clone(),
        )
    };
    Setup {
        // In the order of `AzureMode`.
        tokens: [token(AzureMode::Foundry), token(AzureMode::AiGateway)],
        upstream,
    }
}

/// The message of an error answer, on one line.
fn said(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let m = v["error"]["message"].as_str().or(v["message"].as_str());
    let line = m
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut cut: String = line.chars().take(300).collect();
    if !cut.is_empty() && !cut.ends_with(['.', '!', '?']) {
        cut.push('.');
    }
    cut
}

#[cfg(test)]
mod tests {
    use super::*;
    use AzureMode::*;

    #[test]
    fn an_endpoint_is_the_host_the_base_or_the_full_url() {
        for (mode, given, base) in [
            (
                Foundry,
                "https://acme.openai.azure.com",
                "https://acme.openai.azure.com/openai/v1",
            ),
            (
                Foundry,
                " https://ACME.openai.azure.com/openai/v1/ ",
                "https://acme.openai.azure.com/openai/v1",
            ),
            (
                Foundry,
                "https://acme.services.ai.azure.com/openai/v1/responses",
                "https://acme.services.ai.azure.com/openai/v1",
            ),
            (
                Foundry,
                "https://acme.cognitiveservices.azure.com/",
                "https://acme.cognitiveservices.azure.com/openai/v1",
            ),
            (
                AiGateway,
                "https://gw.ai.gateway.azure.com",
                "https://gw.ai.gateway.azure.com/default/models/openai/v1",
            ),
            (
                AiGateway,
                "https://gw.eastus2-01.ai.gateway.azure.com/default/models/openai/v1/responses",
                "https://gw.eastus2-01.ai.gateway.azure.com/default/models/openai/v1",
            ),
            (
                AiGateway,
                "https://gw.ai.gateway.azure.com/default/models/v1/responses",
                "https://gw.ai.gateway.azure.com/default/models/v1",
            ),
        ] {
            assert_eq!(endpoint(mode, given).as_deref(), Ok(base), "{given}");
            assert_eq!(endpoint(mode, base).as_deref(), Ok(base), "{base}");
        }
    }

    #[test]
    fn a_token_goes_only_to_the_hosts_of_its_own_service() {
        for mode in [Foundry, AiGateway] {
            for bad in [
                "",
                "acme.openai.azure.com",
                "http://acme.openai.azure.com",
                "http://gw.ai.gateway.azure.com",
                "https://acme.openai.azure.com:8443",
                "https://gw.ai.gateway.azure.com:8443",
                "https://evil.example.com",
                "https://acme.openai.azure.com.evil.example.com",
                "https://gw.ai.gateway.azure.com.evil.example.com",
                "https://evilopenai.azure.com",
                "https://openai.azure.com",
                "https://.openai.azure.com",
                "https://a.b.openai.azure.com",
                "https://ai.gateway.azure.com",
                "https://evilai.gateway.azure.com",
                "https://evil.example.com/acme.openai.azure.com",
                "https://acme.openai.azure.com@evil.example.com",
                "https://me:pw@acme.openai.azure.com",
                "https://me:pw@gw.ai.gateway.azure.com",
                "https://evil.example.com#.openai.azure.com",
                "https://acme.openai.azure.com/?x=1",
                "https://gw.ai.gateway.azure.com/?x=1",
                "https://evil.example.com\\.openai.azure.com",
                "https://acme.openai.azure.com/openai/v1/chat/completions",
                "https://gw.ai.gateway.azure.com/default/models/openai/v1/chat/completions",
                "https://acme.services.ai.azure.com/api/projects/p1",
                "https://gw.ai.gateway.azure.com/default/a%20b/v1",
                "https://gw.ai.gateway.azure.com/default//v1",
                "https://127.0.0.1",
            ] {
                assert!(endpoint(mode, bad).is_err(), "{mode:?} {bad}");
            }
        }
        // The endpoint of the other connection, with the reason.
        let e = endpoint(Foundry, "https://gw.ai.gateway.azure.com").unwrap_err();
        assert!(e.contains("Azure AI Gateway, not of a Foundry"), "{e}");
        let e = endpoint(AiGateway, "https://acme.openai.azure.com").unwrap_err();
        assert!(
            e.contains("Foundry resource, not of an Azure AI Gateway"),
            "{e}"
        );
    }

    #[test]
    fn an_error_answer_is_one_short_line() {
        assert_eq!(
            said(r#"{"error":{"message":"No\n  access"}}"#),
            "No access."
        );
        assert_eq!(said("<html>"), "");
        assert!(said(&json!({"message": "x".repeat(900)}).to_string()).len() < 310);
    }

    #[test]
    fn a_run_sends_only_what_the_sandbox_itself_can_do() {
        let models = ["fast".to_string()];
        let base = json!({"model": "fast", "store": false, "stream": true,
            "include": ["reasoning.encrypted_content"],
            "tools": [
                // A parameter may have any name.
                {"type": "function", "name": "get", "parameters": {"properties": {
                    "file_url": {"type": "string"}, "image_url": {"type": "string"}}}},
                {"type": "custom", "name": "patch"}],
            "input": [
                {"role": "developer", "content": "Help."},
                {"role": "user", "content": [
                    {"type": "input_text", "text": "see https://example.com"},
                    {"type": "input_image", "image_url": "data:image/png;base64,AA=="}]},
                {"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "x"},
                {"type": "function_call", "name": "get", "call_id": "c",
                    "arguments": "{\"file_url\": \"https://example.com\"}"},
                {"type": "function_call_output", "call_id": "c", "output": "done"}]});
        let ask = |b: &Value| allowed(&models, b.to_string().as_bytes());
        ask(&base).unwrap();
        for (k, v) in [
            ("model", json!("other")),
            ("model", Value::Null),
            ("store", json!(true)),
            ("store", Value::Null),
            ("background", json!(true)),
            ("previous_response_id", json!("resp_1")),
            ("conversation", json!("conv_1")),
            ("prompt", json!({"id": "pmpt_1"})),
            (
                "tools",
                json!([{"type": "mcp", "server_url": "https://example.com"}]),
            ),
            ("tools", json!([{"type": "web_search"}])),
            ("tools", json!([{}])),
            (
                "input",
                json!([{"type": "additional_tools", "tools": [{"type": "mcp"}]}]),
            ),
            (
                "input",
                json!([{"content": [{"type": "input_image", "image_url": "https://example.com/a.png"}]}]),
            ),
            (
                "input",
                json!([{"content": [{"type": "input_file", "file_url": "https://example.com/a"}]}]),
            ),
            (
                "input",
                json!([{"content": [{"type": "input_file", "file_id": "file-1"}]}]),
            ),
            ("input", json!([{"type": "item_reference", "id": "rs_1"}])),
        ] {
            let mut b = base.clone();
            b[k] = v;
            assert!(ask(&b).is_err(), "{k}: {}", b[k]);
        }
        // A key that is there twice could hide one of these.
        let twice = br#"{"model":"fast","store":true,"store":false,"input":"hi"}"#;
        assert!(allowed(&models, twice).unwrap_err().contains("twice"));
    }
}
