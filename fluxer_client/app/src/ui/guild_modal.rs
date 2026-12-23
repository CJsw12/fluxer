//! Community add (`Overlay::AddGuild`), create (`Overlay::CreateGuild`),
//! invite join (`Overlay::JoinGuild`), and leave confirmation
//! (`Overlay::LeaveGuild`) modals.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use fluxer_client_core::rest::MAX_GUILD_NAME_UTF16;
use fluxer_client_core::state::Snowflake;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, FocusHandle, Focusable as _, FontWeight, Image, ObjectFit,
    PathPromptOptions, SharedString, Subscription, Window, div, img, prelude::*, px,
};

use crate::backend::{InvitePreview, extract_invite_code};
use crate::client_view::ClientView;
use crate::css_generated::modal as modal_css;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::image_crop::CropTarget;
use crate::ui::overlay::Overlay;
use crate::ui::{l10n, overlay};

pub const ADD_CONTEXT: &str = "AddGuildModal";
pub const CREATE_CONTEXT: &str = "CreateGuildModal";
pub const JOIN_CONTEXT: &str = "JoinGuildModal";
pub const LEAVE_CONTEXT: &str = "LeaveGuildModal";

static CREATE_GUILD_SEQ: AtomicU64 = AtomicU64::new(1);

pub struct AddGuildModal {
    pub focus: FocusHandle,
}

pub struct CreateGuildModal {
    pub name_input: Entity<InputState>,
    pub icon_data_url: Option<String>,
    pub icon_preview: Option<Arc<Image>>,
    pub submitting_seq: Option<u64>,
    pub error: Option<String>,
    pub _subscription: Subscription,
}

pub struct JoinGuildModal {
    pub input: Entity<InputState>,
    pub loading: bool,
    pub preview: Option<InvitePreview>,
    pub error: Option<String>,
    pub _subscription: Subscription,
}

pub struct LeaveGuildModal {
    pub guild_id: Snowflake,
    #[allow(dead_code)]
    pub guild_name: SharedString,
    pub membership_gen: u64,
    pub delete_messages: bool,
    pub password_input: Entity<InputState>,
    pub focus: FocusHandle,
}

/// Maps server `ApiErrorCodes` from `POST /invites/{code}` to user-facing
/// guidance (`InviteCommands.tsx:110-190`, `InvitesDisabledModal.tsx:9-20`).
pub fn format_invite_accept_error(err: &crate::backend::InviteAcceptError) -> String {
    match err.code.as_deref() {
        Some("INVITES_DISABLED") => {
            l10n::tr("Invites paused — Admins paused invites. You can't join right now.")
        }
        Some("FEATURE_TEMPORARILY_DISABLED") => {
            l10n::tr("Invites are temporarily disabled. Please try again later.")
        }
        Some("MAX_GUILD_MEMBERS") => {
            l10n::tr("This community has reached its maximum number of members.")
        }
        Some("MAX_GUILDS") => {
            l10n::tr("You have reached the maximum number of communities you can join.")
        }
        Some("TEMPORARY_INVITE_REQUIRES_PRESENCE") => {
            l10n::tr("This temporary invite requires you to be online to join.")
        }
        Some("GUILD_VISIT_AGE_RESTRICTED") => {
            l10n::tr("This community is age-restricted and cannot be joined.")
        }
        Some("USER_BANNED_FROM_GUILD") => {
            l10n::tr("You are banned from this community.")
        }
        Some("USER_IP_BANNED_FROM_GUILD") => {
            l10n::tr("Your IP address is banned from this community.")
        }
        Some("ACCOUNT_LIMITED") => {
            l10n::tr("Your account is currently limited and cannot accept invites.")
        }
        Some("UNKNOWN_INVITE") => {
            l10n::tr("This invite is invalid or has expired.")
        }
        _ => err.message.clone(),
    }
}

impl ClientView {
    pub(crate) fn current_guild_is_owner(&self) -> bool {
        let crate::view_model::Place::Guild(guild_id) = self.place else {
            return false;
        };
        let state = self.backend.state();
        let me = state.current_user_id();
        me.is_some() && state.guilds.get(&guild_id).and_then(|g| g.owner_id) == me
    }

    pub(crate) fn open_add_guild(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let focus = cx.focus_handle();
        self.overlay = Overlay::AddGuild(AddGuildModal { focus: focus.clone() });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn open_create_guild(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Community name")));
        let subscription = cx.subscribe_in(&name_input, window, |this: &mut Self, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => this.submit_create_guild(cx),
            InputEvent::Change => {
                if let Overlay::CreateGuild(modal) = &mut this.overlay {
                    modal.error = None;
                    cx.notify();
                }
            }
            _ => {}
        });
        self.overlay = Overlay::CreateGuild(CreateGuildModal {
            name_input: name_input.clone(),
            icon_data_url: None,
            icon_preview: None,
            submitting_seq: None,
            error: None,
            _subscription: subscription,
        });
        let focus = name_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn pick_create_guild_icon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.overlay, Overlay::CreateGuild(_)) {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(l10n::tr("Upload icon").into()),
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let paths = match picked.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => {
                    tracing::warn!(%err, "guild icon file picker failed");
                    return;
                }
            };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |view, cx| {
                    let _ = view.open_create_guild_icon_from_path(&path, window, cx);
                });
            });
        })
        .detach();
    }

    pub(crate) fn open_create_guild_icon_from_path(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let res = self.open_image_crop_from_path(path, CropTarget::CreateGuildIcon, window, cx);
        if let Err(err) = &res {
            if let Overlay::CreateGuild(modal) = &mut self.overlay {
                modal.error = Some(err.clone());
                cx.notify();
            }
        }
        res
    }

    pub(crate) fn clear_create_guild_icon(&mut self, cx: &mut Context<Self>) {
        if let Overlay::CreateGuild(modal) = &mut self.overlay {
            modal.icon_data_url = None;
            modal.icon_preview = None;
            modal.error = None;
            cx.notify();
        }
    }

    pub(crate) fn submit_create_guild(&mut self, cx: &mut Context<Self>) {
        let (name, icon) = {
            let Overlay::CreateGuild(modal) = &self.overlay else { return };
            if modal.submitting_seq.is_some() {
                return;
            }
            (modal.name_input.read(cx).value().trim().to_owned(), modal.icon_data_url.clone())
        };
        if name.is_empty() {
            if let Overlay::CreateGuild(modal) = &mut self.overlay {
                modal.error = Some(l10n::tr("Enter a community name."));
                cx.notify();
            }
            return;
        }
        if name.encode_utf16().count() > MAX_GUILD_NAME_UTF16 {
            if let Overlay::CreateGuild(modal) = &mut self.overlay {
                modal.error = Some(l10n::tr("Community name must be 100 characters or fewer."));
                cx.notify();
            }
            return;
        }
        let seq = CREATE_GUILD_SEQ.fetch_add(1, Ordering::Relaxed);
        if let Overlay::CreateGuild(modal) = &mut self.overlay {
            modal.submitting_seq = Some(seq);
            modal.error = None;
        }
        self.backend.create_guild(seq, name, icon);
        cx.notify();
    }

    pub(crate) fn open_join_guild(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_join_guild_initial(None, window, cx);
    }

    /// Opens the Join Guild confirmation modal pre-filled with an invite code
    /// and immediately fetches its preview (never auto-joining without consent).
    pub(crate) fn open_join_guild_with_code(&mut self, code: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_join_guild_initial(Some(code), window, cx);
        self.preview_join_invite(cx);
    }

    fn open_join_guild_initial(&mut self, initial: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        self.pending_accept_code = None;
        let initial_value = initial.map(str::to_owned);
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder(l10n::tr("Enter an invite link or code"));
            if let Some(code) = &initial_value {
                state.set_value(code, window, cx);
            }
            state
        });
        let subscription = cx.subscribe_in(&input, window, |this: &mut Self, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { shift: false, .. } => this.preview_or_join_invite(cx),
            InputEvent::Change => {
                this.pending_accept_code = None;
                if let Overlay::JoinGuild(modal) = &mut this.overlay {
                    modal.loading = false;
                    modal.preview = None;
                    modal.error = None;
                    cx.notify();
                }
            }
            _ => {}
        });
        self.overlay = Overlay::JoinGuild(JoinGuildModal {
            input: input.clone(),
            loading: false,
            preview: None,
            error: None,
            _subscription: subscription,
        });
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn preview_or_join_invite(&mut self, cx: &mut Context<Self>) {
        let should_join = matches!(
            &self.overlay,
            Overlay::JoinGuild(modal) if modal.preview.is_some()
        );
        if should_join {
            self.confirm_join_invite(cx);
        } else {
            self.preview_join_invite(cx);
        }
    }

    pub(crate) fn preview_join_invite(&mut self, cx: &mut Context<Self>) {
        if matches!(&self.overlay, Overlay::JoinGuild(modal) if modal.loading) {
            return;
        }
        let Some(code) = self.read_invite_code(cx) else { return };
        if let Overlay::JoinGuild(modal) = &mut self.overlay {
            modal.loading = true;
            modal.error = None;
        }
        self.backend.fetch_invite(code);
        cx.notify();
    }

    pub(crate) fn confirm_join_invite(&mut self, cx: &mut Context<Self>) {
        if matches!(&self.overlay, Overlay::JoinGuild(modal) if modal.loading) {
            return;
        }
        let Some(code) = self.read_invite_code(cx) else { return };
        if let Overlay::JoinGuild(modal) = &mut self.overlay {
            modal.loading = true;
            modal.error = None;
        }
        self.pending_accept_code = Some(code.clone());
        self.backend.accept_invite(code);
        cx.notify();
    }

    fn read_invite_code(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let raw = {
            let Overlay::JoinGuild(modal) = &self.overlay else { return None };
            modal.input.read(cx).value().to_string()
        };
        match extract_invite_code(&raw) {
            Some(code) => Some(code),
            None => {
                if let Overlay::JoinGuild(modal) = &mut self.overlay {
                    modal.loading = false;
                    modal.error = Some(l10n::tr("Enter a valid invite link or code."));
                    cx.notify();
                }
                None
            }
        }
    }

    pub(crate) fn open_leave_guild(&mut self, guild_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let (is_owner, guild_name, membership_gen) = {
            let state = self.backend.state();
            let Some(guild) = state.guilds.get(&guild_id) else { return };
            (
                state.current_user_id().is_some() && guild.owner_id == state.current_user_id(),
                SharedString::from(guild.name.clone()),
                state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0),
            )
        };
        if is_owner {
            return;
        }
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let focus = cx.focus_handle();
        let password_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(l10n::tr("Password (if required)"))
                .masked(true)
        });
        self.overlay = Overlay::LeaveGuild(LeaveGuildModal {
            guild_id,
            guild_name,
            membership_gen,
            delete_messages: false,
            password_input,
            focus: focus.clone(),
        });
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn confirm_leave_guild(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (guild_id, membership_gen, delete_messages, password, password_input) = {
            let Overlay::LeaveGuild(modal) = &self.overlay else { return };
            let raw = modal.password_input.read(cx).value().to_string();
            let password = if modal.delete_messages && !raw.is_empty() { Some(raw) } else { None };
            (modal.guild_id, modal.membership_gen, modal.delete_messages, password, modal.password_input.clone())
        };
        let allowed = {
            let state = self.backend.state();
            state.guild_membership_gen.get(&guild_id).copied().unwrap_or(0) == membership_gen
                && state
                    .guilds
                    .get(&guild_id)
                    .is_some_and(|guild| state.current_user_id().is_some() && guild.owner_id != state.current_user_id())
        };
        password_input.update(cx, |input, cx| input.set_value("", window, cx));
        self.close_overlay(window, cx);
        if allowed {
            self.backend.leave_guild(guild_id, membership_gen, delete_messages, password);
        }
    }
}

pub fn render_add(modal: &AddGuildModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let action_card = |id: &'static str, debug_id: &'static str, tag: &'static str, title: String| {
        div()
            .id(id)
            .debug_selector(move || debug_id.to_owned())
            .w_full()
            .px_3()
            .py_3()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .hover(|s| s.bg(theme.control_hover_bg))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .flx(tag)
            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(theme.foreground).child(title))
            .child(div().text_sm().text_color(theme.muted_foreground).child("›"))
    };

    let content = div()
        .id("add-guild-modal")
        .key_context(ADD_CONTEXT)
        .track_focus(&modal.focus)
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap_3()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(div().text_lg().font_weight(FontWeight::BOLD).child(l10n::tr("Add a community")))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(l10n::tr("Create a new community or join an existing one.")),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    action_card(
                        "add-guild-landing-create",
                        "add-guild-landing-create",
                        "guild.add-guild-modal.landing-view.action-button.view-change",
                        l10n::tr("Create a community"),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.open_create_guild(window, cx))),
                )
                .child(
                    action_card(
                        "add-guild-landing-join",
                        "add-guild-landing-join",
                        "guild.add-guild-modal.landing-view.action-button.view-change--2",
                        l10n::tr("Join a community"),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.open_join_guild(window, cx))),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(modal_css::LAYOUT_FOOTER_GAP))
                .child(
                    Button::new("add-guild-cancel")
                        .ghost()
                        .small()
                        .label(l10n::tr("Cancel"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
                ),
        );

    let view = cx.weak_entity();
    overlay::modal_sized(content, overlay::ModalSize::Small, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

pub fn render_create(modal: &CreateGuildModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let submitting = modal.submitting_seq.is_some();
    let name_val = modal.name_input.read(cx).value().trim().to_owned();
    let trimmed_empty = name_val.is_empty();
    let has_icon = modal.icon_preview.is_some();
    let acronym: String = name_val
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(3)
        .collect();
    let icon_preview_el = match &modal.icon_preview {
        Some(preview) => div()
            .size(px(64.))
            .rounded_full()
            .overflow_hidden()
            .border_1()
            .border_color(theme.border)
            .flx("guild.add-guild-modal.guild-create-form.icon-image")
            .child(img(preview.clone()).size(px(64.)).object_fit(ObjectFit::Cover))
            .into_any_element(),
        None => div()
            .size(px(64.))
            .rounded_full()
            .bg(theme.background_tertiary)
            .border_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .justify_center()
            .text_base()
            .font_weight(FontWeight::BOLD)
            .text_color(theme.muted_foreground)
            .flx("guild.add-guild-modal.guild-create-form.icon-placeholder")
            .child(acronym)
            .into_any_element(),
    };
    let content = div()
        .id("create-guild-modal")
        .key_context(CREATE_CONTEXT)
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap_3()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(div().text_lg().font_weight(FontWeight::BOLD).child(l10n::tr("Create a community")))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(l10n::tr("Create a community for you and your friends to chat.")),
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
                        .child(l10n::tr("Community icon")),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .flx("guild.add-guild-modal.guild-create-form.icon-preview")
                        .child(icon_preview_el)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flx("guild.add-guild-modal.guild-create-form.button.icon-upload")
                                        .child(
                                            Button::new("create-guild-icon-upload")
                                                .ghost()
                                                .small()
                                                .disabled(submitting)
                                                .label(if has_icon {
                                                    l10n::tr("Change icon")
                                                } else {
                                                    l10n::tr("Upload icon")
                                                })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.pick_create_guild_icon(window, cx);
                                                })),
                                        ),
                                )
                                .when(has_icon, |d| {
                                    d.child(
                                        div()
                                            .flx("guild.add-guild-modal.guild-create-form.button.clear-icon")
                                            .child(
                                                Button::new("create-guild-icon-clear")
                                                    .ghost()
                                                    .small()
                                                    .disabled(submitting)
                                                    .label(l10n::tr("Remove icon"))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.clear_create_guild_icon(cx);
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
                        .flx("guild.add-guild-modal.guild-create-form.input.text")
                        .child(Input::new(&modal.name_input)),
                ),
        )
        .when_some(modal.error.clone(), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .items_center()
                .gap(px(modal_css::LAYOUT_FOOTER_GAP))
                .child(
                    div()
                        .flx("guild.add-guild-modal.guild-create-form.button.back")
                        .child(
                            Button::new("create-guild-back")
                                .ghost()
                                .small()
                                .label(l10n::tr("Back"))
                                .on_click(cx.listener(|this, _, window, cx| this.open_add_guild(window, cx))),
                        ),
                )
                .child(
                    div()
                        .debug_selector(|| "create-guild-submit".to_owned())
                        .flx("guild.add-guild-modal.guild-create-form.button.submit")
                        .child(
                            Button::new("create-guild-submit")
                                .primary()
                                .small()
                                .disabled(submitting || trimmed_empty)
                                .label(if submitting {
                                    l10n::tr("Creating…")
                                } else {
                                    l10n::tr("Create a community")
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.submit_create_guild(cx))),
                        ),
                ),
        );

    let view = cx.weak_entity();
    overlay::modal_sized(content, overlay::ModalSize::Small, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

pub fn render_join(modal: &JoinGuildModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let preview_box = modal.preview.as_ref().map(|p| {
        let counts = match (p.member_count, p.presence_count) {
            (Some(members), Some(online)) => format!("{online} {} · {members} {}", l10n::tr("Online"), l10n::tr("Members")),
            (Some(members), None) => format!("{members} {}", l10n::tr("Members")),
            _ => String::new(),
        };
        div()
            .p_3()
            .rounded(gpui_kit::px(6.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_sm().font_weight(FontWeight::BOLD).child(p.guild_name.clone()))
            .when_some(p.channel_name.clone(), |d, ch| {
                d.child(div().text_xs().text_color(theme.muted_foreground).child(format!("#{ch}")))
            })
            .when(!counts.is_empty(), |d| {
                d.child(div().text_xs().text_color(theme.muted_foreground).child(counts))
            })
    });

    let content = div()
        .id("join-guild-modal")
        .key_context(JOIN_CONTEXT)
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap_3()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(div().text_lg().font_weight(FontWeight::BOLD).child(l10n::tr("Join a community")))
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(l10n::tr("Enter an invite below to join an existing community.")),
        )
        .child(Input::new(&modal.input))
        .children(preview_box)
        .when_some(modal.error.clone(), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(modal_css::LAYOUT_FOOTER_GAP))
                .child(
                    Button::new("join-guild-cancel")
                        .ghost()
                        .small()
                        .label(l10n::tr("Cancel"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
                )
                .child(
                    Button::new("join-guild-preview")
                        .ghost()
                        .small()
                        .label(l10n::tr("Preview"))
                        .on_click(cx.listener(|this, _, _, cx| this.preview_join_invite(cx))),
                )
                .child(
                    div().debug_selector(|| "join-guild-submit".to_owned()).child(
                        Button::new("join-guild-submit")
                            .primary()
                            .small()
                            .label(if modal.loading { l10n::tr("Loading…") } else { l10n::tr("Join") })
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_join_invite(cx))),
                    ),
                ),
        );

    let view = cx.weak_entity();
    overlay::modal_sized(content, overlay::ModalSize::Small, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

pub fn render_leave(modal: &LeaveGuildModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let prompt = l10n::tr("Leave this community? You won't see its messages anymore.");
    let content = div()
        .id("leave-guild-modal")
        .key_context(LEAVE_CONTEXT)
        .track_focus(&modal.focus)
        .p(px(modal_css::LAYOUT_PADDING))
        .flex()
        .flex_col()
        .gap_3()
        .capture_action(cx.listener(|this, _: &Escape, window, cx| {
            cx.stop_propagation();
            this.close_overlay(window, cx);
        }))
        .child(div().text_lg().font_weight(FontWeight::BOLD).child(l10n::tr("Leave community")))
        .child(div().text_sm().text_color(theme.muted_foreground).child(prompt))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .flx("guild.leave-confirm-modal.switch.set-delete-messages")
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
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(l10n::tr("Delete my messages")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(l10n::tr("Wipe every message you've sent here on the way out. Can't be undone.")),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .debug_selector(|| "leave-guild-delete-messages".to_owned())
                        .child(
                            Switch::new("leave-guild-delete-messages")
                                .checked(modal.delete_messages)
                                .accessibility_label(l10n::tr("Delete my messages"))
                                .on_change(cx.listener(|this, checked: &bool, window, cx| {
                                    if let Overlay::LeaveGuild(modal) = &mut this.overlay {
                                        modal.delete_messages = *checked;
                                        if !*checked {
                                            let old_input = modal.password_input.clone();
                                            let focus = modal.focus.clone();
                                            old_input.update(cx, |s, cx| s.set_value("", window, cx));
                                            // Replace with a fresh masked InputState so reveal toggle cannot linger.
                                            modal.password_input = cx.new(|cx| {
                                                InputState::new(window, cx)
                                                    .placeholder(l10n::tr("Password (if required)"))
                                                    .masked(true)
                                            });
                                            window.focus(&focus, cx);
                                        }
                                        cx.notify();
                                    }
                                })),
                        ),
                ),
        )
        .when(modal.delete_messages, |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr("Password (if required)")),
                    )
                    .child(
                        div()
                            .debug_selector(|| "leave-guild-password".to_owned())
                            .child(Input::new(&modal.password_input).small().mask_toggle()),
                    ),
            )
        })
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(modal_css::LAYOUT_FOOTER_GAP))
                .child(
                    Button::new("leave-guild-cancel")
                        .ghost()
                        .small()
                        .label(l10n::tr("Cancel"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
                )
                .child(
                    div().debug_selector(|| "leave-guild-confirm".to_owned()).child(
                        Button::new("leave-guild-confirm")
                            .danger()
                            .small()
                            .label(l10n::tr("Leave community"))
                            .on_click(cx.listener(|this, _, window, cx| this.confirm_leave_guild(window, cx))),
                    ),
                ),
        );

    let view = cx.weak_entity();
    overlay::modal_sized(content, overlay::ModalSize::Small, theme, move |window, cx| {
        let _ = view.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}
