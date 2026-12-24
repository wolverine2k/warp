//! Multi-provider settings widget for custom Agent providers.
//!
//! Renders a list of provider cards under Settings → AI, each with
//! Name / Base URL / API Key inputs, an api_type chip selector, and a
//! models table with per-row Display Name / Model ID / Context Window
//! inputs and a tool_call toggle.
//!
//! Phase 4 features (models.dev quick-add, /models fetch, expand/collapse,
//! multimodal toggles, reasoning UI) are intentionally omitted.

use std::collections::HashMap;

use settings::Setting;
use strum::IntoEnumIterator;
use warpui::elements::{
    ChildView, Container, CornerRadius, CrossAxisAlignment, Expanded, Flex, MainAxisAlignment,
    MouseStateHandle, ParentElement, Radius, Text,
};
use warpui::ui_components::button::ButtonVariant;
use warpui::ui_components::components::{Coords, UiComponent, UiComponentStyles};
use warpui::{AppContext, Element, SingletonEntity, ViewContext, ViewHandle};

use super::custom_ai_providers_page::{CustomAIProvidersPageAction, CustomAIProvidersPageView};
use super::fetched_models_modal::FetchedModelsModalState;
use super::settings_page::{build_sub_header, render_separator, SettingsWidget, HEADER_PADDING};
use crate::ai::agent_providers::fetch_models::MAX_ENTRIES as FETCH_MODELS_MAX_ENTRIES;
use warp_core::ui::appearance::Appearance;
use crate::editor::{
    EditorView, Event as EditorEvent, SingleLineEditorOptions, TextColors, TextOptions,
};
use crate::settings::{AISettings, AgentProvider, AgentProviderApiType, AgentProviderModel};
use crate::view_components::{Dropdown, DropdownItem};

const CARD_BUTTON_FONT_SIZE: f32 = 12.0;
const CARD_BUTTON_PADDING: f32 = 6.0;
const FIELD_LABEL_MARGIN_TOP: f32 = 6.0;
const FIELD_LABEL_MARGIN_BOTTOM: f32 = 2.0;
const MODEL_ROW_GAP: f32 = 6.0;

// ---------------------------------------------------------------------------
// Probe UI state (Phase 2)
// ---------------------------------------------------------------------------

/// Visual state of the per-provider "Test connection" button. Keyed by
/// `AgentProvider.id` on `CustomAIProvidersPageView.agent_provider_probe_states`.
/// Reset to `Idle` when the user edits the provider's base URL, API key,
/// or api_type — a stale `Ok` would lie about the post-edit config.
#[derive(Debug, Clone, Default)]
pub(super) enum ProbeUiState {
    #[default]
    Idle,
    Probing,
    Ok,
    Failed(String),
}

/// Maximum number of characters of the failure reason rendered on the button
/// label. Tooltips would be a Phase 4 polish; for now the label itself is the
/// user-visible surface so we cap to keep the bottom row layout stable.
const PROBE_FAILED_LABEL_BUDGET: usize = 60;

impl ProbeUiState {
    pub(super) fn button_label(&self) -> String {
        match self {
            ProbeUiState::Idle => "Test connection".to_string(),
            ProbeUiState::Probing => "Testing…".to_string(),
            ProbeUiState::Ok => "✓ Connected".to_string(),
            ProbeUiState::Failed(msg) => {
                let trimmed = msg.trim();
                if trimmed.is_empty() {
                    "✗ Failed".to_string()
                } else {
                    let excerpt: String = trimmed.chars().take(PROBE_FAILED_LABEL_BUDGET).collect();
                    format!("✗ {excerpt}")
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Per-model-row view handles
// ---------------------------------------------------------------------------

struct ModelRowHandles {
    name_editor: ViewHandle<EditorView>,
    id_editor: ViewHandle<EditorView>,
    context_editor: ViewHandle<EditorView>,
    tool_call_chip_state: MouseStateHandle,
    remove_button_state: MouseStateHandle,
    /// Phase 4b. MouseStateHandles for up to 5 inline quick-add chips
    /// rendered when the row is empty. Allocated at row-build time so
    /// render never builds MouseStateHandle::default() inline.
    quick_add_chip_states: [MouseStateHandle; 5],
    /// Phase 4c-1. Mouse-state handles for the image / pdf / audio
    /// capability chips. Allocated at row-build time so render never
    /// builds MouseStateHandle::default() inline.
    /// Index 0 = image, 1 = pdf, 2 = audio.
    capability_chip_states: [MouseStateHandle; 3],
}

// ---------------------------------------------------------------------------
// Per-provider-card view handles
// ---------------------------------------------------------------------------

struct ProviderCardHandles {
    name_editor: ViewHandle<EditorView>,
    base_url_editor: ViewHandle<EditorView>,
    api_key_editor: ViewHandle<EditorView>,
    remove_button_state: MouseStateHandle,
    add_model_button_state: MouseStateHandle,
    test_connection_button_state: MouseStateHandle,
    /// Phase 4a. Mouse state for the "Fetch models" button rendered next
    /// to "Test connection" in the card footer.
    fetch_models_button_state: MouseStateHandle,
    /// Phase 4b. Mouse state for the "Browse catalog" footer button.
    browse_catalog_button_state: MouseStateHandle,
    api_type_chip_states: HashMap<AgentProviderApiType, MouseStateHandle>,
    /// Phase 5b. Mouse-state for the "Available for orchestration" toggle
    /// rendered between the API-key field and the Models section. Allocated
    /// here so render never builds `MouseStateHandle::default()` inline.
    orchestration_toggle_state: MouseStateHandle,
    /// Phase 5d. EditorView for the "Remote managed secret" field.
    /// Visible only when available_for_orchestration is on AND the
    /// provider's base_url is publicly reachable.
    remote_secret_name_editor: ViewHandle<EditorView>,
    /// Phase 5d. Mouse-state for the "Auto-create" button.
    auto_create_secret_button_state: MouseStateHandle,
    model_rows: Vec<ModelRowHandles>,
}

// ---------------------------------------------------------------------------
// Widget
// ---------------------------------------------------------------------------

/// Multi-provider list-view widget for the AI settings page.
pub(super) struct AgentProvidersWidget {
    add_button_state: MouseStateHandle,
    cards: Vec<ProviderCardHandles>,
    /// Phase 4a. Mouse-state handles for the "Fetched models" modal.
    /// Pre-allocated at widget construction so the render path never
    /// builds `MouseStateHandle::default()` inline (per `CLAUDE.md`'s
    /// repeated-init warning). Lives on the widget rather than on
    /// `FetchedModelsModalState` so the modal-state module stays pure
    /// and unit-testable; the widget rebuilds independently of modal
    /// open/close cycles.
    fetch_modal: FetchModalHandles,
    /// Phase 4b. Mouse-state handles and search editor for the "Browse
    /// catalog" modal. Pre-allocated at widget construction for the same
    /// reason as `fetch_modal`. Row pool sized to 200 — the hard render
    /// cap in `render_catalog_modal`.
    catalog_modal: CatalogModalHandles,
    /// Phase 4d. Dropdown for the dedicated compaction/summarization model
    /// selector. Built at widget construction time with entries from all
    /// configured providers × models, plus a "Use conversation model"
    /// default. Rebuilt alongside the widget whenever provider config
    /// changes (Add/Remove provider triggers `build_page` → `new`).
    compaction_dropdown: ViewHandle<Dropdown<CustomAIProvidersPageAction>>,
}

/// Mouse-state handles for the "Fetched models" modal. `row_states` is
/// sized to `MAX_ENTRIES` so the modal can address up to 200 rows by
/// positional index — the same cap that bounds `fetch_models()`.
struct FetchModalHandles {
    select_all_state: MouseStateHandle,
    select_none_state: MouseStateHandle,
    cancel_state: MouseStateHandle,
    commit_state: MouseStateHandle,
    row_states: Vec<MouseStateHandle>,
    search_editor: ViewHandle<EditorView>,
}

impl FetchModalHandles {
    fn new(ctx: &mut ViewContext<CustomAIProvidersPageView>) -> Self {
        let search_editor = ctx.add_typed_action_view(|ctx| {
            let appearance = Appearance::handle(ctx).as_ref(ctx);
            let options = single_line_editor_options(appearance, false);
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text("Search provider models", ctx);
            editor
        });
        ctx.subscribe_to_view(&search_editor, move |_, editor, event, ctx| {
            if matches!(event, EditorEvent::Edited(_)) {
                let text = editor.as_ref(ctx).buffer_text(ctx);
                ctx.dispatch_typed_action_deferred(
                    CustomAIProvidersPageAction::SetFetchedModelsModalSearch { text },
                );
            }
        });
        Self {
            select_all_state: MouseStateHandle::default(),
            select_none_state: MouseStateHandle::default(),
            cancel_state: MouseStateHandle::default(),
            commit_state: MouseStateHandle::default(),
            row_states: (0..FETCH_MODELS_MAX_ENTRIES)
                .map(|_| MouseStateHandle::default())
                .collect(),
            search_editor,
        }
    }
}

/// Mouse-state handles and search editor for the "Browse catalog" modal.
/// `row_states` is sized to 200 — the hard render cap in
/// `render_catalog_modal` — so positional indexing never overruns the pool.
struct CatalogModalHandles {
    refresh_state: MouseStateHandle,
    filter_this_provider_state: MouseStateHandle,
    filter_all_providers_state: MouseStateHandle,
    cancel_state: MouseStateHandle,
    commit_state: MouseStateHandle,
    row_states: Vec<MouseStateHandle>,
    search_editor: ViewHandle<EditorView>,
}

impl CatalogModalHandles {
    fn new(ctx: &mut ViewContext<CustomAIProvidersPageView>) -> Self {
        let search_editor = ctx.add_typed_action_view(|ctx| {
            let appearance = Appearance::handle(ctx).as_ref(ctx);
            let options = single_line_editor_options(appearance, false);
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text("Search by id or name", ctx);
            editor
        });
        ctx.subscribe_to_view(&search_editor, move |_, editor, event, ctx| {
            if matches!(event, EditorEvent::Edited(_)) {
                let text = editor.as_ref(ctx).buffer_text(ctx);
                ctx.dispatch_typed_action_deferred(CustomAIProvidersPageAction::SetCatalogModalSearch {
                    text,
                });
            }
        });
        Self {
            refresh_state: MouseStateHandle::default(),
            filter_this_provider_state: MouseStateHandle::default(),
            filter_all_providers_state: MouseStateHandle::default(),
            cancel_state: MouseStateHandle::default(),
            commit_state: MouseStateHandle::default(),
            row_states: (0..200).map(|_| MouseStateHandle::default()).collect(),
            search_editor,
        }
    }
}

impl AgentProvidersWidget {
    pub(super) fn new(ctx: &mut ViewContext<CustomAIProvidersPageView>) -> Self {
        let providers = AISettings::as_ref(ctx).agent_providers.value().clone();
        let cards: Vec<ProviderCardHandles> = providers
            .iter()
            .enumerate()
            .map(|(provider_index, provider)| {
                Self::build_provider_card(provider, provider_index, ctx)
            })
            .collect();

        // Phase 4b. Trigger catalog load once at widget-build time so chips
        // are warm by the time the user clicks "+ Add Model". LoadCatalog is
        // idempotent against a warm cache so re-builds (e.g. after Add/Remove
        // provider) don't refetch.
        ctx.dispatch_typed_action_deferred(CustomAIProvidersPageAction::LoadCatalog);

        // Phase 4d. Build the compaction/summarization model dropdown.
        let compaction_dropdown = Self::build_compaction_dropdown(&providers, ctx);

        Self {
            add_button_state: MouseStateHandle::default(),
            cards,
            fetch_modal: FetchModalHandles::new(ctx),
            catalog_modal: CatalogModalHandles::new(ctx),
            compaction_dropdown,
        }
    }

    // ---- Phase 4d: Compaction model dropdown ---------------------------------

    /// Build (or rebuild) the summarization/compaction model dropdown.
    /// Called once from `new()` — the widget is rebuilt whenever provider
    /// config changes (Add/Remove provider → `build_page` → `new`).
    fn build_compaction_dropdown(
        providers: &[AgentProvider],
        ctx: &mut ViewContext<CustomAIProvidersPageView>,
    ) -> ViewHandle<Dropdown<CustomAIProvidersPageAction>> {
        let ai_settings = AISettings::as_ref(ctx);
        let current_provider_id = ai_settings.byop_compaction_model_provider_id.to_string();
        let current_model_id = ai_settings.byop_compaction_model_id.to_string();

        let mut items: Vec<DropdownItem<CustomAIProvidersPageAction>> = Vec::new();

        // Default entry — clear to "use conversation model".
        items.push(DropdownItem::new(
            "Use conversation model",
            CustomAIProvidersPageAction::SetCompactionModel {
                provider_id: String::new(),
                model_id: String::new(),
            },
        ));

        // One entry per (provider, model) pair.
        let mut selected_index: usize = 0;
        for provider in providers {
            for model in &provider.models {
                let label = if model.name.is_empty() {
                    format!("{} / {}", provider.name, model.id)
                } else {
                    format!("{} / {}", provider.name, model.name)
                };
                let action = CustomAIProvidersPageAction::SetCompactionModel {
                    provider_id: provider.id.clone(),
                    model_id: model.id.clone(),
                };
                if provider.id == current_provider_id && model.id == current_model_id {
                    selected_index = items.len();
                }
                items.push(DropdownItem::new(label, action));
            }
        }

        let selected = selected_index;
        ctx.add_typed_action_view(move |ctx| {
            let mut dropdown = Dropdown::new(ctx);
            dropdown.set_top_bar_max_width(250.);
            dropdown.set_menu_width(250., ctx);
            dropdown.set_menu_max_height(250., ctx);
            dropdown.add_items(items, ctx);
            dropdown.set_selected_by_index(selected, ctx);
            dropdown
        })
    }

    // ---- Construction helpers ------------------------------------------------

    fn build_provider_card(
        provider: &AgentProvider,
        provider_index: usize,
        ctx: &mut ViewContext<CustomAIProvidersPageView>,
    ) -> ProviderCardHandles {
        // Name editor
        let initial_name = provider.name.clone();
        let name_editor = ctx.add_typed_action_view(move |ctx| {
            let appearance = Appearance::handle(ctx).as_ref(ctx);
            let options = single_line_editor_options(appearance, false);
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text("Provider name", ctx);
            if !initial_name.is_empty() {
                editor.set_buffer_text(&initial_name, ctx);
            }
            editor
        });
        ctx.subscribe_to_view(&name_editor, move |_, editor, event, ctx| {
            if matches!(event, EditorEvent::Blurred | EditorEvent::Enter) {
                let buffer_text = editor.as_ref(ctx).buffer_text(ctx);
                ctx.dispatch_typed_action_deferred(CustomAIProvidersPageAction::UpdateAgentProviderName {
                    provider_index,
                    name: buffer_text,
                });
            }
        });

        // Base URL editor
        let initial_base_url = provider.base_url.clone();
        let base_url_editor = ctx.add_typed_action_view(move |ctx| {
            let appearance = Appearance::handle(ctx).as_ref(ctx);
            let options = single_line_editor_options(appearance, false);
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text("http://localhost:11434/v1", ctx);
            if !initial_base_url.is_empty() {
                editor.set_buffer_text(&initial_base_url, ctx);
            }
            editor
        });
        ctx.subscribe_to_view(&base_url_editor, move |_, editor, event, ctx| {
            if matches!(event, EditorEvent::Blurred | EditorEvent::Enter) {
                let buffer_text = editor.as_ref(ctx).buffer_text(ctx);
                ctx.dispatch_typed_action_deferred(
                    CustomAIProvidersPageAction::UpdateAgentProviderBaseUrl {
                        provider_index,
                        base_url: buffer_text,
                    },
                );
            }
        });

        // API key editor (password mode)
        let initial_api_key: String = ::ai::local_provider::AgentProviderSecrets::as_ref(ctx)
            .get(&provider.id)
            .map(str::to_owned)
            .unwrap_or_default();
        let api_key_editor = ctx.add_typed_action_view(move |ctx| {
            let appearance = Appearance::handle(ctx).as_ref(ctx);
            let options = single_line_editor_options(appearance, true);
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text("optional bearer token", ctx);
            if !initial_api_key.is_empty() {
                editor.set_buffer_text(&initial_api_key, ctx);
            }
            editor
        });
        ctx.subscribe_to_view(&api_key_editor, move |_, editor, event, ctx| {
            if matches!(event, EditorEvent::Blurred | EditorEvent::Enter) {
                let buffer_text = editor.as_ref(ctx).buffer_text(ctx);
                ctx.dispatch_typed_action_deferred(
                    CustomAIProvidersPageAction::UpdateAgentProviderApiKey {
                        provider_index,
                        api_key: buffer_text,
                    },
                );
            }
        });

        // API type chip mouse states — one per variant, created during construction
        let mut api_type_chip_states = HashMap::new();
        for variant in AgentProviderApiType::iter() {
            api_type_chip_states.insert(variant, MouseStateHandle::default());
        }

        // Model rows
        let model_rows: Vec<ModelRowHandles> = provider
            .models
            .iter()
            .enumerate()
            .map(|(model_index, model)| {
                Self::build_model_row(provider_index, model_index, model, ctx)
            })
            .collect();

        // Remote managed secret editor (Phase 5d)
        let initial_remote_secret_name = provider.remote_secret_name.clone();
        let remote_secret_name_editor = ctx.add_typed_action_view(move |ctx| {
            let appearance = Appearance::handle(ctx).as_ref(ctx);
            let options = single_line_editor_options(appearance, false);
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text("e.g. my-provider-api-key", ctx);
            if !initial_remote_secret_name.is_empty() {
                editor.set_buffer_text(&initial_remote_secret_name, ctx);
            }
            editor
        });
        ctx.subscribe_to_view(&remote_secret_name_editor, move |_, editor, event, ctx| {
            if matches!(event, EditorEvent::Blurred | EditorEvent::Enter) {
                let buffer_text = editor.as_ref(ctx).buffer_text(ctx);
                ctx.dispatch_typed_action_deferred(
                    CustomAIProvidersPageAction::SetAgentProviderRemoteSecretName {
                        provider_index,
                        name: buffer_text,
                    },
                );
            }
        });

        ProviderCardHandles {
            name_editor,
            base_url_editor,
            api_key_editor,
            remove_button_state: MouseStateHandle::default(),
            add_model_button_state: MouseStateHandle::default(),
            test_connection_button_state: MouseStateHandle::default(),
            fetch_models_button_state: MouseStateHandle::default(),
            browse_catalog_button_state: MouseStateHandle::default(),
            api_type_chip_states,
            orchestration_toggle_state: MouseStateHandle::default(),
            remote_secret_name_editor,
            auto_create_secret_button_state: MouseStateHandle::default(),
            model_rows,
        }
    }

    fn build_model_row(
        provider_index: usize,
        model_index: usize,
        model: &AgentProviderModel,
        ctx: &mut ViewContext<CustomAIProvidersPageView>,
    ) -> ModelRowHandles {
        // Name editor
        let initial_name = model.name.clone();
        let name_editor = ctx.add_typed_action_view(move |ctx| {
            let appearance = Appearance::handle(ctx).as_ref(ctx);
            let options = single_line_editor_options(appearance, false);
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text("Display name", ctx);
            if !initial_name.is_empty() {
                editor.set_buffer_text(&initial_name, ctx);
            }
            editor
        });
        ctx.subscribe_to_view(&name_editor, move |_, editor, event, ctx| {
            if matches!(event, EditorEvent::Blurred | EditorEvent::Enter) {
                let buffer_text = editor.as_ref(ctx).buffer_text(ctx);
                ctx.dispatch_typed_action_deferred(
                    CustomAIProvidersPageAction::UpdateAgentProviderModelName {
                        provider_index,
                        model_index,
                        name: buffer_text,
                    },
                );
            }
        });

        // ID editor
        let initial_id = model.id.clone();
        let id_editor = ctx.add_typed_action_view(move |ctx| {
            let appearance = Appearance::handle(ctx).as_ref(ctx);
            let options = single_line_editor_options(appearance, false);
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text("model-id", ctx);
            if !initial_id.is_empty() {
                editor.set_buffer_text(&initial_id, ctx);
            }
            editor
        });
        ctx.subscribe_to_view(&id_editor, move |_, editor, event, ctx| {
            if matches!(event, EditorEvent::Blurred | EditorEvent::Enter) {
                let buffer_text = editor.as_ref(ctx).buffer_text(ctx);
                ctx.dispatch_typed_action_deferred(
                    CustomAIProvidersPageAction::UpdateAgentProviderModelId {
                        provider_index,
                        model_index,
                        id: buffer_text,
                    },
                );
            }
        });

        // Context window editor
        let initial_context = if model.context_window == 0 {
            String::new()
        } else {
            model.context_window.to_string()
        };
        let context_editor = ctx.add_typed_action_view(move |ctx| {
            let appearance = Appearance::handle(ctx).as_ref(ctx);
            let options = single_line_editor_options(appearance, false);
            let mut editor = EditorView::single_line(options, ctx);
            editor.set_placeholder_text("32768", ctx);
            if !initial_context.is_empty() {
                editor.set_buffer_text(&initial_context, ctx);
            }
            editor
        });
        ctx.subscribe_to_view(&context_editor, move |_, editor, event, ctx| {
            if matches!(event, EditorEvent::Blurred | EditorEvent::Enter) {
                let buffer_text = editor.as_ref(ctx).buffer_text(ctx);
                let value = parse_token_count(&buffer_text);
                ctx.dispatch_typed_action_deferred(
                    CustomAIProvidersPageAction::UpdateAgentProviderModelContextWindow {
                        provider_index,
                        model_index,
                        context_window: value,
                    },
                );
            }
        });

        ModelRowHandles {
            name_editor,
            id_editor,
            context_editor,
            tool_call_chip_state: MouseStateHandle::default(),
            remove_button_state: MouseStateHandle::default(),
            quick_add_chip_states: [
                MouseStateHandle::default(),
                MouseStateHandle::default(),
                MouseStateHandle::default(),
                MouseStateHandle::default(),
                MouseStateHandle::default(),
            ],
            capability_chip_states: [
                MouseStateHandle::default(),
                MouseStateHandle::default(),
                MouseStateHandle::default(),
            ],
        }
    }

    // ---- Render helpers ------------------------------------------------------

    /// Phase 4c-1. Renders a three-state capability chip (Off / Auto / On).
    /// The label combines a modality glyph with the current user state and
    /// (when current is `None`) the resolver-inferred value in dim
    /// "Auto (on)" / "Auto (off)" form.
    fn render_capability_chip(
        glyph: &str,
        mouse_state: MouseStateHandle,
        current: Option<bool>,
        resolved: bool,
        action: CustomAIProvidersPageAction,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let label = match current {
            Some(true) => format!("{glyph} On"),
            Some(false) => format!("{glyph} Off"),
            None => {
                if resolved {
                    format!("{glyph} Auto (on)")
                } else {
                    format!("{glyph} Auto (off)")
                }
            }
        };
        Self::render_card_button(label, mouse_state, action, appearance)
    }

    fn render_card_button(
        label: impl Into<String>,
        mouse_state: MouseStateHandle,
        action: CustomAIProvidersPageAction,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        appearance
            .ui_builder()
            .button(ButtonVariant::Secondary, mouse_state)
            .with_style(UiComponentStyles {
                font_size: Some(CARD_BUTTON_FONT_SIZE),
                padding: Some(Coords::uniform(CARD_BUTTON_PADDING)),
                ..Default::default()
            })
            .with_centered_text_label(label.into())
            .build()
            .on_click(move |ctx, _, _| {
                ctx.dispatch_typed_action(action.clone());
            })
            .finish()
    }

    /// Phase 5b. Renders the "Available for orchestration" toggle for a
    /// provider card. Flips `AgentProvider::available_for_orchestration` via
    /// `ToggleAgentProviderOrchestrationAvailability`.
    ///
    /// Gated on `FeatureFlag::LocalLlmProvider` at the call site — if the
    /// flag is off this row is not rendered and the toggle has no effect.
    fn render_orchestration_toggle(
        provider: &AgentProvider,
        provider_index: usize,
        card: &ProviderCardHandles,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let label_text = if provider.available_for_orchestration {
            "Available for orchestration: On"
        } else {
            "Available for orchestration: Off"
        };

        let helper = Container::new(
            Text::new(
                "When On, this provider's models appear in the orchestration model picker."
                    .to_string(),
                appearance.ui_font_family(),
                appearance.ui_font_size(),
            )
            .with_color(appearance.theme().disabled_ui_text_color().into())
            .soft_wrap(true)
            .finish(),
        )
        .with_margin_top(2.)
        .finish();

        let toggle_button = Self::render_card_button(
            label_text.to_string(),
            card.orchestration_toggle_state.clone(),
            CustomAIProvidersPageAction::ToggleAgentProviderOrchestrationAvailability { provider_index },
            appearance,
        );

        Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(
                Container::new(toggle_button)
                    .with_margin_top(FIELD_LABEL_MARGIN_TOP)
                    .finish(),
            )
            .with_child(helper)
            .finish()
    }

    /// Phase 5d. Renders the "Remote managed secret" field + Auto-create
    /// button. Visibility is gated by:
    ///   - FeatureFlag::LocalLlmProvider (delegated to call site).
    ///   - provider.available_for_orchestration == true (Phase 5b toggle).
    ///   - base_url_reachable_from_remote(&provider.base_url) — providers on
    ///     localhost / RFC1918 / `.local` are Local-only by reachability.
    fn render_remote_secret_field(
        provider_index: usize,
        card: &ProviderCardHandles,
        label_color: warp_core::ui::theme::Fill,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let editor_view = ChildView::new(&card.remote_secret_name_editor).finish();
        let field = field_block(
            "Remote managed secret",
            editor_view,
            label_color,
            appearance,
        );

        let auto_create_button = Self::render_card_button(
            "Auto-create".to_string(),
            card.auto_create_secret_button_state.clone(),
            CustomAIProvidersPageAction::AutoCreateAgentProviderManagedSecret { provider_index },
            appearance,
        );

        let helper = Container::new(
            Text::new(
                "Required for Remote orchestration. Skip if this provider is only used for Local."
                    .to_string(),
                appearance.ui_font_family(),
                appearance.ui_font_size(),
            )
            .with_color(appearance.theme().disabled_ui_text_color().into())
            .soft_wrap(true)
            .finish(),
        )
        .with_margin_top(2.)
        .finish();

        Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(field)
            .with_child(
                Container::new(auto_create_button)
                    .with_margin_top(4.)
                    .finish(),
            )
            .with_child(helper)
            .finish()
    }

    fn render_api_type_field(
        provider: &AgentProvider,
        provider_index: usize,
        card: &ProviderCardHandles,
        label_color: warp_core::ui::theme::Fill,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let label_text = Container::new(
            Text::new(
                "API type".to_string(),
                appearance.ui_font_family(),
                appearance.ui_font_size(),
            )
            .with_color(label_color.into())
            .finish(),
        )
        .with_margin_top(FIELD_LABEL_MARGIN_TOP)
        .with_margin_bottom(FIELD_LABEL_MARGIN_BOTTOM)
        .finish();

        let mut chip_row = Flex::row().with_cross_axis_alignment(CrossAxisAlignment::Center);
        for variant in AgentProviderApiType::iter() {
            let state = card
                .api_type_chip_states
                .get(&variant)
                .cloned()
                .unwrap_or_default();
            let is_selected = provider.api_type == variant;
            let variant_label = api_type_display_name(variant);
            let label = if is_selected {
                format!("● {variant_label}")
            } else {
                variant_label.to_owned()
            };
            let chip = Self::render_card_button(
                label,
                state,
                CustomAIProvidersPageAction::UpdateAgentProviderApiType {
                    provider_index,
                    api_type: variant,
                },
                appearance,
            );
            chip_row = chip_row.with_child(Container::new(chip).with_margin_right(6.).finish());
        }

        Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(label_text)
            .with_child(chip_row.finish())
            .finish()
    }

    /// Phase 4a. Renders the "Fetched models" modal as a card-style
    /// panel above the provider cards. Returns `None` when no modal is
    /// open. The panel hosts the row list, an optional empty/truncation
    /// caption, and the Select all / Select none / Cancel / Commit
    /// footer.
    fn render_fetched_models_modal(
        &self,
        modal: &FetchedModelsModalState,
        providers: &[AgentProvider],
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        // Header label includes the provider name when we can still find
        // it. If the provider was removed mid-flight we render a generic
        // header — the modal will be torn down on the next user action.
        let provider_label = providers
            .get(modal.provider_index)
            .map(|p| {
                if p.name.is_empty() {
                    "(unnamed provider)".to_string()
                } else {
                    p.name.clone()
                }
            })
            .unwrap_or_else(|| "(removed provider)".into());
        let header_text = format!("Fetched models — {provider_label}");
        let header_node = Container::new(
            Text::new(
                header_text,
                appearance.ui_font_family(),
                appearance.ui_font_size(),
            )
            .with_color(appearance.theme().active_ui_text_color().into())
            .finish(),
        )
        .with_margin_bottom(8.)
        .finish();

        let mut column = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(header_node);

        let search_input = Container::new(ChildView::new(&self.fetch_modal.search_editor).finish())
            .with_margin_bottom(8.)
            .finish();
        column = column.with_child(search_input);

        // Caption: empty / truncation / count summary. Plain text, dim.
        let visible_models: Vec<&ai::local_provider::adapters::DiscoveredModel> = modal
            .fetched
            .iter()
            .filter(|m| modal.matches_search(m))
            .collect();
        let caption_text = if modal.fetched.is_empty() {
            Some("Upstream returned 0 models.".to_string())
        } else if visible_models.is_empty() {
            Some("No fetched models match this search.".to_string())
        } else if modal.fetched.len() >= FETCH_MODELS_MAX_ENTRIES {
            Some(format!(
                "Showing up to {} matching models. Keep typing to search deeper in the provider catalog.",
                FETCH_MODELS_MAX_ENTRIES
            ))
        } else {
            Some(format!(
                "{} model(s) match. {} already on this provider.",
                visible_models.len(),
                modal.already_added.len()
            ))
        };
        if let Some(text) = caption_text {
            column = column.with_child(
                Container::new(
                    Text::new(text, appearance.ui_font_family(), appearance.ui_font_size())
                        .with_color(appearance.theme().disabled_ui_text_color().into())
                        .soft_wrap(true)
                        .finish(),
                )
                .with_margin_bottom(8.)
                .finish(),
            );
        }

        // Row list. Each row is a Secondary-themed button labeled
        // "[☐/☑] {id}  {display}  {metadata}". Already-added rows
        // render as a flat Container (no on_click) labeled "✓ {id}".
        for (row_index, model) in visible_models.into_iter().enumerate() {
            let is_already = modal.already_added.contains(&model.id);
            let is_checked = modal.checked.contains(&model.id);
            let display_part = match model.display_name.as_deref() {
                Some(name) if name != model.id => format!("  ({name})"),
                _ => String::new(),
            };
            let metadata_part = match (model.context_window, model.max_output_tokens) {
                (Some(c), Some(o)) => format!("  · {c} ctx · {o} out"),
                (Some(c), None) => format!("  · {c} ctx"),
                (None, Some(o)) => format!("  · {o} out"),
                (None, None) => String::new(),
            };
            let row_label = if is_already {
                format!("✓ {}{display_part}{metadata_part}", model.id)
            } else if is_checked {
                format!("☑ {}{display_part}{metadata_part}", model.id)
            } else {
                format!("☐ {}{display_part}{metadata_part}", model.id)
            };

            let row_element: Box<dyn Element> = if is_already {
                Container::new(
                    Text::new(
                        row_label,
                        appearance.ui_font_family(),
                        CARD_BUTTON_FONT_SIZE,
                    )
                    .with_color(appearance.theme().disabled_ui_text_color().into())
                    .finish(),
                )
                .with_uniform_padding(CARD_BUTTON_PADDING)
                .finish()
            } else {
                // Bound the per-row mouse-state index by the pre-allocated
                // pool. Modal.fetched is capped to MAX_ENTRIES by the
                // helper so we never overrun, but guard defensively.
                let mouse_state = self
                    .fetch_modal
                    .row_states
                    .get(row_index)
                    .cloned()
                    .unwrap_or_default();
                let model_id = model.id.clone();
                Self::render_card_button(
                    row_label,
                    mouse_state,
                    CustomAIProvidersPageAction::ToggleFetchedModelInModal {
                        model_id,
                        checked: !is_checked,
                    },
                    appearance,
                )
            };

            column = column.with_child(Container::new(row_element).with_margin_bottom(2.).finish());
        }

        // Footer: [Select all] [Select none] / [Cancel] [Add N models].
        let select_all_button = Self::render_card_button(
            "Select all",
            self.fetch_modal.select_all_state.clone(),
            CustomAIProvidersPageAction::SetAllFetchedModelsChecked { checked: true },
            appearance,
        );
        let select_none_button = Self::render_card_button(
            "Select none",
            self.fetch_modal.select_none_state.clone(),
            CustomAIProvidersPageAction::SetAllFetchedModelsChecked { checked: false },
            appearance,
        );
        let cancel_button = Self::render_card_button(
            "Cancel",
            self.fetch_modal.cancel_state.clone(),
            CustomAIProvidersPageAction::CancelFetchedAgentProviderModelsModal,
            appearance,
        );
        let commit_label = format!("Add {} models", modal.checked.len());
        let commit_button = Self::render_card_button(
            commit_label,
            self.fetch_modal.commit_state.clone(),
            CustomAIProvidersPageAction::CommitFetchedAgentProviderModels {
                provider_index: modal.provider_index,
            },
            appearance,
        );

        let left_footer = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(select_all_button)
            .with_child(
                Container::new(select_none_button)
                    .with_margin_left(8.)
                    .finish(),
            )
            .finish();
        let right_footer = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(cancel_button)
            .with_child(Container::new(commit_button).with_margin_left(8.).finish())
            .finish();
        let footer = Flex::row()
            .with_main_axis_alignment(MainAxisAlignment::SpaceBetween)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(left_footer)
            .with_child(right_footer)
            .finish();
        column = column.with_child(Container::new(footer).with_margin_top(10.).finish());

        Container::new(column.finish())
            .with_background(appearance.theme().surface_1())
            .with_uniform_padding(12.)
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
            .with_margin_bottom(12.)
            .finish()
    }

    /// Phase 4b. Renders the "Browse catalog" modal as a card-style panel
    /// above the provider cards. Mirrors `render_fetched_models_modal` from
    /// Phase 4a: a header, filter chip row + Refresh button, search input,
    /// match-count caption, scrollable row list (up to 200 rows), and a
    /// Cancel / Add N models footer.
    fn render_catalog_modal(
        &self,
        modal: &super::catalog_modal::CatalogModalState,
        providers: &[AgentProvider],
        catalog: &[ai::catalog::CatalogModel],
        catalog_load_failure: Option<&String>,
        appearance: &Appearance,
    ) -> Box<dyn Element> {
        let provider = providers.get(modal.provider_index);
        let api_type = provider.map(|p| p.api_type);
        let provider_label = provider
            .map(|p| {
                if p.name.is_empty() {
                    "(unnamed provider)".to_string()
                } else {
                    p.name.clone()
                }
            })
            .unwrap_or_else(|| "(removed provider)".into());
        let header_node = Container::new(
            Text::new(
                format!("Browse catalog — {provider_label}"),
                appearance.ui_font_family(),
                appearance.ui_font_size(),
            )
            .with_color(appearance.theme().active_ui_text_color().into())
            .finish(),
        )
        .with_margin_bottom(8.)
        .finish();

        // Filter + search the catalog rows for the current modal state.
        let filtered: Vec<&ai::catalog::CatalogModel> = match modal.filter {
            super::catalog_modal::CatalogFilter::ThisProvider => match api_type {
                Some(at) => ai::catalog::filter_models_for_api_type(at, catalog),
                None => Vec::new(),
            },
            super::catalog_modal::CatalogFilter::AllProviders => catalog.iter().collect(),
        };
        let filtered: Vec<&ai::catalog::CatalogModel> = filtered
            .into_iter()
            .filter(|m| modal.matches_search(m))
            .collect();

        // Build the filter chip row.
        let filter_chip = |label: &str, active: bool, state: MouseStateHandle, filter| {
            let prefix = if active { "● " } else { "" };
            Self::render_card_button(
                format!("{prefix}{label}"),
                state,
                CustomAIProvidersPageAction::SetCatalogModalFilter { filter },
                appearance,
            )
        };
        let filter_row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(filter_chip(
                "This provider",
                modal.filter == super::catalog_modal::CatalogFilter::ThisProvider,
                self.catalog_modal.filter_this_provider_state.clone(),
                super::catalog_modal::CatalogFilter::ThisProvider,
            ))
            .with_child(
                Container::new(filter_chip(
                    "All providers",
                    modal.filter == super::catalog_modal::CatalogFilter::AllProviders,
                    self.catalog_modal.filter_all_providers_state.clone(),
                    super::catalog_modal::CatalogFilter::AllProviders,
                ))
                .with_margin_left(6.)
                .finish(),
            )
            .with_child(
                Container::new(Self::render_card_button(
                    "Refresh",
                    self.catalog_modal.refresh_state.clone(),
                    CustomAIProvidersPageAction::RefreshCatalog,
                    appearance,
                ))
                .with_margin_left(12.)
                .finish(),
            )
            .finish();

        // Search input.
        let search_input =
            Container::new(ChildView::new(&self.catalog_modal.search_editor).finish())
                .with_margin_top(8.)
                .with_margin_bottom(8.)
                .finish();

        // Caption: counts + load-failure indicator.
        let mut caption_segments = vec![format!("{} model(s) match", filtered.len())];
        if !modal.already_added.is_empty() {
            caption_segments.push(format!(
                "{} already on this provider",
                modal.already_added.len()
            ));
        }
        if let Some(reason) = catalog_load_failure {
            let excerpt: String = reason.chars().take(80).collect();
            caption_segments.push(format!("(load failed: {excerpt})"));
        }
        let caption_node = Container::new(
            Text::new(
                caption_segments.join(" · "),
                appearance.ui_font_family(),
                appearance.ui_font_size(),
            )
            .with_color(appearance.theme().disabled_ui_text_color().into())
            .soft_wrap(true)
            .finish(),
        )
        .with_margin_bottom(8.)
        .finish();

        // Row list.
        let mut column = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(header_node)
            .with_child(filter_row)
            .with_child(search_input)
            .with_child(caption_node);

        for (row_index, model) in filtered.iter().take(200).enumerate() {
            let is_already = modal.already_added.contains(&model.id);
            let is_checked = modal.checked.contains(&model.id);
            let metadata = match (model.context_window, model.max_output_tokens) {
                (Some(c), Some(o)) => format!("  · {c} ctx · {o} out"),
                (Some(c), None) => format!("  · {c} ctx"),
                (None, Some(o)) => format!("  · {o} out"),
                (None, None) => String::new(),
            };
            let label = if is_already {
                format!("✓ {} ({}){metadata}", model.id, model.catalog_provider)
            } else if is_checked {
                format!("☑ {} ({}){metadata}", model.id, model.catalog_provider)
            } else {
                format!("☐ {} ({}){metadata}", model.id, model.catalog_provider)
            };

            let row_element: Box<dyn Element> = if is_already {
                Container::new(
                    Text::new(label, appearance.ui_font_family(), CARD_BUTTON_FONT_SIZE)
                        .with_color(appearance.theme().disabled_ui_text_color().into())
                        .finish(),
                )
                .with_uniform_padding(CARD_BUTTON_PADDING)
                .finish()
            } else {
                let state = self
                    .catalog_modal
                    .row_states
                    .get(row_index)
                    .cloned()
                    .unwrap_or_default();
                let model_id = model.id.clone();
                Self::render_card_button(
                    label,
                    state,
                    CustomAIProvidersPageAction::ToggleCatalogModelInModal {
                        model_id,
                        checked: !is_checked,
                    },
                    appearance,
                )
            };

            column = column.with_child(Container::new(row_element).with_margin_bottom(2.).finish());
        }

        // Footer: [Cancel] [Add N models] — right-aligned.
        let cancel_button = Self::render_card_button(
            "Cancel",
            self.catalog_modal.cancel_state.clone(),
            CustomAIProvidersPageAction::CloseCatalogModal,
            appearance,
        );
        let commit_label = format!("Add {} models", modal.checked.len());
        let commit_button = Self::render_card_button(
            commit_label,
            self.catalog_modal.commit_state.clone(),
            CustomAIProvidersPageAction::CommitCatalogModelsFromModal {
                provider_index: modal.provider_index,
            },
            appearance,
        );
        let footer = Flex::row()
            .with_main_axis_alignment(MainAxisAlignment::End)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(cancel_button)
            .with_child(Container::new(commit_button).with_margin_left(8.).finish())
            .finish();
        column = column.with_child(Container::new(footer).with_margin_top(10.).finish());

        Container::new(column.finish())
            .with_background(appearance.theme().surface_1())
            .with_uniform_padding(12.)
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
            .with_margin_bottom(12.)
            .finish()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_model_row(
        provider_index: usize,
        provider_api_type: AgentProviderApiType,
        model_index: usize,
        model: &AgentProviderModel,
        row: &ModelRowHandles,
        view: &CustomAIProvidersPageView,
        appearance: &Appearance,
        label_color: warp_core::ui::theme::Fill,
    ) -> Box<dyn Element> {
        let editor_element = |v: &ViewHandle<EditorView>| -> Box<dyn Element> {
            Container::new(ChildView::new(v).finish()).finish()
        };

        // Tool call chip: shows current state
        let tool_label = if model.tool_call {
            "● Tools"
        } else {
            "○ Tools"
        };
        let tool_chip = Self::render_card_button(
            tool_label,
            row.tool_call_chip_state.clone(),
            CustomAIProvidersPageAction::ToggleAgentProviderModelToolCall {
                provider_index,
                model_index,
            },
            appearance,
        );

        // Phase 4c-1. Capability chips (image / pdf / audio).
        let catalog_slice: &[ai::catalog::CatalogModel] =
            view.catalog_cache.as_ref().map(|c| c.all()).unwrap_or(&[]);

        let resolved_image = ai::capabilities::resolve_image(
            provider_api_type,
            &model.id,
            model.image,
            catalog_slice,
        );
        let resolved_pdf =
            ai::capabilities::resolve_pdf(provider_api_type, &model.id, model.pdf, catalog_slice);
        let resolved_audio = ai::capabilities::resolve_audio(
            provider_api_type,
            &model.id,
            model.audio,
            catalog_slice,
        );

        let image_chip = Self::render_capability_chip(
            "\u{1f5bc}\u{fe0f}",
            row.capability_chip_states[0].clone(),
            model.image,
            resolved_image,
            CustomAIProvidersPageAction::ToggleAgentProviderModelImage {
                provider_index,
                model_index,
            },
            appearance,
        );
        let pdf_chip = Self::render_capability_chip(
            "\u{1f4c4}",
            row.capability_chip_states[1].clone(),
            model.pdf,
            resolved_pdf,
            CustomAIProvidersPageAction::ToggleAgentProviderModelPdf {
                provider_index,
                model_index,
            },
            appearance,
        );
        let audio_chip = Self::render_capability_chip(
            "\u{1f399}\u{fe0f}",
            row.capability_chip_states[2].clone(),
            model.audio,
            resolved_audio,
            CustomAIProvidersPageAction::ToggleAgentProviderModelAudio {
                provider_index,
                model_index,
            },
            appearance,
        );

        // Remove button. Labeled "× Remove model" so it is discoverable
        // and clearly distinct from the bottom-row "Remove" button that
        // deletes the entire provider.
        let remove_button = Self::render_card_button(
            "\u{00d7} Remove model",
            row.remove_button_state.clone(),
            CustomAIProvidersPageAction::RemoveAgentProviderModel {
                provider_index,
                model_index,
            },
            appearance,
        );

        // Vertically stacked field blocks so long display names / model IDs
        // don't overflow into adjacent cells. Chips + remove button live on
        // their own row below the fields.
        let chips_row: Box<dyn Element> = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_main_axis_alignment(MainAxisAlignment::Start)
            .with_child(
                Container::new(tool_chip)
                    .with_margin_right(MODEL_ROW_GAP)
                    .finish(),
            )
            .with_child(
                Container::new(image_chip)
                    .with_margin_right(MODEL_ROW_GAP)
                    .finish(),
            )
            .with_child(
                Container::new(pdf_chip)
                    .with_margin_right(MODEL_ROW_GAP)
                    .finish(),
            )
            .with_child(
                Container::new(audio_chip)
                    .with_margin_right(MODEL_ROW_GAP)
                    .finish(),
            )
            .with_child(Container::new(remove_button).finish())
            .finish();

        let row_element: Box<dyn Element> = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(field_block(
                "Display Name",
                editor_element(&row.name_editor),
                label_color,
                appearance,
            ))
            .with_child(field_block(
                "Model ID",
                editor_element(&row.id_editor),
                label_color,
                appearance,
            ))
            .with_child(field_block(
                "Context Window (tokens)",
                editor_element(&row.context_editor),
                label_color,
                appearance,
            ))
            .with_child(
                Container::new(chips_row)
                    .with_margin_top(MODEL_ROW_GAP)
                    .finish(),
            )
            .finish();

        if !model.id.trim().is_empty() || !model.name.trim().is_empty() {
            // Filled row — no chips.
            return row_element;
        }

        // Empty row — render up to 5 chip suggestions below.
        let Some(cache) = view.catalog_cache.as_ref() else {
            return row_element; // catalog not loaded yet
        };
        let candidates = ai::catalog::filter_models_for_api_type(provider_api_type, cache.all());
        let suggestions: Vec<&ai::catalog::CatalogModel> = candidates.into_iter().take(5).collect();
        if suggestions.is_empty() {
            return row_element;
        }

        let mut chip_row = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_main_axis_alignment(MainAxisAlignment::Start);
        for (i, c) in suggestions.iter().enumerate() {
            let chip = Self::render_card_button(
                format!("+ {}", c.name),
                row.quick_add_chip_states[i].clone(),
                CustomAIProvidersPageAction::QuickAddCatalogModel {
                    provider_index,
                    catalog_model_id: c.id.clone(),
                },
                appearance,
            );
            chip_row = chip_row.with_child(Container::new(chip).with_margin_right(6.).finish());
        }

        Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(row_element)
            .with_child(
                Container::new(chip_row.finish())
                    .with_margin_top(4.)
                    .finish(),
            )
            .finish()
    }

    fn render_provider_card(
        &self,
        provider: &AgentProvider,
        provider_index: usize,
        view: &CustomAIProvidersPageView,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let is_any_ai_enabled = AISettings::as_ref(app).is_any_ai_enabled(app);
        let label_color = if is_any_ai_enabled {
            appearance.theme().active_ui_text_color()
        } else {
            appearance.theme().disabled_ui_text_color()
        };

        let card = match self.cards.get(provider_index) {
            Some(card) => card,
            None => {
                // Safety: during rebuild the widget is reconstructed, so indices
                // should always match. Return a placeholder if they don't.
                return Container::new(
                    Text::new(
                        format!("(missing card state for provider {})", provider_index),
                        appearance.ui_font_family(),
                        appearance.ui_font_size(),
                    )
                    .with_color(label_color.into())
                    .finish(),
                )
                .with_margin_bottom(8.)
                .finish();
            }
        };

        let name_field = field_block(
            "Name",
            ChildView::new(&card.name_editor).finish(),
            label_color,
            appearance,
        );
        let api_type_field =
            Self::render_api_type_field(provider, provider_index, card, label_color, appearance);
        let base_url_field = field_block(
            "Base URL",
            ChildView::new(&card.base_url_editor).finish(),
            label_color,
            appearance,
        );
        let api_key_field = field_block(
            "API key",
            ChildView::new(&card.api_key_editor).finish(),
            label_color,
            appearance,
        );

        // ---- Orchestration opt-in (Phase 5b, gated on LocalLlmProvider) ----
        let orchestration_toggle =
            if warp_features::FeatureFlag::LocalLlmProvider.is_enabled() {
                Some(Self::render_orchestration_toggle(
                    provider,
                    provider_index,
                    card,
                    appearance,
                ))
            } else {
                None
            };

        // ---- Models section ----
        let models_label = Container::new(
            Text::new(
                format!("Models ({})", provider.models.len()),
                appearance.ui_font_family(),
                appearance.ui_font_size(),
            )
            .with_color(label_color.into())
            .finish(),
        )
        .with_margin_top(FIELD_LABEL_MARGIN_TOP)
        .with_margin_bottom(FIELD_LABEL_MARGIN_BOTTOM)
        .finish();

        let mut models_column = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(models_label);

        if provider.models.is_empty() {
            let empty_hint = Container::new(
                Text::new(
                    "No models configured. Click \"+ Add Model\" to add one.".to_string(),
                    appearance.ui_font_family(),
                    appearance.ui_font_size(),
                )
                .with_color(appearance.theme().disabled_ui_text_color().into())
                .soft_wrap(true)
                .finish(),
            )
            .with_margin_bottom(MODEL_ROW_GAP)
            .finish();
            models_column.add_child(empty_hint);
        } else {
            // Each model renders as a vertical card-block with labeled
            // fields stacked. No table header — long display names / model
            // IDs would overflow into adjacent flex cells in a horizontal
            // layout, causing visual jumbling.
            for (model_index, model_row_handles) in card.model_rows.iter().enumerate() {
                let model = match provider.models.get(model_index) {
                    Some(m) => m,
                    None => continue,
                };
                models_column.add_child(
                    Container::new(Self::render_model_row(
                        provider_index,
                        provider.api_type,
                        model_index,
                        model,
                        model_row_handles,
                        view,
                        appearance,
                        label_color,
                    ))
                    .with_margin_bottom(MODEL_ROW_GAP * 2.0)
                    .finish(),
                );
            }
        }

        // ---- Warning banner for incomplete providers ----
        let needs_warning = provider.base_url.is_empty() || provider.models.is_empty();
        let warning_banner = if needs_warning {
            Some(
                Container::new(
                    Text::new(
                        "Configure base URL and at least one model to use this provider."
                            .to_string(),
                        appearance.ui_font_family(),
                        appearance.ui_font_size(),
                    )
                    .with_color(appearance.theme().ui_warning_color())
                    .soft_wrap(true)
                    .finish(),
                )
                .with_margin_top(4.)
                .with_margin_bottom(4.)
                .finish(),
            )
        } else {
            None
        };

        // ---- Bottom button row ----
        let add_model_button = Self::render_card_button(
            "+ Add Model",
            card.add_model_button_state.clone(),
            CustomAIProvidersPageAction::AddAgentProviderModel { provider_index },
            appearance,
        );
        // Phase 2: per-provider probe state drives the button label.
        // Reset to Idle when the user edits base_url / api_key / api_type
        // (see the corresponding action handlers in custom_ai_providers_page.rs).
        let probe_label = view
            .agent_provider_probe_states
            .borrow()
            .get(&provider.id)
            .cloned()
            .unwrap_or_default()
            .button_label();
        let test_connection_button = Self::render_card_button(
            probe_label,
            card.test_connection_button_state.clone(),
            CustomAIProvidersPageAction::TestAgentProviderConnection { provider_index },
            appearance,
        );
        // Phase 4a. Tri-state label: Fetching… while in-flight, "Failed" if
        // the last attempt errored (re-click retries), else "Fetch models".
        // A truncated failure reason rides along to make the cause readable
        // without a tooltip.
        let fetch_models_label = if view.fetch_models_in_flight.contains_key(&provider_index) {
            "Fetching…".to_string()
        } else if let Some(reason) = view.last_fetch_failure.get(&provider_index) {
            let excerpt: String = reason
                .trim()
                .chars()
                .take(PROBE_FAILED_LABEL_BUDGET)
                .collect();
            if excerpt.is_empty() {
                "✗ Failed".to_string()
            } else {
                format!("✗ {excerpt}")
            }
        } else {
            "Fetch models".to_string()
        };
        let fetch_models_button = Self::render_card_button(
            fetch_models_label,
            card.fetch_models_button_state.clone(),
            CustomAIProvidersPageAction::FetchAgentProviderModels {
                provider_index,
                query: String::new(),
            },
            appearance,
        );
        let browse_catalog_button = Self::render_card_button(
            "Browse catalog",
            card.browse_catalog_button_state.clone(),
            CustomAIProvidersPageAction::OpenCatalogModal { provider_index },
            appearance,
        );
        let remove_button = Self::render_card_button(
            "Remove",
            card.remove_button_state.clone(),
            CustomAIProvidersPageAction::RemoveAgentProvider { provider_index },
            appearance,
        );

        // Group additive actions on the left (Add Model, Test connection,
        // Fetch models, Browse catalog), with Remove on the right so the
        // destructive action stays separated.
        let left_buttons = Flex::row()
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(add_model_button)
            .with_child(
                Container::new(test_connection_button)
                    .with_margin_left(8.)
                    .finish(),
            )
            .with_child(
                Container::new(fetch_models_button)
                    .with_margin_left(8.)
                    .finish(),
            )
            .with_child(
                Container::new(browse_catalog_button)
                    .with_margin_left(8.)
                    .finish(),
            )
            .finish();

        let bottom_row = Flex::row()
            .with_main_axis_alignment(MainAxisAlignment::SpaceBetween)
            .with_cross_axis_alignment(CrossAxisAlignment::Center)
            .with_child(left_buttons)
            .with_child(remove_button)
            .finish();

        let mut card_column = Flex::column()
            .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
            .with_child(name_field)
            .with_child(api_type_field)
            .with_child(base_url_field)
            .with_child(api_key_field);

        if let Some(toggle) = orchestration_toggle {
            card_column.add_child(toggle);
        }

        // ---- Remote managed secret (Phase 5d, gated on toggle + reachability) ----
        let remote_secret_field = if warp_features::FeatureFlag::LocalLlmProvider.is_enabled()
            && provider.available_for_orchestration
            && crate::ai::byop_orchestration_filter::base_url_reachable_from_remote(
                &provider.base_url,
            ) {
            Some(Self::render_remote_secret_field(
                provider_index,
                card,
                label_color,
                appearance,
            ))
        } else {
            None
        };

        if let Some(field) = remote_secret_field {
            card_column.add_child(field);
        }

        card_column = card_column.with_child(
            Container::new(models_column.finish())
                .with_margin_top(8.)
                .finish(),
        );

        if let Some(banner) = warning_banner {
            card_column.add_child(banner);
        }

        card_column.add_child(Container::new(bottom_row).with_margin_top(10.).finish());

        Container::new(card_column.finish())
            .with_background(appearance.theme().surface_1())
            .with_uniform_padding(12.)
            .with_corner_radius(CornerRadius::with_all(Radius::Pixels(6.)))
            .with_margin_bottom(8.)
            .finish()
    }
}

impl SettingsWidget for AgentProvidersWidget {
    type View = CustomAIProvidersPageView;

    fn search_terms(&self) -> &str {
        "local llm provider custom ollama lm studio vllm openai compatible api key bearer token endpoint agent providers"
    }

    fn should_render(&self, _app: &AppContext) -> bool {
        warp_features::FeatureFlag::LocalLlmProvider.is_enabled()
    }

    fn render(
        &self,
        view: &Self::View,
        appearance: &Appearance,
        app: &AppContext,
    ) -> Box<dyn Element> {
        let is_any_ai_enabled = AISettings::as_ref(app).is_any_ai_enabled(app);
        let providers = AISettings::as_ref(app).agent_providers.value().clone();

        let title_color = if is_any_ai_enabled {
            appearance.theme().active_ui_text_color()
        } else {
            appearance.theme().disabled_ui_text_color()
        };

        let title_node =
            build_sub_header(appearance, "Custom AI Providers", Some(title_color)).finish();

        let header_add_button = Self::render_card_button(
            "+ Add Provider",
            self.add_button_state.clone(),
            CustomAIProvidersPageAction::AddAgentProvider,
            appearance,
        );

        let header = Container::new(
            Flex::row()
                .with_cross_axis_alignment(CrossAxisAlignment::Center)
                .with_child(Expanded::new(1., title_node).finish())
                .with_child(header_add_button)
                .finish(),
        )
        .with_padding_bottom(HEADER_PADDING)
        .finish();

        let description_text =
            "Configure your own OpenAI-compatible LLM endpoints (Ollama, LM Studio, \
             vLLM, llama.cpp, NIM, etc.) so their models appear in the Agent Mode picker. \
             Requests to these providers bypass warp.dev for the LLM call.";
        let description = Container::new(
            Text::new(
                description_text.to_string(),
                appearance.ui_font_family(),
                appearance.ui_font_size(),
            )
            .with_color(if is_any_ai_enabled {
                appearance.theme().foreground().into()
            } else {
                appearance.theme().disabled_ui_text_color().into()
            })
            .soft_wrap(true)
            .finish(),
        )
        .with_margin_bottom(12.)
        .finish();

        let mut column = Flex::column()
            .with_child(render_separator(appearance))
            .with_child(header)
            .with_child(description);

        // Phase 4a. Render the "Fetched models" modal at the top of the
        // widget column when open. Provider cards stay rendered below
        // for context — there's no Stack/Overlay primitive in this
        // setting-page layer, so positional precedence is "above cards"
        // rather than a true z-axis float.
        if let Some(modal) = view.fetched_models_modal.as_ref() {
            column.add_child(self.render_fetched_models_modal(modal, &providers, appearance));
        }

        // Phase 4b. Render the "Browse catalog" modal immediately after the
        // 4a modal slot. Both can be open independently (different actions
        // open them), but in practice only one will be active at a time.
        if let Some(modal) = view.catalog_modal.as_ref() {
            let catalog: &[ai::catalog::CatalogModel] =
                view.catalog_cache.as_ref().map(|c| c.all()).unwrap_or(&[]);
            column.add_child(self.render_catalog_modal(
                modal,
                &providers,
                catalog,
                view.catalog_load_failure.as_ref(),
                appearance,
            ));
        }

        if providers.is_empty() {
            let empty = Container::new(
                Text::new(
                    "No custom providers configured. Click \"+ Add Provider\" to get started."
                        .to_string(),
                    appearance.ui_font_family(),
                    appearance.ui_font_size(),
                )
                .with_color(appearance.theme().disabled_ui_text_color().into())
                .finish(),
            )
            .with_margin_bottom(12.)
            .finish();
            column.add_child(empty);
        } else {
            for (provider_index, provider) in providers.iter().enumerate() {
                column.add_child(self.render_provider_card(
                    provider,
                    provider_index,
                    view,
                    appearance,
                    app,
                ));
            }
        }

        // Phase 4d. Summarization model dropdown — only shown when at
        // least one provider is configured (otherwise there are no
        // candidate models to pick from).
        if !providers.is_empty() {
            let compaction_label = Container::new(
                Text::new(
                    "Summarization model".to_string(),
                    appearance.ui_font_family(),
                    appearance.ui_font_size(),
                )
                .with_color(if is_any_ai_enabled {
                    appearance.theme().active_ui_text_color().into()
                } else {
                    appearance.theme().disabled_ui_text_color().into()
                })
                .finish(),
            )
            .with_margin_top(FIELD_LABEL_MARGIN_TOP)
            .with_margin_bottom(FIELD_LABEL_MARGIN_BOTTOM)
            .finish();

            let compaction_description = Container::new(
                Text::new(
                    "Choose which model compacts long conversations. \
                     Defaults to the active conversation model."
                        .to_string(),
                    appearance.ui_font_family(),
                    appearance.ui_font_size(),
                )
                .with_color(appearance.theme().disabled_ui_text_color().into())
                .soft_wrap(true)
                .finish(),
            )
            .with_margin_bottom(4.)
            .finish();

            let dropdown_element = ChildView::new(&self.compaction_dropdown).finish();

            let mut compaction_section = Flex::column()
                .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
                .with_child(compaction_label)
                .with_child(compaction_description)
                .with_child(dropdown_element);

            // Inline warning when the configured model is unavailable.
            let ai_settings = AISettings::as_ref(app);
            let configured_provider = ai_settings.byop_compaction_model_provider_id.to_string();
            if !configured_provider.is_empty()
                && !crate::ai::compaction_dispatcher::CompactionDispatcher::compaction_model_available(app)
            {
                let warning = Container::new(
                    Text::new(
                        "Configured summarization model is unavailable \
                         — compaction will use the conversation model."
                            .to_string(),
                        appearance.ui_font_family(),
                        appearance.ui_font_size(),
                    )
                    .with_color(appearance.theme().disabled_ui_text_color().into())
                    .soft_wrap(true)
                    .finish(),
                )
                .with_margin_top(4.)
                .finish();
                compaction_section.add_child(warning);
            }

            column.add_child(
                Container::new(compaction_section.finish())
                    .with_margin_top(8.)
                    .with_margin_bottom(12.)
                    .finish(),
            );
        }

        Container::new(column.finish())
            .with_margin_bottom(HEADER_PADDING)
            .finish()
    }
}

// ---------------------------------------------------------------------------
// Helpers (module-private)
// ---------------------------------------------------------------------------

/// Build a single-line editor with AI-settings styling.
fn single_line_editor_options(
    appearance: &Appearance,
    is_password: bool,
) -> SingleLineEditorOptions {
    SingleLineEditorOptions {
        is_password,
        text: TextOptions {
            font_size_override: Some(appearance.ui_font_size()),
            font_family_override: Some(appearance.monospace_font_family()),
            text_colors_override: Some(TextColors {
                default_color: appearance.theme().active_ui_text_color(),
                disabled_color: appearance.theme().disabled_ui_text_color(),
                hint_color: appearance.theme().disabled_ui_text_color(),
            }),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// Render a `<label> + <editor element>` vertical block.
fn field_block(
    label: &str,
    editor_element: Box<dyn Element>,
    label_color: warp_core::ui::theme::Fill,
    appearance: &Appearance,
) -> Box<dyn Element> {
    let label_text = Container::new(
        Text::new(
            label.to_string(),
            appearance.ui_font_family(),
            appearance.ui_font_size(),
        )
        .with_color(label_color.into())
        .finish(),
    )
    .with_margin_top(FIELD_LABEL_MARGIN_TOP)
    .with_margin_bottom(FIELD_LABEL_MARGIN_BOTTOM)
    .finish();

    Flex::column()
        .with_cross_axis_alignment(CrossAxisAlignment::Stretch)
        .with_child(label_text)
        .with_child(editor_element)
        .finish()
}

/// Parse a token count from user input. Tolerates `128k`, `128K`, `128,000`,
/// `128_000`, whitespace. Returns 0 for empty or unparseable input.
fn parse_token_count(input: &str) -> u32 {
    let cleaned: String = input
        .chars()
        .filter(|c| !c.is_whitespace() && *c != ',' && *c != '_')
        .collect();
    if cleaned.is_empty() {
        return 0;
    }
    let lower = cleaned.to_lowercase();
    let (num_part, multiplier): (&str, u64) = if let Some(stripped) = lower.strip_suffix('k') {
        (stripped, 1_000)
    } else if let Some(stripped) = lower.strip_suffix('m') {
        (stripped, 1_000_000)
    } else {
        (lower.as_str(), 1)
    };
    num_part
        .parse::<f64>()
        .ok()
        .map(|n| (n * multiplier as f64).round() as u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

/// Display name for an `AgentProviderApiType` variant. Kept here to avoid
/// adding a method to the settings crate (which lives outside
/// `app/src/settings_view/`).
fn api_type_display_name(api_type: AgentProviderApiType) -> &'static str {
    match api_type {
        AgentProviderApiType::OpenAi => "OpenAI",
        AgentProviderApiType::OpenAiResp => "OpenAI Resp",
        AgentProviderApiType::Gemini => "Gemini",
        AgentProviderApiType::Anthropic => "Anthropic",
        AgentProviderApiType::Ollama => "Ollama",
        AgentProviderApiType::DeepSeek => "DeepSeek",
    }
}
