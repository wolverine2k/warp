# LocalLLM Changelog

This file is the curated release-note source for semver localLLM tags. The
package-tag workflow uses a matching tag section first, then a populated
`Unreleased` section. If neither has content, semver tags fail instead of
publishing an uncurated commit dump.

## Unreleased

#### Improvements
- Synced `multi-local-llm` with `warpdotdev/warp` `master` (`576c20c7c`), preserving LocalLLM/BYOP support across all 85 resolved merge conflicts.
- Extracted the BYOP settings UI out of the removed `app/src/settings_view/ai_page.rs` into a dedicated `app/src/settings_view/custom_ai_providers_page.rs` matching upstream's one-page-per-`SettingsSection` split (`SettingsSection::CustomAIProviders` under **Agents**), and updated `agent_providers_widget.rs` to target `CustomAIProvidersPageView` / `CustomAIProvidersPageAction`.
- Re-wired remote-child BYOP forwarding (`byop_base_url`, `byop_api_type`, `byop_auth_secret_name`, and `compaction_model_*`) into `prepare_remote_child_launch` (`app/src/ai/orchestration/remote_child.rs`) before `model_id.take()` for `Harness::Pi`.
- Re-wired BYOP orchestration models into `model_snapshot` / `oz_model_snapshot_for_harness` (`app/src/ai/orchestration/snapshots.rs`) and `oz_model_menu_items` (`app/src/ai/blocklist/inline_action/orchestration_controls.rs`).
- Updated BYOP call sites for upstream `TeamScope` / `RequestTeamScope`, `SettingSurfaces`, Rust 2024 `unsafe` env mutation, `warp_multi_agent_api` (`TerminalBusy`, `TextFilesSuccess::failed_reads`), `Harness::Pi` / `Harness::Antigravity`, and direct crate imports (`warp_features::FeatureFlag`, `ai::llm_provider::LLMProvider`, `ai_types::AIConversationId`, `warp_core::ui::appearance::Appearance`, `warp_core::ui::theme::color::internal_colors`).
- Note for future agents: `send_prepared_query` in `app/src/ai/blocklist/controller.rs` currently passes `Vec::new()` for `file_attachments` (can be plumbed onto `PreparedQuery` as a follow-up), and `cargo check -p warp --lib` passes with 6 minor dead-code/unused-variable warnings (`controller.rs`, `orchestration_controls.rs`, `llms.rs`, `snapshots.rs`, `local_provider_config.rs`).
- Updated public README, FAQ, contributor, security, and Local-Warp BYOK/BYOP spec docs to highlight Bring Your Own Key and Bring Your Own Provider support.
- Clarified Local-Warp branding expectations while preserving channel IDs and data-path identifiers where they remain compatibility surfaces.

## v1.4.0
#### New Features
- Added Gemini CLI as a supported local child harness, including BYOP API key and endpoint injection through Gemini `settings.json`.
- Added BYOP orchestration model choices for local child agents, with harness-aware filtering and submit-time validation.
- Added BYOP credential forwarding for Remote workers, including managed-secret selection, auto-create support, and AgentConfig snapshot fields.

#### Improvements
- Threaded BYOP environment variables through local harness launches so external CLIs receive the selected provider configuration.
- Forwarded BYOP and compaction configuration into Remote worker launches while preserving existing localLLM behavior after the master merge.
- Updated the localLLM README and Phase 5 design/spec documents to cover Gemini, Remote credential bridging, and worker-side BYOP contracts.

#### Bug Fixes
- Preserved custom provider models during LLM preference reconciliation and custom endpoint usage display paths.
- Kept localLLM test coverage aligned with the provider-secrets model introduced by the master merge.
