//! One user message (reply line, avatar, author, time, markdown body,
//! images, reactions, hover actions) and the shared avatar element.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use fluxer_client_core::state::{MessageState, Snowflake};
use fluxer_client_markdown::{MarkdownStyle, MessageMarkdown, SpoilerReveals};
use fluxer_client_theme::css_generated::message as msg_css;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, Entity, FontWeight, Global, Hsla, ObjectFit, SharedString,
    StyledImage as _, WeakEntity, div, img, prelude::*, px, rgb,
};

use crate::client_view::ClientView;
use crate::parity_probe::FlxExt as _;
use crate::icons::AppIcon;
use crate::theme::Theme;
use crate::ui::attachments::hover_toolbar::{AttachmentToolbarArgs, MediaButtonsPrefs, attachment_hover_toolbar};
use crate::ui::avatar::{AvatarSpec, render_clickable_avatar_tagged};
use crate::ui::media_context_menu::{MediaContextMenuTarget, MediaMenuKind};
use crate::ui::media_viewer::{self, MediaViewerItem};
use crate::ui::{embed, l10n, media_player, message_actions, reaction_tooltip, reactions, reply};
use crate::view_model::MessageRow;

/// Revealed spoilers per message. Kept app-wide so a reveal survives the
/// row leaving the virtual list; only messages with spoilers get an entry.
#[derive(Default)]
struct SpoilerStates(HashMap<Snowflake, Entity<SpoilerReveals>>);

impl Global for SpoilerStates {}

/// Spoiler states kept; past this all are forgotten (older reveals hide
/// again) so hours of browsing do not keep one entity per message.
const MAX_SPOILER_STATES: usize = 512;

pub(crate) fn spoiler_state(id: Snowflake, cx: &mut App) -> Entity<SpoilerReveals> {
    if let Some(state) = cx.default_global::<SpoilerStates>().0.get(&id) {
        return state.clone();
    }
    let state = cx.new(|_| SpoilerReveals::default());
    let states = &mut cx.default_global::<SpoilerStates>().0;
    if states.len() >= MAX_SPOILER_STATES {
        states.clear();
    }
    states.insert(id, state.clone());
    state
}

/// Revealed image-attachment spoiler/NSFW covers per `(message_id, index)`.
#[derive(Default)]
struct AttachmentReveals(HashSet<(Snowflake, usize)>);

impl Global for AttachmentReveals {}

fn is_attachment_revealed(message_id: Snowflake, index: usize, cx: &App) -> bool {
    cx.try_global::<AttachmentReveals>().is_some_and(|r| r.0.contains(&(message_id, index)))
}

fn reveal_attachment(message_id: Snowflake, index: usize, cx: &mut App) {
    let reveals = &mut cx.default_global::<AttachmentReveals>().0;
    if reveals.len() >= MAX_SPOILER_STATES {
        reveals.clear();
    }
    reveals.insert((message_id, index));
}

/// Official `formatFileSize` (narrow unit, at most one decimal): `512B`, `12.4KB`, `30MB`.
fn narrow_file_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut unit = 0;
    let mut value = bytes as f64;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    let rounded = (value * 10.).round() / 10.;
    if rounded >= 1024. && unit < UNITS.len() - 1 {
        return format!("1{}", UNITS[unit + 1]);
    }
    format!("{rounded}{}", UNITS[unit])
}

/// Official `AttachmentFile` card: 48px icon tile, name with a dimmed extension, size and a 40px brand
/// download button (dimmed while the file has no URL).
#[inline(never)]
fn file_attachment_card(stem: &str, extension: &str, size: &str, downloadable: bool, theme: &Theme) -> impl IntoElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .w(px(312.))
        .p(px(12.))
        .rounded(px(8.))
        .overflow_hidden()
        .border_1()
        .border_color(theme.background_modifier_accent)
        .bg(theme.background_secondary)
        .flx("channel.embeds.attachments.attachment-file.div")
        .child(
            div()
                .size(px(48.))
                .flex_none()
                .rounded(px(8.))
                .bg(theme.background_tertiary)
                .flex()
                .items_center()
                .justify_center()
                .flx("channel.embeds.attachments.attachment-file.div--2")
                .child(Icon::new(AppIcon::File).with_size(px(32.)).text_color(theme.text_tertiary)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .flx("channel.embeds.attachments.attachment-file.div--3")
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .text_size(px(14.))
                        .line_height(px(20.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(div().min_w_0().truncate().child(stem.to_owned()))
                        .child(div().flex_none().text_color(theme.text_tertiary).child(extension.to_owned())),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(theme.text_tertiary)
                        .child(size.to_owned()),
                ),
        )
        .child(
            div()
                .size(px(40.))
                .flex_none()
                .rounded(px(8.))
                .bg(theme.brand)
                .flex()
                .items_center()
                .justify_center()
                .when(!downloadable, |d| d.opacity(0.4))
                .flx("channel.embeds.attachments.attachment-file.button.download")
                .child(Icon::new(AppIcon::DownloadSimple).with_size(px(20.)).text_color(theme.on_fill)),
        )
}

fn file_extension_badge(filename: &str) -> String {
    filename
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_uppercase())
        .filter(|ext| !ext.is_empty() && ext.len() <= 5)
        .unwrap_or_else(|| l10n::tr("File"))
}

pub(super) fn file_menu_kind(content_type: Option<&str>) -> MediaMenuKind {
    match content_type {
        Some(t) if t.starts_with("video/") => MediaMenuKind::Video,
        Some(t) if t.starts_with("audio/") => MediaMenuKind::Audio,
        _ => MediaMenuKind::File,
    }
}

pub(super) fn audio_attachment_control(
    file: &crate::view_model::FileAttachmentRow,
    view: &WeakEntity<ClientView>,
    theme: &Theme,
    snapshot: Option<crate::client_view::voice_message::PlaybackSnapshot>,
) -> AnyElement {
    let id = format!("audio-attachment-{}", file.id);
    let playing = snapshot.as_ref().is_some_and(|s| s.is_playing);
    let loading = snapshot.as_ref().is_some_and(|s| s.is_loading);
    let label = if loading { l10n::tr("Loading…") } else if playing { l10n::tr("Pause") } else { l10n::tr("Play") };
    let url = file.url.clone();
    let view = view.clone();
    div().flex().items_center().gap_2()
        .child(Button::new(SharedString::from(id.clone())).ghost().small().label(label).disabled(loading)
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |v, cx| v.toggle_voice_message_play(id.clone(), url.clone(), 0.0, cx));
            }))
        .when_some(snapshot.and_then(|s| s.error), |d, error| {
            d.child(div().text_xs().text_color(theme.danger).child(error))
        })
        .into_any_element()
}

const TEXT_PREVIEW_BYTES: usize = 128 * 1024;

#[derive(Default)]
struct TextAttachmentPreview {
    url: String,
    content: Option<SharedString>,
    loading: bool,
}

impl Global for TextAttachmentPreview {}

fn preview_text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    let mut shown = String::new();
    for (index, line) in lines.by_ref().take(100).enumerate() {
        if index > 0 {
            shown.push('\n');
        }
        let mut chars = line.chars().filter(|c| !c.is_control() || *c == '\t');
        shown.extend(chars.by_ref().take(300));
        if chars.next().is_some() {
            shown.push('…');
        }
    }
    if lines.next().is_some() {
        shown.push_str("\n…");
    }
    shown
}

impl ClientView {
    fn toggle_text_attachment_preview(&mut self, url: String, cx: &mut gpui_kit::Context<Self>) {
        let preview = cx.default_global::<TextAttachmentPreview>();
        if preview.loading {
            return;
        }
        if preview.url == url {
            *preview = TextAttachmentPreview::default();
            cx.notify();
            return;
        }
        *preview = TextAttachmentPreview { url: url.clone(), content: None, loading: true };
        cx.notify();
        cx.spawn(async move |view, cx| {
            let content = match crate::http::preview_bytes(url, TEXT_PREVIEW_BYTES).await {
                Ok(bytes) => preview_text(&bytes),
                Err(_) => l10n::tr("Could not load attachment preview."),
            };
            let _ = view.update(cx, |_, cx| {
                let preview = cx.default_global::<TextAttachmentPreview>();
                preview.content = Some(content.into());
                preview.loading = false;
                cx.notify();
            });
        }).detach();
    }
}

/// `ExpiryFootnote.module.css .footnote`: inline-flex inside `.mosaicContainerWrapper`'s
/// 24px line box, with 0.65rem tertiary text positioned 8px below the mosaic tiles.
fn render_invite_embeds(
    message_id: Snowflake,
    invites: &[crate::view_model::InviteEmbedRow],
    theme: &Theme,
    view: &WeakEntity<ClientView>,
) -> AnyElement {
    use crate::view_model::{InviteEmbedStatus, Place};
    let mut stack = div().flex().flex_col().gap_2();
    for (ix, invite) in invites.iter().enumerate() {
        let code = invite.code.clone();
        let card_sel = format!("invite-embed-{}-{ix}", message_id.0);
        let card = match &invite.status {
            InviteEmbedStatus::Pending | InviteEmbedStatus::Loading => div()
                .w(px(360.))
                .max_w(px(360.))
                .p(px(12.))
                .rounded(px(12.))
                .bg(theme.background_secondary)
                .border_1()
                .border_color(theme.border)
                .flx("channel.invite-embed.invite-loading-state")
                .debug_selector(move || card_sel.clone())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(div().size(px(48.)).flex_none().rounded(px(12.)).bg(theme.background_tertiary))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(theme.foreground).child(l10n::tr("Loading invite...")))
                        .child(div().text_xs().text_color(theme.muted_foreground).truncate().child(code)),
                )
                .into_any_element(),
            InviteEmbedStatus::Invalid => div()
                .w(px(360.))
                .max_w(px(360.))
                .p(px(12.))
                .rounded(px(12.))
                .bg(theme.background_secondary)
                .border_1()
                .border_color(theme.border)
                .flx("channel.invite-embed.invite-not-found-error")
                .debug_selector(move || card_sel.clone())
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .size(px(48.))
                        .flex_none()
                        .rounded(px(12.))
                        .bg(theme.background_tertiary)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.muted_foreground)
                        .child("!"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child(l10n::tr("Invalid Invite")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("This invite may be expired, or you might not have permission to join.")),
                        ),
                )
                .into_any_element(),
            InviteEmbedStatus::Loaded {
                guild_name,
                guild_id,
                guild_icon_url,
                channel_id,
                channel_name,
                member_count,
                presence_count,
                already_joined,
                invites_disabled,
                is_group_dm,
            } => {
                let initials: String = guild_name
                    .split_whitespace()
                    .filter_map(|w| w.chars().next())
                    .take(2)
                    .collect();
                let icon_slot = if let Some(url) = guild_icon_url {
                    div()
                        .size(px(48.))
                        .flex_none()
                        .rounded(if *is_group_dm { px(24.) } else { px(12.) })
                        .overflow_hidden()
                        .bg(theme.background_tertiary)
                        .flx("channel.invite-embed.icon")
                        .child(img(url.clone()).size(px(48.)).object_fit(ObjectFit::Cover))
                        .into_any_element()
                } else {
                    div()
                        .size(px(48.))
                        .flex_none()
                        .rounded(if *is_group_dm { px(24.) } else { px(12.) })
                        .bg(theme.background_tertiary)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .flx("channel.invite-embed.icon")
                        .child(if initials.is_empty() { "F".to_owned() } else { initials })
                        .into_any_element()
                };
                let mut stats = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(10.))
                    .gap_y(px(4.))
                    .flx("channel.invite-embed.stats");
                if let Some(online) = presence_count.filter(|_| !*is_group_dm) {
                    stats = stats.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .flx("channel.invite-embed.stat")
                            .child(div().size(px(8.)).flex_none().rounded_full().bg(theme.status_online).flx("channel.invite-embed.stat-dot"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .flx("channel.invite-embed.stat-text")
                                    .child(format!("{} Online", crate::format::localized_count(u64::from(online)))),
                            ),
                    );
                }
                if let Some(members) = member_count {
                    let suffix = if *members == 1 { "Member" } else { "Members" };
                    stats = stats.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.))
                            .flx("channel.invite-embed.stat--2")
                            .child(div().size(px(8.)).flex_none().rounded_full().bg(theme.muted_foreground).flx("channel.invite-embed.stat-dot--2"))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .flx("channel.invite-embed.stat-text--2")
                                    .child(format!("{} {suffix}", crate::format::localized_count(u64::from(*members)))),
                            ),
                    );
                }
                let btn_id = SharedString::from(format!("invite-embed-btn-{}-{ix}", message_id.0));
                let btn_sel = format!("invite-embed-action-{}-{ix}", message_id.0);
                let action_btn = if *already_joined {
                    let view_nav = view.clone();
                    let target_guild = *guild_id;
                    let target_channel = *channel_id;
                    let disabled = *is_group_dm && target_channel.is_none();
                    let mut btn = Button::new(btn_id)
                        .secondary()
                        .w_full()
                        .disabled(disabled)
                        .label(l10n::tr("Already joined"))
                        .flx("channel.invite-embed.button.accept-invite");
                    if !disabled {
                        btn = btn.on_click(move |_, _, cx| {
                            let _ = view_nav.update(cx, |v, cx| {
                                if let Some(gid) = target_guild {
                                    v.select_place(Place::Guild(gid), cx);
                                    if let Some(cid) = target_channel {
                                        v.select_channel(cid, cx);
                                    }
                                } else if let Some(cid) = target_channel {
                                    v.select_place(Place::Home, cx);
                                    v.select_channel(cid, cx);
                                }
                            });
                        });
                    }
                    div().w_full().debug_selector(move || btn_sel.clone()).child(btn)
                } else if *invites_disabled {
                    div().w_full().debug_selector(move || btn_sel.clone()).child(
                        Button::new(btn_id)
                            .secondary()
                            .w_full()
                            .disabled(true)
                            .label(l10n::tr("Invites disabled"))
                            .flx("channel.invite-embed.button.accept-invite"),
                    )
                } else {
                    let view_join = view.clone();
                    let code_join = code.to_string();
                    let label = if *is_group_dm {
                        l10n::tr("Join Group")
                    } else {
                        l10n::tr("Join")
                    };
                    div().w_full().debug_selector(move || btn_sel.clone()).child(
                        Button::new(btn_id)
                            .primary()
                            .w_full()
                            .label(label)
                            .flx("channel.invite-embed.button.accept-invite")
                            .on_click(move |_, _, cx| {
                                let _ = view_join.update(cx, |v, _| {
                                    v.backend.accept_invite(code_join.clone());
                                });
                            }),
                    )
                };
                let subtitle = channel_name.as_ref().map(|ch| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(format!("#{ch}"))
                });
                div()
                    .w(px(360.))
                    .max_w(px(360.))
                    .p(px(12.))
                    .rounded(px(12.))
                    .bg(theme.background_secondary)
                    .border_1()
                    .border_color(theme.border)
                    .flx("channel.invite-embed.embed-card")
                    .debug_selector(move || card_sel.clone())
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(12.))
                            .child(icon_slot)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .flx("channel.invite-embed.title-text")
                                            .child(guild_name.clone()),
                                    )
                                    .children(subtitle)
                                    .child(stats),
                            ),
                    )
                    .child(action_btn)
                    .into_any_element()
            }
        };
        stack = stack.child(card);
    }
    stack.into_any_element()
}

fn expiry_footnote(label: SharedString, theme: &Theme) -> AnyElement {
    div()
        .debug_selector(|| "attachment-expiry-footnote".to_owned())
        .flex()
        .flex_row()
        .h(px(24.))
        .pt(px(8.))
        .child(
            div()
                .text_size(px(10.4))
                .line_height(px(12.48))
                .text_color(theme.text_tertiary)
                .child(label)
                .flx("app.expiry-footnote.inline-footnote.text"),
        )
        .into_any_element()
}

/// Mention pills and hidden spoilers in the active theme's colors.
pub(crate) fn markdown_style(theme: &Theme) -> MarkdownStyle {
    let default_style = MarkdownStyle::default();
    // `--markup-spoiler-hidden-bg`: currentColor at 16%.
    let spoiler_hidden = theme.text_chat.opacity(0.16);
    MarkdownStyle {
        mention_background: theme.mention_bg,
        mention_foreground: theme.mention_fg,
        spoiler_hidden,
        code_background: theme.code_block_bg,
        code_border: theme.code_block_border,
        inline_code_background: theme.inline_code_bg,
        code_foreground: theme.text_code,
        code_highlight: theme.code_highlight.clone(),
        quote_text: theme.muted_foreground,
        list_marker: theme.text_chat,
        strikethrough_dim: theme.muted_foreground,
        ..default_style
    }
}

pub(crate) fn markdown_style_for(theme: &Theme, raw_settings: &serde_json::Value) -> MarkdownStyle {
    let mut style = markdown_style(theme);
    style.always_underline_links =
        fluxer_client_core::rest::UserSettingsPatch::always_underline_links(raw_settings);
    style.dim_strikethrough_text =
        fluxer_client_core::rest::UserSettingsPatch::dim_strikethrough_text(raw_settings);
    style
}

/// The progress bar under a pending message with files.
fn upload_bar(percent: u8, theme: &Theme) -> impl IntoElement {
    let fraction = f32::from(percent.min(100)) / 100.;
    div()
        .mt_1()
        .w(px(240.))
        .h(px(4.))
        .rounded(px(2.))
        .bg(theme.image_placeholder)
        .child(div().h_full().rounded(px(2.)).bg(theme.mention_fg).w(gpui_kit::relative(fraction)))
}

/// Official `MessageUploadProgress`: one 400px card per pending attachment (file icon, name, size, progress bar)
/// with an X that cancels the whole message's upload (`MessageQueue.cancelRequest` + `deleteOptimistic`).
#[inline(never)]
fn upload_progress_card(
    file: &crate::view_model::FileAttachmentRow,
    percent: u8,
    nonce: Snowflake,
    ix: usize,
    theme: &Theme,
    view: &WeakEntity<ClientView>,
) -> AnyElement {
    let fraction = f32::from(percent.min(100)) / 100.;
    let view_cancel = view.clone();
    let (danger, on_fill) = (theme.danger, theme.on_fill);
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(12.))
        .w(px(400.))
        .max_w(px(400.))
        .p(px(12.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.background_modifier_accent)
        .bg(theme.background_secondary)
        .flx("channel.message-upload-progress.container")
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .size(px(48.))
                .rounded(px(8.))
                .bg(theme.background_tertiary)
                .text_color(theme.text_tertiary)
                .flx("channel.message-upload-progress.icon-container")
                .child(Icon::new(AppIcon::File).with_size(px(32.))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .flx("channel.message-upload-progress.content")
                .child(
                    div()
                        .truncate()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .flx("channel.message-upload-progress.file-name")
                        .child(file.filename.clone()),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.text_tertiary)
                        .flx("channel.message-upload-progress.file-size")
                        .child(crate::ui::media_viewer::format_file_size_narrow(file.size_bytes)),
                )
                .child(
                    div()
                        .mt(px(6.))
                        .h(px(4.))
                        .w_full()
                        .overflow_hidden()
                        .rounded_full()
                        .bg(theme.background_tertiary)
                        .flx("channel.message-upload-progress.progress-container")
                        .child(
                            div()
                                .h_full()
                                .rounded_full()
                                .bg(theme.mention_fg)
                                .w(gpui_kit::relative(fraction))
                                .flx("channel.message-upload-progress.progress-bar"),
                        ),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!("cancel-upload-{}-{ix}", nonce.0)))
                .debug_selector(move || format!("cancel-upload-{}-{ix}", nonce.0))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .size(px(40.))
                .rounded(px(8.))
                .bg(theme.background_tertiary)
                .text_color(theme.text_tertiary)
                .cursor_pointer()
                .hover(move |s| s.bg(danger).text_color(on_fill))
                .flx("channel.message-upload-progress.cancel-button")
                .on_click(move |_, _, cx| {
                    let _ = view_cancel.update(cx, |v, cx| v.cancel_message_upload(nonce, cx));
                })
                .child(Icon::new(AppIcon::X).with_size(px(20.))),
        )
        .into_any_element()
}

/// A group start has the avatar, author and time; the rest of the group is
/// only the body, aligned with the first one. A reply has its preview line
/// above; embeds and reactions go under the body. Clicks go to `view`.
/// `scale` is the window's scale factor (embed media load at device size).
pub fn render(
    row: &MessageRow,
    theme: &Theme,
    view: &WeakEntity<ClientView>,
    bar: RowBar,
    scale: f32,
    cx: &mut App,
) -> AnyElement {
    let muted_fg = theme.muted_foreground;
    let sizes = theme.sizes;
    let is_hovered = !matches!(bar, RowBar::None);
    let sending_label: Option<SharedString> = match (row.state, row.upload_percent) {
        (MessageState::Sending, Some(percent)) => Some(format!("Uploading… {percent}%").into()),
        (MessageState::Sending, None) => Some("sending…".into()),
        _ => None,
    };
    let can_retry = row.actions.can_retry;
    let render_sending_label = |label: SharedString| -> AnyElement {
        div()
            .flex()
            .flex_row()
            .items_baseline()
            .gap_1()
            .text_color(muted_fg)
            .text_size(theme.rem(0.75))
            .child(label)
            .into_any_element()
    };
    let author_id = row.author_id;
    let compact = sizes.compact;
    let (mask_names, mask_invites, hide_compact_avatars) = view
        .upgrade()
        .map(|v| {
            let prefs = &v.read(cx).prefs.data;
            let sm = &prefs.streamer_mode;
            (
                sm.should_hide_personal_information(),
                sm.should_hide_invite_links(),
                prefs.hide_compact_avatars,
            )
        })
        .unwrap_or((false, false, true));
    let body_el = row.document.as_ref().map(|document| {
        let view_link = view.clone();
        let view_mention = view.clone();
        let mention_guild_id = row.actions.guild_id;
        let mut md_style = view
            .upgrade()
            .map(|v| {
                let state = v.read(cx).backend.state();
                markdown_style_for(theme, &state.user_settings.raw)
            })
            .unwrap_or_else(|| markdown_style(theme));
        md_style.mask_invite_links = mask_invites;
        let mut body = MessageMarkdown::new(("msg", row.id.0), document.clone())
            .style(md_style)
            .on_link_click(move |url, window, cx| {
                let _ = view_link.update(cx, |v, cx| v.open_external_url(url, window, cx));
            })
            .on_mention_click(move |target, window, cx| {
                let anchor = window.mouse_position();
                let _ = view_mention.update(cx, |v, cx| {
                    v.handle_mention_click(target, mention_guild_id, anchor, window, cx);
                });
            });
        if document.spoiler_count > 0 {
            body = body.spoiler_state(spoiler_state(row.id, cx));
        }
        msg_css::apply_message_text(div(), theme)
            .w_full()
            .flex_1()
            .min_w_0()
            .max_w(px(760.))
            .text_size(theme.rem(1.0))
            .when(row.state == MessageState::Sent, |d| msg_css::apply_message_sent(d, theme))
            .when(row.state == MessageState::Sending, |d| msg_css::apply_message_sending(d, theme))
            .when(row.state == MessageState::Failed, |d| msg_css::apply_message_failed(d, theme))
            .flx("channel.user-message.message-text")
            .flx("channel.user-message.message-text--2")
            // Official `.markup` renders at 1.5rem (24px) line height inside `.messageText` (1.375rem / 22px).
            .child(div().line_height(theme.rem(1.5)).child(body))
            .into_any_element()
    });
    let make_author_btn = || {
        let view_author = view.clone();
        let author_display: SharedString = if mask_names {
            crate::prefs::mask_streamer_name(row.author.as_ref()).into()
        } else {
            row.author.clone()
        };
        msg_css::apply_message_username(div().id(("msg-author", row.id.0)), theme)
            .text_size(theme.rem(1.0))
            .hover(|s| s.underline())
            .on_click(move |ev, window, cx| {
                if !ev.modifiers().shift {
                    let pos = ev.position();
                    let _ = view_author.update(cx, |v, cx| {
                        v.open_profile(author_id, v.current_guild_id(), pos, window, cx);
                    });
                }
            })
            .flx_text("channel.user-message.message-author-name", author_display.to_string())
            .flx("channel.user-message.message-author-part--2")
            .flx("channel.message-username.context-menu-underline.key-down")
            .child(author_display)
    };
    let mut content = if compact {
        let compact_time_text = if row.short_time.is_empty() {
            row.time.clone()
        } else {
            row.short_time.clone()
        };
        let full_time = row.full_time.clone();
        let compact_time = div()
            .id(("msg-compact-time", row.id.0))
            .when(row.group_start, |d| msg_css::apply_message_timestamp_compact(d, theme))
            .when(!row.group_start, |d| {
                msg_css::apply_message_timestamp_compact_hover(d, theme)
                    .when(is_hovered, |d| d.opacity(1.0))
            })
            .min_w(theme.rem(3.5))
            .whitespace_nowrap()
            .when((row.group_start || is_hovered) && !full_time.is_empty(), move |d| {
                d.tooltip(move |window, cx| {
                    gpui_kit::component::tooltip::Tooltip::new(full_time.clone()).build(window, cx)
                })
            })
            .flx("channel.compact-message-layout.compact-timestamp.timestamp-with-tooltip")
            .child(compact_time_text);
        let compact_avatar = (!hide_compact_avatars).then(|| {
            let view_avatar = view.clone();
            let avatar_sel = format!("msg-compact-avatar-{}", row.id.0);
            msg_css::apply_message_avatar_compact(div().id(("msg-compact-avatar", row.id.0)), theme)
                .debug_selector(move || avatar_sel.clone())
                .on_click(move |ev, window, cx| {
                    if !ev.modifiers().shift {
                        let pos = ev.position();
                        let _ = view_avatar.update(cx, |v, cx| {
                            v.open_profile(author_id, v.current_guild_id(), pos, window, cx);
                        });
                    }
                })
                .child(render_clickable_avatar_tagged(
                    AvatarSpec {
                        user_id: row.author_id,
                        avatar_url: row.avatar_url.clone(),
                        display_name: row.author.clone(),
                        size: f32::from(theme.rem(1.0)),
                        status: None,
                        status_border_bg: None,
                    },
                    theme,
                    &["channel.message-avatar.avatar", "ui.base-avatar.image"],
                ))
        });
        let compact_author_prefix = msg_css::apply_compact_author_prefix(div(), theme)
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .flx("channel.compact-message-layout.compact-author-prefix.compact-author-prefix")
            .children(compact_avatar)
            .child(make_author_btn());
        let compact_body = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_row()
            .items_baseline()
            .flx("channel.compact-message-layout.compact-body")
            .child(compact_author_prefix)
            .children(body_el)
            .children(sending_label.map(render_sending_label));
        msg_css::apply_compact_content_wrapper(div(), theme)
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .flx("channel.compact-message-layout.compact-content")
            .child(compact_time)
            .child(compact_body)
    } else {
        // The official wrapper holds the author line and the body.
        let mut cozy_content = msg_css::apply_message_content(div(), theme)
            .flex_1()
            .flx("channel.user-message.message-content")
            .flx("channel.user-message.message-content--2");
        if row.group_start {
            // Official `TimestampWithTooltip`: `.messageTimestamp` inline in `.messageAuthorRow`.
            let time_el = |time: SharedString, full_time: SharedString, id: Snowflake| {
                msg_css::apply_message_timestamp(div().id(("msg-time", id.0)), theme)
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(full_time.clone()).build(window, cx)
                    })
                    .flex_none()
                    .whitespace_nowrap()
                    .flx("channel.timestamp-with-tooltip.container")
                    .flx("channel.user-message.message-timestamp--2")
                    .child(
                        div()
                            .flx("channel.timestamp-with-tooltip.render-time-element.time")
                            .child(time),
                    )
            };
            let header = msg_css::apply_message_author_info(div(), theme)
                .flex()
                .flex_row()
                .items_baseline()
                .gap_2()
                .flx("channel.user-message.message-author-info")
                .flx("channel.user-message.message-author-info--2")
                .child(
                    msg_css::apply_message_author_row(div(), theme)
                        .flx("channel.user-message.message-author-row--2")
                        .child(make_author_btn())
                        .child(time_el(row.time.clone(), row.full_time.clone(), row.id)),
                )
                .children(sending_label.map(render_sending_label));
            cozy_content = cozy_content.child(header);
        } else if let Some(label) = sending_label {
            cozy_content = cozy_content.child(render_sending_label(label));
        }
        cozy_content.children(body_el)
    };
    if let (MessageState::Sending, Some(percent), true) = (row.state, row.upload_percent, row.file_attachments.is_empty()) {
        content = content.child(upload_bar(percent, theme));
    }
    let mut accessories = msg_css::apply_container(div(), theme)
        .flex()
        .flex_col()
        .when(compact || row.document.is_none(), |d| {
            d.pt(px(0.)).gap_y(theme.rem(0.125))
        })
        .flx(if compact {
            "channel.user-message.container--2"
        } else {
            "channel.user-message.container--3"
        });
    let mut has_accessories = false;
    let playback = super::attachments::Playback::get(cx);
    let media_buttons = view
        .upgrade()
        .map(|v| MediaButtonsPrefs::from_prefs(&v.read(cx).prefs))
        .unwrap_or_default();
    let placeholder = theme.image_placeholder;
    if !row.images.is_empty() {
        has_accessories = true;
        // The budgeted embed cache (decoded images are dropped when off
        // screen); the id lets GPUI animate GIFs.
        let cache = embed::image_cache(cx);
        let can_delete_attachments = row.actions.own && row.actions.sent;
        let viewer_items: Arc<Vec<MediaViewerItem>> = Arc::new(
            row.images
                .iter()
                .map(|image| {
                    media_viewer::from_attachment_in_message(
                        image,
                        scale,
                        row.actions.channel_id,
                        row.id,
                        can_delete_attachments,
                    )
                })
                .collect(),
        );
        // Official `AttachmentMosaic`: a block at most 550px wide; one media keeps its fitted
        // size, two media share square 273px tiles (`getMosaicTileBox`, 4px gap).
        let image_count = row.images.len();
        let mut images_grid = div().flex().flex_row().when(image_count != 2, |d| d.flex_wrap()).gap(px(if image_count == 2 { 4. } else { 8. }));
        if image_count == 2 {
            images_grid = images_grid.flx("channel.embeds.attachments.attachment-layout-grid.div");
        }
        for (ix, image) in row.images.iter().enumerate() {
            let cover = row.image_covers.get(ix).copied().unwrap_or_default();
            let (tile_w, tile_h) = if image_count == 2 { (273., 273.) } else { (image.width, image.height) };
            if (cover.spoiler || cover.nsfw) && !is_attachment_revealed(row.id, ix, cx) {
                let label = if cover.nsfw {
                    format!("NSFW · {}", l10n::tr("Click to reveal"))
                } else {
                    l10n::tr("Spoiler")
                };
                let msg_id = row.id;
                let view_reveal = view.clone();
                images_grid = images_grid.child(
                    div()
                        .id(SharedString::from(format!("attachment-cover-{}-{ix}", row.id.0)))
                        .debug_selector(move || format!("attachment-cover-{}-{ix}", row.id.0))
                        .w(px(tile_w))
                        .h(px(tile_h))
                        .flex_none()
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(theme.background_tertiary)
                        .text_color(theme.muted_foreground)
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            reveal_attachment(msg_id, ix, cx);
                            let _ = view_reveal.update(cx, |v, cx| v.redraw_messages(cx));
                        })
                        .child(label),
                );
                continue;
            }
            let url = image.url.clone();
            let view_img = view.clone();
            let view_rclick = view.clone();
            let tile_group = SharedString::from(format!("attachment-tile-{}-{ix}", row.id.0));
            let media_target = MediaContextMenuTarget::new(
                if image.animated { MediaMenuKind::Gif } else { MediaMenuKind::Image },
                image.url.clone(),
            )
            .with_proxy(image.proxy_url.clone())
            .with_message_attachment(
                Some(row.actions.channel_id),
                Some(row.id),
                image.id.clone(),
                can_delete_attachments,
            );
            let items_for_click = viewer_items.clone();
            let interaction = image.animated && playback.active && !playback.gif;
            let animate = image.animated && playback.active
                && (playback.gif || super::attachments::animation_hovered(&tile_group, cx));
            let thumb = img(image.source_with_animation(scale, animate))
                .image_cache(&cache)
                .size_full()
                .object_fit(ObjectFit::Cover)
                .with_loading(move || div().size_full().bg(placeholder).into_any_element())
                .with_fallback(move || div().text_xs().text_color(muted_fg).child(url.clone()).into_any_element());
            // GPUI advances multi-frame images only when the element has an id.
            let thumb = if animate || !image.animated {
                thumb.id(SharedString::from(format!("attachment-{}-{ix}", row.id.0))).into_any_element()
            } else {
                thumb.into_any_element()
            };
            let mut badge_bg: Hsla = rgb(0x000000).into();
            badge_bg.a = 0.6;
            let media_target_toolbar = media_target.clone();
            let tile = div()
                .id(SharedString::from(format!("attachment-open-{}-{ix}", row.id.0)))
                .group(tile_group.clone())
                .when(interaction, |d| {
                    d.on_hover(super::attachments::animation_hover_handler(tile_group.clone(), view.clone()))
                })
                .debug_selector(move || format!("attachment-open-{}-{ix}", row.id.0))
                .relative()
                .w(px(tile_w))
                .h(px(tile_h))
                .flex_none()
                .rounded(px(4.))
                .overflow_hidden()
                .bg(theme.background_secondary)
                .when(image_count == 2, |d| {
                    d.flx("channel.embeds.media.media-container.group.clear-text-selection")
                        .flx("channel.embeds.attachments.attachment-grid-item.media-container")
                        .flx("channel.embeds.attachments.attachment-grid-item.media-frame")
                })
                .when(image_count == 1, |d| {
                    d.flx("channel.embeds.media.media-container.group.clear-text-selection")
                        .flx("channel.embeds.media.embed-image.image-inner-container")
                        .flx("channel.embeds.media.embed-image.image-element")
                })
                .cursor_pointer()
                .on_mouse_down(gpui_kit::MouseButton::Right, move |ev, window, cx| {
                    cx.stop_propagation();
                    let pos = ev.position;
                    let target = media_target.clone();
                    let _ = view_rclick.update(cx, |v, cx| v.open_media_context_menu_at(target, pos, window, cx));
                })
                .on_click(move |_, window, cx| {
                    let items = (*items_for_click).clone();
                    let _ = view_img.update(cx, |v, cx| v.open_media_viewer(items, ix, window, cx));
                })
                .child(
                    div()
                        .size_full()
                        .when(image_count == 2, |d| {
                            d.flx("channel.embeds.attachments.attachment-grid-item.clickable-button")
                                .flx("channel.embeds.attachments.attachment-grid-item.media-image")
                        })
                        .when(image_count == 1, |d| {
                            d.flx("channel.embeds.media.embed-image.image-preview-handler.image-preview-handler.open-image-preview.button")
                        })
                        .child(thumb),
                )
                .children(attachment_hover_toolbar(AttachmentToolbarArgs {
                    key: format!("{}-{ix}", row.id.0),
                    group: tile_group.clone(),
                    theme,
                    tile: (tile_w, tile_h),
                    can_delete: can_delete_attachments,
                    animated: image.animated,
                    media_buttons,
                    target: &media_target_toolbar,
                    view: &view,
                }))
                .when(image.animated && media_buttons.gif_indicator, |d| {
                    d.child(
                        div()
                            .debug_selector(move || format!("attachment-gif-badge-{}-{ix}", row.id.0))
                            .when(image_count == 2, |d| {
                                d.flx("channel.embeds.attachments.attachment-grid-item.gif-indicator")
                            })
                            .absolute()
                            .top_2()
                            .left_2()
                            .px(px(8.))
                            .py_1()
                            .rounded(px(4.))
                            .bg(badge_bg)
                            .text_color(theme.on_fill)
                            .text_sm()
                            .line_height(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("GIF"),
                    )
                });
            images_grid = images_grid.child(if image_count == 1 {
                div()
                    .w_full()
                    .flx("channel.embeds.attachments.attachment-single-media.single-media-container--4")
                    .flx("channel.embeds.attachments.attachment-single-media.relative-wrapper--4")
                    .flx("channel.embeds.media.embed-image.container")
                    .flx("channel.embeds.media.embed-image.row-container--2")
                    .child(tile)
                    .into_any_element()
            } else {
                tile.into_any_element()
            });
        }
        let container = div()
            .w_full()
            .max_w(px(550.))
            .overflow_hidden()
            .flx("channel.embeds.attachments.attachment-mosaic.attachment-mosaic-component.mosaic-container")
            .child(images_grid);
        // `.mosaicContainerWrapper` sits inside `.container` (`padding-block: 2px`).
        accessories = accessories.child(
            div()
                .relative()
                .w_full()
                .max_w(px(550.))
                .overflow_hidden()
                .flx("channel.embeds.attachments.attachment-mosaic.attachment-mosaic-component.mosaic-container-wrapper")
                .child(container)
                .when(media_buttons.attachment_expiry, |d| {
                    d.children(row.image_expiry.clone().map(|label| expiry_footnote(label, theme)))
                }),
        );
    }
    if !row.stickers.is_empty() {
        has_accessories = true;
        let cache = embed::image_cache(cx);
        accessories = accessories.child(div().flex().gap_2().children(
            row.stickers.iter().enumerate().map(|(ix, (name, url, animated))| {
                let id: SharedString = format!("message-sticker-{}-{ix}", row.id.0).into();
                let interaction = *animated && playback.active && playback.stickers == 1;
                let animate = *animated && playback.active
                    && (playback.stickers == 0 || (interaction && super::attachments::animation_hovered(&id, cx)));
                let url = if animate { format!("{url}&animated=true") } else { url.clone() };
                let alt = name.clone();
                div()
                    .id(id.clone())
                    .size(px(160.))
                    .when(interaction, |d| d.on_hover(super::attachments::animation_hover_handler(id, view.clone())))
                    .child(img(url).image_cache(&cache).id("sticker").size_full().object_fit(ObjectFit::Contain)
                        .with_fallback(move || div().child(alt.clone()).into_any_element()))
            }),
        ));
    }
    if !row.voice_messages.is_empty() {
        has_accessories = true;
        let mut list = div().flex().flex_col().gap_1().mt_1();
        for (ix, vm) in row.voice_messages.iter().enumerate() {
            let snap = view
                .upgrade()
                .map(|v| v.read(cx).voice_message_snapshot(&vm.id, vm.duration_secs as f32))
                .unwrap_or(crate::client_view::voice_message::PlaybackSnapshot {
                    is_active: false,
                    is_playing: false,
                    is_loading: false,
                    position_secs: 0.0,
                    duration_secs: vm.duration_secs as f32,
                    rate: 1.0,
                    volume: 1.0,
                    muted: false,
                    error: None,
                });
            let progress = if snap.duration_secs > 0.0 {
                (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let played_bars = (progress * vm.waveform_bars.len() as f32).round() as usize;
            let time_label = format!(
                "{} / {}",
                crate::client_view::voice_message::format_duration(snap.position_secs),
                crate::client_view::voice_message::format_duration(snap.duration_secs),
            );
            let rate_label = if (snap.rate - snap.rate.round()).abs() < 0.01 {
                format!("{}x", snap.rate.round() as u32)
            } else {
                format!("{}x", snap.rate)
            };

            let play_id = SharedString::from(format!("voice-msg-play-{}-{ix}", row.id.0));
            let speed_id = SharedString::from(format!("voice-msg-speed-{}-{ix}", row.id.0));
            let vm_id_play = vm.id.clone();
            let vm_url_play = vm.url.clone();
            let vm_dur_play = vm.duration_secs as f32;
            let view_play = view.clone();
            let view_speed = view.clone();
            let play_glyph: AnyElement = if snap.is_loading {
                div().text_xs().font_weight(FontWeight::BOLD).text_color(theme.on_fill).child("…").into_any_element()
            } else if snap.is_playing {
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(3.))
                    .child(div().w(px(3.)).h(px(12.)).rounded(px(1.)).bg(theme.on_fill))
                    .child(div().w(px(3.)).h(px(12.)).rounded(px(1.)).bg(theme.on_fill))
                    .into_any_element()
            } else {
                div()
                    .pl(px(2.))
                    .text_sm()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme.on_fill)
                    .child("▶")
                    .into_any_element()
            };

            let play_btn = div()
                .id(play_id)
                .size(px(36.))
                .flex_none()
                .rounded(px(18.))
                .bg(theme.brand)
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .flx("channel.embeds.media.voice-message-player.play-button")
                .on_click(move |_, _, cx| {
                    let id = vm_id_play.clone();
                    let url = vm_url_play.clone();
                    let _ = view_play.update(cx, |v, cx| v.toggle_voice_message_play(id, url, vm_dur_play, cx));
                })
                .child(play_glyph);

            let bar_count = vm.waveform_bars.len().max(1);
            let waveform = div()
                .flex_1()
                .h(px(30.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.))
                .flx("channel.embeds.media.voice-message-player.waveform")
                .children(vm.waveform_bars.iter().enumerate().map(|(bi, &amp)| {
                    let h = (amp * 24.0).clamp(4.0, 24.0);
                    let filled = bi < played_bars;
                    let bar_id = SharedString::from(format!("voice-msg-bar-{}-{ix}-{bi}", row.id.0));
                    let vm_id_seek = vm.id.clone();
                    let vm_url_seek = vm.url.clone();
                    let vm_dur_seek = vm.duration_secs as f32;
                    let frac = bi as f32 / bar_count as f32;
                    let view_seek = view.clone();
                    div()
                        .id(bar_id)
                        .flex_1()
                        .h_full()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .on_click(move |_, _, cx| {
                            let id = vm_id_seek.clone();
                            let url = vm_url_seek.clone();
                            let _ = view_seek.update(cx, |v, cx| v.seek_voice_message(id, url, vm_dur_seek, frac, cx));
                        })
                        .child(
                            div()
                                .w_full()
                                .h(px(h))
                                .rounded(px(2.))
                                .bg(if filled { theme.brand } else { theme.text_tertiary }),
                        )
                }));

            let speed_btn = div()
                .id(speed_id)
                .px_1p5()
                .py_0p5()
                .rounded(px(4.))
                .bg(theme.background_tertiary)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .cursor_pointer()
                .flx("channel.embeds.media.voice-message-player.speed-button")
                .on_click(move |_, _, cx| {
                    let _ = view_speed.update(cx, |v, cx| v.cycle_voice_message_speed(cx));
                })
                .child(rate_label);

            let display_vol = if snap.muted { 0.0 } else { snap.volume.clamp(0.0, 1.0) };
            let vol_icon = if display_vol <= 0.001 {
                AppIcon::SpeakerSlash
            } else {
                AppIcon::SpeakerHigh
            };
            let mute_id = SharedString::from(format!("voice-msg-mute-{}-{ix}", row.id.0));
            let view_mute = view.clone();
            let vol_steps = 5usize;
            let volume_control = div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .flx("channel.embeds.media.voice-message-player.volume-control")
                .child(
                    div()
                        .id(mute_id)
                        .size(px(24.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(theme.hover_bg))
                        .flx("channel.embeds.media.voice-message-player.volume-button")
                        .on_click(move |_, _, cx| {
                            let _ = view_mute.update(cx, |v, cx| v.toggle_voice_message_mute(cx));
                        })
                        .child(
                            Icon::new(vol_icon)
                                .size(px(16.))
                                .text_color(if display_vol <= 0.001 { theme.danger } else { theme.foreground }),
                        ),
                )
                .child(
                    div()
                        .w(px(44.))
                        .h(px(16.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.))
                        .flx("channel.embeds.media.voice-message-player.volume-slider")
                        .children((1..=vol_steps).map(|step| {
                            let level = step as f32 / vol_steps as f32;
                            let active = display_vol >= level - 0.05;
                            let step_id = SharedString::from(format!("voice-msg-vol-{}-{ix}-{step}", row.id.0));
                            let view_vol = view.clone();
                            div()
                                .id(step_id)
                                .flex_1()
                                .h(px(14.))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .on_click(move |_, _, cx| {
                                    let _ = view_vol.update(cx, |v, cx| v.set_voice_message_volume(level, cx));
                                })
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(4.))
                                        .rounded(px(2.))
                                        .bg(if active { theme.brand } else { theme.text_tertiary }),
                                )
                        })),
                );

            let card = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w(px(408.))
                .px_3()
                .py_2()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background_secondary)
                .flx("ui.message.voice-message")
                .child(play_btn)
                .child(waveform)
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted_fg)
                        .child(time_label),
                )
                .child(speed_btn)
                .child(volume_control);

            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(card)
                    .when_some(snap.error, |d, err| {
                        d.child(div().text_xs().text_color(theme.danger).child(err))
                    })
                    .when(media_buttons.attachment_expiry, |d| {
                        d.children(vm.expiry.clone().map(|label| expiry_footnote(label, theme)))
                    }),
            );
        }
        accessories = accessories.child(list);
    }
    if !row.file_attachments.is_empty() {
        has_accessories = true;
        let mut list = div().flex().flex_col().gap_1().mt_1();
        for (ix, file) in row.file_attachments.iter().enumerate() {
            if let (MessageState::Sending, Some(percent), true) = (row.state, row.upload_percent, file.url.is_empty()) {
                list = list.child(upload_progress_card(file, percent, row.id, ix, theme, view));
                continue;
            }
            let ext = file_extension_badge(&file.filename);
            let kind = file_menu_kind(file.content_type.as_deref());
            let preview = cx.try_global::<TextAttachmentPreview>().filter(|p| p.url == file.url);
            let text_preview = !file.spoiler && !file.url.is_empty() && file.size_bytes <= TEXT_PREVIEW_BYTES as u64
                && (matches!(ext.as_str(), "TXT" | "CSV" | "JSON" | "MD" | "LOG")
                    || file.content_type.as_deref().is_some_and(|t| t.starts_with("text/")));
            let preview_body = preview.map(|p| p.content.clone().unwrap_or_else(|| l10n::tr("Loading…").into()));
            let preview_open = preview_body.is_some();
            let card_id = SharedString::from(format!("file-attachment-{}-{ix}", row.id.0));
            let debug_id = card_id.clone();
            let url = file.url.clone();
            let view_file = view.clone();
            let (name_stem, name_ext) = match file.filename.rsplit_once('.') {
                Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
                _ => (file.filename.clone(), String::new()),
            };
            let mut card = div()
                .id(card_id)
                .cursor_pointer()
                .child(file_attachment_card(&name_stem, &name_ext, &narrow_file_size(file.size_bytes), !url.is_empty(), theme));
            if !url.is_empty() {
                let target = MediaContextMenuTarget::new(kind, url.clone())
                    .with_name(Some(file.filename.clone().into()));
                card = card.on_click(move |_, _window, cx| {
                    let _ = view_file.update(cx, |v, cx| v.download_media(&target, cx));
                });
            }
            let file_url = file.url.clone();
            let file_name = file.filename.clone();
            let view_file_rclick = view.clone();
            let view_preview = view.clone();
            let file_info = (!file.spoiler && !url.is_empty()).then(|| media_viewer::from_file(file));
            // Video and audio attachments play in place (core58, scenario 139); other files keep the card.
            let rich_player: Option<AnyElement> = if file_info.is_none() {
                None
            } else if kind == MediaMenuKind::Audio {
                let id = format!("audio-attachment-{}", file.id);
                view.upgrade().map(|view| {
                    let snap = view.read(cx).voice_message_snapshot(&id, file.duration.unwrap_or(0) as f32);
                    media_player::audio_card(file, &view.downgrade(), theme, snap, 400.0)
                })
            } else if kind == MediaMenuKind::Video
                && crate::media_playback::is_playable_video(file.content_type.as_deref(), &file.filename)
            {
                let key = crate::client_view::video_playback::video_key(&file.id);
                view.upgrade().map(|view| {
                    let state = view.read(cx).video_view(&key, file.duration.unwrap_or(0) as f32);
                    let size = media_player::inline_video_size(
                        file.width.or((state.width > 0).then_some(state.width)),
                        file.height.or((state.height > 0).then_some(state.height)),
                    );
                    media_player::video_card(file, &view.downgrade(), theme, &state, size, true, cx)
                })
            } else {
                None
            };
            let main_card: AnyElement = match rich_player {
                Some(player) => player,
                None => card.into_any_element(),
            };
            let preview_url = file.url.clone();
            let preview_button = Button::new(SharedString::from(format!("file-preview-{}-{ix}", row.id.0)))
                .ghost()
                .small()
                .label(if preview_open { l10n::tr("Hide preview") } else { l10n::tr("Preview") })
                .on_click(move |_, _, cx| {
                    let _ = view_preview.update(cx, |v, cx| v.toggle_text_attachment_preview(preview_url.clone(), cx));
                });
            list = list.child(
                div()
                    .debug_selector(move || debug_id.to_string())
                    .on_mouse_down(gpui_kit::MouseButton::Right, move |ev, window, cx| {
                        cx.stop_propagation();
                        let pos = ev.position;
                        let target = MediaContextMenuTarget::new(kind, file_url.clone())
                            .with_name(Some(file_name.clone().into()));
                        let _ = view_file_rclick.update(cx, |v, cx| v.open_media_context_menu_at(target, pos, window, cx));
                    })
                    .child(div().flex().items_center().gap_2().child(main_card)
                        .when(text_preview, |d| d.child(preview_button))
                        )
                    .when_some(preview_body.filter(|_| text_preview), |d, body| {
                        d.child(div()
                            .id(SharedString::from(format!("file-preview-body-{}-{ix}", row.id.0)))
                            .max_w(px(480.))
                            .max_h(px(144.))
                            .overflow_scroll()
                            .rounded(px(6.))
                            .bg(theme.background_secondary)
                            .p_2()
                            .text_xs()
                            .child(body))
                    })
                    .when(media_buttons.attachment_expiry, |d| {
                        d.children(file.expiry.clone().map(|label| expiry_footnote(label, theme)))
                    }),
            );
        }
        accessories = accessories.child(list);
    }
    if !row.embeds.is_empty() {
        has_accessories = true;
        let allow_suppress = row.actions.sent
            && row.actions.can_suppress_embeds
            && !row.actions.embeds_suppressed
            && media_buttons.suppress_embeds;
        accessories = accessories.child(embed::render(
            row.id,
            &row.embeds,
            theme,
            scale,
            Some(row.actions.channel_id),
            allow_suppress,
            view,
            cx,
        ));
    }
    if !row.invite_embeds.is_empty() && !mask_invites {
        has_accessories = true;
        accessories = accessories.child(render_invite_embeds(row.id, &row.invite_embeds, theme, view));
    }
    let (channel_id, message_id) = (row.actions.channel_id, row.id);
    if !row.reactions.is_empty() {
        has_accessories = true;
        let view_toggle = view.clone();
        let view_add = view.clone();
        let view_tip = view.clone();
        accessories = accessories.child(reactions::reaction_bar(
            row.id.0,
            &row.reactions,
            theme,
            view,
            cx,
            move |emoji, _, cx| {
                let emoji = emoji.clone();
                let _ = view_toggle.update(cx, |v, cx| v.toggle_reaction(channel_id, message_id, emoji, cx));
            },
            move |pos, window, cx| {
                let _ = view_add.update(cx, |v, cx| v.open_reaction_emoji_picker(channel_id, message_id, pos, window, cx));
            },
            move |pill, cx| {
                let backend = view_tip.upgrade().map(|v| v.read(cx).backend.clone());
                let (view_open, emoji) = (view_tip.clone(), pill.emoji.clone());
                let on_open: std::rc::Rc<dyn Fn(&mut gpui_kit::Window, &mut gpui_kit::App)> =
                    std::rc::Rc::new(move |window, cx| {
                        let emoji = emoji.clone();
                        let _ = view_open.update(cx, |v, cx| {
                            v.close_reaction_tip(cx);
                            v.open_reactions_modal(channel_id, message_id, emoji, window, cx)
                        });
                    });
                reaction_tooltip::ReactionTooltip::open(
                    backend,
                    channel_id,
                    message_id,
                    &pill.emoji,
                    pill.label.clone(),
                    pill.image_url.clone(),
                    pill.count,
                    on_open,
                    cx,
                )
            },
        ));
    }
    if let Some(chip) = &row.thread_chip {
        has_accessories = true;
        accessories = accessories.child(render_thread_chip(chip, theme, view));
    }
    if row.state == MessageState::Failed {
        has_accessories = true;
        let mut footer = msg_css::apply_failed_footer(div(), theme)
            .w_full()
            .min_w_0()
            .flx("channel.user-message.render-failed-footer.failed-footer")
            .child(
                msg_css::apply_failed_footer_message(div(), theme)
                    .min_w_0()
                    .flx("channel.user-message.render-failed-footer.failed-footer-message")
                    .child(
                        Icon::new(AppIcon::WarningCircle)
                            .with_size(theme.rem(1.0))
                            .text_color(theme.danger)
                            .flex_shrink_0(),
                    )
                    .child(
                        msg_css::apply_failed_footer_label(div(), theme)
                            .min_w_0()
                            .flx("channel.user-message.render-failed-footer.failed-footer-label")
                            .child(l10n::tr("Failed to send message.")),
                    ),
            );
        if can_retry {
            let view_retry = view.clone();
            footer = footer.child(
                msg_css::apply_failed_retry_button(
                    div().id(SharedString::from(format!("retry-msg-{}", message_id.0))),
                    theme,
                )
                .debug_selector(move || format!("retry-msg-{}", message_id.0))
                .hover(|s| s.underline())
                .on_click(move |_, _, cx| {
                    let _ = view_retry.update(cx, |v, cx| v.retry_failed_message(channel_id, message_id, cx));
                })
                .flx("channel.user-message.render-failed-footer.failed-retry-button.retry-failed-message")
                .child(
                    Icon::new(AppIcon::ArrowClockwise)
                        .with_size(theme.rem(1.0))
                        .text_color(theme.danger)
                        .flex_shrink_0(),
                )
                .child(l10n::tr("Try again")),
            );
        }
        accessories = accessories.child(footer);
    }
    let accessories_el = has_accessories.then(|| {
        div()
            .w_full()
            .pl(if compact {
                theme.rem(1.0) + theme.rem(3.75)
            } else {
                theme.rem(1.0) + px(sizes.gutter)
            })
            .pr(theme.rem(4.0))
            .child(accessories)
    });
    let mut main = div()
        .flex()
        .flex_row()
        .w_full()
        // Official `padding-inline-end` leaves `--chat-horizontal-padding + --message-action-bar-offset` (4rem / 64px).
        .pr(theme.rem(4.0))
        .child(
            div()
                .w(theme.rem(1.0))
                .flex_none()
                .when(compact || row.group_start, |d| {
                    d.flx("channel.user-message.message-gutter-left--2")
                })
                .when(!compact && !row.group_start, |d| {
                    d.flx("channel.message-author-info.message-gutter-left--2")
                }),
        )
        .when(row.state == MessageState::Sending, |d| d.opacity(0.5));
    if !compact {
        let gutter = if row.group_start {
            let view_avatar = view.clone();
            msg_css::apply_message_avatar(div().id(("msg-avatar", row.id.0)), theme)
                .when(row.document.is_none(), |d| d.mt(theme.rem(0.125)))
                .on_click(move |ev, window, cx| {
                    if !ev.modifiers().shift {
                        let pos = ev.position();
                        let _ = view_avatar.update(cx, |v, cx| {
                            v.open_profile(author_id, v.current_guild_id(), pos, window, cx);
                        });
                    }
                })
                .child(render_clickable_avatar_tagged(
                    AvatarSpec {
                        user_id: row.author_id,
                        avatar_url: row.avatar_url.clone(),
                        display_name: row.author.clone(),
                        size: sizes.avatar,
                        status: None,
                        status_border_bg: None,
                    },
                    theme,
                    &["channel.message-avatar.avatar", "ui.base-avatar.image"],
                ))
                .into_any_element()
        } else {
            let full_time = row.full_time.clone();
            msg_css::apply_message_timestamp_hover(div().id(("msg-compact-time", row.id.0)), theme)
                .ml(theme.rem(0.5))
                .when(is_hovered, |d| d.opacity(1.0))
                .when(is_hovered && !full_time.is_empty(), move |d| {
                    d.tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(full_time.clone()).build(window, cx)
                    })
                })
                .flx("channel.timestamp-with-tooltip.container")
                .child(
                    div()
                        .flex_none()
                        .flx("channel.timestamp-with-tooltip.render-time-element.time")
                        .when(is_hovered && !row.short_time.is_empty(), |d| {
                            d.debug_selector(move || format!("msg-hover-time-{}", message_id.0))
                                .whitespace_nowrap()
                                .child(row.short_time.clone())
                        }),
                )
                .into_any_element()
        };
        let gutter_right = (sizes.gutter - sizes.avatar).max(0.);
        main = main.child(
            div()
                .w(px(sizes.gutter))
                .flex_none()
                .flex()
                .flex_row()
                .child(div().flex_1().min_w_0().child(gutter))
                .child(
                    div()
                        .w(px(gutter_right))
                        .flex_none()
                        .when(compact || row.group_start, |d| {
                            d.flx("channel.user-message.message-gutter-right--2")
                        })
                        .when(!compact && !row.group_start, |d| {
                            d.flx("channel.message-author-info.message-gutter-right--2")
                        }),
                ),
        );
    }
    let main = main.child(content);
    // Official `--message-reply-spacing`: 0.25rem (4px) cozy, 0.0625rem (1px) compact.
    let reply_line = row.reply.as_ref().map(|line| {
        let view = view.clone();
        let id = SharedString::from(format!("reply-{}", row.id.0));
        div()
            .pl(theme.rem(1.0))
            .pr(theme.rem(4.0))
            .mb(theme.rem(if compact { 0.0625 } else { 0.25 }))
            .flx(if compact {
                "channel.user-message.reply-preview"
            } else {
                "channel.user-message.reply-preview--2"
            })
            .child(reply::reply_preview_line(id, line, theme, move |channel_id, message_id, _, cx| {
                let _ = view.update(cx, |v, cx| v.jump_to_message(channel_id, message_id, cx));
            }))
    });
    let mentioned_sel = format!("msg-mentioned-{}", row.id.0);
    let rclick_view = view.clone();
    let rclick_target = row.actions.clone();
    let dblclick_view = view.clone();
    let dblclick_own = row.actions.own;
    let article = div()
        .flex()
        .flex_col()
        .w_full()
        .py(px(sizes.message_padding_y))
        .when(row.mentioned, |d| {
            msg_css::apply_message_mentioned(d, theme)
                .debug_selector(move || mentioned_sel.clone())
                .border_l_2()
                .border_color(theme.alert_warning)
                .when(is_hovered, |d| {
                    msg_css::apply_message_message_replying_message_mentioned(d, theme)
                })
                .hover(|s| msg_css::apply_message_message_replying_message_mentioned(s, theme))
        })
        .flx("channel.message.article.alt-click")
        .when(is_hovered && !row.mentioned, |d| d.bg(theme.hover_bg))
        .when(!row.mentioned, |d| d.hover(|s| s.bg(theme.hover_bg)))
        .when(row.actions.sent, |d| {
            d.on_mouse_down(gpui_kit::MouseButton::Right, move |ev, window, cx| {
                cx.stop_propagation();
                let pos = ev.position;
                let target = rclick_target.clone();
                let _ = rclick_view.update(cx, |v, cx| v.open_message_menu_at(target, pos, window, cx));
            })
            .on_mouse_down(gpui_kit::MouseButton::Left, move |ev, window, cx| {
                if ev.click_count != 2
                    || ev.modifiers.shift
                    || ev.modifiers.control
                    || ev.modifiers.alt
                    || ev.modifiers.platform
                {
                    return;
                }
                let _ = dblclick_view.update(cx, |v, cx| {
                    v.handle_message_double_click(channel_id, message_id, dblclick_own, window, cx);
                });
            })
        })
        .children(reply_line)
        .child(main)
        .children(accessories_el)
        // Probe-only overlay: the official rendered message wrapper excludes the 16px chat gutters.
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left(theme.rem(1.0))
                .right(theme.rem(1.0))
                .flx("channel.message.focus-ring-anchor")
                .flx("channel.message-group.rendered-messages.div")
                .flx("channel.message-group.rendered-messages.div--2"),
        );
    let bar = match bar {
        RowBar::None => None,
        RowBar::QuickReactions => {
            let view_pick = view.clone();
            let view_more = view.clone();
            Some(message_actions::quick_reactions(
                row.id.0,
                theme,
                move |emoji, _, cx| {
                    let _ = view_pick.update(cx, |v, cx| v.pick_reaction(channel_id, message_id, emoji, cx));
                },
                move |pos, window, cx| {
                    let _ = view_more.update(cx, |v, cx| {
                        v.open_reaction_emoji_picker(channel_id, message_id, pos, window, cx);
                    });
                },
            ))
        }
        RowBar::Actions => {
            let view_react = view.clone();
            let view = view.clone();
            let target = row.actions.clone();
            Some(message_actions::action_bar(
                &row.actions,
                theme,
                move |emoji, _, cx| {
                    let _ = view_react.update(cx, |v, cx| v.pick_reaction(channel_id, message_id, emoji, cx));
                },
                move |action, window, cx| {
                    let _ = view.update(cx, |v, cx| v.message_action(action, &target, window, cx));
                },
            ))
        }
    };
    let view = view.clone();
    let id = SharedString::from(format!("message-{}", row.id.0));
    // A message still being sent has no actions yet.
    let hover_target = (row.state != MessageState::Sending).then_some(message_id);
    message_actions::with_hover_actions(id, article, bar, move |_, cx| {
        let _ = view.update(cx, |v, cx| v.hover_message(hover_target, cx));
    })
}

/// What floats at the top right of a message row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowBar {
    None,
    /// The hovered row's action bar.
    Actions,
    /// The quick reactions opened by the action bar's React.
    QuickReactions,
}

/// Clickable thread chip rendered below a message's reactions (`MessageThreadChip.tsx`).
#[inline(never)]
fn render_thread_chip(
    chip: &crate::view_model::ThreadChipSummary,
    theme: &Theme,
    view: &WeakEntity<ClientView>,
) -> AnyElement {
    let thread_id = chip.thread_id;
    let view_click = view.clone();
    let count_label: SharedString = if chip.message_count == 1 {
        l10n::tr("1 message").into()
    } else {
        l10n::tr_args("{count} messages", &[("count", &chip.message_count.to_string())]).into()
    };
    div()
        .id(("message-thread-chip", thread_id.0))
        .debug_selector(move || format!("message-thread-chip-{}", thread_id.0))
        .max_w(px(480.))
        .mt(px(4.))
        .px(px(12.))
        .py(px(8.))
        .rounded(px(8.))
        .bg(theme.background_secondary)
        .hover(|s| s.bg(theme.hover_bg))
        .cursor_pointer()
        .flex()
        .flex_col()
        .gap(px(2.))
        .flx("threads.message-thread-chip.chip")
        .on_click(move |_, window, cx| {
            let _ = view_click.update(cx, |v, cx| v.open_thread_panel(thread_id, window, cx));
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(Icon::new(AppIcon::Chats).size(px(14.)).text_color(theme.brand))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(chip.name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.brand)
                        .child(count_label),
                )
                .child(Icon::new(AppIcon::CaretRight).size(px(12.)).text_color(theme.muted_foreground)),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(13.))
                .text_color(theme.muted_foreground)
                .child(chip.preview.clone()),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use chrono::{DateTime, FixedOffset};
    use fluxer_client_core::Dispatch;
    use fluxer_client_core::state::{ClientState, LoadMode, Message};
    use gpui_kit::base::TextSelection;
    use gpui_kit::{
        Context, Modifiers, MouseButton, Pixels, Point, Render, TestAppContext, VisualTestContext,
        Window, point,
    };
    use serde_json::json;

    use super::*;

    #[test]
    fn narrow_file_size_matches_the_official_unit_format() {
        assert_eq!(narrow_file_size(0), "0B");
        assert_eq!(narrow_file_size(512), "512B");
        assert_eq!(narrow_file_size(12_698), "12.4KB");
        assert_eq!(narrow_file_size(30 * 1024 * 1024), "30MB");
        assert_eq!(narrow_file_size(1024 * 1024 - 1), "1MB");
    }
    use crate::view_model::message_pane_at;

    #[test]
    fn file_context_menu_uses_media_type() {
        assert_eq!(file_menu_kind(Some("audio/ogg")), MediaMenuKind::Audio);
        assert_eq!(file_menu_kind(Some("video/mp4")), MediaMenuKind::Video);
        assert_eq!(file_menu_kind(Some("application/pdf")), MediaMenuKind::File);
        assert_eq!(file_menu_kind(None), MediaMenuKind::File);
    }

    #[test]
    fn text_attachment_preview_limits_lines_and_ignores_control_bytes() {
        assert_eq!(preview_text(b"one\r\ntw\x00o"), "one\ntwo");
        assert_eq!(preview_text("x".repeat(301).as_bytes()), format!("{}…", "x".repeat(300)));
        assert!(preview_text("x\n".repeat(101).as_bytes()).ends_with("\n…"));
    }

    #[test]
    fn code_block_uses_official_code_block_tokens() {
        use crate::theme::ThemeKind;
        let rgb = |c: Hsla| {
            let c = c.to_rgb();
            ((c.r * 255.).round() as u8, (c.g * 255.).round() as u8, (c.b * 255.).round() as u8)
        };
        // Official 1124 dark: rich code block background rgb(33,31,38), 1px border.
        let dark = Theme::preview(ThemeKind::Dark);
        let style = markdown_style(&dark);
        assert_eq!(rgb(style.code_background), (0x21, 0x1F, 0x26));
        assert_ne!(rgb(style.code_background), rgb(dark.background));
        assert_eq!(style.code_border, dark.code_block_border);
        assert_eq!(rgb(style.inline_code_background), (0x24, 0x21, 0x29));
        assert_eq!(rgb(style.code_foreground), (0xE8, 0xE2, 0xE8));
        assert_eq!(
            style.code_highlight.style("string").and_then(|style| style.color).map(rgb),
            Some((0xA5, 0xD6, 0xFF))
        );
        let light = Theme::preview(ThemeKind::Light);
        let style = markdown_style(&light);
        assert_eq!(rgb(style.code_background), (0xF9, 0xF9, 0xFA));
        assert_eq!(rgb(style.inline_code_background), (0xDB, 0xDB, 0xDF));
        assert_eq!(
            style.code_highlight.style("string").and_then(|style| style.color).map(rgb),
            Some((0x0A, 0x30, 0x69))
        );
    }

    const CONTENT: &str = "hey <@200> in <#11>\n||secret|| end\n```rs\nfn main() {}\n```";

    /// One spoiler state per message with spoilers, forgotten past the cap.
    #[gpui_kit::test]
    fn spoiler_states_are_capped(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let first = spoiler_state(Snowflake(1), cx);
            assert_eq!(spoiler_state(Snowflake(1), cx), first, "reused while kept");
            for id in 2..=MAX_SPOILER_STATES as u64 {
                spoiler_state(Snowflake(id), cx);
            }
            assert_eq!(cx.global::<SpoilerStates>().0.len(), MAX_SPOILER_STATES);
            spoiler_state(Snowflake(10_000), cx);
            assert_eq!(cx.global::<SpoilerStates>().0.len(), 1);
        });
    }

    /// The fixture message as a real row (the view model parses its body).
    fn fixture_row() -> MessageRow {
        let mut state = ClientState::new();
        state.apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "s",
                "user": { "id": "100", "username": "me" },
                "guilds": [{
                    "id": "1",
                    "properties": { "name": "G", "owner_id": "100" },
                    "roles": [{ "id": "1", "name": "@everyone", "permissions": "0" }],
                    "channels": [{ "id": "11", "type": 0, "name": "general", "position": 0 }],
                    "members": [{ "user": { "id": "200", "username": "alice" }, "nick": "Ali", "roles": [] }]
                }],
                "private_channels": [],
                "read_states": []
            }),
        });
        let message: Message = serde_json::from_value(json!({
            "id": "1001", "channel_id": "11", "content": CONTENT, "timestamp": "2026-11-18T10:00:00+00:00",
            "author": { "id": "200", "username": "alice" }
        }))
        .expect("message");
        state.messages.load(Snowflake(11), vec![message], LoadMode::Replace);
        let utc = FixedOffset::east_opt(0).expect("offset");
        let now = DateTime::parse_from_rfc3339("2026-11-18T12:00:00+00:00").expect("now").with_timezone(&utc);
        let mut rows = message_pane_at(&state, Snowflake(11), None, None, &now).rows;
        assert_eq!(rows.len(), 1);
        rows.remove(0)
    }

    struct Host {
        row: MessageRow,
    }

    impl Render for Host {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let theme = Theme::current(cx);
            let view = WeakEntity::new_invalid();
            div().w(px(700.)).flex().flex_col().child(render(&self.row, &theme, &view, RowBar::None, 1., cx))
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| {
            let _ = window.draw(cx);
        });
    }

    /// Topmost and bottommost points (at `x`) with selectable text.
    fn selectable_rows(cx: &mut VisualTestContext, x: Pixels) -> (Pixels, Pixels) {
        let (mut first, mut last) = (None, None);
        let mut y = px(1.);
        while y < px(400.) {
            let p = point(x, y);
            cx.simulate_mouse_move(p, None, Modifiers::default());
            draw(cx);
            if cx.update(|window, cx| TextSelection::is_selectable_at(p, window, cx)) {
                first.get_or_insert(y);
                last = Some(y);
            }
            y += px(2.);
        }
        (first.expect("selectable text"), last.expect("selectable text"))
    }

    fn drag(cx: &mut VisualTestContext, from: Point<Pixels>, to: Point<Pixels>) -> String {
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        draw(cx);
        for i in 1..=8 {
            let t = i as f32 / 8.;
            let p = point(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
            cx.simulate_mouse_move(p, Some(MouseButton::Left), Modifiers::default());
            draw(cx);
        }
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        draw(cx);
        cx.update(|window, cx| TextSelection::selected_text(window, cx))
    }

    /// Mention, spoiler and code block through the real row: the text is
    /// selectable as plain text, and a revealed spoiler stays revealed in
    /// the app-wide state the next row element for the message reads.
    #[gpui_kit::test]
    fn row_renders_mentions_spoilers_and_code(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let row = fixture_row();
        let document = row.document.clone().expect("parsed body");
        assert_eq!(document.spoiler_count, 1);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let host = cx.new(|_| Host { row });
            gpui_kit::base::Root::new(host, window, cx)
        });
        cx.run_until_parked();
        draw(cx);

        // Row padding 16 + avatar gutter.
        let gutter = cx.update(|_, cx| Theme::current(cx).sizes.gutter);
        let x = px(16. + gutter + 3.);
        let (top, _) = selectable_rows(cx, x);
        // The code block's text is indented by its padding.
        let (_, bottom) = selectable_rows(cx, x + px(30.));
        let selected = drag(cx, point(x - px(2.), top), point(px(690.), bottom));
        let mut rest = selected.as_str();
        for piece in ["hey @Ali in general", "secret end", "fn main() {}"] {
            let at = rest.find(piece).unwrap_or_else(|| panic!("{piece:?} not in order in {selected:?}"));
            rest = &rest[at + piece.len()..];
        }
        for markup in ["<@200>", "||", "```", "fluxer-md"] {
            assert!(!selected.contains(markup), "{markup:?} leaked into {selected:?}");
        }

        let state = cx.update(|_, cx| spoiler_state(Snowflake(1001), cx));
        assert!(!state.read_with(cx, |s, _| s.is_revealed(0)));
        state.update(cx, |s, cx| {
            s.reveal(0);
            cx.notify();
        });
        let again = cx.update(|_, cx| spoiler_state(Snowflake(1001), cx));
        assert_eq!(again, state, "one state entity per message");
        assert!(again.read_with(cx, |s, _| s.is_revealed(0)));
    }

    #[gpui_kit::test]
    fn image_attachment_covers_and_file_cards_render_and_reveal(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut row = fixture_row();
        row.id = Snowflake(4242);
        row.images = vec![
            crate::view_model::ImagePreview {
                id: None,
                url: "https://cdn/s.png".into(),
                proxy_url: None,
                animated: false,
                width: 240.,
                height: 160.,
            },
            crate::view_model::ImagePreview {
                id: None,
                url: "https://cdn/n.png".into(),
                proxy_url: None,
                animated: false,
                width: 240.,
                height: 160.,
            },
        ];
        row.image_covers = vec![
            crate::view_model::ImageCover { spoiler: true, nsfw: false },
            crate::view_model::ImageCover { spoiler: false, nsfw: true },
        ];
        row.file_attachments = vec![crate::view_model::FileAttachmentRow {
            id: "99".to_owned(),
            filename: "archive.zip".to_owned(),
            size_label: "12.4 KB".to_owned(),
            size_bytes: 12_698,
            content_type: Some("application/zip".to_owned()),
            url: "https://cdn/archive.zip".to_owned(),
            proxy_url: None,
            width: None,
            height: None,
            duration: None,
            spoiler: false,
            expiry: None,
        }];
        let (_, cx) = cx.add_window_view(|window, cx| {
            let host = cx.new(|_| Host { row });
            gpui_kit::base::Root::new(host, window, cx)
        });
        draw(cx);
        let spoiler_cover = cx.debug_bounds("attachment-cover-4242-0").expect("spoiler cover");
        let nsfw_cover = cx.debug_bounds("attachment-cover-4242-1").expect("nsfw cover");
        assert!(cx.debug_bounds("attachment-open-4242-0").is_none());
        assert!(cx.debug_bounds("attachment-open-4242-1").is_none());
        assert!(cx.debug_bounds("file-attachment-4242-0").is_some());

        cx.simulate_click(spoiler_cover.center(), Modifiers::default());
        cx.simulate_click(nsfw_cover.center(), Modifiers::default());
        cx.update(|window, _| window.refresh());
        draw(cx);
        assert!(cx.debug_bounds("attachment-cover-4242-0").is_none());
        assert!(cx.debug_bounds("attachment-cover-4242-1").is_none());
        assert!(cx.debug_bounds("attachment-open-4242-0").is_some());
        assert!(cx.debug_bounds("attachment-open-4242-1").is_some());
    }

    #[gpui_kit::test]
    fn multiple_images_lay_out_horizontally_and_animated_shows_gif_badge(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut row = fixture_row();
        row.id = Snowflake(4243);
        row.images = vec![
            crate::view_model::ImagePreview {
                id: None,
                url: "https://cdn/a.gif".into(),
                proxy_url: None,
                animated: true,
                width: 120.,
                height: 100.,
            },
            crate::view_model::ImagePreview {
                id: None,
                url: "https://cdn/b.png".into(),
                proxy_url: None,
                animated: false,
                width: 120.,
                height: 100.,
            },
        ];
        row.image_covers = vec![Default::default(), Default::default()];
        let (_, cx) = cx.add_window_view(|window, cx| {
            let host = cx.new(|_| Host { row });
            gpui_kit::base::Root::new(host, window, cx)
        });
        draw(cx);
        let first = cx.debug_bounds("attachment-open-4243-0").expect("first image");
        let second = cx.debug_bounds("attachment-open-4243-1").expect("second image");
        assert!(second.origin.x > first.origin.x, "images should lay out horizontally");
        assert_eq!(second.origin.y, first.origin.y, "images in first row share y");
        assert!(cx.debug_bounds("attachment-gif-badge-4243-0").is_some(), "animated image shows GIF badge");
        assert!(cx.debug_bounds("attachment-gif-badge-4243-1").is_none(), "static image has no GIF badge");
    }

    #[gpui_kit::test]
    fn failed_footer_renders_retry_control_in_accessories_container(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut row = fixture_row();
        row.id = Snowflake(4244);
        row.state = MessageState::Failed;
        row.actions.can_retry = true;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let host = cx.new(|_| Host { row });
            gpui_kit::base::Root::new(host, window, cx)
        });
        draw(cx);
        let retry = cx.debug_bounds("retry-msg-4244").expect("failed footer retry button");
        let gutter = cx.update(|_, cx| Theme::current(cx).sizes.gutter);
        assert!(
            retry.origin.x >= px(16. + gutter),
            "failed footer aligns inside content column (x={:?}, expected >= {})",
            retry.origin.x,
            16. + gutter
        );
    }

    #[gpui_kit::test]
    fn compact_mode_renders_inline_layout_without_cozy_gutter(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            let mut display = fluxer_client_theme::DisplayPrefs::default();
            display.compact = true;
            cx.set_global(fluxer_client_theme::DisplayGlobal(display));
        });
        let mut row = fixture_row();
        row.id = Snowflake(4245);
        row.short_time = "10:00".into();
        let (_, cx) = cx.add_window_view(|window, cx| {
            let host = cx.new(|_| Host { row });
            gpui_kit::base::Root::new(host, window, cx)
        });
        draw(cx);
        // Compact mode has no cozy avatar gutter; body text is selectable right after compact timestamp + author.
        let (top, _) = selectable_rows(cx, px(160.));
        assert!(top < px(40.), "compact body stays on first line (top={top:?})");
    }
}
