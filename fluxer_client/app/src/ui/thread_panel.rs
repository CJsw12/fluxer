//! Thread side panel (`ThreadSidePanel.tsx`, `ThreadHeaderButtons.tsx`, `ThreadPanelWidth.ts`).
//!
//! Renders an active thread in a split right-hand pane alongside the parent
//! channel, reusing `ClientState.messages` and `Backend::load_messages` /
//! `Backend::send_message`.

use fluxer_client_core::state::{Snowflake, ThreadMember};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, ScrollHandle, SharedString, Subscription, Window, div, px,
};

use crate::client_view::ClientView;
use crate::format::{default_avatar_index, format_message_time, initials, message_time};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;

/// `ThreadPanelWidth.ts:7-9` width bounds in px.
pub const MIN_WIDTH: f32 = 360.;
pub const MAX_WIDTH: f32 = 900.;
pub const DEFAULT_WIDTH: f32 = 450.;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadMemberRow {
    pub user_id: Snowflake,
    pub display_name: SharedString,
    pub initials: SharedString,
    pub default_avatar: usize,
}

pub struct ThreadPanelState {
    pub thread_id: Snowflake,
    pub width: f32,
    pub composer: Entity<InputState>,
    pub _composer_sub: Subscription,
    pub members_open: bool,
    pub members_loading: bool,
    pub members: Vec<ThreadMemberRow>,
    pub settings_open: bool,
    pub scroll: ScrollHandle,
    pub seq: u64,
}

impl ClientView {
    /// Opens a thread in the right-hand split panel (`ThreadSidePanel.tsx`).
    pub fn open_thread_panel(&mut self, thread_id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        // Defer creation if needed? Here we are called via cx.defer from row clicks or directly.
        self.search = None;
        self.close_overlay(window, cx);
        let thread_name = self
            .backend
            .state()
            .channels
            .get(&thread_id)
            .and_then(|c| c.name.clone())
            .unwrap_or_else(|| l10n::tr("Thread").to_owned());
        let placeholder = l10n::tr_args("Reply to {name}", &[("name", &thread_name)]);
        let composer = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let sub = cx.subscribe_in(&composer, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.send_thread_reply(window, cx);
            }
        });
        let seq = self.next_thread_seq();
        let width = self.thread_panel.as_ref().map_or(DEFAULT_WIDTH, |p| p.width);
        self.thread_panel = Some(ThreadPanelState {
            thread_id,
            width: width.clamp(MIN_WIDTH, MAX_WIDTH),
            composer,
            _composer_sub: sub,
            members_open: false,
            members_loading: false,
            members: Vec::new(),
            settings_open: false,
            scroll: ScrollHandle::new(),
            seq,
        });
        self.backend.load_messages(thread_id, None);
        cx.notify();
    }

    pub fn close_thread_panel(&mut self, cx: &mut Context<Self>) {
        if self.thread_panel.take().is_some() {
            cx.notify();
        }
    }

    pub fn send_thread_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = self.thread_panel.as_ref() else { return };
        let thread_id = panel.thread_id;
        let text = panel.composer.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        panel.composer.update(cx, |input, cx| input.set_value("", window, cx));
        let _ = self.backend.send_message(thread_id, text);
        cx.notify();
    }

    pub fn toggle_thread_members(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.thread_panel.as_mut() else { return };
        panel.members_open = !panel.members_open;
        panel.settings_open = false;
        if panel.members_open && panel.members.is_empty() && !panel.members_loading {
            panel.members_loading = true;
            let (seq, thread_id) = (panel.seq, panel.thread_id);
            self.backend.load_thread_members(seq, thread_id);
        }
        cx.notify();
    }

    pub fn toggle_thread_settings_menu(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.thread_panel.as_mut() else { return };
        panel.settings_open = !panel.settings_open;
        panel.members_open = false;
        cx.notify();
    }

    pub fn toggle_thread_mute(&mut self, thread_id: Snowflake, cx: &mut Context<Self>) {
        let currently_muted = self
            .backend
            .state()
            .channels
            .get(&thread_id)
            .and_then(|c| c.member.as_ref())
            .is_some_and(|m| m.muted);
        if let Some(panel) = self.thread_panel.as_mut() {
            panel.settings_open = false;
        }
        self.backend.update_thread_member_settings(thread_id, !currently_muted);
        cx.notify();
    }

    pub(crate) fn apply_thread_members_loaded(
        &mut self,
        seq: u64,
        thread_id: Snowflake,
        result: Result<Vec<ThreadMember>, String>,
    ) {
        let Some(panel) = self.thread_panel.as_mut() else { return };
        if panel.seq != seq || panel.thread_id != thread_id {
            return;
        }
        panel.members_loading = false;
        if let Ok(list) = result {
            let state = self.backend.state();
            let guild_id = state.channels.get(&thread_id).and_then(|c| c.guild_id);
            panel.members = list
                .into_iter()
                .filter_map(|tm| {
                    let uid = tm.user_id?;
                    let name = guild_id
                        .and_then(|g| state.members.get(&g)?.get(&uid))
                        .and_then(|m| m.nick.as_deref())
                        .or_else(|| state.users.get(&uid).map(|u| u.display_name()))
                        .unwrap_or("User")
                        .to_owned();
                    Some(ThreadMemberRow {
                        user_id: uid,
                        initials: initials(&name).into(),
                        display_name: name.into(),
                        default_avatar: default_avatar_index(uid),
                    })
                })
                .collect();
        }
    }
}

/// Renders the right-hand `ThreadSidePanel` (`ThreadSidePanel.tsx`).
#[inline(never)]
pub fn render(view: &ClientView, theme: &Theme, _window: &Window, cx: &mut Context<ClientView>) -> AnyElement {
    let Some(panel) = view.thread_panel.as_ref() else {
        return div().into_any_element();
    };
    let thread_id = panel.thread_id;
    let width = panel.width.clamp(MIN_WIDTH, MAX_WIDTH);
    let (thread_name, is_muted, can_delete, messages_snapshot) = {
        let state = view.backend.state();
        let ch = state.channels.get(&thread_id);
        let name: SharedString = ch
            .and_then(|c| c.name.clone())
            .unwrap_or_else(|| l10n::tr("Thread").to_owned())
            .into();
        let muted = ch.and_then(|c| c.member.as_ref()).is_some_and(|m| m.muted);
        let can_manage = state.can_manage_channel(thread_id);
        let guild_id = ch.and_then(|c| c.guild_id);
        let now = chrono::Local::now();
        let msgs: Vec<(Snowflake, SharedString, SharedString, SharedString, SharedString, usize)> = state
            .messages
            .window(thread_id)
            .map(|w| {
                w.messages
                    .iter()
                    .map(|m| {
                        let author = guild_id
                            .and_then(|g| state.members.get(&g)?.get(&m.author.id))
                            .and_then(|mem| mem.nick.as_deref())
                            .unwrap_or_else(|| m.author.display_name())
                            .to_owned();
                        let time = message_time(m, &chrono::Local)
                            .map(|t| format_message_time(&t, &now))
                            .unwrap_or_default();
                        (
                            m.id,
                            initials(&author).into(),
                            author.into(),
                            time.into(),
                            m.content.clone().into(),
                            default_avatar_index(m.author.id),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        (name, muted, can_manage, msgs)
    };

    let header = render_header(thread_id, thread_name, panel.members_open, panel.settings_open, theme, cx);
    let body = render_messages(thread_id, &messages_snapshot, &panel.scroll, theme);
    let composer = render_composer(&panel.composer, theme, cx);

    let mut root = div()
        .id("thread-side-panel")
        .debug_selector(|| "thread-side-panel".to_owned())
        .w(px(width))
        .flex_none()
        .h_full()
        .bg(theme.background_secondary_lighter)
        .border_l_1()
        .border_color(theme.user_area_divider)
        .flex()
        .flex_col()
        .relative()
        .flx("threads.thread-side-panel.panel")
        .child(header)
        .child(body)
        .child(composer);

    if panel.members_open {
        root = root.child(render_members_popout(panel, theme));
    }
    if panel.settings_open {
        root = root.child(render_settings_popout(thread_id, is_muted, can_delete, theme, cx));
    }
    root.into_any_element()
}

#[inline(never)]
fn render_header(
    thread_id: Snowflake,
    title: SharedString,
    members_open: bool,
    settings_open: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let icon_btn = |id: &'static str, icon: AppIcon, active: bool, label: SharedString| {
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .size(px(28.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(active, |d| d.bg(theme.hover_bg))
            .text_color(if active { theme.foreground } else { theme.muted_foreground })
            .hover(|s| s.bg(theme.hover_bg).text_color(theme.foreground))
            .tooltip(move |window, cx| Tooltip::new(label.clone()).build(window, cx))
            .child(Icon::new(icon).size(px(16.)).text_color(if active { theme.foreground } else { theme.muted_foreground }))
    };

    div()
        .h(px(theme.sizes.header_height))
        .flex_none()
        .px(px(16.))
        .border_b_1()
        .border_color(theme.user_area_divider)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .flx("threads.thread-side-panel.header")
        .child(Icon::new(AppIcon::Chats).size(px(18.)).text_color(theme.muted_foreground))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(15.))
                .line_height(px(22.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .flx_text("threads.thread-side-panel.title", title.to_string())
                .child(title),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.))
                .child(
                    icon_btn("thread-panel-members", AppIcon::Users, members_open, l10n::tr("Thread members").into())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_thread_members(cx))),
                )
                .child(
                    icon_btn("thread-panel-fullview", AppIcon::CornersOutBold, false, l10n::tr("Open in full view").into())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close_thread_panel(cx);
                            this.select_channel(thread_id, cx);
                        })),
                )
                .child(
                    icon_btn("thread-panel-pins", AppIcon::PushPin, false, l10n::tr("Pinned messages").into())
                        .on_click(cx.listener(move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                            this.toggle_pins_popout(ev.position(), window, cx);
                        })),
                )
                .child(
                    icon_btn("thread-panel-settings", AppIcon::DotsThreeBold, settings_open, l10n::tr("Thread settings").into())
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_thread_settings_menu(cx))),
                )
                .child(
                    icon_btn("thread-panel-close", AppIcon::X, false, l10n::tr("Close").into())
                        .on_click(cx.listener(|this, _, _, cx| this.close_thread_panel(cx))),
                ),
        )
        .into_any_element()
}

#[inline(never)]
fn render_messages(
    thread_id: Snowflake,
    messages: &[(Snowflake, SharedString, SharedString, SharedString, SharedString, usize)],
    scroll: &ScrollHandle,
    theme: &Theme,
) -> AnyElement {
    let mut list = div()
        .id(("thread-panel-messages", thread_id.0))
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .track_scroll(scroll)
        .px(px(16.))
        .py(px(12.))
        .flex()
        .flex_col()
        .gap(px(12.));

    if messages.is_empty() {
        list = list.child(
            div()
                .py(px(24.))
                .text_size(px(13.))
                .text_color(theme.muted_foreground)
                .child(l10n::tr("No messages yet. Send a reply to start the conversation.")),
        );
    } else {
        for (id, init, author, time, content, _avatar_idx) in messages {
            list = list.child(
                div()
                    .id(("thread-msg", id.0))
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(10.))
                    .child(
                        div()
                            .size(px(32.))
                            .rounded_full()
                            .flex_none()
                            .bg(theme.brand)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(init.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_baseline()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child(author.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.muted_foreground)
                                            .child(time.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .line_height(px(20.))
                                    .text_color(theme.foreground)
                                    .child(content.clone()),
                            ),
                    ),
            );
        }
    }
    list.into_any_element()
}

#[inline(never)]
fn render_composer(composer: &Entity<InputState>, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    div()
        .flex_none()
        .px(px(12.))
        .pb(px(12.))
        .pt(px(8.))
        .border_t_1()
        .border_color(theme.user_area_divider)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.))
        .flx("threads.thread-side-panel.composer")
        .child(div().flex_1().min_w_0().child(Input::new(composer)))
        .child(
            div()
                .id("thread-panel-send")
                .debug_selector(|| "thread-panel-send".to_owned())
                .size(px(32.))
                .rounded(px(6.))
                .bg(theme.brand)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.opacity(0.9))
                .on_click(cx.listener(|this, _, window, cx| this.send_thread_reply(window, cx)))
                .child(Icon::new(AppIcon::PaperPlaneRight).size(px(15.)).text_color(theme.foreground)),
        )
        .into_any_element()
}

#[inline(never)]
fn render_members_popout(panel: &ThreadPanelState, theme: &Theme) -> AnyElement {
    let mut pop = div()
        .id("thread-members-popout")
        .debug_selector(|| "thread-members-popout".to_owned())
        .absolute()
        .top(px(theme.sizes.header_height + 4.))
        .right(px(12.))
        .w(px(264.))
        .max_h(px(480.))
        .py(px(8.))
        .px(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(4.))
        .occlude()
        .child(
            div()
                .px(px(6.))
                .pb(px(4.))
                .text_size(px(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.muted_foreground)
                .child(l10n::tr("Thread members")),
        );

    if panel.members_loading {
        pop = pop.child(
            div()
                .px(px(6.))
                .py(px(8.))
                .text_size(px(13.))
                .text_color(theme.muted_foreground)
                .child(l10n::tr("Loading…")),
        );
    } else if panel.members.is_empty() {
        pop = pop.child(
            div()
                .px(px(6.))
                .py(px(8.))
                .text_size(px(13.))
                .text_color(theme.muted_foreground)
                .child(l10n::tr("No members yet")),
        );
    } else {
        for m in &panel.members {
            pop = pop.child(
                div()
                    .px(px(6.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .size(px(24.))
                            .rounded_full()
                            .bg(theme.brand)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(10.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(m.initials.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(theme.foreground)
                            .child(m.display_name.clone()),
                    ),
            );
        }
    }
    pop.into_any_element()
}

#[inline(never)]
fn render_settings_popout(
    thread_id: Snowflake,
    is_muted: bool,
    can_delete: bool,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let mute_label = if is_muted { l10n::tr("Unmute thread") } else { l10n::tr("Mute thread") };
    let mute_icon = if is_muted { AppIcon::Bell } else { AppIcon::BellSlash };
    let mut pop = div()
        .id("thread-settings-popout")
        .debug_selector(|| "thread-settings-popout".to_owned())
        .absolute()
        .top(px(theme.sizes.header_height + 4.))
        .right(px(12.))
        .w(px(196.))
        .p(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(2.))
        .occlude()
        .child(
            div()
                .id("thread-settings-mute")
                .px(px(8.))
                .py(px(6.))
                .rounded(px(5.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(theme.foreground)
                .hover(|s| s.bg(theme.hover_bg))
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_thread_mute(thread_id, cx)))
                .child(Icon::new(mute_icon).size(px(15.)).text_color(theme.muted_foreground))
                .child(mute_label),
        );

    if can_delete {
        pop = pop.child(
            div()
                .id("thread-settings-delete")
                .px(px(8.))
                .py(px(6.))
                .rounded(px(5.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(theme.danger)
                .hover(|s| s.bg(theme.hover_bg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if let Some(p) = this.thread_panel.as_mut() {
                        p.settings_open = false;
                    }
                    this.open_edit_channel(thread_id, window, cx);
                }))
                .child(Icon::new(AppIcon::Trash).size(px(15.)).text_color(theme.danger))
                .child(l10n::tr("Delete thread")),
        );
    }
    pop.into_any_element()
}
