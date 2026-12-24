use std::collections::HashMap;
use std::sync::Arc;

use ai::agent::convert::ConvertToAPITypeError;
use ai::local_provider;
use futures_util::StreamExt;
use warp_features::FeatureFlag;
use warp_multi_agent_api as api;

use super::convert_to::convert_input;
use super::{RequestParams, ResponseStream};
use crate::ai::agent::redaction;
use crate::ai::blocklist::video_recording_enabled;
use crate::server::server_api::{AIApiError, ServerApi};
use crate::server::team_scope::RequestTeamScope;
use crate::terminal::model::session::SessionType;

async fn convert_multi_agent_client_error(
    error: warp_multi_agent_client::Error,
) -> Arc<AIApiError> {
    match error {
        warp_multi_agent_client::Error::EventSource(error) => {
            Arc::new(AIApiError::from_stream_error("multi-agent", *error).await)
        }
        error => Arc::new(AIApiError::Other(anyhow::Error::new(error))),
    }
}

pub async fn generate_multi_agent_output(
    server_api: Arc<ServerApi>,
    mut params: RequestParams,
    team_scope: RequestTeamScope,
    cancellation_rx: futures::channel::oneshot::Receiver<()>,
) -> Result<ResponseStream, ConvertToAPITypeError> {
    // ---- Custom Local LLM Provider fork (specs/GH9303/) ----
    //
    // If a local provider is configured + enabled, route this request to
    // the user's endpoint instead of warp.dev — regardless of which model
    // the conversation has selected. Configuring + enabling the local
    // provider is the user's explicit opt-in, and forcing every Agent
    // Mode request through it lets users on free / analytics-disabled
    // plans (where warp.dev's MultiAgent endpoint rejects with HTTP 400
    // "App analytics must be enabled") use Agent Mode at all.
    //
    // We retain the `local:` model-id signal as a separate diagnostic:
    // if the user explicitly selected a local model but no provider is
    // configured, surface a clear error rather than silently routing to
    // warp.dev (which would then fail in a less-obvious way).
    //
    // The snapshot was populated at `RequestParams::new` time from
    // `&AppContext`; this code path stays AppContext-free per tech.md §5.
    if let Some(cfg) = params.local_provider_config.take() {
        return route_to_local_provider(params, cfg, cancellation_rx).await;
    }
    if crate::ai::local_provider_config::is_local_provider_llm_id(&params.model) {
        // Stale local id but no active config (user disabled the provider
        // but their saved profile still references it), or unresolved BYOP
        // config (deleted provider / missing required key / invalid URL).
        // Surface a one-shot error stream so the controller's existing toast
        // path fires; the user can re-select or repair the provider.
        let (tx, rx) = async_channel::unbounded();
        let err = AIApiError::Other(anyhow::anyhow!(
            "Local provider is no longer configured. Re-enable or repair it in settings, or pick a Warp model."
        ));
        let _ = tx.send(Err(Arc::new(err))).await;
        return Ok(Box::pin(rx));
    }

    let supported_tools = params
        .supported_tools_override
        .take()
        .unwrap_or_else(|| get_supported_tools(&params));
    let supported_cli_agent_tools = get_supported_cli_agent_tools(&params);
    let mut logging_metadata = HashMap::new();
    if let Some(metadata) = params.metadata {
        logging_metadata.insert(
            "is_autodetected_user_query".to_owned(),
            prost_types::Value {
                kind: Some(prost_types::value::Kind::BoolValue(
                    metadata.is_autodetected_user_query,
                )),
            },
        );
        logging_metadata.insert(
            "entrypoint".to_owned(),
            prost_types::Value {
                kind: Some(prost_types::value::Kind::StringValue(
                    metadata.entrypoint.entrypoint(),
                )),
            },
        );
        logging_metadata.insert(
            "is_auto_resume_after_error".to_owned(),
            prost_types::Value {
                kind: Some(prost_types::value::Kind::BoolValue(
                    metadata.is_auto_resume_after_error,
                )),
            },
        );
    }

    if params.should_redact_secrets {
        redaction::redact_inputs(&mut params.input);
    }

    let api_keys = api_keys_with_warp_credit_fallback_setting(
        params.api_keys,
        params.allow_use_of_warp_credits,
        params.skip_chatgpt_subscription,
    );

    let request = api::Request {
        task_context: Some(api::request::TaskContext {
            tasks: params.tasks,
        }),
        input: Some(convert_input(params.input)?),
        settings: Some(api::request::Settings {
            model_config: Some(api::request::settings::ModelConfig {
                base: params.model.into(),
                cli_agent: params.cli_agent_model.into(),
                computer_use_agent: params.computer_use_model.into(),
                base_model_context_window_limit: params.context_window_limit.unwrap_or(0),
                ..Default::default()
            }),
            rules_enabled: params.is_memory_enabled,
            warp_drive_context_enabled: params.warp_drive_context_enabled,
            web_context_retrieval_enabled: true,
            supports_parallel_tool_calls: true,
            use_anthropic_text_editor_tools: false,
            planning_enabled: params.planning_enabled,
            supports_create_files: true,
            supports_create_file_overwrite: true,
            supported_tools: supported_tools.into_iter().map(Into::into).collect(),
            supports_long_running_commands: true,
            should_preserve_file_content_in_history: true,
            supports_todos_ui: true,
            supports_linked_code_blocks: FeatureFlag::LinkedCodeBlocks.is_enabled(),
            supports_started_child_task_message: true,
            supports_suggest_prompt: true,
            supports_read_image_files: FeatureFlag::ReadImageFiles.is_enabled(),
            supports_reasoning_message: true,
            api_keys,
            autonomy_level: params.autonomy_level.into(),
            isolation_level: params.isolation_level.into(),
            web_search_enabled: params.web_search_enabled,
            supported_cli_agent_tools: supported_cli_agent_tools
                .into_iter()
                .map(Into::into)
                .collect(),
            supports_v4a_file_diffs: FeatureFlag::V4AFileDiffs.is_enabled(),
            supports_summarization_via_message_replacement:
                FeatureFlag::SummarizationViaMessageReplacement.is_enabled(),
            supports_bundled_skills: FeatureFlag::BundledSkills.is_enabled(),
            supports_research_agent: params.research_agent_enabled,
            supports_orchestration_v2: supports_orchestration_v2(params.orchestration_enabled),
            supports_orchestration_runners: params.orchestration_enabled
                && FeatureFlag::CloudAgentRunners.is_enabled(),
            supports_background_computer_use: FeatureFlag::BackgroundComputerUse.is_enabled()
                && computer_use::background_supported(),
            supports_stored_screenshots: FeatureFlag::StoredScreenshots.is_enabled(),
            // Unconditional: echoed agent messages are always confirmed delivered, so injection
            // cannot produce a duplicate turn.
            supports_server_side_agent_message_injection: true,
            supports_chatgpt_subscription_error: true,
            supports_chatgpt_subscription_copy_text: !cfg!(feature = "tui"),
            custom_model_providers: params.custom_model_providers,
            custom_model_routers: params.custom_model_routers,
        }),
        metadata: Some(api::request::Metadata {
            logging: logging_metadata,
            conversation_id: params
                .conversation_token
                .as_ref()
                .map(|token| token.as_str().to_string())
                .unwrap_or_default(),
            ambient_agent_task_id: params
                .ambient_agent_task_id
                .map(|id| id.to_string())
                .unwrap_or_default(),
            forked_from_conversation_id: if params.conversation_token.is_none() {
                // We only include this param on our initial request to the server
                // (when the forked conversation has not been assigned a new id yet).
                params
                    .forked_from_conversation_token
                    .map(|token| token.as_str().to_string())
                    .unwrap_or_default()
            } else {
                String::new()
            },
            parent_agent_id: params.parent_agent_id.unwrap_or_default(),
            agent_name: params.agent_name.unwrap_or_default(),
        }),
        existing_suggestions: params
            .existing_suggestions
            .map(|suggestions| suggestions.into()),
        mcp_context: params.mcp_context.map(Into::into),
    };

    #[cfg(not(target_family = "wasm"))]
    let on_dispatch = params
        .native_first_turn_send
        .map(|observer| move || observer.record());
    #[cfg(target_family = "wasm")]
    let on_dispatch = None::<fn()>;

    let response_stream =
        warp_multi_agent_client::generate_multi_agent_output_with_dispatch_observer(
            server_api.as_ref(),
            &request,
            team_scope.team_uid().map(|uid| uid.uid()),
            on_dispatch,
        )
        .await;
    match response_stream {
        Ok(stream) => {
            let output_stream = stream
                .then(|result| async {
                    match result {
                        Ok(event) => Ok(event),
                        Err(error) => Err(convert_multi_agent_client_error(error).await),
                    }
                })
                .take_until(cancellation_rx);
            Ok(Box::pin(output_stream))
        }
        Err(e) => {
            let (tx, rx) = async_channel::unbounded();
            let _ = tx
                .send(Err(convert_multi_agent_client_error(e).await))
                .await;
            Ok(Box::pin(rx))
        }
    }
}

/// Custom Local LLM Provider routing — see `specs/GH9303/`.
///
/// Translates the in-memory RequestParams into the local provider's input shape
/// and invokes `run_chat_turn`. Errors that prevent producing a stream
/// (config validation, transport setup) are surfaced through the same one-shot
/// channel pattern the server path uses on `Err(...)`.
async fn route_to_local_provider(
    mut params: RequestParams,
    cfg: ai::local_provider::LocalProviderConfig,
    cancellation_rx: futures::channel::oneshot::Receiver<()>,
) -> Result<ResponseStream, ConvertToAPITypeError> {
    // Phase B-6: prefer the override only when it's non-empty. Some
    // controller paths (passive suggestions, certain integration tests)
    // set `supported_tools_override = Some(empty Vec)` to mean "no extra
    // tools," which the local provider then renders as `"tools": null`
    // and the system prompt's
    // `"No tools are currently available; respond with plain text."`
    // line — making the model give up on a multi-turn loop. Treat an
    // empty override as "fall back to the full default list" so the
    // local-provider conversation always advertises the v1 curated set
    // as long as `cfg.supports_tools` is on.
    let supported_tools = match params.supported_tools_override.take() {
        Some(override_list) if !override_list.is_empty() => override_list,
        _ => get_supported_tools(&params),
    };
    log::debug!(
        "[local-provider] routing turn: supported_tools.len={}, supports_tools={}",
        supported_tools.len(),
        cfg.supports_tools,
    );

    let user_query = extract_latest_user_query(&params.input);
    let tasks = std::mem::take(&mut params.tasks);

    // Plumb the controller's existing conversation + task ids through to
    // the SSE adapter so emitted events match the AIConversation the
    // controller is driving. Without this, OpenAiSseAdapter generates
    // fresh `local:<uuid>` ids that don't exist in the conversation, every
    // event triggers `UpdateConversationError::TaskNotFound`, and the user
    // sees no output. The conversation token may be absent on the very
    // first turn (before the server-side conversation token is assigned);
    // the task id must come from the latest task in `tasks` because that's
    // the one the controller is actively writing into.
    let conversation_id = params
        .conversation_token
        .as_ref()
        .map(|token| token.as_str().to_string());
    // Prefer the controller's root task id (always set for normal turns), falling
    // back to the most recent task in `tasks` for paths that pre-populate it.
    // `params.tasks` is empty for local-only conversations because
    // `compute_active_tasks()` filters out optimistic tasks and no
    // server-driven `Action::CreateTask` ever upgrades the root.
    let task_id = params
        .root_task_id
        .clone()
        .or_else(|| tasks.last().map(|t| t.id.clone()));

    // Emit CreateTask only on the very first turn — when no server-created
    // tasks exist yet (compute_active_tasks() returned empty). On subsequent
    // turns the optimistic root has already been upgraded; emitting CreateTask
    // again triggers UnexpectedUpgrade and corrupts the task store.
    let needs_create_task = tasks.is_empty();

    // Tool-call results never make it into `task.messages` for local-provider
    // conversations — the controller carries them through `request.input` as
    // `AIAgentInput::ActionResult` instead. Pull them out here so the request
    // translator can pair each assistant `tool_calls` entry with a matching
    // `role:"tool"` follower (OpenAI rejects with HTTP 400 otherwise).
    //
    // Phase B-6: merge the current turn's results into a copy of the
    // controller's full per-conversation snapshot so older `tool_call_id`s
    // also resolve to real content. Without this, every follow-up turn
    // looked at *only* its own `params.input`, found nothing for prior
    // turns' tool calls, and the placeholder
    // `"(tool result not available)"` filled in instead.
    let mut action_results = params.local_provider_history.action_results.clone();
    for (id, rendered) in collect_action_results(&params.input) {
        action_results.insert(id, rendered);
    }

    // Phase B-6: synthetic user-query injections, anchored to the first
    // task-message id of each historical exchange that began with a user
    // query. The controller built this snapshot from
    // `AIAgentExchange::input` for us; without it the model never sees
    // the user's prior queries (only the latest one is in `params.input`).
    let synthetic_user_queries = params.local_provider_history.user_queries.clone();

    let input = local_provider::request::LocalProviderInput {
        user_query,
        tasks,
        supported_tools,
        conversation_id,
        task_id,
        needs_create_task,
        action_results,
        synthetic_user_queries,
        compaction_config: params.local_provider_compaction_config.clone(),
        compaction_state: params.local_provider_compaction_state.clone(),
        // Phase 4c-3 task 8. Populated from AgentInputFooter::drain_pending_attachments
        // at submit time; empty for all non-footer-submit dispatch paths.
        attachments: params.attachments.clone(),
    };

    let http = reqwest::Client::new();
    match local_provider::run_chat_turn(input, cfg, cancellation_rx, http).await {
        Ok(stream) => {
            // The local-provider stream yields `ResponseEvent` directly (errors
            // are encoded as `Finished{InternalError}` events). Wrap each event
            // in `Ok(...)` so the type matches `ResponseStream`.
            let wrapped = stream.map(Ok::<_, Arc<AIApiError>>);
            Ok(Box::pin(wrapped))
        }
        Err(e) => {
            let (tx, rx) = async_channel::unbounded();
            let err = AIApiError::Other(anyhow::Error::from(e));
            let _ = tx.send(Err(Arc::new(err))).await;
            Ok(Box::pin(rx))
        }
    }
}

/// Walk the AIAgentInput list in reverse and return the most recent UserQuery
/// query string, if any. Used by the local-provider routing to pick the latest
/// turn the user typed.
fn extract_latest_user_query(input: &[crate::ai::agent::AIAgentInput]) -> Option<String> {
    for entry in input.iter().rev() {
        if let crate::ai::agent::AIAgentInput::UserQuery { query, .. } = entry {
            return Some(query.clone());
        }
    }
    None
}

/// Build a `tool_call_id -> rendered_result` map from the request's
/// `AIAgentInput::ActionResult` entries. The action id is the same string the
/// model used as the `tool_call_id` when it issued the call, so the request
/// translator can use this map to splice in the missing `role:"tool"` messages.
fn collect_action_results(
    input: &[crate::ai::agent::AIAgentInput],
) -> std::collections::HashMap<String, String> {
    input
        .iter()
        .filter_map(|entry| match entry {
            crate::ai::agent::AIAgentInput::ActionResult { result, .. } => {
                Some((result.id.to_string(), format!("{}", result.result)))
            }
            _ => None,
        })
        .collect()
}

fn api_keys_with_warp_credit_fallback_setting(
    api_keys: Option<api::request::settings::ApiKeys>,
    allow_use_of_warp_credits: bool,
    skip_chatgpt_subscription: bool,
) -> Option<api::request::settings::ApiKeys> {
    match api_keys {
        Some(mut api_keys) => {
            api_keys.allow_use_of_warp_credits = allow_use_of_warp_credits;
            api_keys.skip_chatgpt_subscription = skip_chatgpt_subscription;
            Some(api_keys)
        }
        None if allow_use_of_warp_credits || skip_chatgpt_subscription => {
            Some(api::request::settings::ApiKeys {
                allow_use_of_warp_credits,
                skip_chatgpt_subscription,
                ..Default::default()
            })
        }
        None => None,
    }
}

fn supports_orchestration_v2(orchestration_enabled: bool) -> bool {
    orchestration_enabled
}

fn get_supported_tools(params: &RequestParams) -> Vec<api::ToolType> {
    let mut supported_tools = vec![
        api::ToolType::Grep,
        api::ToolType::FileGlob,
        api::ToolType::FileGlobV2,
        api::ToolType::ReadMcpResource,
        api::ToolType::CallMcpTool,
        api::ToolType::InitProject,
        api::ToolType::OpenCodeReview,
        api::ToolType::RunShellCommand,
        api::ToolType::SuggestNewConversation,
        api::ToolType::Subagent,
        api::ToolType::WriteToLongRunningShellCommand,
        api::ToolType::ReadShellCommandOutput,
        api::ToolType::ReadDocuments,
        api::ToolType::CreateDocuments,
        api::ToolType::EditDocuments,
        api::ToolType::SuggestPrompt,
    ];

    if FeatureFlag::ConversationsAsContext.is_enabled() {
        supported_tools.push(api::ToolType::FetchConversation);
    }

    match params.session_context.session_type() {
        None | Some(SessionType::Local) => {
            supported_tools.extend(&[
                api::ToolType::ReadFiles,
                api::ToolType::ApplyFileDiffs,
                api::ToolType::SearchCodebase,
            ]);

            if FeatureFlag::ArtifactCommand.is_enabled() {
                supported_tools.push(api::ToolType::UploadFileArtifact);
            }
        }
        Some(SessionType::WarpifiedRemote { host_id: Some(_) }) => {
            // Remote session with a known host — enable tools that route
            // through RemoteServerClient. The host_id is only populated
            // after a successful connection handshake, so its presence is a
            // sufficient proxy for client availability.
            supported_tools.extend(&[api::ToolType::ReadFiles, api::ToolType::ApplyFileDiffs]);
            if FeatureFlag::RemoteCodebaseIndexing.is_enabled() {
                supported_tools.push(api::ToolType::SearchCodebase);
            }
        }
        Some(SessionType::WarpifiedRemote { host_id: None }) => {
            // Feature flag off or not yet connected — no remote tools.
        }
    }

    if FeatureFlag::AgentModeComputerUse.is_enabled() && params.computer_use_enabled {
        supported_tools.extend(&[api::ToolType::UseComputer]);
        supported_tools.extend(&[api::ToolType::RequestComputerUse]);

        if video_recording_enabled() {
            if params.ambient_agent_task_id.is_some()
                && FeatureFlag::ComputerUseNarration.is_enabled()
            {
                supported_tools.push(api::ToolType::Narrate);
            }
            supported_tools.extend(&[api::ToolType::StartRecording, api::ToolType::StopRecording]);
        }
    }

    supported_tools.push(api::ToolType::InsertReviewComments);

    if FeatureFlag::ListSkills.is_enabled() {
        supported_tools.push(api::ToolType::ReadSkill);
    }

    if params.orchestration_enabled {
        supported_tools.extend([api::ToolType::RunAgents, api::ToolType::SendMessageToAgent]);
        // Declare client-handled wait_for_events so the server doesn't
        // fall back to the legacy server-handled form.
        supported_tools.push(api::ToolType::WaitForEvents);
    }

    if FeatureFlag::AskUserQuestion.is_enabled() && params.ask_user_question_enabled {
        supported_tools.push(api::ToolType::AskUserQuestion);
    }

    supported_tools
}

fn get_supported_cli_agent_tools(params: &RequestParams) -> Vec<api::ToolType> {
    let mut supported_cli_agent_tools = vec![
        api::ToolType::WriteToLongRunningShellCommand,
        api::ToolType::ReadShellCommandOutput,
        api::ToolType::Grep,
        api::ToolType::FileGlob,
        api::ToolType::FileGlobV2,
    ];

    if FeatureFlag::TransferControlTool.is_enabled() {
        supported_cli_agent_tools.push(api::ToolType::TransferShellCommandControlToUser);
    }

    match params.session_context.session_type() {
        None | Some(SessionType::Local) => {
            supported_cli_agent_tools
                .extend(&[api::ToolType::ReadFiles, api::ToolType::SearchCodebase]);
        }
        Some(SessionType::WarpifiedRemote { host_id: Some(_) }) => {
            supported_cli_agent_tools.push(api::ToolType::ReadFiles);
            if FeatureFlag::RemoteCodebaseIndexing.is_enabled() {
                supported_cli_agent_tools.push(api::ToolType::SearchCodebase);
            }
        }
        Some(SessionType::WarpifiedRemote { host_id: None }) => {}
    }

    supported_cli_agent_tools
}

#[cfg(test)]
#[path = "impl_tests.rs"]
mod tests;
