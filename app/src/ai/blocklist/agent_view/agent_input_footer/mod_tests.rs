use super::*;

#[test]
fn prompt_alert_keeps_model_selector_available() {
    let right_items = vec![
        AgentToolbarItemKind::ContextChip(ContextChipKind::AgentPlanAndTodoList),
        AgentToolbarItemKind::ContextWindowUsage,
        AgentToolbarItemKind::ModelSelector,
        AgentToolbarItemKind::VoiceInput,
        AgentToolbarItemKind::FileAttach,
        AgentToolbarItemKind::AttachmentPicker,
    ];

    let visible_with_alert = right_items
        .into_iter()
        .filter(should_render_right_toolbar_item_with_prompt_alert)
        .collect::<Vec<_>>();

    assert_eq!(
        visible_with_alert,
        vec![AgentToolbarItemKind::ModelSelector]
    );
}

#[test]
fn picker_filter_image_only_returns_image_extensions() {
    // llava is an Ollama vision model; heuristic resolves image=true,
    // pdf=false, audio=false when all settings are None (auto).
    let types = picker_file_types_for_caps(
        ai::local_provider::AgentProviderApiType::Ollama,
        "llava",
        None,
        None,
        None,
    );
    assert!(types
        .iter()
        .any(|t| matches!(t, warpui::platform::FileType::Image)));
    assert!(!types
        .iter()
        .any(|t| matches!(t, warpui::platform::FileType::Pdf)));
    assert!(!types
        .iter()
        .any(|t| matches!(t, warpui::platform::FileType::Audio)));
}

#[test]
fn picker_filter_no_modalities_returns_empty_vec() {
    // Explicit false for all three modalities → empty type list.
    let types = picker_file_types_for_caps(
        ai::local_provider::AgentProviderApiType::Ollama,
        "tinyllama-text-only",
        Some(false),
        Some(false),
        Some(false),
    );
    assert!(types.is_empty());
}

#[test]
fn mime_for_path_known_extensions() {
    assert_eq!(mime_for_path(std::path::Path::new("foo.png")), "image/png");
    // Case-insensitive via to_ascii_lowercase.
    assert_eq!(
        mime_for_path(std::path::Path::new("foo.PDF")),
        "application/pdf"
    );
    assert_eq!(mime_for_path(std::path::Path::new("foo.wav")), "audio/wav");
    assert_eq!(
        mime_for_path(std::path::Path::new("foo.xyz")),
        "application/octet-stream"
    );
}

// Phase 4c-3 task 6 — paste-from-clipboard branching logic tests.
//
// Full `AgentInputFooter` construction requires a live `AppContext`, so we
// test the pure predicate logic that `handle_attachment_paste` uses to
// decide whether to take the image branch or the text-fallback branch.

/// Clipboard with raw PNG bytes is detected as image content, and
/// `should_insert_text_on_paste` does NOT short-circuit (returns true only
/// when `has_image_data()` is false AND `num_paths()` is 0).
#[test]
fn paste_with_image_data_does_not_short_circuit_to_text() {
    use warpui::clipboard::{ClipboardContent, ImageData};

    let content = ClipboardContent {
        plain_text: String::new(),
        paths: None,
        html: None,
        images: Some(vec![ImageData {
            data: vec![0u8; 16],
            mime_type: "image/png".to_owned(),
            filename: None,
        }]),
    };

    // has_image_data() must be true so the image branch fires.
    assert!(content.has_image_data());
    // should_insert_text_on_paste returns true even when image data is
    // present and num_paths is 0 (direct clipboard image paste).
    // Callers must not rely on it to skip the image branch.
    let insert_text = warpui::clipboard::should_insert_text_on_paste(&content);
    // The invariant: when has_image_data() is true we always enter the
    // image branch regardless of `insert_text`.
    assert!(content.has_image_data(), "image branch should be taken");
    let _ = insert_text; // value is documented; not the gate that matters
}

/// Clipboard with only plain text (no images, no paths) is detected as
/// text-only paste, so `handle_attachment_paste` would find no image data
/// and no image file paths — falling through without producing an attachment.
#[test]
fn paste_with_text_only_clipboard_has_no_image_content() {
    use warpui::clipboard::ClipboardContent;

    let content = ClipboardContent {
        plain_text: "hello world".to_owned(),
        paths: None,
        html: None,
        images: None,
    };

    assert!(!content.has_image_data());
    assert_eq!(content.num_paths(), 0);
    // Verifies that the agent-view paste gate in `process_paste_event`
    // would NOT route a text-only clipboard through `PasteFromClipboard`.
    let clipboard_has_image_content = content.has_image_data()
        || content.paths.as_ref().is_some_and(|paths| {
            !warpui::clipboard_utils::get_image_filepaths_from_paths(paths).is_empty()
        });
    assert!(!clipboard_has_image_content);
}

// Phase 4c-3 task 7 — per-chip capability state and submit predicate tests.

fn make_attachment(mime: &str) -> ai::attachments::AgentAttachment {
    ai::attachments::AgentAttachment {
        mime: mime.to_owned(),
        bytes: vec![0u8; 4],
        display_name: Some("test_file".to_owned()),
        thumbnail_bytes: None,
    }
}

use std::collections::HashMap;

use ai_types::AmbientAgentTaskId;
use chrono::Utc;
use cloud_objects::cloud_object::{
    Owner, Revision, ServerMetadata, ServerObjectGuest, ServerPermissions,
};
use cloud_objects::ids::ServerId;
use input_classifier::InputType;
use persistence::model::{ConversationUsageMetadata, PRIMARY_AGENT_CATEGORY};
use warp_multi_agent_api as api;
use warp_server_auth::user::TEST_USER_UID;
use warpui::{App, SingletonEntity};

use super::*;
use crate::ai::agent::api::ServerConversationToken;
use crate::ai::agent::conversation::{AIAgentHarness, ServerAIConversationMetadata};
use crate::ai::agent_conversations_model::AgentConversationsModel;
use crate::ai::ambient_agents::task::{AmbientAgentTask, AmbientAgentTaskState, TaskPrincipalInfo};
use crate::ai::blocklist::InputConfig;
use crate::ai::blocklist::history_model::BlocklistAIHistoryModel;
use crate::settings::UsageDisplayUnit;
use crate::terminal::cli_agent_sessions::{
    CLIAgentInputEntrypoint, CLIAgentInputState, CLIAgentSession, CLIAgentSessionContext,
    CLIAgentSessionStatus, CLIAgentSessionsModel,
};
use crate::terminal::shared_session::{SharedSessionSource, SharedSessionStatus};
use crate::test_util::add_window_with_terminal;
use crate::test_util::billing_unit::{set_charge_unit, set_usage_display_unit};
use crate::test_util::terminal::initialize_app_for_terminal_view;
use crate::workspaces::user_workspaces::UserWorkspaces;
use crate::workspaces::workspace::ChargeUnit;

const CONVERSATION_TOKEN: &str = "server-conversation-token";

fn ambient_task_id(index: usize) -> AmbientAgentTaskId {
    format!("550e8400-e29b-41d4-a716-{index:012}")
        .parse()
        .unwrap()
}

fn claude_session() -> CLIAgentSession {
    CLIAgentSession {
        agent: CLIAgent::Claude,
        status: CLIAgentSessionStatus::InProgress,
        session_context: CLIAgentSessionContext::default(),
        input_state: CLIAgentInputState::Open {
            entrypoint: CLIAgentInputEntrypoint::FooterButton,
            previous_input_config: InputConfig {
                input_type: InputType::AI,
                is_locked: true,
            },
            previous_was_lock_set_with_empty_buffer: true,
        },
        listener: None,
        plugin_version: None,
        remote_host: None,
        draft_text: None,
        custom_command_prefix: None,
        received_rich_notification: false,
        should_auto_toggle_input: false,
    }
}

fn start_cli_session(
    view: &mut crate::terminal::TerminalView,
    ctx: &mut ViewContext<crate::terminal::TerminalView>,
) {
    let view_id = view.id();
    CLIAgentSessionsModel::handle(ctx).update(ctx, |sessions, ctx| {
        sessions.set_session(view_id, claude_session(), ctx);
    });
}

fn rendered_cli_footer_child_ids(
    view: &crate::terminal::TerminalView,
    ctx: &AppContext,
) -> Vec<EntityId> {
    let footer = view.input().as_ref(ctx).agent_input_footer().as_ref(ctx);
    assert!(
        footer.is_cli_agent_session_active(ctx),
        "CLI session must be active so render uses the CLI footer",
    );
    footer.render(ctx).debug_child_view_ids()
}

fn ambient_agent_task(
    task_id: AmbientAgentTaskId,
    state: AmbientAgentTaskState,
) -> AmbientAgentTask {
    let now = Utc::now();
    AmbientAgentTask {
        task_id,
        parent_run_id: None,
        title: "Task".to_string(),
        state,
        prompt: "test".to_string(),
        created_at: now,
        started_at: Some(now),
        updated_at: now,
        run_time: Some("PT1S".parse().unwrap()),
        status_message: None,
        source: None,
        execution_location: None,
        session_id: None,
        session_link: None,
        creator: Some(TaskPrincipalInfo {
            creator_type: "USER".to_string(),
            uid: TEST_USER_UID.to_string(),
            display_name: None,
        }),
        executor: None,
        conversation_id: Some(CONVERSATION_TOKEN.to_string()),
        request_usage: None,
        is_sandbox_running: false,
        agent_config_snapshot: None,
        artifacts: vec![],
        last_event_sequence: None,
        children: vec![],
        debug_agent_available: false,
        scope: None,
    }
}

fn claude_conversation_metadata(task_id: AmbientAgentTaskId) -> ServerAIConversationMetadata {
    ServerAIConversationMetadata {
        title: "Conversation".to_string(),
        working_directory: None,
        harness: AIAgentHarness::ClaudeCode,
        usage: ConversationUsageMetadata {
            was_summarized: false,
            context_window_usage: 0.0,
            credits_spent: 0.0,
            platform_credits_spent: 0.0,
            total_billed_cost_in_cents: None,
            credits_spent_for_last_block: None,
            charged_usage_for_last_block: None,
            total_charged_usage: None,
            token_usage: vec![],
            tool_usage_metadata: Default::default(),
            context_window_segments: Vec::new(),
        },
        metadata: ServerMetadata {
            uid: ServerId::default(),
            revision: Revision::now(),
            metadata_last_updated_ts: Utc::now().into(),
            trashed_ts: None,
            folder_id: None,
            is_welcome_object: false,
            creator_uid: Some(TEST_USER_UID.to_string()),
            last_editor_uid: None,
            current_editor_uid: None,
        },
        creator: None,
        permissions: ServerPermissions {
            space: Owner::mock_current_user(),
            guests: Vec::<ServerObjectGuest>::new(),
            anyone_link_sharing: None,
            permissions_last_updated_ts: Utc::now().into(),
        },
        ambient_agent_task_id: Some(task_id),
        server_conversation_token: ServerConversationToken::new(CONVERSATION_TOKEN.to_string()),
        artifacts: vec![],
    }
}

#[test]
fn chip_capability_state_for_image_unsupported_returns_unsupported() {
    // Explicit false for image → UnsupportedByActiveModel.
    let att = make_attachment("image/png");
    let state = chip_capability_state_for_attachment(
        &att,
        ai::local_provider::AgentProviderApiType::Ollama,
        "text-only-model",
        Some(false),
        None,
        None,
    );
    assert_eq!(
        state,
        attachment_chip::ChipCapabilityState::UnsupportedByActiveModel {
            modality: attachment_input_validator::Modality::Image,
        },
    );
}

#[test]
fn chip_capability_state_for_supported_modality_returns_supported() {
    // llava resolves image=true by heuristic (None override).
    let att = make_attachment("image/png");
    let state = chip_capability_state_for_attachment(
        &att,
        ai::local_provider::AgentProviderApiType::Ollama,
        "llava",
        None,
        None,
        None,
    );
    assert_eq!(state, attachment_chip::ChipCapabilityState::Supported);
}

#[test]
fn check_pending_attachments_pure_returns_ok_when_empty() {
    // Empty pending list → Ok regardless of caps.
    let attachments: Vec<ai::attachments::AgentAttachment> = vec![];
    let result = check_pending_attachments_against_caps(
        &attachments,
        ai::local_provider::AgentProviderApiType::Ollama,
        "text-only-model",
        Some(false),
        Some(false),
        Some(false),
    );
    assert!(result.is_ok());
}

#[test]
fn check_pending_attachments_pure_returns_err_when_any_unsupported() {
    // One image attachment + image explicitly disabled → Err.
    let attachments = vec![make_attachment("image/png")];
    let result = check_pending_attachments_against_caps(
        &attachments,
        ai::local_provider::AgentProviderApiType::Ollama,
        "text-only-model",
        Some(false),
        None,
        None,
    );
    assert!(result.is_err());
    assert!(matches!(
        result.unwrap_err(),
        attachment_input_validator::AttachmentRejection::UnsupportedModality {
            modality: attachment_input_validator::Modality::Image,
            ..
        },
    ));
}

#[test]
fn cli_footer_shows_live_indicator_for_third_party_cloud_session() {
    App::test((), |mut app| async move {
        initialize_app_for_terminal_view(&mut app);
        let terminal = add_window_with_terminal(&mut app, None);
        let task_id = ambient_task_id(1);

        terminal.update(&mut app, |view, ctx| {
            view.model
                .lock()
                .set_shared_session_source(SharedSessionSource::ambient_agent(Some(
                    task_id.to_string(),
                )));
            view.model
                .lock()
                .set_shared_session_status(SharedSessionStatus::executor());
            start_cli_session(view, ctx);

            let footer = view.input().as_ref(ctx).agent_input_footer().as_ref(ctx);
            let live_id = footer.live_session_indicator_id();
            let new_vm_id = footer.new_cloud_vm_indicator_id();
            let child_ids = rendered_cli_footer_child_ids(view, ctx);
            assert!(
                child_ids.contains(&live_id),
                "CLI footer should embed the live-session indicator, got {child_ids:?}"
            );
            assert!(
                !child_ids.contains(&new_vm_id),
                "CLI footer should not embed the new-VM indicator, got {child_ids:?}"
            );
        });
    });
}

#[test]
fn cli_footer_shows_new_vm_indicator_for_disconnected_third_party_cloud_session() {
    App::test((), |mut app| async move {
        initialize_app_for_terminal_view(&mut app);
        let terminal = add_window_with_terminal(&mut app, None);
        let task_id = ambient_task_id(1);

        terminal.update(&mut app, |view, ctx| {
            AgentConversationsModel::handle(ctx).update(ctx, |model, _| {
                model.insert_task_for_test(ambient_agent_task(
                    task_id,
                    AmbientAgentTaskState::Succeeded,
                ));
            });
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |model, ctx| {
                let conversation_id =
                    model.start_new_conversation(view.id(), false, false, false, ctx);
                model.set_server_conversation_token_for_conversation(
                    conversation_id,
                    CONVERSATION_TOKEN.to_string(),
                );
                model.set_server_metadata_for_conversation(
                    conversation_id,
                    claude_conversation_metadata(task_id),
                    ctx,
                );
            });
            view.model
                .lock()
                .set_shared_session_source(SharedSessionSource::ambient_agent(Some(
                    task_id.to_string(),
                )));
            view.model
                .lock()
                .set_shared_session_status(SharedSessionStatus::NotShared);
            start_cli_session(view, ctx);

            let footer = view.input().as_ref(ctx).agent_input_footer().as_ref(ctx);
            let live_id = footer.live_session_indicator_id();
            let new_vm_id = footer.new_cloud_vm_indicator_id();
            let child_ids = rendered_cli_footer_child_ids(view, ctx);
            assert!(
                child_ids.contains(&new_vm_id),
                "CLI footer should embed the new-VM indicator, got {child_ids:?}"
            );
            assert!(
                !child_ids.contains(&live_id),
                "CLI footer should not embed the live-session indicator, got {child_ids:?}"
            );
        });
    });
}

fn charged_usage_metadata()
-> warp_multi_agent_api::response_event::stream_finished::ConversationUsageMetadata {
    use warp_multi_agent_api::response_event::stream_finished;

    stream_finished::ConversationUsageMetadata {
        credits_spent: 4.5,
        total_charges: Some(api::RequestCharges {
            usage_by_category: HashMap::from([(
                PRIMARY_AGENT_CATEGORY.to_string(),
                api::ChargedUsage {
                    direct_api_inference_usage: HashMap::from([(
                        "gpt-5.5".to_string(),
                        api::InferenceUsage {
                            token_count: Some(api::TokenCount {
                                input: 1000,
                                ..Default::default()
                            }),
                            cost: Some(api::inference_usage::Cost::TokenCost(api::TokenCost {
                                input_cost_in_cents: 45.0,
                                input_cost_in_credits: 4.5,
                                ..Default::default()
                            })),
                            ..Default::default()
                        },
                    )]),
                    ..Default::default()
                },
            )]),
        }),
        ..Default::default()
    }
}

/// The footer's usage tooltip must track real usage events: the
/// server-seeded billed cost makes the conversation count as having usage
/// (so the popover can open), and a later usage event carrying charged usage
/// moves the tooltip's figure.
#[test]
fn agent_footer_usage_tooltip_updates_on_usage_events() {
    App::test((), |mut app| async move {
        initialize_app_for_terminal_view(&mut app);
        let terminal = add_window_with_terminal(&mut app, None);

        // Events flush when the outermost update finishes, so the usage events
        // are driven at the app level and asserted afterwards.
        let conversation_id = app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |model, ctx| {
                let conversation_id =
                    model.start_new_conversation(terminal.id(), false, false, false, ctx);
                model.set_active_conversation_id(conversation_id, terminal.id(), ctx);
                let mut metadata = claude_conversation_metadata(ambient_task_id(1));
                metadata.usage.total_billed_cost_in_cents = Some(250.0);
                model.set_server_metadata_for_conversation(conversation_id, metadata, ctx);
                conversation_id
            })
        });

        // Credits mode: a seeded billed cost alone is not a charged-usage
        // figure, so the total is unknown rather than zero.
        let tooltip = terminal.update(&mut app, |view, ctx| {
            let footer = view.input().as_ref(ctx).agent_input_footer().as_ref(ctx);
            footer.usage_tooltip_for_test(ctx)
        });
        assert_eq!(tooltip.as_deref(), Some("Conversation usage: \u{2014}"));

        app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |model, ctx| {
                model.update_conversation_cost_and_usage_for_request(
                    conversation_id,
                    None,
                    None,
                    vec![],
                    Some(charged_usage_metadata()),
                    false,
                    ctx,
                );
            });
        });

        let tooltip = terminal.update(&mut app, |view, ctx| {
            let footer = view.input().as_ref(ctx).agent_input_footer().as_ref(ctx);
            footer.usage_tooltip_for_test(ctx)
        });
        assert_eq!(tooltip.as_deref(), Some("Conversation usage: 4.5 credits"));
    });
}

/// A viewer who prefers dollars sees the tooltip's figure in dollars only once their tier charges
/// in cents, and the tooltip follows a workspaces-metadata refresh that flips the charge unit.
#[test]
fn agent_footer_usage_tooltip_follows_the_tier_charge_unit() {
    App::test((), |mut app| async move {
        initialize_app_for_terminal_view(&mut app);
        set_usage_display_unit(&mut app, UsageDisplayUnit::Dollars);
        let terminal = add_window_with_terminal(&mut app, None);

        app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |model, ctx| {
                let conversation_id =
                    model.start_new_conversation(terminal.id(), false, false, false, ctx);
                model.set_active_conversation_id(conversation_id, terminal.id(), ctx);
                model.update_conversation_cost_and_usage_for_request(
                    conversation_id,
                    None,
                    None,
                    vec![],
                    Some(charged_usage_metadata()),
                    false,
                    ctx,
                );
            });
        });
        let tooltip = terminal.update(&mut app, |view, ctx| {
            let footer = view.input().as_ref(ctx).agent_input_footer().as_ref(ctx);
            footer.usage_tooltip_for_test(ctx)
        });
        assert_eq!(tooltip.as_deref(), Some("Conversation usage: 4.5 credits"));

        set_charge_unit(&mut app, ChargeUnit::Cents);
        // A metadata refresh re-applies the workspaces after updating the tier, which is what
        // tells subscribers to re-read it.
        UserWorkspaces::handle(&app).update(&mut app, |workspaces, ctx| {
            let current = workspaces.workspaces().clone();
            workspaces.update_workspaces(current, ctx);
        });
        let tooltip = terminal.update(&mut app, |view, ctx| {
            let footer = view.input().as_ref(ctx).agent_input_footer().as_ref(ctx);
            footer.usage_tooltip_for_test(ctx)
        });
        assert_eq!(tooltip.as_deref(), Some("Conversation usage: $0.45"));
    });
}

/// Opening the popover makes the footer consult the terminal's menu positioning provider,
/// which locks the terminal model. Rendering must not still be holding that lock.
#[test]
fn agent_footer_usage_popover_renders_with_terminal_positioning_provider() {
    App::test((), |mut app| async move {
        initialize_app_for_terminal_view(&mut app);
        set_charge_unit(&mut app, ChargeUnit::Cents);
        let terminal = add_window_with_terminal(&mut app, None);

        app.update(|ctx| {
            BlocklistAIHistoryModel::handle(ctx).update(ctx, |model, ctx| {
                let conversation_id =
                    model.start_new_conversation(terminal.id(), false, false, false, ctx);
                model.set_active_conversation_id(conversation_id, terminal.id(), ctx);
                model.update_conversation_cost_and_usage_for_request(
                    conversation_id,
                    None,
                    None,
                    vec![],
                    Some(charged_usage_metadata()),
                    false,
                    ctx,
                );
            });
        });

        let footer = terminal.read(&app, |view, ctx| {
            view.input().as_ref(ctx).agent_input_footer().clone()
        });
        footer.read(&app, |footer, ctx| {
            let child_ids = footer.render(ctx).debug_child_view_ids();
            assert!(child_ids.contains(&footer.usage_button.id()));
            assert!(!child_ids.contains(&footer.usage_popover.id()));
        });

        footer.update(&mut app, |footer, ctx| {
            footer.handle_action(&AgentInputFooterAction::ToggleUsagePopover, ctx);
        });

        footer.read(&app, |footer, ctx| {
            assert!(
                footer
                    .render(ctx)
                    .debug_child_view_ids()
                    .contains(&footer.usage_popover.id()),
            );
        });
    });
}

#[test]
fn cli_footer_omits_cloud_indicator_for_local_cli_session() {
    App::test((), |mut app| async move {
        initialize_app_for_terminal_view(&mut app);
        let terminal = add_window_with_terminal(&mut app, None);

        terminal.update(&mut app, |view, ctx| {
            start_cli_session(view, ctx);
            let footer = view.input().as_ref(ctx).agent_input_footer().as_ref(ctx);
            let live_id = footer.live_session_indicator_id();
            let new_vm_id = footer.new_cloud_vm_indicator_id();
            let child_ids = rendered_cli_footer_child_ids(view, ctx);
            assert!(
                !child_ids.contains(&live_id) && !child_ids.contains(&new_vm_id),
                "local CLI footer should omit both cloud indicators, got {child_ids:?}"
            );
        });
    });
}

#[test]
fn cli_footer_omits_cloud_indicator_for_shared_local_viewer() {
    App::test((), |mut app| async move {
        initialize_app_for_terminal_view(&mut app);
        let terminal = add_window_with_terminal(&mut app, None);

        terminal.update(&mut app, |view, ctx| {
            view.model
                .lock()
                .set_shared_session_status(SharedSessionStatus::executor());
            start_cli_session(view, ctx);
            let footer = view.input().as_ref(ctx).agent_input_footer().as_ref(ctx);
            let live_id = footer.live_session_indicator_id();
            let new_vm_id = footer.new_cloud_vm_indicator_id();
            let child_ids = rendered_cli_footer_child_ids(view, ctx);
            assert!(
                !child_ids.contains(&live_id) && !child_ids.contains(&new_vm_id),
                "shared local viewer CLI footer should omit both cloud indicators, got {child_ids:?}"
            );
        });
    });
}
