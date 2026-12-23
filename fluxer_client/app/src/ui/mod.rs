//! Pieces of the client layout. Each renders from the `ClientView` snapshot;
//! the view owns the state and the actions the listeners call.

pub mod access;
pub mod entrance_sound;
pub mod alert_center;
pub mod account_switcher;
pub mod avatar;
pub mod pip_overlay;
pub mod call_popout;
pub mod stream_popout;
pub mod channel_list;
pub mod channel_modal;
pub mod connection_notice;
pub mod stream_hover;
pub(crate) mod stream_preview_cache;
pub mod channel_popouts;
pub mod composer;
pub mod spellcheck;
pub mod create_thread_modal;
pub mod custom_status_modal;
pub mod date_picker;
pub mod downloads_panel;
pub mod emoji_picker;
pub mod explore;
pub(crate) mod favorites_list;
pub mod forward_modal;
pub mod friends;
pub mod group_dm;
pub mod guild_audit_log;
pub mod guild_emoji;
pub mod guild_invites_tab;
pub mod guild_members_modal;
pub mod guild_modal;
pub mod guild_overview_tab;
pub mod guild_settings_modals;
pub mod guild_webhooks;
pub mod guild_rail;
pub mod header;
pub mod image_crop;
pub mod incoming_call;
pub mod invite_modal;
pub mod l10n;
pub mod error_modal;
pub mod link_warning;
pub mod media_context_menu;
pub mod message_history_modal;
pub mod media_player;
pub mod media_viewer;
pub mod message_list;
pub mod message_row;
pub mod moderation_modal;
pub mod primitives;
pub mod profile_popout;
pub mod screen_share_modal;
pub mod sidebar_menus;
pub mod slash_commands;
pub mod user_panel;
pub(crate) mod video_viewer;
pub mod voice_join;
pub mod voice_modals;
pub mod voice_panel;
pub mod voice_stage;
pub mod radio_group;
pub mod reaction_tooltip;
pub mod reactions;
pub mod reactions_modal;
pub mod reply;
pub mod report_modal;
pub mod search_autocomplete;
pub mod search_panel;
pub mod thread_panel;
pub mod message_actions;
pub mod settings;
pub mod titlebar;
pub mod typing;
pub mod member_list;
pub(crate) mod mic_level;
pub mod member_roles;
pub mod attachments;
pub mod autocomplete;
pub mod composer_text;
pub mod overlay;
pub mod quick_switcher;
pub mod rail_tooltip;
pub mod status_indicator;
pub mod embed;

use gpui_kit::{div, prelude::*, px};

use crate::theme::Theme;

/// Red mention count badge.
pub fn badge(count: u32, theme: &Theme) -> impl IntoElement {
    div()
        .px_1()
        .rounded(px(8.))
        .bg(theme.danger)
        .text_xs()
        .text_color(theme.on_fill)
        .child(count.to_string())
}
