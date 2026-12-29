//! What Pi must know of a run's model: whether it thinks, which request
//! settings it takes, its limits and its prices. Pi has this for its own
//! providers only; for Ether's gateway (one custom provider) the node sends
//! it. The table is Pi's own catalog (`sandbox/pi-models.mjs` writes it).
//!
//! It matters for more than the spend: newer Claude models refuse a thinking
//! block when the start of the conversation changed after it. With
//! `supportsMidConvoSystemMessages`, Pi appends a changed instruction to the
//! conversation; without, it edits the start.

use std::sync::LazyLock;

use serde_json::{Map, Value, json};

use ether_data::types::BackendKind;

static TABLE: LazyLock<Map<String, Value>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("pi_models.json")).expect("pi_models.json is an object")
});

/// Pi starts to compact a conversation near this many tokens, also when the
/// model takes more: each call sends the whole conversation.
const WINDOW: u64 = 200_000;
const MAX_OUTPUT: u64 = 32_000;

/// The names of the models that Pi knows on Azure with the Responses API.
pub fn azure() -> Vec<&'static str> {
    TABLE
        .iter()
        .filter(|(_, m)| m["api"] == "openai-responses")
        .filter_map(|(id, _)| id.strip_prefix("azure/"))
        .collect()
}

/// The entry of `models` in Pi's `models.json`. `catalog` is the model's name
/// in the table: other than `model` when the service calls it by a name of
/// its own (an Azure deployment or alias).
pub fn entry(
    kind: BackendKind,
    provider: Option<&str>,
    api: &str,
    model: &str,
    catalog: &str,
) -> Value {
    let mut m = json!({"id": model, "name": model, "contextWindow": WINDOW, "maxTokens": 16_384});
    let Some(known) = find(kind, provider, catalog) else {
        let (i, o) = guess_cost(catalog);
        m["cost"] = json!({"input": i, "output": o, "cacheRead": i / 10.0, "cacheWrite": i * 1.25});
        return m;
    };
    let least = |key: &str, max: u64| known[key].as_u64().unwrap_or(max).min(max);
    m["contextWindow"] = json!(least("contextWindow", WINDOW));
    m["cost"] = known["cost"].clone();
    // The rest describes requests of one API only.
    if known["api"] == api {
        m["maxTokens"] = json!(least("maxTokens", MAX_OUTPUT));
        for key in [
            "reasoning",
            "thinkingLevelMap",
            "input",
            "inputLimits",
            "compat",
        ] {
            if let Some(v) = known.get(key) {
                m[key] = v.clone();
            }
        }
    } else {
        m["maxTokens"] = json!(least("maxTokens", 16_384));
    }
    m
}

fn find(kind: BackendKind, provider: Option<&str>, model: &str) -> Option<&'static Value> {
    let of = |p: &str, id: &str| TABLE.get(&format!("{p}/{id}"));
    match (kind, provider) {
        (BackendKind::Echo, _) => None,
        (BackendKind::Anthropic, _) => of("anthropic", model),
        (BackendKind::Openai, _) => of("openai", model),
        // Azure takes fewer request settings than OpenAI for the same model.
        (BackendKind::AzureOpenai, _) => of("azure", model),
        (BackendKind::GithubCopilot, _) => of("github-copilot", model),
        (BackendKind::PiLogin, Some(p)) => of(p, model),
        // Another gateway: `anthropic/claude-sonnet-4.6`, or the bare name.
        _ => {
            let id = model.rsplit('/').next().unwrap_or(model);
            of("anthropic", id)
                .or_else(|| of("anthropic", &id.replace('.', "-")))
                .or_else(|| of("openai", id))
        }
    }
}

/// USD per million tokens (input, output) of a model that Pi does not know.
fn guess_cost(model: &str) -> (f64, f64) {
    let m = model.to_lowercase();
    if m.contains("opus") {
        (15.0, 75.0)
    } else if m.contains("sonnet") {
        (3.0, 15.0)
    } else if m.contains("haiku") {
        (1.0, 5.0)
    } else if m.contains("echo") {
        (0.0, 0.0)
    } else if m.contains("mini") || m.contains("flash") {
        (0.25, 2.0)
    } else {
        (2.5, 10.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claude_model_gets_its_request_settings_and_prices() {
        let m = entry(
            BackendKind::Anthropic,
            None,
            "anthropic-messages",
            "claude-sonnet-5-5",
            "claude-sonnet-5-5",
        );
        assert_eq!(m["compat"]["supportsMidConvoSystemMessages"], true);
        assert_eq!(m["compat"]["supportsMidConvoEffort"], true);
        assert_eq!(m["reasoning"], true);
        assert!(m["cost"]["input"].as_f64().unwrap() > 0.0);
        assert_eq!(m["contextWindow"], WINDOW);
        // The same model through Copilot has other settings.
        let c = entry(
            BackendKind::GithubCopilot,
            None,
            "anthropic-messages",
            "claude-sonnet-5.5",
            "claude-sonnet-5.5",
        );
        assert_eq!(c["compat"]["supportsMidConvoSystemMessages"], true);
        assert!(c["compat"].get("supportsMidConvoEffort").is_none());
    }

    #[test]
    fn an_azure_alias_gets_the_settings_of_its_model_on_azure() {
        let of = |model, catalog| {
            entry(
                BackendKind::AzureOpenai,
                None,
                "openai-responses",
                model,
                catalog,
            )
        };
        let mut alias = of("support/assistant", "gpt-6-luna");
        assert_eq!(alias["id"], "support/assistant");
        assert_eq!(alias["reasoning"], true);
        assert_eq!(alias["thinkingLevelMap"]["high"], "high");
        assert_eq!(alias["compat"]["supportsOpenAIGrammarTools"], true);
        // OpenAI itself takes these; Pi does not send them to Azure.
        for key in ["supportsMidConvoEffort", "supportsToolSearch"] {
            assert!(TABLE["openai/gpt-6-luna"]["compat"][key] == true, "{key}");
            assert!(alias["compat"].get(key).is_none(), "{key}");
        }
        let direct = of("gpt-6-luna", "gpt-6-luna");
        for key in ["id", "name"] {
            alias[key] = direct[key].clone();
        }
        assert_eq!(alias, direct);
        assert!(azure().contains(&"gpt-6-luna"));
        assert!(!azure().iter().any(|m| m.starts_with("deepseek")));
    }

    #[test]
    fn no_model_falls_back_to_another_one() {
        for (id, m) in TABLE.iter() {
            assert!(m["compat"].get("allowedFallbackModels").is_none(), "{id}");
            assert!(m["cost"]["input"].is_number(), "{id}");
        }
    }

    /// The catalog describes GPT models for the Responses API; Ether calls
    /// OpenAI with chat completions.
    #[test]
    fn settings_of_another_api_are_left_out() {
        let m = entry(
            BackendKind::Openai,
            None,
            "openai-completions",
            "gpt-5.5",
            "gpt-5.5",
        );
        assert!(m.get("compat").is_none() && m.get("reasoning").is_none());
        assert!(m["cost"]["input"].as_f64().unwrap() > 0.0);
        let r = entry(
            BackendKind::OpenaiCompatible,
            None,
            "openai-completions",
            "anthropic/claude-sonnet-4.6",
            "anthropic/claude-sonnet-4.6",
        );
        assert!(r.get("compat").is_none());
        assert_eq!(r["cost"], TABLE["anthropic/claude-sonnet-4-6"]["cost"]);
    }

    #[test]
    fn an_unknown_model_has_a_guessed_price() {
        let m = entry(
            BackendKind::OpenaiCompatible,
            None,
            "openai-completions",
            "our-sonnet",
            "our-sonnet",
        );
        assert_eq!(m["cost"]["input"], 3.0);
        let e = entry(
            BackendKind::Echo,
            None,
            "openai-completions",
            "echo",
            "echo",
        );
        assert_eq!(e["cost"]["input"], 0.0);
    }
}
