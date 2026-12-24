//! Renders the user query portion of the AI block, if there is one.
//!
//! Queries are not rendered in blocks corresponding to requested command or requested action responses.
use chrono::{DateTime, Local};
use pathfinder_color::ColorU;
use pathfinder_geometry::vector::vec2f;
use warp_core::ui::appearance::Appearance;
use warp_core::ui::color::Opacity;
use warp_core::ui::icons::Icon;
use warp_core::ui::theme::color::internal_colors;
use warp_features::FeatureFlag;
use warpui::elements::{
    Border, ChildAnchor, Container, CornerRadius, DispatchEventResult, DropShadow, EventHandler,
    Flex, MainAxisAlignment, MainAxisSize, MouseStateHandle, ParentAnchor, ParentElement, Radius,
    Shrinkable, Wrap,
};
use warpui::fonts::{Properties, Style, Weight};
use warpui::ui_components::chip::Chip;
use warpui::ui_components::components::{Coords, UiComponent, UiComponentStyles};
use warpui::{AppContext, Element, SingletonEntity};

use super::common::{FindContext, render_query_text, render_user_avatar};
use crate::ai::blocklist::AttachmentType;
use crate::ai::blocklist::block::view_impl::common::UserQueryProps;
use crate::ai::blocklist::block::{AIBlockAction, DetectedLinksState, SecretRedactionState};
use crate::util::time_format::format_message_timestamp;

/// Width of the accent ring drawn around the user avatar while agent-view transcript
/// navigation targets this query.
const NAVIGATION_RING_BORDER_WIDTH: f32 = 2.;
/// Blur radius of the accent halo behind the navigation ring.
const NAVIGATION_HALO_BLUR_RADIUS: f32 = 6.;
/// How far the accent halo extends beyond the avatar.
const NAVIGATION_HALO_SPREAD_RADIUS: f32 = 1.5;
/// Opacity (in percent) of the accent halo.
const NAVIGATION_HALO_OPACITY: Opacity = 60;

/// Data required to render the AI block query component.
#[derive(Copy, Clone, Debug)]
pub(super) struct Props<'a> {
    pub(super) user_display_name: &'a String,
    pub(super) profile_image_path: Option<&'a String>,
    pub(super) avatar_color: Option<ColorU>,
    pub(super) query_sent_at: Option<DateTime<Local>>,
    pub(super) query_timestamp_tooltip_handle: &'a MouseStateHandle,
    pub(super) query_and_index: Option<(&'a str, usize)>,
    pub(super) query_prefix_highlight_len: Option<usize>,
    pub(super) detected_links_state: &'a DetectedLinksState,
    pub(super) secret_redaction_state: &'a SecretRedactionState,
    pub(super) is_selecting_text: bool,
    pub(super) is_ai_input_enabled: bool,
    pub(super) attachments: &'a [(AttachmentType, String)],
    /// Phase 4c-3 task 9. File attachments (image/pdf/audio) submitted with
    /// this turn. Metadata-only — bytes are session-scoped and never reach the
    /// renderer. Renders identically in-session and post-reload.
    pub(super) file_attachment_metadata: &'a [ai::attachments::AttachmentMetadata],
    pub(super) find_context: Option<FindContext<'a>>,
    pub(super) is_agent_transcript_navigation_target: bool,
}

pub(super) fn maybe_render(props: Props, app: &AppContext) -> Option<Box<dyn Element>> {
    props.query_and_index.map(|(query, input_index)| {
        render_query(
            query,
            props.user_display_name,
            props.profile_image_path,
            props.avatar_color,
            props.query_sent_at,
            props.query_timestamp_tooltip_handle.clone(),
            props.detected_links_state,
            props.secret_redaction_state,
            input_index,
            props.query_prefix_highlight_len,
            props.is_selecting_text,
            props.is_ai_input_enabled,
            props.attachments,
            props.file_attachment_metadata,
            props.find_context,
            props.is_agent_transcript_navigation_target,
            app,
        )
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_query(
    query: &str,
    user_display_name: &str,
    profile_image_path: Option<&String>,
    avatar_color: Option<ColorU>,
    query_sent_at: Option<DateTime<Local>>,
    query_timestamp_tooltip_handle: MouseStateHandle,
    detected_links_state: &DetectedLinksState,
    secret_redaction_state: &SecretRedactionState,
    input_index: usize,
    query_prefix_highlight_len: Option<usize>,
    is_selecting: bool,
    is_ai_input_enabled: bool,
    attachments: &[(AttachmentType, String)],
    file_attachment_metadata: &[ai::attachments::AttachmentMetadata],
    find_context: Option<FindContext>,
    is_agent_transcript_navigation_target: bool,
    app: &AppContext,
) -> Box<dyn Element> {
    let appearance = Appearance::as_ref(app);
    let mut avatar_container = Container::new(render_user_avatar(
        user_display_name,
        profile_image_path,
        avatar_color,
        app,
    ));
    if is_agent_transcript_navigation_target {
        // Cmd-Up/Cmd-Down transcript navigation is stopped on this query: ring the avatar
        // with the theme accent plus a soft accent halo so the stop is unmistakable even
        // when the viewport doesn't move. The foreground border and the drop-shadow halo
        // match the avatar's circular radius, reserve no layout space, and leave the query
        // text and response untouched.
        let accent = Appearance::as_ref(app).theme().accent();
        avatar_container = avatar_container
            .with_foreground_border(
                Border::all(NAVIGATION_RING_BORDER_WIDTH).with_border_fill(accent),
            )
            .with_drop_shadow(DropShadow {
                color: accent.with_opacity(NAVIGATION_HALO_OPACITY).into_solid(),
                offset: vec2f(0., 0.),
                blur_radius: NAVIGATION_HALO_BLUR_RADIUS,
                spread_radius: NAVIGATION_HALO_SPREAD_RADIUS,
            })
            .with_corner_radius(CornerRadius::with_all(Radius::Percentage(50.)));
    }
    let avatar = avatar_container.finish();
    let avatar = if let Some(timestamp) = query_sent_at {
        appearance.ui_builder().overlay_tool_tip_on_element(
            format!("Message sent {}", format_message_timestamp(&timestamp)),
            query_timestamp_tooltip_handle,
            avatar,
            ParentAnchor::TopLeft,
            ChildAnchor::BottomLeft,
            vec2f(0., -8.),
        )
    } else {
        avatar
    };
    let avatar = Container::new(avatar).with_margin_right(16.).finish();

    let properties = Properties {
        style: Style::Normal,
        weight: Weight::Bold,
    };
    // The query already includes the /plan prefix when in plan mode via display_user_query()
    let text_element = render_query_text(
        UserQueryProps {
            text: query.to_owned(),
            query_prefix_highlight_len,
            detected_links_state,
            secret_redaction_state,
            input_index,
            is_selecting,
            is_ai_input_enabled,
            find_context,
            font_properties: &properties,
        },
        app,
    );

    let mut query = Flex::column().with_child(text_element.finish());

    if FeatureFlag::ImageAsContext.is_enabled() {
        query = query.with_child(render_attachments(attachments, appearance));
    }

    if !file_attachment_metadata.is_empty() {
        query = query.with_child(render_file_attachment_metadata(
            file_attachment_metadata,
            appearance,
        ));
    }

    Flex::row()
        .with_cross_axis_alignment(warpui::elements::CrossAxisAlignment::Start)
        .with_child(avatar)
        .with_child(Shrinkable::new(1., query.finish()).finish())
        .finish()
}

/// Phase 4c-3 task 9+10. Maps an attachment mime type to the display icon used
/// in transcript chip rendering. `image/*` → `Icon::Image`, `audio/*` →
/// `Icon::Microphone`, everything else (including `application/pdf`) → `Icon::File`.
pub(crate) fn file_attachment_icon(mime: &str) -> Icon {
    if mime.starts_with("image/") {
        Icon::Image
    } else if mime.starts_with("audio/") {
        Icon::Microphone
    } else {
        Icon::File
    }
}

/// Phase 4c-3 task 9+10. Renders a chip row for file attachments (image/pdf/audio)
/// from `AttachmentMetadata` — no bytes required. Used for both in-session renders
/// (bytes are session-scoped, never reach the renderer) and post-reload renders
/// (metadata-only from the persisted JSON blob). Both paths look identical:
/// a modality icon + filename chip. Tasks 9 and 10 are folded into this single
/// render path because the source is always metadata-only at render time.
pub(crate) fn render_file_attachment_metadata(
    metadata: &[ai::attachments::AttachmentMetadata],
    appearance: &Appearance,
) -> Box<dyn Element> {
    let chips = metadata.iter().map(|m| {
        let icon = file_attachment_icon(&m.mime);
        let label = m.display_name.as_deref().unwrap_or("attachment").to_owned();

        Chip::new(
            label,
            UiComponentStyles {
                margin: Some(Coords {
                    top: 0.,
                    bottom: 0.,
                    left: 0.,
                    right: 6.,
                }),
                font_family_id: Some(appearance.ui_font_family()),
                font_size: Some(appearance.monospace_font_size()),
                font_color: Some(internal_colors::text_sub(
                    appearance.theme(),
                    appearance.theme().background(),
                )),
                border_width: Some(1.),
                border_color: Some(internal_colors::neutral_4(appearance.theme()).into()),
                border_radius: Some(CornerRadius::with_all(Radius::Pixels(5.))),
                ..Default::default()
            },
        )
        .with_icon(icon.to_warpui_icon(
            internal_colors::text_sub(appearance.theme(), appearance.theme().background()).into(),
        ))
        .build()
        .finish()
    });

    let wrapping_section = Wrap::row()
        .with_run_spacing(8.)
        .with_main_axis_alignment(MainAxisAlignment::Start)
        .with_main_axis_size(MainAxisSize::Min)
        .with_children(chips)
        .finish();
    Container::new(wrapping_section)
        .with_padding_top(7.)
        .finish()
}

fn render_attachments(
    attachments: &[(AttachmentType, String)],
    appearance: &Appearance,
) -> Box<dyn Element> {
    let mut image_index = 0;
    let chips = attachments.iter().map(|(attachment_type, file_name)| {
        let icon = match attachment_type {
            AttachmentType::Image => Icon::Image,
            AttachmentType::File => Icon::File,
        };
        let chip = Chip::new(
            file_name.clone(),
            UiComponentStyles {
                margin: Some(Coords {
                    top: 0.,
                    bottom: 0.,
                    left: 0.,
                    right: 6.,
                }),
                font_family_id: Some(appearance.ui_font_family()),
                font_size: Some(appearance.monospace_font_size()),
                font_color: Some(internal_colors::text_sub(
                    appearance.theme(),
                    appearance.theme().background(),
                )),
                border_width: Some(1.),
                border_color: Some(internal_colors::neutral_4(appearance.theme()).into()),
                border_radius: Some(CornerRadius::with_all(Radius::Pixels(5.))),
                ..Default::default()
            },
        )
        .with_icon(icon.to_warpui_icon(
            internal_colors::text_sub(appearance.theme(), appearance.theme().background()).into(),
        ))
        .build()
        .finish();

        if matches!(attachment_type, AttachmentType::Image) {
            let clicked_image_index = image_index;
            image_index += 1;
            EventHandler::new(chip)
                .on_left_mouse_down(move |ctx, _, _| {
                    ctx.dispatch_typed_action(AIBlockAction::OpenSubmittedAttachmentLightbox {
                        image_index: clicked_image_index,
                    });
                    DispatchEventResult::StopPropagation
                })
                .finish()
        } else {
            chip
        }
    });

    if attachments.is_empty() {
        Flex::row().finish()
    } else {
        let wrapping_section = Wrap::row()
            .with_run_spacing(8.)
            .with_main_axis_alignment(MainAxisAlignment::Start)
            .with_main_axis_size(MainAxisSize::Min)
            .with_children(chips)
            .finish();
        Container::new(wrapping_section)
            .with_padding_top(7.)
            .finish()
    }
}

#[cfg(test)]
#[path = "query_tests.rs"]
mod tests;
