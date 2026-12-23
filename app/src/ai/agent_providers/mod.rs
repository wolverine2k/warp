//! User-configured Agent providers (BYOP).
//!
//! Phase 1b-2 ships migration + dispatch routing. Phase 1b-3 brings the
//! settings widget. Phase 4 brings the models.dev catalog and native
//! adapters for non-OpenAI protocols.

pub mod fetch_models;
pub mod migration;
pub mod probe;

use std::collections::HashMap;

use ai::llm_provider::LLMProvider;
use ai::local_provider::{AgentProviderSecrets, llm_id};
use settings::Setting;
use warpui::{AppContext, SingletonEntity};

use crate::ai::llms::{
    AvailableLLMs, DisableReason, LLMContextWindow, LLMInfo, LLMUsageMetadata, ModelsByFeature,
};
use crate::settings::{AISettings, AgentProvider};

/// Build the list of valid `(provider, model)` LLMInfos for the picker.
///
/// "Valid" = provider has a non-empty `base_url`, at least one model, and
/// has any API key required by its adapter. Ollama is commonly unauthenticated,
/// so it stays selectable without a key. Invalid providers are silently
/// skipped — the user can spot them via the settings widget.
pub fn build_byop_llm_infos(app: &AppContext) -> Vec<LLMInfo> {
    let providers = AISettings::as_ref(app).agent_providers.value().clone();
    let mut out = Vec::new();

    for provider in providers {
        if provider.base_url.trim().is_empty() {
            continue;
        }
        if provider.models.is_empty() {
            continue;
        }
        if !provider_has_required_api_key(app, &provider) {
            continue;
        }

        let provider_label = if provider.name.trim().is_empty() {
            provider.id.clone()
        } else {
            provider.name.clone()
        };

        for model in &provider.models {
            if model.id.trim().is_empty() {
                continue;
            }
            let display_name = if model.name.trim().is_empty() {
                model.id.clone()
            } else {
                model.name.clone()
            };
            out.push(LLMInfo {
                display_name: format!("{provider_label} / {display_name}"),
                base_model_name: format!("{provider_label} / {display_name}"),
                id: llm_id::encode(&provider.id, &model.id),
                reasoning_level: None,
                usage_metadata: LLMUsageMetadata {
                    request_multiplier: 1,
                    credit_multiplier: None,
                },
                description: None,
                disable_reason: None,
                // Phase 4c will resolve the per-model multimodal capability
                // (image/pdf/audio) here. Phase 1b-2 ships text-only.
                vision_supported: false,
                spec: None,
                provider: LLMProvider::Unknown,
                host_configs: HashMap::new(),
                discount_percentage: None,
                context_window: LLMContextWindow::default(),
            });
        }
    }

    out
}

/// Build the list of BYOP `LLMInfo`s eligible for orchestration pickers.
///
/// Identical to [`build_byop_llm_infos`] but additionally requires
/// `provider.available_for_orchestration == true`. This keeps the
/// orchestration picker scoped to providers the user has explicitly opted
/// in, without affecting the main-conversation picker which uses
/// `build_byop_llm_infos` directly.
///
/// Gated on `FeatureFlag::LocalLlmProvider` at the call site.
pub fn build_byop_orchestration_llm_infos(app: &AppContext) -> Vec<LLMInfo> {
    let providers = AISettings::as_ref(app).agent_providers.value().clone();
    let mut out = Vec::new();

    for provider in providers {
        if !provider.available_for_orchestration {
            continue;
        }
        if provider.base_url.trim().is_empty() {
            continue;
        }
        if provider.models.is_empty() {
            continue;
        }
        if !provider_has_required_api_key(app, &provider) {
            continue;
        }

        let provider_label = if provider.name.trim().is_empty() {
            provider.id.clone()
        } else {
            provider.name.clone()
        };

        for model in &provider.models {
            if model.id.trim().is_empty() {
                continue;
            }
            let display_name = if model.name.trim().is_empty() {
                model.id.clone()
            } else {
                model.name.clone()
            };
            out.push(LLMInfo {
                display_name: format!("{provider_label} / {display_name}"),
                base_model_name: format!("{provider_label} / {display_name}"),
                id: llm_id::encode(&provider.id, &model.id),
                reasoning_level: None,
                usage_metadata: LLMUsageMetadata {
                    request_multiplier: 1,
                    credit_multiplier: None,
                },
                description: None,
                disable_reason: None,
                // Phase 4c will resolve the per-model multimodal capability
                // (image/pdf/audio) here. Phase 1b-2 ships text-only.
                vision_supported: false,
                spec: None,
                provider: LLMProvider::Unknown,
                host_configs: HashMap::new(),
                discount_percentage: None,
                context_window: LLMContextWindow::default(),
            });
        }
    }

    out
}

/// Placeholder picker entry shown when no valid BYOP provider is configured.
/// `AvailableLLMs::new` rejects an empty choices list, so we always need at
/// least one entry; this one is greyed out and prompts the user to add a
/// provider in settings.
#[allow(dead_code)] // Wired up by Phase 1b-2 Task 7 (picker swap).
fn placeholder_llm_info() -> LLMInfo {
    LLMInfo {
        display_name: "No custom providers configured — add one in Settings → AI".to_owned(),
        base_model_name: "Not configured".to_owned(),
        id: ai::LLMId::from("byop-placeholder"),
        reasoning_level: None,
        usage_metadata: LLMUsageMetadata {
            request_multiplier: 1,
            credit_multiplier: None,
        },
        description: None,
        disable_reason: Some(DisableReason::Unavailable),
        vision_supported: false,
        spec: None,
        provider: LLMProvider::Unknown,
        host_configs: HashMap::new(),
        discount_percentage: None,
        context_window: LLMContextWindow::default(),
    }
}

/// Build a `ModelsByFeature` populated entirely from the BYOP provider list.
/// All four features (agent_mode / coding / cli_agent / computer_use) get
/// the same model set — custom providers don't differentiate by capability
/// in Phase 1b-2.
#[allow(dead_code)] // Wired up by Phase 1b-2 Task 7 (picker swap).
pub fn build_byop_models_by_feature(app: &AppContext) -> ModelsByFeature {
    let mut choices = build_byop_llm_infos(app);
    if choices.is_empty() {
        choices.push(placeholder_llm_info());
    }

    let default_id = choices[0].id.clone();
    let make = || {
        AvailableLLMs::new(default_id.clone(), choices.clone(), None)
            .expect("choices is non-empty by construction")
    };

    ModelsByFeature {
        agent_mode: make(),
        coding: make(),
        cli_agent: Some(make()),
        computer_use: Some(make()),
    }
}

/// Shared BYOP resolution: decode → look up provider → fetch + validate
/// the provider secret when that adapter requires one. Returns `None` for
/// non-BYOP ids, malformed ids, missing providers, or missing/empty required
/// keys. Ollama may resolve with an empty key because local Ollama instances
/// are commonly unauthenticated.
///
/// Both `lookup_byop` and `resolve_byop_for_local_child` delegate to this
/// helper. The only difference between the two public entry points is the
/// input type — `lookup_byop` accepts `&ai::LLMId` (already-decoded type)
/// while `resolve_byop_for_local_child` accepts `&str` (raw model_id from
/// the orchestration submit path).
fn provider_has_required_api_key(app: &AppContext, provider: &AgentProvider) -> bool {
    if provider.api_type == ai::local_provider::AgentProviderApiType::Ollama {
        return true;
    }
    AgentProviderSecrets::as_ref(app)
        .get(&provider.id)
        .is_some_and(|api_key| !api_key.is_empty())
}

fn resolve_byop_inner(
    app: &AppContext,
    llm_id: &ai::LLMId,
) -> Option<(AgentProvider, String, String)> {
    let (provider_id, model_id) = llm_id::decode(llm_id)?;

    let providers = AISettings::as_ref(app).agent_providers.value().clone();
    let provider = providers.into_iter().find(|p| p.id == provider_id)?;

    let api_key = AgentProviderSecrets::as_ref(app)
        .get(&provider.id)
        .unwrap_or_default()
        .to_string();
    if api_key.is_empty() && provider.api_type != ai::local_provider::AgentProviderApiType::Ollama {
        return None;
    }

    Some((provider, api_key, model_id))
}

/// Resolve a `byop:<provider_id>:<model_id>` `LLMId` to its
/// `(provider, api_key, model_id)` triple. Returns `None` if the LLMId is
/// not BYOP-encoded, the provider has been deleted, or a required API key is
/// missing/empty. Ollama may return `Some` with an empty `api_key`. Callers
/// should map `None` to a structured "provider unavailable" error so the
/// conversation pane can surface a recoverable banner instead of a hard crash.
pub fn lookup_byop(app: &AppContext, id: &ai::LLMId) -> Option<(AgentProvider, String, String)> {
    resolve_byop_inner(app, id)
}

/// Phase 5c. Resolves a `byop:<provider_id>:<model_id>` LLMId to the
/// `(provider, api_key, model_id)` triple a local child-harness spawn site
/// needs to assemble its env-var bag. Returns `None` for:
/// - Non-BYOP model IDs (caller should treat this as "no env vars to inject").
/// - BYOP IDs that don't decode (malformed).
/// - Provider IDs that aren't in settings.
/// - Providers missing a required API key in `AgentProviderSecrets`.
/// - Providers with an empty required API key in `AgentProviderSecrets`.
///
/// The model_id returned is the user-side model id (the part after the
/// `byop:<provider_id>:` prefix), suitable for passing as `OPENAI_MODEL` /
/// `ANTHROPIC_MODEL` to the harness CLI.
pub fn resolve_byop_for_local_child(
    app: &AppContext,
    model_id: &str,
) -> Option<(AgentProvider, String, String)> {
    let llm_id: ai::LLMId = model_id.into();
    resolve_byop_inner(app, &llm_id)
}

/// Phase 5d. Wraps `resolve_byop_inner` + `AgentProviderApiType` → wire-string
/// conversion + `remote_secret_name` extraction in the form the orchestration
/// Remote submit path consumes. Returns a triple of
/// `(base_url, api_type, secret_name)`, each `Option<String>`. All three are
/// `None` for non-BYOP ids; `secret_name` is `None` for BYOP entries whose
/// provider has an empty `remote_secret_name`.
pub fn resolve_byop_for_remote_child(
    app: &AppContext,
    model_id: &str,
) -> (Option<String>, Option<String>, Option<String>) {
    use ai::local_provider::AgentProviderApiType;

    let Some((provider, _api_key, _byop_model_id)) = resolve_byop_inner(app, &(model_id.into()))
    else {
        return (None, None, None);
    };

    let api_type_str = match provider.api_type {
        AgentProviderApiType::OpenAi => "open_ai",
        AgentProviderApiType::OpenAiResp => "open_ai_resp",
        AgentProviderApiType::Anthropic => "anthropic",
        AgentProviderApiType::Gemini => "gemini",
        AgentProviderApiType::Ollama => "ollama",
        AgentProviderApiType::DeepSeek => "deep_seek",
    };
    let secret_name = if provider.remote_secret_name.trim().is_empty() {
        None
    } else {
        Some(provider.remote_secret_name.clone())
    };
    (
        Some(provider.base_url.clone()),
        Some(api_type_str.to_owned()),
        secret_name,
    )
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
