//! Server settings Overview page (`Overlay::GuildOverview`, `guild_overview_tab/`).

use std::sync::Arc;
use std::time::Duration;

use fluxer_client_core::rest::{
    GuildMemberSearchHit, GuildPatch, MAX_GUILD_NAME_UTF16, SUPPRESS_JOIN_NOTIFICATIONS_FLAG,
};
use fluxer_client_core::state::{ChannelKind, Guild, Snowflake};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Selectable as _, Sizable as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, Image, MouseButton, ObjectFit, PathPromptOptions,
    SharedString, Subscription, Task, Window, div, img, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::image_crop::CropTarget;
use crate::ui::l10n;
use crate::ui::overlay::{self, Overlay};

const AFK_TIMEOUT_PRESETS: &[(u32, &str)] = &[
    (60, "1 minute"),
    (300, "5 minutes"),
    (900, "15 minutes"),
    (1800, "30 minutes"),
    (3600, "1 hour"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvitePreviewKind {
    Page,
    Modal,
}

pub struct OwnerTransferConfirm {
    #[allow(dead_code)]
    pub user_id: String,
    pub display_name: String,
    pub username: String,
    pub remaining_secs: u8,
    pub _timer: Task<()>,
}

pub struct GuildOverviewModal {
    pub guild_id: Snowflake,
    pub name_input: Entity<InputState>,
    /// `None` = unchanged, `Some(Some(data_url))` = new icon, `Some(None)` = remove icon.
    pub pending_icon: Option<Option<String>>,
    pub icon_preview: Option<Arc<Image>>,
    /// Same draft semantics as `pending_icon` for the community banner (`BANNER` feature, scenario 44).
    pub pending_banner: Option<Option<String>>,
    pub banner_preview: Option<Arc<Image>>,
    /// Invite background (`splash`, `INVITE_SPLASH` feature).
    pub pending_splash: Option<Option<String>>,
    pub splash_preview: Option<Arc<Image>>,
    /// Chat embed background (`embed_splash`, `INVITE_SPLASH` feature).
    pub pending_embed_splash: Option<Option<String>>,
    pub embed_splash_preview: Option<Arc<Image>>,
    /// Invite splash card alignment draft (`GuildSplashCardAlignment`: CENTER = 0, LEFT = 1, RIGHT = 2).
    pub splash_card_alignment: u8,
    /// Active invite preview overlay (`InvitePagePreviewModal` / `InviteAcceptModalPreview`).
    pub invite_preview: Option<InvitePreviewKind>,
    pub detached_banner: bool,
    pub system_channel_id: Option<Snowflake>,
    pub suppress_join_notifications: bool,
    pub afk_channel_id: Option<Snowflake>,
    pub afk_timeout: u32,
    pub default_message_notifications: u8,
    pub verification_level: u8,
    pub explicit_content_filter: u8,
    pub flexible_channel_names: bool,
    pub hide_owner_crown: bool,
    pub advanced_open: bool,
    pub saving_seq: Option<u64>,
    pub saved_notice: bool,
    pub error: Option<String>,
    // Owner transfer section (T3: confirmation modal only, no submit call yet)
    pub owner_search_input: Entity<InputState>,
    pub owner_search_seq: u64,
    pub owner_search_loading: bool,
    pub owner_candidates: Vec<GuildMemberSearchHit>,
    pub selected_new_owner: Option<(String, String, String)>,
    pub transfer_confirm: Option<OwnerTransferConfirm>,
    pub _owner_debounce: Option<Task<()>>,
    pub _subscriptions: Vec<Subscription>,
}

impl GuildOverviewModal {
    /// Drops the pending banner/splash/embed-splash drafts (after save or reset).
    pub fn clear_wide_asset_drafts(&mut self) {
        self.pending_banner = None;
        self.banner_preview = None;
        self.pending_splash = None;
        self.splash_preview = None;
        self.pending_embed_splash = None;
        self.embed_splash_preview = None;
    }

    /// Builds a dirty-only [`GuildPatch`] comparing draft values against `guild`.
    pub fn build_patch(&self, guild: &Guild, cx: &App) -> Option<GuildPatch> {
        let mut patch = GuildPatch::default();
        let name = self.name_input.read(cx).value().trim().to_owned();
        if name != guild.name {
            patch.name = Some(name);
        }
        if let Some(icon) = &self.pending_icon {
            patch.icon = Some(icon.clone());
        }
        if let Some(banner) = &self.pending_banner {
            patch.banner = Some(banner.clone());
        }
        if let Some(splash) = &self.pending_splash {
            patch.splash = Some(splash.clone());
        }
        if let Some(embed_splash) = &self.pending_embed_splash {
            patch.embed_splash = Some(embed_splash.clone());
        }
        if self.splash_card_alignment != guild.splash_card_alignment {
            patch.splash_card_alignment = Some(self.splash_card_alignment);
        }
        if self.system_channel_id != guild.system_channel_id {
            patch.system_channel_id = Some(self.system_channel_id.map(|id| id.to_string()));
        }
        let prev_suppress = (guild.system_channel_flags & SUPPRESS_JOIN_NOTIFICATIONS_FLAG) != 0;
        if self.suppress_join_notifications != prev_suppress {
            let mut flags = guild.system_channel_flags;
            if self.suppress_join_notifications {
                flags |= SUPPRESS_JOIN_NOTIFICATIONS_FLAG;
            } else {
                flags &= !SUPPRESS_JOIN_NOTIFICATIONS_FLAG;
            }
            patch.system_channel_flags = Some(flags);
        }
        if self.afk_channel_id != guild.afk_channel_id {
            patch.afk_channel_id = Some(self.afk_channel_id.map(|id| id.to_string()));
        }
        if self.afk_timeout != guild.afk_timeout {
            patch.afk_timeout = Some(self.afk_timeout);
        }
        let guild_notifs = u8::try_from(guild.default_message_notifications).unwrap_or(0).min(1);
        if self.default_message_notifications != guild_notifs {
            patch.default_message_notifications = Some(self.default_message_notifications);
        }
        if self.verification_level != guild.verification_level {
            patch.verification_level = Some(self.verification_level);
        }
        if self.explicit_content_filter != guild.explicit_content_filter {
            patch.explicit_content_filter = Some(self.explicit_content_filter);
        }
        if self.flexible_channel_names != guild.text_channel_flexible_names
            || self.hide_owner_crown != guild.hide_owner_crown
            || self.detached_banner != guild.detached_banner
        {
            let mut features = guild.toggleable_features();
            features.retain(|f| f != "TEXT_CHANNEL_FLEXIBLE_NAMES" && f != "HIDE_OWNER_CROWN" && f != "DETACHED_BANNER");
            if self.flexible_channel_names {
                features.push("TEXT_CHANNEL_FLEXIBLE_NAMES".to_owned());
            }
            if self.hide_owner_crown {
                features.push("HIDE_OWNER_CROWN".to_owned());
            }
            if self.detached_banner {
                features.push("DETACHED_BANNER".to_owned());
            }
            patch.features = Some(features);
        }
        let has_any = patch.name.is_some()
            || patch.icon.is_some()
            || patch.banner.is_some()
            || patch.splash.is_some()
            || patch.embed_splash.is_some()
            || patch.splash_card_alignment.is_some()
            || patch.system_channel_id.is_some()
            || patch.system_channel_flags.is_some()
            || patch.afk_channel_id.is_some()
            || patch.afk_timeout.is_some()
            || patch.default_message_notifications.is_some()
            || patch.verification_level.is_some()
            || patch.explicit_content_filter.is_some()
            || patch.features.is_some();
        has_any.then_some(patch)
    }
}

impl ClientView {
    pub(crate) fn open_guild_overview(&mut self, guild_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let (guild_snapshot, is_owner) = {
            let state = self.backend.state();
            if !state.can_manage_guild(guild_id) {
                return;
            }
            let Some(guild) = state.guilds.get(&guild_id).cloned() else { return };
            let owner = state.current_user_id().is_some_and(|me| guild.owner_id == Some(me));
            (guild, owner)
        };
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;

        let initial_name = guild_snapshot.name.clone();
        let name_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(l10n::tr("My Awesome Community"));
            input.set_value(initial_name, window, cx);
            input
        });
        let sub_name = cx.subscribe(&name_input, |this: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change)
                && let Overlay::GuildOverview(modal) = &mut this.overlay
            {
                modal.saved_notice = false;
                modal.error = None;
                cx.notify();
            }
        });

        let owner_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(l10n::tr("Search for a member to transfer ownership…"))
        });
        let sub_owner = cx.subscribe(&owner_search_input, |this: &mut Self, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.schedule_owner_transfer_search(cx);
            }
        });

        let owner_seq = self.next_invite_seq();
        let suppress = (guild_snapshot.system_channel_flags & SUPPRESS_JOIN_NOTIFICATIONS_FLAG) != 0;
        let default_notifs = u8::try_from(guild_snapshot.default_message_notifications).unwrap_or(0).min(1);

        self.overlay = Overlay::GuildOverview(GuildOverviewModal {
            guild_id,
            name_input,
            pending_icon: None,
            icon_preview: None,
            pending_banner: None,
            banner_preview: None,
            pending_splash: None,
            splash_preview: None,
            pending_embed_splash: None,
            embed_splash_preview: None,
            splash_card_alignment: guild_snapshot.splash_card_alignment,
            invite_preview: None,
            detached_banner: guild_snapshot.detached_banner,
            system_channel_id: guild_snapshot.system_channel_id,
            suppress_join_notifications: suppress,
            afk_channel_id: guild_snapshot.afk_channel_id,
            afk_timeout: guild_snapshot.afk_timeout,
            default_message_notifications: default_notifs,
            verification_level: guild_snapshot.verification_level,
            explicit_content_filter: guild_snapshot.explicit_content_filter,
            flexible_channel_names: guild_snapshot.text_channel_flexible_names,
            hide_owner_crown: guild_snapshot.hide_owner_crown,
            advanced_open: false,
            saving_seq: None,
            saved_notice: false,
            error: None,
            owner_search_input,
            owner_search_seq: owner_seq,
            owner_search_loading: is_owner,
            owner_candidates: Vec::new(),
            selected_new_owner: None,
            transfer_confirm: None,
            _owner_debounce: None,
            _subscriptions: vec![sub_name, sub_owner],
        });
        if is_owner {
            self.backend.search_owner_transfer_candidates(owner_seq, guild_id, String::new());
        }
        cx.notify();
    }

    pub(crate) fn pick_guild_overview_icon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_guild_overview_asset(CropTarget::CreateGuildIcon, window, cx);
    }

    /// Opens the file picker, then the crop modal for the given overview asset (icon, banner, splash, embed splash).
    pub(crate) fn pick_guild_overview_asset(&mut self, target: CropTarget, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Overlay::GuildOverview(_)) {
            return;
        }
        let prompt = match target {
            CropTarget::GuildBanner => "Upload banner",
            CropTarget::GuildSplash | CropTarget::GuildEmbedSplash => "Upload background",
            _ => "Upload icon",
        };
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(l10n::tr(prompt).into()),
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let paths = match picked.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => {
                    tracing::warn!(%err, "guild overview icon picker failed");
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |view, cx| {
                    if let Err(err) = view.open_image_crop_from_path(&path, target, window, cx)
                        && let Overlay::GuildOverview(modal) = &mut view.overlay
                    {
                        modal.error = Some(err);
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    /// Marks the banner/splash/embed-splash for removal on the next save.
    pub(crate) fn remove_guild_overview_asset(&mut self, target: CropTarget, cx: &mut Context<Self>) {
        let Overlay::GuildOverview(modal) = &mut self.overlay else { return };
        match target {
            CropTarget::GuildBanner => {
                modal.pending_banner = Some(None);
                modal.banner_preview = None;
            }
            CropTarget::GuildSplash => {
                modal.pending_splash = Some(None);
                modal.splash_preview = None;
            }
            CropTarget::GuildEmbedSplash => {
                modal.pending_embed_splash = Some(None);
                modal.embed_splash_preview = None;
            }
            _ => return,
        }
        modal.saved_notice = false;
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn remove_guild_overview_icon(&mut self, cx: &mut Context<Self>) {
        let Overlay::GuildOverview(modal) = &mut self.overlay else { return };
        modal.pending_icon = Some(None);
        modal.icon_preview = None;
        modal.saved_notice = false;
        modal.error = None;
        cx.notify();
    }

    pub(crate) fn reset_guild_overview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (guild_id, name_input) = {
            let Overlay::GuildOverview(modal) = &self.overlay else { return };
            (modal.guild_id, modal.name_input.clone())
        };
        let Some(guild) = self.backend.state().guilds.get(&guild_id).cloned() else { return };
        name_input.update(cx, |s, cx| s.set_value(guild.name.clone(), window, cx));
        if let Overlay::GuildOverview(modal) = &mut self.overlay {
            modal.pending_icon = None;
            modal.icon_preview = None;
            modal.clear_wide_asset_drafts();
            modal.splash_card_alignment = guild.splash_card_alignment;
            modal.detached_banner = guild.detached_banner;
            modal.system_channel_id = guild.system_channel_id;
            modal.suppress_join_notifications =
                (guild.system_channel_flags & SUPPRESS_JOIN_NOTIFICATIONS_FLAG) != 0;
            modal.afk_channel_id = guild.afk_channel_id;
            modal.afk_timeout = guild.afk_timeout;
            modal.default_message_notifications =
                u8::try_from(guild.default_message_notifications).unwrap_or(0).min(1);
            modal.verification_level = guild.verification_level;
            modal.explicit_content_filter = guild.explicit_content_filter;
            modal.flexible_channel_names = guild.text_channel_flexible_names;
            modal.hide_owner_crown = guild.hide_owner_crown;
            modal.error = None;
            modal.saved_notice = false;
        }
        cx.notify();
    }

    pub(crate) fn submit_guild_overview(&mut self, cx: &mut Context<Self>) {
        let next_seq = self.next_invite_seq();
        let (guild_id, patch) = {
            let Overlay::GuildOverview(modal) = &self.overlay else { return };
            if modal.saving_seq.is_some() {
                return;
            }
            let Some(guild) = self.backend.state().guilds.get(&modal.guild_id).cloned() else { return };
            let name = modal.name_input.read(cx).value().trim().to_owned();
            if name.is_empty() || name.encode_utf16().count() > MAX_GUILD_NAME_UTF16 {
                if let Overlay::GuildOverview(m) = &mut self.overlay {
                    m.error = Some(l10n::tr("Community name must be between 1 and 100 characters."));
                }
                cx.notify();
                return;
            }
            let Some(patch) = modal.build_patch(&guild, cx) else { return };
            (modal.guild_id, patch)
        };
        if let Overlay::GuildOverview(modal) = &mut self.overlay {
            modal.saving_seq = Some(next_seq);
            modal.saved_notice = false;
            modal.error = None;
        }
        self.backend.update_guild(next_seq, guild_id, patch);
        cx.notify();
    }

    fn schedule_owner_transfer_search(&mut self, cx: &mut Context<Self>) {
        let (guild_id, query) = {
            let Overlay::GuildOverview(modal) = &self.overlay else { return };
            (modal.guild_id, modal.owner_search_input.read(cx).value().to_string())
        };
        let next_seq = self.next_invite_seq();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let _ = this.update(cx, |view, cx| {
                if let Overlay::GuildOverview(modal) = &mut view.overlay
                    && modal.guild_id == guild_id
                {
                    modal.owner_search_seq = next_seq;
                    modal.owner_search_loading = true;
                    view.backend.search_owner_transfer_candidates(next_seq, guild_id, query.clone());
                    cx.notify();
                }
            });
        });
        if let Overlay::GuildOverview(modal) = &mut self.overlay {
            modal._owner_debounce = Some(task);
        }
    }

    /// Opens the T3 10-second countdown confirmation modal for ownership transfer.
    /// Actual `POST /guilds/{id}/transfer-ownership` is intentionally omitted until T3 approval.
    pub(crate) fn open_owner_transfer_confirm(&mut self, cx: &mut Context<Self>) {
        let (guild_id, user_id, display_name, username) = {
            let Overlay::GuildOverview(modal) = &self.overlay else { return };
            let Some((uid, display, uname)) = modal.selected_new_owner.clone() else { return };
            (modal.guild_id, uid, display, uname)
        };
        let timer = cx.spawn(async move |this, cx| {
            for next in (0..10u8).rev() {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        let Overlay::GuildOverview(modal) = &mut view.overlay else { return false };
                        if modal.guild_id != guild_id {
                            return false;
                        }
                        let Some(confirm) = &mut modal.transfer_confirm else { return false };
                        confirm.remaining_secs = next;
                        cx.notify();
                        next > 0
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        });
        if let Overlay::GuildOverview(modal) = &mut self.overlay {
            modal.transfer_confirm = Some(OwnerTransferConfirm {
                user_id,
                display_name,
                username,
                remaining_secs: 10,
                _timer: timer,
            });
        }
        cx.notify();
    }

    pub(crate) fn cancel_owner_transfer_confirm(&mut self, cx: &mut Context<Self>) {
        if let Overlay::GuildOverview(modal) = &mut self.overlay {
            modal.transfer_confirm = None;
        }
        cx.notify();
    }
}

/// Inactive "Overview" tab shown in sibling server-settings sidebars.
pub fn overview_tab(guild_id: Snowflake, theme: &Theme, cx: &mut Context<ClientView>) -> impl IntoElement {
    div()
        .id("guild-settings-tab-overview")
        .debug_selector(|| "guild-settings-tab-overview".to_owned())
        .px_2()
        .py(px(6.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(theme.muted_foreground)
        .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .on_click(cx.listener(move |this, _, window, cx| this.open_guild_overview(guild_id, window, cx)))
        .child(Icon::new(AppIcon::Gear).small())
        .child(div().text_sm().truncate().child(l10n::tr("Overview")))
}

fn section_card(title: String, theme: &Theme) -> gpui_kit::Div {
    div()
        .p_4()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .flex()
        .flex_col()
        .gap_3()
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(title))
}

/// One banner/splash upload field (`GuildBannerUploadField.tsx`): label, Upload + Remove buttons, 16:9 preview.
struct WideAssetField {
    target: CropTarget,
    upload_id: &'static str,
    remove_id: &'static str,
    label: &'static str,
    upload_label: &'static str,
    placeholder: &'static str,
    hint: Option<&'static str>,
    pending: Option<Option<String>>,
    preview: Option<Arc<Image>>,
    existing_url: Option<String>,
    has_existing: bool,
}

/// Official `GuildInviteSplashSettingsField.tsx`: left Preview column (`Invite page` / `Invite modal`)
/// paired with right `CardAlignmentControls` (Left / Center / Right; CENTER = 0, LEFT = 1, RIGHT = 2).
#[inline(never)]
fn invite_splash_settings_row(current: u8, saving: bool, theme: &Theme, cx: &mut Context<ClientView>) -> gpui_kit::Div {
    let preview_col = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .flx("guild.overview.invite-splash.preview-column")
        .child(
            div()
                .text_size(px(13.))
                .font_weight(FontWeight::BOLD)
                .text_color(theme.muted_foreground)
                .child(l10n::tr("Preview")),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    div()
                        .debug_selector(|| "guild-overview-preview-invite-page".to_owned())
                        .flx("guild.overview.invite-splash.preview-page-btn")
                        .child(
                            Button::new("guild-overview-preview-invite-page")
                                .secondary()
                                .small()
                                .disabled(saving)
                                .icon(AppIcon::Eye)
                                .label(l10n::tr("Invite page"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                                        m.invite_preview = Some(InvitePreviewKind::Page);
                                        cx.notify();
                                    }
                                })),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "guild-overview-preview-invite-modal".to_owned())
                        .flx("guild.overview.invite-splash.preview-modal-btn")
                        .child(
                            Button::new("guild-overview-preview-invite-modal")
                                .secondary()
                                .small()
                                .disabled(saving)
                                .icon(AppIcon::Eye)
                                .label(l10n::tr("Invite modal"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                                        m.invite_preview = Some(InvitePreviewKind::Modal);
                                        cx.notify();
                                    }
                                })),
                        ),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(l10n::tr("See how your invite looks to visitors.")),
        );
    let alignment_col = card_alignment_field(current, saving, theme, cx).w(px(360.)).flex_none();
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_start()
        .gap(px(20.))
        .flx("guild.overview.invite-splash.settings-row")
        .child(preview_col)
        .child(alignment_col)
}

#[inline(never)]
fn card_alignment_field(current: u8, saving: bool, theme: &Theme, cx: &mut Context<ClientView>) -> gpui_kit::Div {
    let options: [(&'static str, &'static str, u8); 3] = [
        ("guild-overview-card-alignment-left", "Left", 1),
        ("guild-overview-card-alignment-center", "Center", 0),
        ("guild-overview-card-alignment-right", "Right", 2),
    ];
    let mut row = div().flex().flex_row().gap_1();
    for (id, label, value) in options {
        row = row.child(
            div().debug_selector(move || id.to_owned()).child(
                Button::new(id)
                    .ghost()
                    .small()
                    .selected(current == value)
                    .disabled(saving)
                    .label(l10n::tr(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Overlay::GuildOverview(m) = &mut this.overlay {
                            m.splash_card_alignment = value;
                            m.saved_notice = false;
                            cx.notify();
                        }
                    })),
            ),
        );
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(l10n::tr("Card alignment")),
        )
        .child(row)
        .child(div().text_xs().text_color(theme.muted_foreground).child(l10n::tr("Only applies on wide screens.")))
}

fn wide_asset_field(f: WideAssetField, saving: bool, theme: &Theme, cx: &mut Context<ClientView>) -> gpui_kit::Div {
    let has_effective = match &f.pending {
        Some(Some(_)) => true,
        Some(None) => false,
        None => f.has_existing,
    };
    let target = f.target;
    let upload_id = f.upload_id;
    let remove_id = f.remove_id;
    let preview_body = if let Some(preview) = f.preview.clone() {
        img(preview).w_full().h_full().object_fit(gpui_kit::ObjectFit::Contain).into_any_element()
    } else if let (None, Some(url)) = (&f.pending, f.existing_url.clone()) {
        img(url).w_full().h_full().object_fit(gpui_kit::ObjectFit::Contain).into_any_element()
    } else {
        div().text_xs().text_color(theme.muted_foreground).child(l10n::tr(f.placeholder)).into_any_element()
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(l10n::tr(f.label)),
        )
        .when_some(f.hint, |d, hint| d.child(div().text_xs().text_color(theme.muted_foreground).child(l10n::tr(hint))))
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    div().debug_selector(move || upload_id.to_owned()).child(
                        Button::new(upload_id)
                            .primary()
                            .small()
                            .disabled(saving)
                            .label(l10n::tr(f.upload_label))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pick_guild_overview_asset(target, window, cx);
                            })),
                    ),
                )
                .when(has_effective, |d| {
                    d.child(
                        div().debug_selector(move || remove_id.to_owned()).child(
                            Button::new(remove_id)
                                .ghost()
                                .small()
                                .disabled(saving)
                                .label(l10n::tr("Remove"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.remove_guild_overview_asset(target, cx);
                                })),
                        ),
                    )
                }),
        )
        .child(
            div()
                .w(px(288.))
                .h(px(162.))
                .rounded(px(8.))
                .overflow_hidden()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .flex()
                .items_center()
                .justify_center()
                .child(preview_body),
        )
}

pub fn render(
    view: &ClientView,
    modal: &GuildOverviewModal,
    theme: &Theme,
    viewport_width: gpui_kit::Pixels,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let state = view.backend.state();
    let guild_id = modal.guild_id;
    let Some(guild) = state.guilds.get(&guild_id).cloned() else {
        drop(state);
        return div().into_any_element();
    };
    let is_owner = state.current_user_id().is_some_and(|me| guild.owner_id == Some(me));
    let can_roles = state.can_manage_guild_roles(guild_id);
    let can_members = crate::ui::guild_members_modal::can_search_members(&state, guild_id);
    let can_bans = state.can_ban_members(guild_id);

    let mut text_channels: Vec<(i32, Snowflake, String)> = state
        .channels
        .values()
        .filter(|c| {
            c.guild_id == Some(guild_id)
                && matches!(c.kind, ChannelKind::GuildText | ChannelKind::GuildAnnouncement)
        })
        .map(|c| (c.position, c.id, crate::view_model::channel_name(c)))
        .collect();
    text_channels.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));

    let mut voice_channels: Vec<(i32, Snowflake, String)> = state
        .channels
        .values()
        .filter(|c| c.guild_id == Some(guild_id) && matches!(c.kind, ChannelKind::GuildVoice))
        .map(|c| (c.position, c.id, crate::view_model::channel_name(c)))
        .collect();
    voice_channels.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    drop(state);

    let dirty = modal.build_patch(&guild, cx).is_some();
    let saving = modal.saving_seq.is_some();
    let forced_mentions_only = guild.large_feature || guild.member_count.is_some_and(|n| n > 250);

    let sidebar = div()
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(
            div()
                .flex_1()
                .min_h_0()
                .px_3()
                .py_3()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .id("guild-settings-tab-overview")
                        .debug_selector(|| "guild-settings-tab-overview".to_owned())
                        .px_2()
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(theme.accent)
                        .text_color(theme.foreground)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(AppIcon::Gear).small())
                        .child(div().text_sm().truncate().child(l10n::tr("Overview"))),
                )
                .when(can_roles, |d| {
                    d.child(
                        div()
                            .id("guild-settings-tab-roles")
                            .debug_selector(|| "guild-settings-tab-roles".to_owned())
                            .px_2()
                            .py(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_access(crate::ui::access::Scope::Guild(guild_id), window, cx);
                            }))
                            .child(Icon::new(AppIcon::SlidersHorizontal).small())
                            .child(div().text_sm().truncate().child(l10n::tr("Roles"))),
                    )
                })
                .child(crate::ui::guild_invites_tab::invites_tab(guild_id, theme, cx))
                .when(can_members, |d| d.child(crate::ui::guild_members_modal::members_tab(theme, cx)))
                .when(can_bans, |d| {
                    d.child(
                        div()
                            .id("guild-settings-tab-bans")
                            .debug_selector(|| "guild-settings-tab-bans".to_owned())
                            .px_2()
                            .py(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_color(theme.muted_foreground)
                            .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .on_click(cx.listener(|this, _, window, cx| this.open_guild_bans(window, cx)))
                            .child(Icon::new(AppIcon::Prohibit).small())
                            .child(div().text_sm().truncate().child(l10n::tr("Bans"))),
                    )
                }),
        )
        .child(
            div().flex_none().px_3().py_3().border_t_1().border_color(theme.border).child(
                Button::new("guild-overview-close")
                    .ghost()
                    .small()
                    .w_full()
                    .label(l10n::tr("Close"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
            ),
        );

    // Branding section: icon + name (scenarios 42, 43)
    let has_effective_icon = match &modal.pending_icon {
        Some(Some(_)) => true,
        Some(None) => false,
        None => guild.icon.is_some(),
    };
    let existing_icon_url = if modal.pending_icon.is_none() {
        view.backend
            .media()
            .and_then(|media| crate::view_model::guild_icon_url(media, guild_id, guild.icon.as_deref()))
    } else {
        None
    };
    let initials: String = guild
        .name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect();
    let preview_icon_url = existing_icon_url.clone();
    let preview_initials = initials.clone();
    let icon_box = div()
        .w(px(80.))
        .h(px(80.))
        .rounded_full()
        .overflow_hidden()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background)
        .flex()
        .items_center()
        .justify_center()
        .child(if let Some(preview) = modal.icon_preview.clone() {
            img(preview).w(px(80.)).h(px(80.)).into_any_element()
        } else if let Some(url) = existing_icon_url {
            img(url).w(px(80.)).h(px(80.)).into_any_element()
        } else {
            div().text_lg().font_weight(FontWeight::BOLD).text_color(theme.muted_foreground).child(initials).into_any_element()
        });

    let (banner_url, splash_url, embed_splash_url) = match view.backend.media() {
        Some(media) => (
            crate::view_model::guild_banner_url(media, guild_id, guild.banner.as_deref()),
            crate::view_model::guild_splash_url(media, guild_id, guild.splash.as_deref()),
            crate::view_model::guild_embed_splash_url(media, guild_id, guild.embed_splash.as_deref()),
        ),
        None => (None, None, None),
    };
    let banner_field = guild.has_banner_feature.then(|| {
        wide_asset_field(
            WideAssetField {
                target: CropTarget::GuildBanner,
                upload_id: "guild-overview-upload-banner",
                remove_id: "guild-overview-remove-banner",
                label: "Banner",
                upload_label: "Upload banner",
                placeholder: "No community banner",
                hint: None,
                pending: modal.pending_banner.clone(),
                preview: modal.banner_preview.clone(),
                existing_url: banner_url,
                has_existing: guild.banner.is_some(),
            },
            saving,
            theme,
            cx,
        )
    });
    let preview_splash_url = if modal.pending_splash.is_none() { splash_url.clone() } else { None };
    let splash_fields = guild.has_invite_splash_feature.then(|| {
        let splash = wide_asset_field(
            WideAssetField {
                target: CropTarget::GuildSplash,
                upload_id: "guild-overview-upload-splash",
                remove_id: "guild-overview-remove-splash",
                label: "Invite background",
                upload_label: "Upload background",
                placeholder: "No invite background",
                hint: None,
                pending: modal.pending_splash.clone(),
                preview: modal.splash_preview.clone(),
                existing_url: splash_url,
                has_existing: guild.splash.is_some(),
            },
            saving,
            theme,
            cx,
        );
        let embed = wide_asset_field(
            WideAssetField {
                target: CropTarget::GuildEmbedSplash,
                upload_id: "guild-overview-upload-embed-splash",
                remove_id: "guild-overview-remove-embed-splash",
                label: "Chat embed background",
                upload_label: "Upload background",
                placeholder: "No chat embed background",
                hint: Some("Shown in invite embeds in chat."),
                pending: modal.pending_embed_splash.clone(),
                preview: modal.embed_splash_preview.clone(),
                existing_url: embed_splash_url,
                has_existing: guild.embed_splash.is_some(),
            },
            saving,
            theme,
            cx,
        );
        let alignment = invite_splash_settings_row(modal.splash_card_alignment, saving, theme, cx);
        (splash, embed, alignment)
    });
    let detached_banner_row = guild.has_banner_feature.then(|| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(l10n::tr("Detached banner")))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr("Shows the banner in its own section below the community header.")),
                    ),
            )
            .child(
                div().debug_selector(|| "guild-overview-detached-banner".to_owned()).child(
                    Switch::new("guild-overview-detached-banner")
                        .checked(modal.detached_banner)
                        .disabled(saving)
                        .on_change(cx.listener(|this, checked: &bool, _, cx| {
                            if let Overlay::GuildOverview(m) = &mut this.overlay {
                                m.detached_banner = *checked;
                                m.saved_notice = false;
                                cx.notify();
                            }
                        })),
                ),
            )
    });

    let branding_section = section_card(l10n::tr("Community Profile"), theme)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_4()
                .child(icon_box)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1p5()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Recommended size: 512×512 (min 256×256).")),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .child(
                                    div().debug_selector(|| "guild-overview-upload-icon".to_owned()).child(
                                        Button::new("guild-overview-upload-icon")
                                            .primary()
                                            .small()
                                            .disabled(saving)
                                            .label(l10n::tr("Upload icon"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.pick_guild_overview_icon(window, cx);
                                            })),
                                    ),
                                )
                                .when(has_effective_icon, |d| {
                                    d.child(
                                        div().debug_selector(|| "guild-overview-remove-icon".to_owned()).child(
                                            Button::new("guild-overview-remove-icon")
                                                .ghost()
                                                .small()
                                                .disabled(saving)
                                                .label(l10n::tr("Remove"))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.remove_guild_overview_icon(cx);
                                                })),
                                        ),
                                    )
                                }),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr("Community name")),
                )
                .child(
                    div()
                        .debug_selector(|| "guild-overview-name-input".to_owned())
                        .child(Input::new(&modal.name_input).small()),
                ),
        )
        .when_some(detached_banner_row, |d, row| d.child(row))
        .when_some(banner_field, |d, field| d.child(field))
        .when_some(splash_fields, |d, (splash, embed, alignment)| d.child(splash).child(embed).child(alignment));

    // System channel + join notification suppression (scenario 45)
    let mut sys_row = div().flex().flex_row().flex_wrap().gap_1().child(
        div().debug_selector(|| "guild-overview-sys-none".to_owned()).child(
            Button::new("guild-overview-sys-none")
                .ghost()
                .small()
                .selected(modal.system_channel_id.is_none())
                .disabled(saving)
                .label(l10n::tr("No system channel"))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                        m.system_channel_id = None;
                        m.saved_notice = false;
                        cx.notify();
                    }
                })),
        ),
    );
    for (_, cid, cname) in &text_channels {
        let cid = *cid;
        let selected = modal.system_channel_id == Some(cid);
        sys_row = sys_row.child(
            Button::new(("guild-overview-sys", cid.0))
                .ghost()
                .small()
                .selected(selected)
                .disabled(saving)
                .label(format!("#{cname}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                        m.system_channel_id = Some(cid);
                        m.saved_notice = false;
                        cx.notify();
                    }
                })),
        );
    }

    let system_section = section_card(l10n::tr("System Messages"), theme)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr("System channel")),
                )
                .child(sys_row),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(l10n::tr("Hide join messages")))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Suppress member join notifications in the system channel.")),
                        ),
                )
                .child(
                    div().debug_selector(|| "guild-overview-suppress-join".to_owned()).child(
                        Switch::new("guild-overview-suppress-join")
                            .checked(modal.suppress_join_notifications)
                            .disabled(saving)
                            .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                if let Overlay::GuildOverview(m) = &mut this.overlay {
                                    m.suppress_join_notifications = *checked;
                                    m.saved_notice = false;
                                    cx.notify();
                                }
                            })),
                    ),
                ),
        );

    // AFK channel + timeout (scenario 46)
    let mut afk_row = div().flex().flex_row().flex_wrap().gap_1().child(
        div().debug_selector(|| "guild-overview-afk-none".to_owned()).child(
            Button::new("guild-overview-afk-none")
                .ghost()
                .small()
                .selected(modal.afk_channel_id.is_none())
                .disabled(saving)
                .label(l10n::tr("No AFK channel"))
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                        m.afk_channel_id = None;
                        m.saved_notice = false;
                        cx.notify();
                    }
                })),
        ),
    );
    for (_, cid, cname) in &voice_channels {
        let cid = *cid;
        let selected = modal.afk_channel_id == Some(cid);
        afk_row = afk_row.child(
            Button::new(("guild-overview-afk", cid.0))
                .ghost()
                .small()
                .selected(selected)
                .disabled(saving)
                .label(cname.clone())
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                        m.afk_channel_id = Some(cid);
                        m.saved_notice = false;
                        cx.notify();
                    }
                })),
        );
    }

    let mut timeout_row = div().flex().flex_row().flex_wrap().gap_1();
    let has_preset = AFK_TIMEOUT_PRESETS.iter().any(|&(s, _)| s == modal.afk_timeout);
    if !has_preset {
        let custom_secs = modal.afk_timeout;
        timeout_row = timeout_row.child(
            Button::new(("guild-overview-timeout-custom", custom_secs as u64))
                .ghost()
                .small()
                .selected(true)
                .disabled(saving)
                .label(format!("{custom_secs} seconds")),
        );
    }
    for &(secs, label) in AFK_TIMEOUT_PRESETS {
        let selected = modal.afk_timeout == secs;
        timeout_row = timeout_row.child(
            Button::new(("guild-overview-timeout", secs as u64))
                .ghost()
                .small()
                .selected(selected)
                .disabled(saving)
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                        m.afk_timeout = secs;
                        m.saved_notice = false;
                        cx.notify();
                    }
                })),
        );
    }

    let afk_section = section_card(l10n::tr("Inactive Settings"), theme)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr("AFK channel")),
                )
                .child(afk_row),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr("AFK timeout")),
                )
                .child(timeout_row),
        );

    // Default notification level (scenario 47)
    let notif_section = section_card(l10n::tr("Default Notification Settings"), theme)
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    div().debug_selector(|| "guild-overview-notif-all".to_owned()).child(
                        Button::new("guild-overview-notif-all")
                            .ghost()
                            .small()
                            .selected(!forced_mentions_only && modal.default_message_notifications == 0)
                            .disabled(saving || forced_mentions_only)
                            .label(l10n::tr("All messages"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Overlay::GuildOverview(m) = &mut this.overlay {
                                    m.default_message_notifications = 0;
                                    m.saved_notice = false;
                                    cx.notify();
                                }
                            })),
                    ),
                )
                .child(
                    div().debug_selector(|| "guild-overview-notif-mentions".to_owned()).child(
                        Button::new("guild-overview-notif-mentions")
                            .ghost()
                            .small()
                            .selected(forced_mentions_only || modal.default_message_notifications == 1)
                            .disabled(saving)
                            .label(l10n::tr("Mentions only"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Overlay::GuildOverview(m) = &mut this.overlay {
                                    m.default_message_notifications = 1;
                                    m.saved_notice = false;
                                    cx.notify();
                                }
                            })),
                    ),
                ),
        )
        .when(forced_mentions_only, |d| {
            d.child(
                div()
                    .text_xs()
                    .text_color(theme.alert_warning)
                    .child(l10n::tr("Communities with more than 250 members are locked to Mentions only.")),
            )
        });

    let moderation_section = div()
        .p_4()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .flex()
        .flex_col()
        .gap_3()
        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(l10n::tr("Moderation")))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(theme.muted_foreground).child(l10n::tr("Verification level")))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_1()
                        .children([(0u8, "None"), (1, "Low"), (2, "Medium"), (3, "High"), (4, "Very High")].into_iter().map(
                            |(level, label)| {
                                Button::new(("guild-overview-verify", level as usize))
                                    .ghost()
                                    .small()
                                    .selected(modal.verification_level == level)
                                    .disabled(saving)
                                    .label(l10n::tr(label))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Overlay::GuildOverview(m) = &mut this.overlay {
                                            m.verification_level = level;
                                            m.saved_notice = false;
                                            cx.notify();
                                        }
                                    }))
                            },
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_xs().text_color(theme.muted_foreground).child(l10n::tr("Explicit content filter")))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_1()
                        .children([(0u8, "Disabled"), (1, "Members without roles"), (2, "All members")].into_iter().map(
                            |(level, label)| {
                                Button::new(("guild-overview-explicit", level as usize))
                                    .ghost()
                                    .small()
                                    .selected(modal.explicit_content_filter == level)
                                    .disabled(saving)
                                    .label(l10n::tr(label))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Overlay::GuildOverview(m) = &mut this.overlay {
                                            m.explicit_content_filter = level;
                                            m.saved_notice = false;
                                            cx.notify();
                                        }
                                    }))
                            },
                        )),
                ),
        );

    // Advanced collapsible group (scenario 48)
    let advanced_section = div()
        .p_4()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .id("guild-overview-advanced-toggle")
                .debug_selector(|| "guild-overview-advanced-toggle".to_owned())
                .cursor_pointer()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                        m.advanced_open = !m.advanced_open;
                        cx.notify();
                    }
                }))
                .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(l10n::tr("Advanced")))
                .child(
                    Icon::new(if modal.advanced_open {
                        AppIcon::CaretDown
                    } else {
                        AppIcon::CaretRight
                    })
                    .small()
                    .text_color(theme.muted_foreground),
                ),
        )
        .when(modal.advanced_open, |d| {
            d.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(l10n::tr("Allow flexible text channel names")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(l10n::tr("Allow uppercase letters and spaces in text channel names.")),
                            ),
                    )
                    .child(
                        div().debug_selector(|| "guild-overview-flexible-names".to_owned()).child(
                            Switch::new("guild-overview-flexible-names")
                                .checked(modal.flexible_channel_names)
                                .disabled(saving)
                                .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                                        m.flexible_channel_names = *checked;
                                        m.saved_notice = false;
                                        cx.notify();
                                    }
                                })),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(l10n::tr("Hide community owner crown")),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(l10n::tr("Hide the crown icon next to the community owner in the member list.")),
                            ),
                    )
                    .child(
                        div().debug_selector(|| "guild-overview-hide-crown".to_owned()).child(
                            Switch::new("guild-overview-hide-crown")
                                .checked(modal.hide_owner_crown)
                                .disabled(saving)
                                .on_change(cx.listener(|this, checked: &bool, _, cx| {
                                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                                        m.hide_owner_crown = *checked;
                                        m.saved_notice = false;
                                        cx.notify();
                                    }
                                })),
                        ),
                    ),
            )
        });

    // Owner transfer section (scenario 49, owner-only, T3 confirmation modal only)
    let owner_section = is_owner.then(|| {
        let mut candidate_list =
            div().id("guild-owner-candidates").flex().flex_col().gap_1().max_h(px(180.)).overflow_y_scroll();
        if modal.owner_search_loading && modal.owner_candidates.is_empty() {
            candidate_list = candidate_list
                .child(div().py_2().text_xs().text_color(theme.muted_foreground).child(l10n::tr("Loading…")));
        } else if modal.owner_candidates.is_empty() {
            candidate_list = candidate_list
                .child(div().py_2().text_xs().text_color(theme.muted_foreground).child(l10n::tr("No eligible members found")));
        } else {
            for (idx, hit) in modal.owner_candidates.iter().enumerate() {
                let uid = hit.user_id.clone();
                let display = hit.display_name().to_owned();
                let uname = hit.username.clone();
                let is_selected = modal
                    .selected_new_owner
                    .as_ref()
                    .is_some_and(|(selected_id, _, _)| selected_id == &uid);
                let sel = format!("guild-owner-candidate-{idx}");
                candidate_list = candidate_list.child(
                    div()
                        .id(("guild-owner-candidate", idx))
                        .debug_selector(move || sel.clone())
                        .px_2p5()
                        .py_1p5()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if is_selected { theme.accent } else { theme.border })
                        .bg(if is_selected { theme.muted } else { theme.background })
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.hover_bg))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Overlay::GuildOverview(m) = &mut this.overlay {
                                m.selected_new_owner = Some((uid.clone(), display.clone(), uname.clone()));
                                cx.notify();
                            }
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(hit.display_name().to_owned()))
                                .child(div().text_xs().text_color(theme.muted_foreground).child(format!("@{}", hit.username))),
                        ),
                );
            }
        }

        section_card(l10n::tr("Transfer Ownership"), theme)
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(l10n::tr("Transfer community ownership to another member. Bots and your own account are excluded.")),
            )
            .child(
                div()
                    .debug_selector(|| "guild-owner-search-input".to_owned())
                    .child(Input::new(&modal.owner_search_input).small()),
            )
            .child(candidate_list)
            .child(
                div().flex().flex_row().justify_end().child(
                    div().debug_selector(|| "guild-owner-transfer-btn".to_owned()).child(
                        Button::new("guild-owner-transfer-btn")
                            .danger()
                            .small()
                            .disabled(modal.selected_new_owner.is_none())
                            .label(l10n::tr("Transfer ownership"))
                            .on_click(cx.listener(|this, _, _, cx| this.open_owner_transfer_confirm(cx))),
                    ),
                ),
            )
    });

    // Save / reset footer bar
    let save_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .pt_1()
        .child(if let Some(err) = &modal.error {
            div().text_xs().text_color(theme.danger).child(err.clone()).into_any_element()
        } else if modal.saved_notice {
            div().text_xs().text_color(theme.foreground).child(l10n::tr("Saved changes.")).into_any_element()
        } else {
            div().into_any_element()
        })
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .when(dirty, |d| {
                    d.child(
                        div().debug_selector(|| "guild-overview-reset-btn".to_owned()).child(
                            Button::new("guild-overview-reset-btn")
                                .ghost()
                                .small()
                                .disabled(saving)
                                .label(l10n::tr("Reset"))
                                .on_click(cx.listener(|this, _, window, cx| this.reset_guild_overview(window, cx))),
                        ),
                    )
                })
                .child(
                    div().debug_selector(|| "guild-overview-save-btn".to_owned()).child(
                        Button::new("guild-overview-save-btn")
                            .primary()
                            .small()
                            .disabled(!dirty || saving)
                            .label(if saving { l10n::tr("Saving…") } else { l10n::tr("Save changes") })
                            .on_click(cx.listener(|this, _, _, cx| this.submit_guild_overview(cx))),
                    ),
                ),
        );

    let body = div()
        .id("guild-overview-modal")
        .debug_selector(|| "guild-overview-modal".to_owned())
        .relative()
        .flex()
        .flex_col()
        .gap_4()
        .child(branding_section)
        .child(system_section)
        .child(afk_section)
        .child(notif_section)
        .child(moderation_section)
        .child(advanced_section)
        .when_some(owner_section, |d, sec| d.child(sec))
        .child(save_bar)
        .when_some(modal.transfer_confirm.as_ref(), |d, confirm| {
            let confirm_label: SharedString = if confirm.remaining_secs > 0 {
                format!("{} ({}s)", l10n::tr("Transfer ownership"), confirm.remaining_secs).into()
            } else {
                l10n::tr("Transfer ownership").into()
            };
            d.child(
                div()
                    .id("guild-owner-transfer-confirm")
                    .debug_selector(|| "guild-owner-transfer-confirm".to_owned())
                    .p_4()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.danger)
                    .bg(theme.background)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(AppIcon::CrownFill).small().text_color(theme.alert_warning))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child(l10n::tr("Confirm ownership transfer")),
                            ),
                    )
                    .child(div().text_sm().text_color(theme.foreground).child(format!(
                        "Transfer ownership of {} to {} (@{})? You will lose owner privileges.",
                        guild.name, confirm.display_name, confirm.username
                    )))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr("This action requires sudo verification and cannot be undone.")),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .gap_2()
                            .child(
                                div().debug_selector(|| "guild-owner-confirm-cancel".to_owned()).child(
                                    Button::new("guild-owner-confirm-cancel")
                                        .ghost()
                                        .small()
                                        .label(l10n::tr("Cancel"))
                                        .on_click(cx.listener(|this, _, _, cx| this.cancel_owner_transfer_confirm(cx))),
                                ),
                            )
                            .child(
                                div().debug_selector(|| "guild-owner-confirm-ok".to_owned()).child(
                                    Button::new("guild-owner-confirm-ok")
                                        .danger()
                                        .small()
                                        .disabled(true)
                                        .label(confirm_label),
                                ),
                            ),
                    ),
            )
        });

    let preview_overlay = modal.invite_preview.map(|kind| {
        let draft_name = modal.name_input.read(cx).value().trim().to_owned();
        let display_name = if draft_name.is_empty() { guild.name.clone() } else { draft_name };
        render_invite_preview_overlay(
            kind,
            display_name,
            preview_initials,
            modal.icon_preview.clone(),
            preview_icon_url,
            modal.splash_preview.clone(),
            preview_splash_url,
            modal.splash_card_alignment,
            viewport_width,
            theme,
            cx,
        )
    });

    let view = cx.weak_entity();
    let settings = overlay::settings_modal(sidebar, l10n::tr("Overview").into(), body, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    });
    if let Some(preview) = preview_overlay {
        div().relative().size_full().child(settings).child(preview).into_any_element()
    } else {
        settings
    }
}

/// Official `AuthBottomLink variant="login"` inside the inert preview card: "Already have an account?" +
/// "Sign in" (`--text-tertiary` / `--text-link`, .875rem, margin-top 1rem). The card is `pointer-events: none`
/// with `a { opacity: .75 }`, so the link is a static label without a click handler.
#[inline(never)]
fn invite_preview_login_link(theme: &Theme) -> AnyElement {
    div()
        .mt(px(4.))
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .text_size(px(14.))
        .flx("guild.overview.invite-page-preview.login-link")
        .child(div().text_color(theme.text_tertiary).child(l10n::tr("Already have an account?")))
        .child(div().text_color(theme.text_link.opacity(0.75)).child(l10n::tr("Sign in")))
        .into_any_element()
}

pub(crate) const ALIGNMENT_MIN_WIDTH: f32 = 1600.;

pub(crate) fn alignment_controls_enabled(viewport_width: gpui_kit::Pixels) -> bool {
    viewport_width >= px(ALIGNMENT_MIN_WIDTH)
}

/// Official `CardAlignmentControls` at `bottom: 1.5rem; left: 50%` of the page preview (Left / Center / Right).
/// Shares `splash_card_alignment` with the settings field, so both update together.
/// Disabled below `ALIGNMENT_MIN_WIDTH` (1600px window width).
#[inline(never)]
fn invite_preview_alignment_controls(
    current: u8,
    viewport_width: gpui_kit::Pixels,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let enabled = alignment_controls_enabled(viewport_width);
    let options: [(&'static str, &'static str, u8); 3] = [
        ("invite-preview-card-alignment-left", "Left", 1),
        ("invite-preview-card-alignment-center", "Center", 0),
        ("invite-preview-card-alignment-right", "Right", 2),
    ];
    let mut row = div()
        .flex()
        .flex_row()
        .gap_1()
        .p_1()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .flx("guild.overview.invite-page-preview.alignment-controls")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
    for (id, label, value) in options {
        row = row.child(
            div().debug_selector(move || id.to_owned()).child(
                Button::new(id)
                    .ghost()
                    .small()
                    .selected(current == value)
                    .disabled(!enabled)
                    .label(l10n::tr(label))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Overlay::GuildOverview(m) = &mut this.overlay {
                            m.splash_card_alignment = value;
                            m.saved_notice = false;
                            cx.notify();
                        }
                    })),
            ),
        );
    }
    div().absolute().bottom(px(24.)).left_0().right_0().flex().justify_center().child(row).into_any_element()
}

/// Renders the `InvitePagePreviewModal` or `InviteAcceptModalPreview` overlay above guild settings.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn render_invite_preview_overlay(
    kind: InvitePreviewKind,
    guild_name: String,
    initials: String,
    icon_preview: Option<Arc<Image>>,
    icon_url: Option<String>,
    splash_preview: Option<Arc<Image>>,
    splash_url: Option<String>,
    card_alignment: u8,
    viewport_width: gpui_kit::Pixels,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let close_preview = cx.listener(|this, _, _, cx| {
        if let Overlay::GuildOverview(m) = &mut this.overlay {
            m.invite_preview = None;
            cx.notify();
        }
    });
    let guild_avatar = div()
        .size(px(64.))
        .rounded(px(16.))
        .overflow_hidden()
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_tertiary)
        .flex()
        .items_center()
        .justify_center()
        .child(if let Some(preview) = icon_preview {
            img(preview).size(px(64.)).into_any_element()
        } else if let Some(url) = icon_url {
            img(url).size(px(64.)).into_any_element()
        } else {
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .text_color(theme.muted_foreground)
                .child(initials)
                .into_any_element()
        });
    let splash_bg = |h_full_cover: bool| -> Option<AnyElement> {
        let el = if let Some(preview) = splash_preview.clone() {
            img(preview).w_full().when(h_full_cover, |i| i.h_full()).when(!h_full_cover, |i| i.h(px(140.))).object_fit(ObjectFit::Cover).into_any_element()
        } else if let Some(url) = splash_url.clone() {
            img(url).w_full().when(h_full_cover, |i| i.h_full()).when(!h_full_cover, |i| i.h(px(140.))).object_fit(ObjectFit::Cover).into_any_element()
        } else {
            return None;
        };
        Some(el)
    };

    match kind {
        InvitePreviewKind::Page => {
            let mut card = div()
                .w(px(420.))
                .p_6()
                .rounded(px(12.))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background_secondary)
                .shadow_lg()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .flx("guild.overview.invite-page-preview.card")
                .child(guild_avatar)
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(l10n::tr("You've been invited to join")),
                )
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.foreground)
                        .child(guild_name),
                )
                .child(
                    div()
                        .w_full()
                        .mt_2()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .w_full()
                                .px_3()
                                .py_2()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background)
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Username")),
                        )
                        .child(
                            div()
                                .w_full()
                                .px_3()
                                .py_2()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background)
                                .text_sm()
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Password")),
                        )
                        .child(
                            Button::new("invite-page-preview-create-account")
                                .primary()
                                .w_full()
                                .disabled(true)
                                .label(l10n::tr("Create account")),
                        ),
                )
                .child(invite_preview_login_link(theme));
            card = card.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            let mut body_row = div().flex_1().w_full().px(px(64.)).flex().items_center();
            body_row = match card_alignment {
                1 => body_row.justify_start(),
                2 => body_row.justify_end(),
                _ => body_row.justify_center(),
            };
            div()
                .id("invite-page-preview-overlay")
                .debug_selector(|| "invite-page-preview-overlay".to_owned())
                .absolute()
                .inset_0()
                .bg(theme.background_tertiary)
                .flex()
                .flex_col()
                .flx("guild.overview.invite-page-preview.root")
                .when_some(splash_bg(true), |d, bg| {
                    d.child(div().absolute().inset_0().child(bg))
                })
                .child(
                    div()
                        .relative()
                        .w_full()
                        .pt(px(16.))
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .px_4()
                                .py_2()
                                .rounded(px(999.))
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.background_secondary)
                                .shadow_md()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_3()
                                .flx("guild.overview.invite-page-preview.banner")
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .child(l10n::tr("You're in preview mode")),
                                )
                                .child(
                                    div().debug_selector(|| "invite-preview-exit-btn".to_owned()).child(
                                        Button::new("invite-preview-exit-btn")
                                            .primary()
                                            .small()
                                            .label(l10n::tr("Exit preview"))
                                            .on_click(close_preview),
                                    ),
                                ),
                        ),
                )
                .child(body_row.relative().child(card))
                .child(invite_preview_alignment_controls(card_alignment, viewport_width, theme, cx))
                .into_any_element()
        }
        InvitePreviewKind::Modal => div()
            .id("invite-modal-preview-overlay")
            .debug_selector(|| "invite-modal-preview-overlay".to_owned())
            .absolute()
            .inset_0()
            .bg(theme.dialog_overlay)
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                        m.invite_preview = None;
                        cx.notify();
                    }
                }),
            )
            .flx("guild.overview.invite-modal-preview.root")
            .child(
                div()
                    .w(px(460.))
                    .rounded(px(12.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background_secondary)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flx("guild.overview.invite-modal-preview.card")
                    .when_some(splash_bg(false), |d, bg| d.child(bg))
                    .child(
                        div()
                            .p_6()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.muted_foreground)
                                            .child(l10n::tr("Invite modal preview")),
                                    )
                                    .child(
                                        div().debug_selector(|| "invite-preview-close-btn".to_owned()).child(
                                            Button::new("invite-preview-close-btn")
                                                .ghost()
                                                .xsmall()
                                                .icon(AppIcon::X)
                                                .accessibility_label(l10n::tr("Close"))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Overlay::GuildOverview(m) = &mut this.overlay {
                                                        m.invite_preview = None;
                                                        cx.notify();
                                                    }
                                                })),
                                        ),
                                    ),
                            )
                            .child(guild_avatar)
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(l10n::tr("You've been invited to join")),
                            )
                            .child(
                                div()
                                    .text_xl()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme.foreground)
                                    .child(guild_name),
                            )
                            .child(
                                Button::new("invite-modal-preview-accept")
                                    .primary()
                                    .w_full()
                                    .disabled(true)
                                    .label(l10n::tr("Accept Invite")),
                            ),
                    ),
            )
            .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alignment_controls_respect_min_width() {
        assert!(!alignment_controls_enabled(px(1599.)));
        assert!(alignment_controls_enabled(px(1600.)));
        assert!(alignment_controls_enabled(px(1920.)));
    }
}
