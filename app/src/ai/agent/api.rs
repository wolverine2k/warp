pub(crate) mod convert_conversation;
mod convert_from;
mod convert_to;
mod r#impl;

use std::collections::HashSet;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, LazyLock, Mutex};

use ai::api_keys::ApiKeyManager;
use ai::llm_id::LLMId;
use ai_types::{AIConversationId, AmbientAgentTaskId};
pub(crate) use convert_from::convert_user_query_mode;
pub use convert_from::{
    ConversionParams, ConvertAPIMessageToClientOutputMessage, MaybeAIAgentOutputMessage,
    MessageToAIAgentOutputMessageError, user_inputs_from_messages,
};
#[cfg_attr(target_family = "wasm", allow(unused_imports))]
pub(crate) use convert_to::{mcp_server_identity, serde_json_to_prost};
use futures_lite::Stream;
pub use r#impl::generate_multi_agent_output;
use mcp::TemplatableMCPServerInfo;
use serde::Serialize;
use warp_core::channel::{Channel, ChannelState};
use warp_core::execution_mode::AppExecutionMode;
use warp_core::send_telemetry_from_app_ctx;
use warp_core::user_preferences::GetUserPreferences;
use warp_features::FeatureFlag;
use warpui::{AppContext, EntityId, SingletonEntity as _};

use super::{AIAgentInput, MCPContext, MCPServer, RequestMetadata, ServerOutputId, Suggestions};
#[cfg(not(target_family = "wasm"))]
use crate::ai::agent_sdk::setup_observability::NativeFirstTurnSend;
use crate::ai::blocklist::{BlocklistAIPermissions, RequestInput, SessionContext};
use crate::ai::execution_profiles::AIExecutionProfileAppExt;
use crate::ai::execution_profiles::profiles::AIExecutionProfilesModel;
use crate::ai::llms::LLMPreferences;
use crate::ai::mcp::TemplatableMCPServerManager;
use crate::server::server_api::AIApiError;
use crate::server::telemetry::TelemetryEvent;
use crate::settings::AISettings;
use crate::terminal::safe_mode_settings::get_secret_obfuscation_mode;
use crate::workspaces::user_workspaces::{TeamScope, UserWorkspaces};

/// Unique, server-generated conversation-scoped token to be roundtripped to the API when sending
/// requests that follow-up within a given conversation.
#[derive(Serialize, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ServerConversationToken(String);

impl ServerConversationToken {
    pub fn new(id: String) -> Self {
        Self(id)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn debug_link(&self) -> String {
        format!(
            "{}/debug/maa/{}",
            ChannelState::server_root_url(),
            self.as_str()
        )
    }

    pub fn debugging_payload(&self, request_id: Option<&ServerOutputId>) -> String {
        self.debugging_payload_for_channel(request_id, ChannelState::channel())
    }

    fn debugging_payload_for_channel(
        &self,
        request_id: Option<&ServerOutputId>,
        channel: Channel,
    ) -> String {
        if channel.is_dogfood() {
            match request_id {
                Some(request_id) => format!("{}?request={request_id}", self.debug_link()),
                None => self.debug_link(),
            }
        } else {
            match request_id {
                Some(request_id) => format!(
                    "{{\"request_id\":\"{request_id}\",\"conversation_id\":\"{}\"}}",
                    self.as_str()
                ),
                None => format!("{{\"conversation_id\":\"{}\"}}", self.as_str()),
            }
        }
    }

    pub fn conversation_link(&self) -> String {
        format!(
            "{}/conversation/{}",
            ChannelState::server_root_url(),
            self.as_str()
        )
    }
}

impl std::fmt::Display for ServerConversationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
#[path = "api_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "api/injected_attribution_tests.rs"]
mod injected_attribution_tests;
impl From<ServerConversationToken> for String {
    fn from(value: ServerConversationToken) -> Self {
        value.0
    }
}

// Conversions between AI ServerConversationToken and protocol ServerConversationToken
impl From<session_sharing_protocol::common::ServerConversationToken> for ServerConversationToken {
    fn from(token: session_sharing_protocol::common::ServerConversationToken) -> Self {
        Self(token.to_string())
    }
}

impl TryFrom<ServerConversationToken>
    for session_sharing_protocol::common::ServerConversationToken
{
    type Error = uuid::Error;

    fn try_from(token: ServerConversationToken) -> Result<Self, Self::Error> {
        token.as_str().parse()
    }
}

#[derive(Debug, Clone)]
pub struct RequestParams {
    #[cfg(not(target_family = "wasm"))]
    pub(crate) native_first_turn_send: Option<NativeFirstTurnSend>,
    pub input: Vec<AIAgentInput>,
    pub conversation_token: Option<ServerConversationToken>,
    pub forked_from_conversation_token: Option<ServerConversationToken>,
    pub ambient_agent_task_id: Option<AmbientAgentTaskId>,
    pub tasks: Vec<warp_multi_agent_api::Task>,
    pub existing_suggestions: Option<Suggestions>,
    pub metadata: Option<RequestMetadata>,
    pub session_context: SessionContext,
    pub model: LLMId,
    #[allow(unused)]
    pub coding_model: LLMId,
    pub cli_agent_model: LLMId,
    pub computer_use_model: LLMId,
    pub is_memory_enabled: bool,
    pub warp_drive_context_enabled: bool,
    pub context_window_limit: Option<u32>,
    pub mcp_context: Option<MCPContext>,
    pub planning_enabled: bool,
    should_redact_secrets: bool,

    /// Whether `scope`'s team allows members to use their own provider credentials.
    ///
    /// A later mutation of [`Self::api_keys`] must gate on this, not on plan entitlement alone:
    /// `api_keys` stays `Some(..)` for org-level credentials that survive the team's policy.
    pub member_byo_credentials_allowed: bool,
    /// User-provided API keys for AI providers (BYO API Key).
    pub api_keys: Option<warp_multi_agent_api::request::settings::ApiKeys>,
    /// User-provided custom model providers (BYOK endpoints).
    pub custom_model_providers:
        Option<warp_multi_agent_api::request::settings::CustomModelProviders>,
    /// User-defined custom model routers referenced by the current selection. Mirrors
    /// `custom_model_providers`: the selected model's `config_key` indexes into this
    /// registry. `None` when no custom router is selected.
    pub custom_model_routers: Option<warp_multi_agent_api::request::settings::CustomModelRouters>,
    pub allow_use_of_warp_credits: bool,
    /// Asks the server not to attach the user's delegated ChatGPT token, so OpenAI requests run
    /// on Warp's key. Set for the rest of a conversation after a token-sharing failure.
    pub skip_chatgpt_subscription: bool,
    pub autonomy_level: warp_multi_agent_api::AutonomyLevel,
    pub isolation_level: warp_multi_agent_api::IsolationLevel,
    pub web_search_enabled: bool,
    pub computer_use_enabled: bool,
    pub ask_user_question_enabled: bool,
    pub research_agent_enabled: bool,
    pub orchestration_enabled: bool,
    pub supported_tools_override: Option<Vec<warp_multi_agent_api::ToolType>>,
    /// The conversation ID of the parent agent that spawned this child agent, if any.
    pub parent_agent_id: Option<String>,
    /// The display name for this agent (e.g. "Agent 1"), assigned by the orchestrator.
    pub agent_name: Option<String>,
    /// Snapshot of the user's Custom Local LLM Provider configuration, populated at
    /// `RequestParams::new` time when the feature flag is on and the provider is
    /// enabled. The dispatch fork in `impl::generate_multi_agent_output` reads
    /// this to route a `local:*` model id directly to the user's endpoint instead
    /// of through warp.dev. See `specs/GH9303/`.
    pub local_provider_config: Option<ai::local_provider::LocalProviderConfig>,
    /// See `ConversationData::root_task_id`. Carried through `RequestParams::new`
    /// from the controller so `route_to_local_provider` can populate
    /// `LocalProviderInput.task_id` with an id that exists in the controller.
    pub root_task_id: Option<String>,
    /// Snapshot of the user's local-provider compaction settings, captured
    /// at `RequestParams::new` time so the dispatch fork stays AppContext-free.
    /// Phase A consumes only `prune`; Phase B-3 will consume the rest.
    pub local_provider_compaction_config: ai::local_provider::compaction::CompactionConfig,
    /// Phase 4c-3 task 8. File attachments drained from `AgentInputFooter`
    /// at submit time. Forwarded verbatim to `LocalProviderInput.attachments`
    /// by the local-provider dispatch fork in `api/impl.rs`. Empty for all
    /// warp.dev / cloud paths (they use their own upload mechanism).
    pub attachments: Vec<ai::attachments::AgentAttachment>,
    /// Snapshot of the conversation's compaction sidecar (Phase B-2). Cloned
    /// from `AIConversation::compaction_state` at request build time so the
    /// dispatch fork can hand it to the request translator.
    pub local_provider_compaction_state: ai::local_provider::compaction::CompactionState,
    /// Phase B-6: per-conversation history snapshot (user queries + all
    /// historical action results) so the local-provider dispatch fork can
    /// reconstruct the multi-turn agent loop. See [`LocalProviderHistory`].
    pub local_provider_history: LocalProviderHistory,
}

pub type Event = Result<warp_multi_agent_api::ResponseEvent, Arc<AIApiError>>;

#[cfg(not(target_family = "wasm"))]
pub type ResponseStream = Pin<Box<dyn Stream<Item = Event> + Send + 'static>>;

// The WASM version of this type has no bound on `Send`, which is an unnecessary bound when
// targeting wasm because the browser is single-threaded (and we don't leverage WebWorkers for async
// execution in WoW).
#[cfg(target_family = "wasm")]
pub type ResponseStream = Pin<Box<dyn Stream<Item = Event>>>;

/// Phase B-6: per-conversation history snapshot used by the local-provider
/// dispatch fork to reconstruct the multi-turn agent loop. For warp.dev
/// conversations the server echoes `Message::UserQuery` and
/// `Message::ToolCallResult` back into `task.messages`, so the model's view
/// of history is complete by reading task messages alone. The local
/// provider has no equivalent server echo — user queries live only on
/// `AIAgentExchange::input` and tool results live only in
/// `BlocklistAIActionModel::finished_action_results` (drained per-turn into
/// `RequestInput`). Without re-injecting them, every follow-up turn looks
/// like a sequence of unprompted assistant outputs followed by orphan tool
/// calls. This struct surfaces the missing pieces in a shape the
/// translator can interleave back into the OpenAI request body.
///
/// Empty default = warp.dev / legacy paths (no behavior change).
#[derive(Debug, Clone, Default)]
pub struct LocalProviderHistory {
    /// `(anchor_message_id, user_query_text)` pairs in chronological order.
    /// The anchor is the *first* task-message id of the exchange whose
    /// `input` contained the user query — the translator emits a
    /// `role:"user"` message immediately before that anchor, restoring the
    /// `[user, assistant, ...]` ordering the model expects. Exchanges with
    /// no output messages (e.g. a still-streaming current turn) are
    /// excluded; the current turn's user query is appended at the end via
    /// `LocalProviderInput.user_query` instead.
    pub user_queries: Vec<(String, String)>,
    /// `tool_call_id -> rendered_result` covering every action result the
    /// controller has produced for this conversation, not just the most
    /// recent turn. Used by `backfill_orphaned_tool_calls` so older
    /// `role:"tool"` messages stop reverting to the
    /// `"(tool result not available)"` placeholder.
    pub action_results: std::collections::HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct ConversationData {
    pub id: AIConversationId,
    pub tasks: Vec<warp_multi_agent_api::Task>,
    pub server_conversation_token: Option<ServerConversationToken>,
    pub forked_from_conversation_token: Option<ServerConversationToken>,
    pub ambient_agent_task_id: Option<AmbientAgentTaskId>,
    pub existing_suggestions: Option<Suggestions>,
    /// Stringified id of the conversation's root task. Plumbed through to the
    /// local-provider dispatch so the synthetic SSE adapter emits events with a
    /// task_id the controller's `task_store` actually contains. Without this,
    /// `compute_active_tasks()` returns an empty Vec for local-only
    /// conversations (the root task stays "optimistic" because no
    /// server-driven `Action::CreateTask` ever arrives), and every emitted
    /// `AddMessagesToTask` is dropped with `TaskNotFound`.
    pub root_task_id: Option<String>,
    /// Compaction sidecar snapshot (Phase B-2). Cloned from
    /// `AIConversation::compaction_state` at the call site.
    pub compaction_state: ai::local_provider::compaction::CompactionState,
    /// Phase B-6 multi-turn-loop history snapshot for the local-provider
    /// path. Empty default for warp.dev / paths that don't bother
    /// populating it.
    pub local_provider_history: LocalProviderHistory,
    pub use_warp_credits_instead_of_chatgpt: bool,
}

impl RequestParams {
    #[cfg(test)]
    pub fn new_for_test() -> Self {
        Self {
            input: vec![],
            conversation_token: None,
            forked_from_conversation_token: None,
            ambient_agent_task_id: None,
            tasks: vec![],
            existing_suggestions: None,
            metadata: None,
            session_context: SessionContext::new_for_test(),
            model: LLMId::from("test-model"),
            coding_model: LLMId::from("test-model"),
            cli_agent_model: LLMId::from("test-model"),
            computer_use_model: LLMId::from("test-model"),
            is_memory_enabled: false,
            warp_drive_context_enabled: false,
            context_window_limit: None,
            mcp_context: None,
            planning_enabled: false,
            should_redact_secrets: false,
            member_byo_credentials_allowed: false,
            api_keys: None,
            custom_model_providers: None,
            custom_model_routers: None,
            allow_use_of_warp_credits: false,
            skip_chatgpt_subscription: false,
            autonomy_level: Default::default(),
            isolation_level: Default::default(),
            web_search_enabled: false,
            computer_use_enabled: false,
            ask_user_question_enabled: false,
            research_agent_enabled: false,
            orchestration_enabled: false,
            supported_tools_override: None,
            parent_agent_id: None,
            agent_name: None,
            local_provider_config: None,
            root_task_id: None,
            local_provider_compaction_config: Default::default(),
            attachments: Vec::new(),
            local_provider_compaction_state: Default::default(),
            local_provider_history: Default::default(),
            #[cfg(not(target_family = "wasm"))]
            native_first_turn_send: None,
        }
    }

    pub(crate) fn new(
        terminal_view_id: Option<EntityId>,
        session_context: SessionContext,
        request_input: &RequestInput,
        conversation: ConversationData,
        metadata: Option<RequestMetadata>,
        scope: &impl TeamScope,
        app: &AppContext,
    ) -> Self {
        let ai_settings = AISettings::as_ref(app);
        let is_memory_enabled = ai_settings.is_memory_enabled(app);
        let warp_drive_context_enabled = ai_settings.is_warp_drive_context_enabled(app);

        // Build MCP context - either grouped by server or flat lists based on feature flag
        let mcp_context = if FeatureFlag::MCPGroupedServerContext.is_enabled() {
            // Group MCP tools and resources by server
            let templatable_manager = TemplatableMCPServerManager::as_ref(app);

            let mut active_servers: Vec<&TemplatableMCPServerInfo> = templatable_manager
                .get_active_templatable_servers()
                .values()
                .copied()
                .collect();

            // If file-based MCP servers are enabled, add active servers in scope of
            // the user's current working directory
            if let Some(cwd) = session_context.current_working_directory() {
                active_servers.extend(
                    templatable_manager
                        .get_active_file_based_servers(Path::new(cwd), app)
                        .values(),
                );
            }

            // Include any ephemeral MCP servers started via the Oz CLI.
            active_servers.extend(
                templatable_manager
                    .get_active_cli_spawned_servers()
                    .values(),
            );

            // Include built-in Warp-hosted servers (e.g. the Factory MCP).
            active_servers.extend(templatable_manager.get_active_builtin_servers().values());

            let servers: Vec<MCPServer> = active_servers
                .into_iter()
                .map(|server| MCPServer {
                    name: server.name().to_string(),
                    description: server.description().unwrap_or_default().to_string(),
                    id: server.installation_id().to_string(),
                    warp_id: server.warp_id().unwrap_or_default().to_string(),
                    resources: server.resources().to_vec(),
                    tools: server.tools().to_vec(),
                })
                .collect();

            if servers.is_empty() {
                None
            } else {
                #[allow(deprecated)]
                Some(MCPContext {
                    resources: vec![],
                    tools: vec![],
                    servers,
                })
            }
        } else {
            // Flat lists of resources and tools
            let templatable_mcp_manager = TemplatableMCPServerManager::as_ref(app);
            let resources = templatable_mcp_manager
                .resources()
                .cloned()
                .collect::<Vec<_>>();
            let tools = templatable_mcp_manager.tools().cloned().collect::<Vec<_>>();

            #[allow(deprecated)]
            (!resources.is_empty() || !tools.is_empty()).then_some(MCPContext {
                resources,
                tools,
                servers: vec![],
            })
        };

        let should_redact_secrets = get_secret_obfuscation_mode(app).should_redact_secret();

        let user_workspaces = UserWorkspaces::as_ref(app);
        let api_key_manager = ApiKeyManager::as_ref(app);
        // Bedrock and Gemini Enterprise are admin-configured host credentials rather than member
        // BYO keys, so they deliberately skip this gate.
        let member_byo_credentials_allowed = user_workspaces.are_member_byo_keys_allowed(scope);
        let is_byo_enabled =
            user_workspaces.is_byo_api_key_enabled(app) && member_byo_credentials_allowed;
        #[cfg(not(target_family = "wasm"))]
        let geap_binding =
            crate::ai::geap_credentials::current_geap_policy(scope, app).mint_binding();
        #[cfg(target_family = "wasm")]
        let geap_binding: Option<::ai::api_keys::GeapMintBinding> = None;
        let api_keys = api_key_manager.api_keys_for_request(
            is_byo_enabled,
            user_workspaces.is_aws_bedrock_credentials_enabled(scope, app),
            geap_binding,
        );
        let is_custom_inference_enabled = user_workspaces.is_byo_endpoint_enabled(app)
            && user_workspaces.are_member_byo_endpoints_allowed(scope);
        let custom_model_providers =
            api_key_manager.custom_model_providers_for_request(is_custom_inference_enabled);
        let custom_model_routers = FeatureFlag::CustomModelRouters.is_enabled().then(|| {
            LLMPreferences::as_ref(app).custom_model_routers_for_request(
                &request_input.model_id,
                &request_input.coding_model_id,
            )
        });
        let allow_use_of_warp_credits = *AISettings::as_ref(app).can_use_warp_credits_for_fallback;

        let app_execution_mode = AppExecutionMode::as_ref(app);
        let autonomy_level = if app_execution_mode.is_autonomous() {
            warp_multi_agent_api::AutonomyLevel::Unsupervised
        } else {
            warp_multi_agent_api::AutonomyLevel::Supervised
        };

        let isolation_level = if app_execution_mode.is_sandboxed() {
            warp_multi_agent_api::IsolationLevel::Sandbox
        } else {
            warp_multi_agent_api::IsolationLevel::None
        };

        let web_search_enabled =
            BlocklistAIPermissions::as_ref(app).get_web_search_enabled(app, terminal_view_id);
        let research_agent_enabled = app
            .private_user_preferences()
            .read_value("ResearchAgentEnabled")
            .ok()
            .flatten()
            .and_then(|s| s.parse().ok())
            .unwrap_or_default();
        let is_ambient_agent = conversation.ambient_agent_task_id.is_some();
        let computer_use_requested = FeatureFlag::AgentModeComputerUse.is_enabled()
            && BlocklistAIPermissions::as_ref(app)
                .get_computer_use_setting(terminal_view_id, scope, app)
                .is_enabled()
            && (FeatureFlag::LocalComputerUse.is_enabled() || is_ambient_agent);
        let computer_use_supported = computer_use::is_supported_on_current_platform();
        let computer_use_enabled = computer_use_requested && computer_use_supported;
        if computer_use_requested
            && !computer_use_supported
            && let Some(task_id) = conversation.ambient_agent_task_id
        {
            report_computer_use_unavailable(task_id, app_execution_mode.is_sandboxed(), app);
        }
        let ask_user_question_enabled = BlocklistAIPermissions::as_ref(app)
            .get_ask_user_question_setting(app, terminal_view_id)
            != cloud_object_models::AskUserQuestionPermission::Never;

        let orchestration_enabled = ai_settings.is_orchestration_enabled(app)
            && BlocklistAIPermissions::as_ref(app)
                .get_run_agents_setting(app, terminal_view_id)
                .is_enabled()
            && session_context
                .session_type()
                .as_ref()
                .is_none_or(|t| matches!(t, crate::terminal::model::session::SessionType::Local));

        // Reconcile the persisted override against the active base model's
        // current `LLMContextWindow` instead of trusting whatever was stored
        // last. If the active model isn't configurable or has been removed
        // server-side, drop the override; otherwise clamp it to the model's
        // current `[min, max]` range. This closes the window between an
        // in-flight model metadata refresh and the next request.
        let context_window_limit = AIExecutionProfilesModel::as_ref(app)
            .active_profile(terminal_view_id, app)
            .data()
            .context_window_limit_for_request(app);

        Self {
            input: request_input.all_inputs().cloned().collect(),
            conversation_token: conversation.server_conversation_token,
            forked_from_conversation_token: conversation.forked_from_conversation_token,
            ambient_agent_task_id: conversation.ambient_agent_task_id,
            tasks: conversation.tasks,
            existing_suggestions: conversation.existing_suggestions,
            context_window_limit,
            metadata,
            session_context,
            model: request_input.model_id.clone(),
            coding_model: request_input.coding_model_id.clone(),
            cli_agent_model: request_input.cli_agent_model_id.clone(),
            computer_use_model: request_input.computer_use_model_id.clone(),
            is_memory_enabled,
            warp_drive_context_enabled,
            mcp_context,
            planning_enabled: true,
            should_redact_secrets,
            member_byo_credentials_allowed,
            api_keys,
            custom_model_providers,
            custom_model_routers,
            allow_use_of_warp_credits,
            skip_chatgpt_subscription: conversation.use_warp_credits_instead_of_chatgpt,
            autonomy_level,
            isolation_level,
            web_search_enabled,
            computer_use_enabled,
            ask_user_question_enabled,
            research_agent_enabled,
            orchestration_enabled,
            supported_tools_override: request_input.supported_tools_override.clone(),
            parent_agent_id: None,
            agent_name: None,
            local_provider_config: crate::ai::local_provider_config::snapshot_for_request(
                app,
                &request_input.model_id,
            ),
            root_task_id: conversation.root_task_id,
            local_provider_compaction_config:
                crate::ai::local_provider_config::compaction_config_from_app(app),
            local_provider_compaction_state: conversation.compaction_state,
            local_provider_history: conversation.local_provider_history,
            // Phase 4c-3 task 8. Default empty; callers that drain
            // AgentInputFooter::pending_attachments set this after construction.
            attachments: vec![],
            #[cfg(not(target_family = "wasm"))]
            native_first_turn_send: None,
        }
    }
}

/// Reports that computer use was enabled for a run but is unavailable on this host, at most once
/// per run for the lifetime of the process. Request params are rebuilt for every request, so
/// emitting unconditionally would produce one event per turn.
fn report_computer_use_unavailable(task_id: AmbientAgentTaskId, sandboxed: bool, app: &AppContext) {
    static REPORTED_TASKS: LazyLock<Mutex<HashSet<AmbientAgentTaskId>>> =
        LazyLock::new(Default::default);
    let newly_reported = REPORTED_TASKS
        .lock()
        .is_ok_and(|mut reported| reported.insert(task_id));
    if !newly_reported {
        return;
    }
    send_telemetry_from_app_ctx!(
        TelemetryEvent::ComputerUseUnavailable {
            ambient_agent_task_id: task_id,
            sandboxed,
        },
        app
    );
}
