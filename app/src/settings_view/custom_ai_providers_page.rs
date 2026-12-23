//! The "Custom AI Providers" settings page, shown under the Agents umbrella.
//!
//! Hosts BYOP multi-provider configuration, model discovery (endpoint fetch and
//! catalog browsing), multimodal capability overrides, and dedicated compaction
//! model selection.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use ::ai::local_provider::{AgentProviderSecrets, LocalProviderConfig};
use ::settings::{Setting, ToggleableSetting};
use warp_errors::report_if_error;
use warp_features::FeatureFlag;
use warpui::elements::Element;
use warpui::{
    AppContext, Entity, SingletonEntity, TypedActionView, View, ViewContext, ViewHandle,
};

use super::agent_providers_widget::{AgentProvidersWidget, ProbeUiState};
use super::catalog_modal::{CatalogFilter, CatalogModalState};
use super::fetched_models_modal::FetchedModelsModalState;
use super::settings_page::{
    MatchData, PageTitle, PageType, SettingsPageMeta, SettingsPageViewHandle, SettingsWidget,
};
use super::SettingsSection;
use crate::ai::agent_providers::fetch_models::{
    FetchModelsOutcome, enrich_with_catalog, fetch_models_with_query,
};
use crate::ai::agent_providers::probe::{ProbeOutcome, probe};
use crate::ai::llms::LLMPreferences;
use crate::settings::{AISettings, AgentProvider, AgentProviderApiType, AgentProviderModel};

const PAGE_TITLE: &str = "Custom AI Providers";

pub struct CustomAIProvidersPageView {
    page: PageType<Self>,
    /// Phase 2: per-provider "Test connection" UI state, keyed by `AgentProvider.id`.
    pub(super) agent_provider_probe_states: RefCell<HashMap<String, ProbeUiState>>,
    /// Phase 4a: open "Fetched models" modal state, or `None` when closed.
    pub(super) fetched_models_modal: Option<FetchedModelsModalState>,
    /// Phase 4a: number of `fetch_models` calls currently in flight per provider index.
    pub(super) fetch_models_in_flight: HashMap<usize, usize>,
    /// Phase 4a: most recent fetch failure per provider index, cleared on next success.
    pub(super) last_fetch_failure: HashMap<usize, String>,
    /// Phase 4b: lazy-loaded model catalog, `None` until the first `LoadCatalog`.
    pub(super) catalog_cache: Option<ai::catalog::CatalogCache>,
    /// Phase 4b: currently-open Browse-catalog modal state.
    pub(super) catalog_modal: Option<CatalogModalState>,
    /// Phase 4b: latest catalog-load failure message.
    pub(super) catalog_load_failure: Option<String>,
}

impl CustomAIProvidersPageView {
    pub fn new(ctx: &mut ViewContext<Self>) -> Self {
        Self {
            page: Self::build_page(ctx),
            agent_provider_probe_states: Default::default(),
            fetched_models_modal: None,
            fetch_models_in_flight: Default::default(),
            last_fetch_failure: Default::default(),
            catalog_cache: None,
            catalog_modal: None,
            catalog_load_failure: None,
        }
    }

    fn build_page(ctx: &mut ViewContext<Self>) -> PageType<Self> {
        let widgets: Vec<Box<dyn SettingsWidget<View = Self>>> =
            vec![Box::new(AgentProvidersWidget::new(ctx))];
        PageType::new_uncategorized(widgets, Some(PageTitle::new(PAGE_TITLE)))
    }
}

impl Entity for CustomAIProvidersPageView {
    type Event = CustomAIProvidersPageEvent;
}

impl View for CustomAIProvidersPageView {
    fn ui_name() -> &'static str {
        "CustomAIProvidersPage"
    }

    fn render(&self, app: &AppContext) -> Box<dyn Element> {
        self.page.render(self, app)
    }
}

pub enum CustomAIProvidersPageEvent {}

#[derive(Debug, Clone, PartialEq)]
pub enum CustomAIProvidersPageAction {
    ToggleLocalProviderEnabled,
    ToggleLocalProviderSupportsTools,

    AddAgentProvider,
    RemoveAgentProvider {
        provider_index: usize,
    },
    UpdateAgentProviderName {
        provider_index: usize,
        name: String,
    },
    UpdateAgentProviderBaseUrl {
        provider_index: usize,
        base_url: String,
    },
    UpdateAgentProviderApiKey {
        provider_index: usize,
        api_key: String,
    },
    UpdateAgentProviderApiType {
        provider_index: usize,
        api_type: AgentProviderApiType,
    },
    ToggleAgentProviderOrchestrationAvailability {
        provider_index: usize,
    },
    SetAgentProviderRemoteSecretName {
        provider_index: usize,
        name: String,
    },
    AutoCreateAgentProviderManagedSecret {
        provider_index: usize,
    },
    TestAgentProviderConnection {
        provider_index: usize,
    },

    AddAgentProviderModel {
        provider_index: usize,
    },
    RemoveAgentProviderModel {
        provider_index: usize,
        model_index: usize,
    },
    UpdateAgentProviderModelName {
        provider_index: usize,
        model_index: usize,
        name: String,
    },
    UpdateAgentProviderModelId {
        provider_index: usize,
        model_index: usize,
        id: String,
    },
    UpdateAgentProviderModelContextWindow {
        provider_index: usize,
        model_index: usize,
        context_window: u32,
    },
    ToggleAgentProviderModelToolCall {
        provider_index: usize,
        model_index: usize,
    },
    ToggleAgentProviderModelImage {
        provider_index: usize,
        model_index: usize,
    },
    ToggleAgentProviderModelPdf {
        provider_index: usize,
        model_index: usize,
    },
    ToggleAgentProviderModelAudio {
        provider_index: usize,
        model_index: usize,
    },

    FetchAgentProviderModels {
        provider_index: usize,
        query: String,
    },
    ToggleFetchedModelInModal {
        model_id: String,
        checked: bool,
    },
    SetAllFetchedModelsChecked {
        checked: bool,
    },
    SetFetchedModelsModalSearch {
        text: String,
    },
    CommitFetchedAgentProviderModels {
        provider_index: usize,
    },
    CancelFetchedAgentProviderModelsModal,

    LoadCatalog,
    RefreshCatalog,
    QuickAddCatalogModel {
        provider_index: usize,
        catalog_model_id: String,
    },
    OpenCatalogModal {
        provider_index: usize,
    },
    CloseCatalogModal,
    ToggleCatalogModelInModal {
        model_id: String,
        checked: bool,
    },
    SetCatalogModalFilter {
        filter: CatalogFilter,
    },
    SetCatalogModalSearch {
        text: String,
    },
    CommitCatalogModelsFromModal {
        provider_index: usize,
    },

    SetCompactionModel {
        provider_id: String,
        model_id: String,
    },
}

/// Three-state cycle for capability chips:
/// `None` (Auto) → `Some(true)` (On) → `Some(false)` (Off) → `None` (Auto).
fn cycle_capability_state(current: Option<bool>) -> Option<bool> {
    match current {
        None => Some(true),
        Some(true) => Some(false),
        Some(false) => None,
    }
}

impl TypedActionView for CustomAIProvidersPageView {
    type Action = CustomAIProvidersPageAction;

    fn handle_action(&mut self, action: &Self::Action, ctx: &mut ViewContext<Self>) {
        match action {
            CustomAIProvidersPageAction::ToggleLocalProviderEnabled => {
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(settings.local_provider_enabled.toggle_and_save_value(ctx));
                });
                LLMPreferences::handle(ctx).update(ctx, |prefs, ctx| {
                    prefs.refresh_local_provider_entry(ctx);
                });
                ctx.notify();
            }
            CustomAIProvidersPageAction::ToggleLocalProviderSupportsTools => {
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(
                        settings
                            .local_provider_supports_tools
                            .toggle_and_save_value(ctx)
                    );
                });
                LLMPreferences::handle(ctx).update(ctx, |prefs, ctx| {
                    prefs.refresh_local_provider_entry(ctx);
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::AddAgentProvider => {
                let new_provider = AgentProvider::default();
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    providers.push(new_provider);
                    report_if_error!(settings.agent_providers.set_value(providers, ctx));
                });
                self.page = Self::build_page(ctx);
                ctx.notify();
            }

            CustomAIProvidersPageAction::RemoveAgentProvider { provider_index } => {
                let provider_index = *provider_index;
                let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
                if let Some(provider) = providers.get(provider_index) {
                    let provider_id = provider.id.clone();
                    AgentProviderSecrets::handle(ctx).update(ctx, |secrets, ctx| {
                        secrets.remove(&provider_id, ctx);
                    });
                }
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if provider_index < providers.len() {
                        providers.remove(provider_index);
                    }
                    report_if_error!(settings.agent_providers.set_value(providers, ctx));
                });
                self.page = Self::build_page(ctx);
                ctx.notify();
            }

            CustomAIProvidersPageAction::UpdateAgentProviderName {
                provider_index,
                name,
            } => {
                let provider_index = *provider_index;
                let name = name.clone();
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index) {
                        p.name = name;
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::UpdateAgentProviderBaseUrl {
                provider_index,
                base_url,
            } => {
                let provider_index = *provider_index;
                let base_url = base_url.clone();
                let provider_id = AISettings::as_ref(ctx)
                    .agent_providers
                    .value()
                    .get(provider_index)
                    .map(|p| p.id.clone());
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index) {
                        p.base_url = base_url;
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                if let Some(id) = provider_id {
                    self.agent_provider_probe_states.borrow_mut().remove(&id);
                }
                ctx.notify();
            }

            CustomAIProvidersPageAction::UpdateAgentProviderApiKey {
                provider_index,
                api_key,
            } => {
                let provider_index = *provider_index;
                let api_key = api_key.clone();
                let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
                if let Some(provider) = providers.get(provider_index) {
                    let provider_id = provider.id.clone();
                    AgentProviderSecrets::handle(ctx).update(ctx, |secrets, ctx| {
                        secrets.set(&provider_id, api_key, ctx);
                    });
                    self.agent_provider_probe_states
                        .borrow_mut()
                        .remove(&provider_id);
                }
                ctx.notify();
            }

            CustomAIProvidersPageAction::UpdateAgentProviderApiType {
                provider_index,
                api_type,
            } => {
                let provider_index = *provider_index;
                let api_type = *api_type;
                let provider_id = AISettings::as_ref(ctx)
                    .agent_providers
                    .value()
                    .get(provider_index)
                    .map(|p| p.id.clone());
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index) {
                        p.api_type = api_type;
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                if let Some(id) = provider_id {
                    self.agent_provider_probe_states.borrow_mut().remove(&id);
                }
                ctx.notify();
            }

            CustomAIProvidersPageAction::ToggleAgentProviderOrchestrationAvailability {
                provider_index,
            } => {
                let provider_index = *provider_index;
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index) {
                        p.available_for_orchestration = !p.available_for_orchestration;
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::SetAgentProviderRemoteSecretName {
                provider_index,
                name,
            } => {
                let provider_index = *provider_index;
                let name = name.clone();
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index) {
                        p.remote_secret_name = name;
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::AutoCreateAgentProviderManagedSecret {
                provider_index,
            } => {
                let provider_index = *provider_index;
                let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
                let Some(provider) = providers.get(provider_index) else {
                    log::warn!(
                        "AutoCreateAgentProviderManagedSecret: invalid provider_index {provider_index}"
                    );
                    return;
                };
                let provider_id = provider.id.clone();
                let secret_name = format!("byop-{provider_id}");
                let api_key = AgentProviderSecrets::as_ref(ctx)
                    .get(&provider.id)
                    .map(str::to_owned)
                    .unwrap_or_default();
                if api_key.trim().is_empty() {
                    log::warn!(
                        "AutoCreateAgentProviderManagedSecret: skipping secret \
                         {secret_name} for provider {provider_id} — no api_key \
                         configured. Set an API key on the provider first."
                    );
                    return;
                }
                let base_url = provider.base_url.clone();
                log::info!(
                    "AutoCreateAgentProviderManagedSecret: creating secret {secret_name} \
                     for provider {provider_id}"
                );
                let secret_value = warp_managed_secrets::ManagedSecretValue::openai_api_key(
                    api_key,
                    if base_url.is_empty() {
                        None
                    } else {
                        Some(base_url)
                    },
                );
                let manager = warp_managed_secrets::ManagedSecretManager::handle(ctx);
                let create_future = manager.as_ref(ctx).create_secret(
                    warp_managed_secrets::client::SecretOwner::CurrentUser,
                    warp_managed_secrets::client::SecretOwner::CurrentUser,
                    secret_name,
                    secret_value,
                    None,
                );
                let _ = ctx.spawn(create_future, move |_this, result, ctx| match result {
                    Ok(secret) => {
                        let returned_name = secret.name.clone();
                        log::info!(
                            "AutoCreateAgentProviderManagedSecret [{provider_id}]: \
                             created secret '{returned_name}'"
                        );
                        let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
                        let Some(current_provider) = providers.get(provider_index) else {
                            log::debug!(
                                "AutoCreateAgentProviderManagedSecret: provider_index \
                                 {provider_index} no longer exists, dropping resolve"
                            );
                            ctx.notify();
                            return;
                        };
                        let current_id = &current_provider.id;
                        if current_id != &provider_id {
                            log::debug!(
                                "AutoCreateAgentProviderManagedSecret: provider_id changed \
                                 (was {provider_id}, now {current_id}), dropping resolve"
                            );
                            ctx.notify();
                            return;
                        }
                        AISettings::handle(ctx).update(ctx, |settings, ctx| {
                            let mut providers = settings.agent_providers.value().clone();
                            if let Some(p) = providers.get_mut(provider_index) {
                                p.remote_secret_name = returned_name;
                                report_if_error!(
                                    settings.agent_providers.set_value(providers, ctx)
                                );
                            }
                        });
                        ctx.notify();
                    }
                    Err(e) => {
                        log::error!(
                            "AutoCreateAgentProviderManagedSecret [{provider_id}]: \
                             failed — {e}"
                        );
                        ctx.notify();
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::TestAgentProviderConnection { provider_index } => {
                let provider_index = *provider_index;
                let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
                let Some(provider) = providers.into_iter().nth(provider_index) else {
                    log::warn!(
                        "TestAgentProviderConnection: invalid provider_index {provider_index}"
                    );
                    return;
                };
                let api_key = AgentProviderSecrets::as_ref(ctx)
                    .get(&provider.id)
                    .map(str::to_owned)
                    .unwrap_or_default();
                let model_id = provider
                    .models
                    .first()
                    .map(|m| m.id.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "probe".to_string());
                let cfg = LocalProviderConfig {
                    display_name: if provider.name.is_empty() {
                        "Local".to_owned()
                    } else {
                        provider.name.clone()
                    },
                    base_url: provider.base_url.clone(),
                    model_id,
                    api_key: if api_key.is_empty() {
                        None
                    } else {
                        Some(api_key)
                    },
                    supports_tools: true,
                    context_window: None,
                    api_type: provider.api_type,
                };
                let provider_id = provider.id.clone();
                let provider_label = if provider.name.is_empty() {
                    provider.id.clone()
                } else {
                    provider.name.clone()
                };
                log::info!(
                    "TestAgentProviderConnection: probing provider {provider_label} ({})",
                    provider.id
                );

                self.agent_provider_probe_states
                    .borrow_mut()
                    .insert(provider_id.clone(), ProbeUiState::Probing);

                let http = reqwest::Client::new();
                let _ = ctx.spawn(probe(cfg, http), move |this, outcome, ctx| {
                    let new_state = match &outcome {
                        ProbeOutcome::Ok => {
                            log::info!("TestAgentProviderConnection [{provider_label}]: connected");
                            ProbeUiState::Ok
                        }
                        ProbeOutcome::Failed(msg) => {
                            log::warn!(
                                "TestAgentProviderConnection [{provider_label}]: failed — {msg}"
                            );
                            ProbeUiState::Failed(msg.clone())
                        }
                    };
                    this.agent_provider_probe_states
                        .borrow_mut()
                        .insert(provider_id.clone(), new_state);
                    ctx.notify();
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::FetchAgentProviderModels {
                provider_index,
                query,
            } => {
                let provider_index = *provider_index;
                let query = query.clone();
                let modal_was_open = self
                    .fetched_models_modal
                    .as_ref()
                    .map(|modal| modal.provider_index == provider_index)
                    .unwrap_or(false);
                if let Some(modal) = self.fetched_models_modal.as_mut()
                    && modal.provider_index == provider_index
                {
                    modal.set_search(query.clone());
                }
                let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
                let Some(provider) = providers.into_iter().nth(provider_index) else {
                    log::warn!("FetchAgentProviderModels: invalid provider_index {provider_index}");
                    return;
                };
                let api_key = AgentProviderSecrets::as_ref(ctx)
                    .get(&provider.id)
                    .map(str::to_owned)
                    .unwrap_or_default();
                let model_id = provider
                    .models
                    .first()
                    .map(|m| m.id.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "fetch-models".to_string());
                let cfg = LocalProviderConfig {
                    display_name: if provider.name.is_empty() {
                        "Local".to_owned()
                    } else {
                        provider.name.clone()
                    },
                    base_url: provider.base_url.clone(),
                    model_id,
                    api_key: if api_key.is_empty() {
                        None
                    } else {
                        Some(api_key)
                    },
                    supports_tools: true,
                    context_window: None,
                    api_type: provider.api_type,
                };
                let provider_id = provider.id.clone();
                let provider_label = if provider.name.is_empty() {
                    provider.id.clone()
                } else {
                    provider.name.clone()
                };
                log::info!(
                    "FetchAgentProviderModels: fetching for provider {provider_label} ({}) with query {:?}",
                    provider.id,
                    query
                );

                self.last_fetch_failure.remove(&provider_index);
                *self
                    .fetch_models_in_flight
                    .entry(provider_index)
                    .or_insert(0) += 1;

                let http = reqwest::Client::new();
                let _ = ctx.spawn(
                    fetch_models_with_query(cfg, http, query.clone()),
                    move |this, outcome, ctx| {
                        if let Some(count) = this.fetch_models_in_flight.get_mut(&provider_index) {
                            *count = count.saturating_sub(1);
                            if *count == 0 {
                                this.fetch_models_in_flight.remove(&provider_index);
                            }
                        }
                        let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
                        let Some(provider) = providers.get(provider_index) else {
                            log::debug!(
                                "FetchAgentProviderModels: provider_index {provider_index} \
                                 no longer exists, dropping resolve"
                            );
                            ctx.notify();
                            return;
                        };
                        if provider.id != provider_id {
                            log::debug!(
                                "FetchAgentProviderModels: provider_id changed \
                                 (was {provider_id}, now {}), dropping resolve",
                                provider.id
                            );
                            ctx.notify();
                            return;
                        }
                        if modal_was_open {
                            let Some(modal) = this.fetched_models_modal.as_ref() else {
                                log::debug!(
                                    "FetchAgentProviderModels: fetched-models modal closed, \
                                     dropping query resolve"
                                );
                                ctx.notify();
                                return;
                            };
                            if modal.provider_index != provider_index || modal.search != query {
                                log::debug!(
                                    "FetchAgentProviderModels: stale query resolve for {:?}, \
                                     current query is {:?}; dropping",
                                    query,
                                    modal.search
                                );
                                ctx.notify();
                                return;
                            }
                        }
                        match outcome {
                            FetchModelsOutcome::Failed(reason) => {
                                log::warn!(
                                    "FetchAgentProviderModels [{provider_label}]: \
                                     failed — {reason}"
                                );
                                this.last_fetch_failure.insert(provider_index, reason);
                                if !modal_was_open {
                                    this.fetched_models_modal = None;
                                }
                            }
                            FetchModelsOutcome::Ok(fetched) => {
                                log::info!(
                                    "FetchAgentProviderModels [{provider_label}]: \
                                     {} model(s) returned",
                                    fetched.len()
                                );
                                let fetched = if let Some(cache) = this.catalog_cache.as_ref() {
                                    enrich_with_catalog(fetched, provider.api_type, cache.all())
                                } else {
                                    fetched
                                };
                                let already_added: HashSet<String> =
                                    provider.models.iter().map(|m| m.id.clone()).collect();
                                let mut modal = FetchedModelsModalState::new_from_fetched(
                                    provider_index,
                                    provider_id.clone(),
                                    fetched,
                                    already_added,
                                );
                                modal.set_search(query.clone());
                                this.fetched_models_modal = Some(modal);
                                this.last_fetch_failure.remove(&provider_index);
                            }
                        }
                        ctx.notify();
                    },
                );
                ctx.notify();
            }

            CustomAIProvidersPageAction::SetFetchedModelsModalSearch { text } => {
                let Some(modal) = self.fetched_models_modal.as_mut() else {
                    return;
                };
                let provider_index = modal.provider_index;
                let query = text.clone();
                modal.set_search(query.clone());
                self.handle_action(
                    &CustomAIProvidersPageAction::FetchAgentProviderModels {
                        provider_index,
                        query,
                    },
                    ctx,
                );
            }

            CustomAIProvidersPageAction::ToggleFetchedModelInModal { model_id, checked } => {
                if let Some(modal) = self.fetched_models_modal.as_mut() {
                    modal.toggle(model_id, *checked);
                    ctx.notify();
                }
            }

            CustomAIProvidersPageAction::SetAllFetchedModelsChecked { checked } => {
                if let Some(modal) = self.fetched_models_modal.as_mut() {
                    modal.set_all_checked(*checked);
                    ctx.notify();
                }
            }

            CustomAIProvidersPageAction::CommitFetchedAgentProviderModels { provider_index } => {
                let provider_index = *provider_index;
                let Some(modal) = self.fetched_models_modal.take() else {
                    return;
                };
                if modal.provider_index != provider_index {
                    return;
                }
                let rows = modal.committed_rows();
                if rows.is_empty() {
                    ctx.notify();
                    return;
                }
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index) {
                        p.models.extend(rows);
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                self.page = Self::build_page(ctx);
                ctx.notify();
            }

            CustomAIProvidersPageAction::CancelFetchedAgentProviderModelsModal => {
                self.fetched_models_modal = None;
                self.page = Self::build_page(ctx);
                ctx.notify();
            }

            CustomAIProvidersPageAction::LoadCatalog => {
                if let Some(cache) = self.catalog_cache.as_ref() {
                    if !cache.needs_refresh() {
                        return;
                    }
                } else {
                    self.catalog_cache = Some(ai::catalog::CatalogCache::load_or_default());
                    if !self
                        .catalog_cache
                        .as_ref()
                        .map(|c| c.needs_refresh())
                        .unwrap_or(true)
                    {
                        ctx.notify();
                        return;
                    }
                }
                self.catalog_load_failure = None;
                ctx.notify();

                let http = reqwest::Client::new();
                let _ = ctx.spawn(
                    async move { ai::catalog::fetch_catalog(&http).await },
                    move |this, outcome, ctx| {
                        match outcome {
                            Ok(models) => {
                                if let Some(cache) = this.catalog_cache.as_mut() {
                                    cache.replace_with_fresh(models);
                                }
                                this.catalog_load_failure = None;
                            }
                            Err(e) => {
                                let msg: String = format!("{e}").chars().take(120).collect();
                                log::warn!("LoadCatalog: failed — {msg}");
                                this.catalog_load_failure = Some(msg);
                            }
                        }
                        ctx.notify();
                    },
                );
            }

            CustomAIProvidersPageAction::RefreshCatalog => {
                if self.catalog_cache.is_none() {
                    self.catalog_cache = Some(ai::catalog::CatalogCache::load_or_default());
                }
                self.catalog_load_failure = None;
                ctx.notify();

                let http = reqwest::Client::new();
                let _ = ctx.spawn(
                    async move { ai::catalog::fetch_catalog(&http).await },
                    move |this, outcome, ctx| {
                        match outcome {
                            Ok(models) => {
                                if let Some(cache) = this.catalog_cache.as_mut() {
                                    cache.replace_with_fresh(models);
                                }
                                this.catalog_load_failure = None;
                            }
                            Err(e) => {
                                let msg: String = format!("{e}").chars().take(120).collect();
                                log::warn!("RefreshCatalog: failed — {msg}");
                                this.catalog_load_failure = Some(msg);
                            }
                        }
                        ctx.notify();
                    },
                );
            }

            CustomAIProvidersPageAction::QuickAddCatalogModel {
                provider_index,
                catalog_model_id,
            } => {
                let provider_index = *provider_index;
                let catalog_model_id = catalog_model_id.clone();
                let Some(cache) = self.catalog_cache.as_ref() else {
                    log::debug!("QuickAddCatalogModel: catalog not loaded yet, dropping");
                    return;
                };
                let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
                let Some(provider) = providers.get(provider_index) else {
                    return;
                };
                let candidate_set =
                    ai::catalog::filter_models_for_api_type(provider.api_type, cache.all());
                let Some(catalog_model) = candidate_set.iter().find(|m| m.id == catalog_model_id)
                else {
                    log::debug!(
                        "QuickAddCatalogModel: model {catalog_model_id} not found for api_type \
                         {:?}, dropping",
                        provider.api_type
                    );
                    return;
                };
                let new_row = AgentProviderModel {
                    name: catalog_model.name.clone(),
                    id: catalog_model.id.clone(),
                    context_window: catalog_model.context_window.unwrap_or(0),
                    max_output_tokens: catalog_model.max_output_tokens.unwrap_or(0),
                    reasoning: catalog_model.reasoning,
                    tool_call: catalog_model.tool_call,
                    image: catalog_model.image.then_some(true),
                    pdf: catalog_model.pdf.then_some(true),
                    audio: catalog_model.audio.then_some(true),
                };
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index) {
                        p.models.push(new_row);
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                self.page = Self::build_page(ctx);
                ctx.notify();
            }

            CustomAIProvidersPageAction::OpenCatalogModal { provider_index } => {
                let provider_index = *provider_index;
                let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
                let Some(provider) = providers.get(provider_index) else {
                    log::warn!("OpenCatalogModal: invalid provider_index {provider_index}");
                    return;
                };
                let already_added: HashSet<String> =
                    provider.models.iter().map(|m| m.id.clone()).collect();
                self.catalog_modal = Some(CatalogModalState::new(
                    provider_index,
                    provider.id.clone(),
                    already_added,
                ));
                if self.catalog_cache.is_none() {
                    self.handle_action(&CustomAIProvidersPageAction::LoadCatalog, ctx);
                }
                ctx.notify();
            }

            CustomAIProvidersPageAction::CloseCatalogModal => {
                self.catalog_modal = None;
                ctx.notify();
            }

            CustomAIProvidersPageAction::ToggleCatalogModelInModal { model_id, checked } => {
                if let Some(modal) = self.catalog_modal.as_mut() {
                    modal.toggle(model_id, *checked);
                    ctx.notify();
                }
            }

            CustomAIProvidersPageAction::SetCatalogModalFilter { filter } => {
                if let Some(modal) = self.catalog_modal.as_mut() {
                    modal.set_filter(*filter);
                    if self
                        .catalog_cache
                        .as_ref()
                        .map(|cache| cache.needs_refresh())
                        .unwrap_or(true)
                    {
                        self.handle_action(&CustomAIProvidersPageAction::LoadCatalog, ctx);
                        return;
                    }
                    ctx.notify();
                }
            }

            CustomAIProvidersPageAction::SetCatalogModalSearch { text } => {
                if let Some(modal) = self.catalog_modal.as_mut() {
                    modal.set_search(text.clone());
                    if self
                        .catalog_cache
                        .as_ref()
                        .map(|cache| cache.needs_refresh())
                        .unwrap_or(true)
                    {
                        self.handle_action(&CustomAIProvidersPageAction::LoadCatalog, ctx);
                        return;
                    }
                    ctx.notify();
                }
            }

            CustomAIProvidersPageAction::CommitCatalogModelsFromModal { provider_index } => {
                let provider_index = *provider_index;
                let Some(modal) = self.catalog_modal.take() else {
                    return;
                };
                if modal.provider_index != provider_index {
                    return;
                }
                let Some(cache) = self.catalog_cache.as_ref() else {
                    return;
                };
                let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
                let Some(provider) = providers.get(provider_index) else {
                    return;
                };
                let candidate_set =
                    ai::catalog::filter_models_for_api_type(provider.api_type, cache.all());
                let rows = modal.committed_rows(candidate_set.iter().copied());
                if rows.is_empty() {
                    ctx.notify();
                    return;
                }
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index) {
                        p.models.extend(rows);
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                self.page = Self::build_page(ctx);
                ctx.notify();
            }

            CustomAIProvidersPageAction::AddAgentProviderModel { provider_index } => {
                let provider_index = *provider_index;
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index) {
                        p.models.push(AgentProviderModel::from_id(String::new()));
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                self.page = Self::build_page(ctx);
                ctx.notify();
            }

            CustomAIProvidersPageAction::RemoveAgentProviderModel {
                provider_index,
                model_index,
            } => {
                let provider_index = *provider_index;
                let model_index = *model_index;
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index) {
                        if model_index < p.models.len() {
                            p.models.remove(model_index);
                        }
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                self.page = Self::build_page(ctx);
                ctx.notify();
            }

            CustomAIProvidersPageAction::UpdateAgentProviderModelName {
                provider_index,
                model_index,
                name,
            } => {
                let provider_index = *provider_index;
                let model_index = *model_index;
                let name = name.clone();
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index)
                        && let Some(m) = p.models.get_mut(model_index)
                    {
                        m.name = name;
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::UpdateAgentProviderModelId {
                provider_index,
                model_index,
                id,
            } => {
                let provider_index = *provider_index;
                let model_index = *model_index;
                let id = id.clone();
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index)
                        && let Some(m) = p.models.get_mut(model_index)
                    {
                        m.id = id;
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::UpdateAgentProviderModelContextWindow {
                provider_index,
                model_index,
                context_window,
            } => {
                let provider_index = *provider_index;
                let model_index = *model_index;
                let context_window = *context_window;
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index)
                        && let Some(m) = p.models.get_mut(model_index)
                    {
                        m.context_window = context_window;
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::ToggleAgentProviderModelToolCall {
                provider_index,
                model_index,
            } => {
                let provider_index = *provider_index;
                let model_index = *model_index;
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index)
                        && let Some(m) = p.models.get_mut(model_index)
                    {
                        m.tool_call = !m.tool_call;
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::ToggleAgentProviderModelImage {
                provider_index,
                model_index,
            } => {
                let provider_index = *provider_index;
                let model_index = *model_index;
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index)
                        && let Some(m) = p.models.get_mut(model_index)
                    {
                        m.image = cycle_capability_state(m.image);
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::ToggleAgentProviderModelPdf {
                provider_index,
                model_index,
            } => {
                let provider_index = *provider_index;
                let model_index = *model_index;
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index)
                        && let Some(m) = p.models.get_mut(model_index)
                    {
                        m.pdf = cycle_capability_state(m.pdf);
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::ToggleAgentProviderModelAudio {
                provider_index,
                model_index,
            } => {
                let provider_index = *provider_index;
                let model_index = *model_index;
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    let mut providers = settings.agent_providers.value().clone();
                    if let Some(p) = providers.get_mut(provider_index)
                        && let Some(m) = p.models.get_mut(model_index)
                    {
                        m.audio = cycle_capability_state(m.audio);
                        report_if_error!(settings.agent_providers.set_value(providers, ctx));
                    }
                });
                ctx.notify();
            }

            CustomAIProvidersPageAction::SetCompactionModel {
                provider_id,
                model_id,
            } => {
                let provider_id = provider_id.clone();
                let model_id = model_id.clone();
                AISettings::handle(ctx).update(ctx, |settings, ctx| {
                    report_if_error!(
                        settings
                            .byop_compaction_model_provider_id
                            .set_value(provider_id, ctx)
                    );
                    report_if_error!(settings.byop_compaction_model_id.set_value(model_id, ctx));
                });
                ctx.notify();
            }
        }
    }
}

impl SettingsPageMeta for CustomAIProvidersPageView {
    fn section() -> SettingsSection {
        SettingsSection::CustomAIProviders
    }

    fn should_render(&self, _ctx: &AppContext) -> bool {
        FeatureFlag::LocalLlmProvider.is_enabled()
    }

    fn update_filter(&mut self, query: &str, ctx: &mut ViewContext<Self>) -> MatchData {
        self.page.update_filter(query, ctx)
    }

    fn scroll_to_widget(&mut self, widget_id: &'static str) {
        self.page.scroll_to_widget(widget_id)
    }

    fn clear_highlighted_widget(&mut self) {
        self.page.clear_highlighted_widget();
    }
}

impl From<ViewHandle<CustomAIProvidersPageView>> for SettingsPageViewHandle {
    fn from(view_handle: ViewHandle<CustomAIProvidersPageView>) -> Self {
        SettingsPageViewHandle::CustomAIProviders(view_handle)
    }
}
