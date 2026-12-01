//! Native downloads trigger (titlebar button + active badge) and popout panel
//! (`NativeDownloads.tsx` / `NativeDownloads.module.css`).
//!
//! Official dimensions:
//! - Trigger: hidden when 0 items; active badge 10px/600, min-w 14px, h 14px.
//! - Popout: min-w 18rem (288px), padding 12px, gap 8px, border 1px, radius 8px,
//!   bg `background_secondary`, text 14px, list max-h 13rem (208px) + gap 4px.
//! - Item action buttons: 24x24 circular, hover `muted`.

use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, Context, ElementId, Entity, FontWeight, MouseButton, Window, div, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::downloads::{DownloadItem, open_downloaded_file};
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;

const POPOUT_MIN_WIDTH: f32 = 288.0; // 18rem
const POPOUT_MAX_WIDTH: f32 = 360.0;
const POPOUT_LIST_MAX_HEIGHT: f32 = 208.0; // 13rem
const ACTION_BUTTON_SIZE: f32 = 24.0;
/// 3 native window control buttons (48px each) to the right of the trigger.
const WINDOW_CONTROLS_WIDTH: f32 = 144.0;

/// Renders the titlebar downloads trigger button (`NativeDownloads.tsx:109-111`:
/// returns `None` when the downloads list has 0 items).
pub fn render_titlebar_trigger(
    view: &Entity<ClientView>,
    theme: &Theme,
    cx: &App,
) -> Option<AnyElement> {
    let state = view.read(cx);
    if state.downloads.is_empty() {
        return None;
    }
    let active = state.downloads.active_count();
    let open = state.downloads_panel_open;
    let entity = view.clone();
    let hover_bg = theme.muted;
    let active_bg = if open { theme.muted } else { gpui_kit::transparent_black() };

    Some(
        div()
            .id("titlebar-downloads-trigger")
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .w(px(36.))
            .h_full()
            .bg(active_bg)
            .text_color(theme.foreground)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .flx("app.native-downloads.trigger")
            .on_click(move |_, _window: &mut Window, cx| {
                entity.update(cx, |v, cx| v.toggle_downloads_panel(cx));
            })
            .child(Icon::new(AppIcon::DownloadSimple).with_size(px(16.)))
            .when(active > 0, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(3.))
                        .right(px(3.))
                        .min_w(px(14.))
                        .h(px(14.))
                        .px(px(3.))
                        .rounded(px(7.))
                        .bg(theme.brand)
                        .text_color(theme.on_fill)
                        .text_size(px(10.))
                        .line_height(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flx_text("app.native-downloads.badge", active.to_string())
                        .child(active.to_string()),
                )
            })
            .into_any_element(),
    )
}

/// Renders the floating downloads popout anchored below the titlebar trigger.
pub fn render_popout(
    view: &ClientView,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> Option<AnyElement> {
    if !view.downloads_panel_open {
        return None;
    }
    let items: Vec<DownloadItem> = view.downloads.items().to_vec();
    let has_clearable = view.downloads.has_clearable();
    let fg = theme.foreground;
    let muted_fg = theme.muted_foreground;
    let hover_bg = theme.muted;

    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .flx("app.native-downloads.header")
        .child(
            div()
                .text_size(px(14.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .flx_text("app.native-downloads.title", l10n::tr("Downloads"))
                .child(l10n::tr("Downloads")),
        )
        .when(has_clearable, |d| {
            d.child(
                div()
                    .id("downloads-clear-list")
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .text_size(px(12.))
                    .text_color(muted_fg)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg).text_color(fg))
                    .flx_text("app.native-downloads.clear-list", l10n::tr("Clear list"))
                    .on_click(cx.listener(|this, _, _, cx| this.clear_completed_downloads(cx)))
                    .child(l10n::tr("Clear list")),
            )
        });

    let list_body: AnyElement = if items.is_empty() {
        div()
            .py(px(12.))
            .text_size(px(12.))
            .text_color(muted_fg)
            .flx_text("app.native-downloads.empty", l10n::tr("No downloads yet"))
            .child(l10n::tr("No downloads yet"))
            .into_any_element()
    } else {
        let mut list = div()
            .id("downloads-list")
            .flex()
            .flex_col()
            .gap(px(4.))
            .max_h(px(POPOUT_LIST_MAX_HEIGHT))
            .overflow_y_scroll()
            .flx("app.native-downloads.list");
        for item in items {
            list = list.child(render_item(&item, theme, cx));
        }
        list.into_any_element()
    };

    let popout = div()
        .id("downloads-popout")
        .absolute()
        .top(px(1.))
        .right(px(WINDOW_CONTROLS_WIDTH))
        .min_w(px(POPOUT_MIN_WIDTH))
        .max_w(px(POPOUT_MAX_WIDTH))
        .p(px(12.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .text_size(px(14.))
        .shadow_md()
        .occlude()
        .flx("app.native-downloads.popout")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(header)
        .child(list_body);

    Some(gpui_kit::deferred(popout).with_priority(2).into_any_element())
}

fn render_item(
    item: &DownloadItem,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let id = item.id;
    let can_open = item.can_open();
    let open_path = item.path.clone();
    let reveal_path = item.path.clone();
    let status = item.status_label();
    let fg = theme.foreground;
    let muted_fg = theme.muted_foreground;
    let hover_bg = theme.muted;

    let body = div()
        .id(ElementId::Name(format!("download-item-body-{id}").into()))
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.))
        .px(px(6.))
        .py(px(4.))
        .rounded(px(4.))
        .when(can_open, |d| {
            d.cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, _| {
                    if let Some(path) = &open_path {
                        open_downloaded_file(path);
                    }
                })
        })
        .child(
            div()
                .text_size(px(14.))
                .text_color(fg)
                .truncate()
                .child(item.file_name.clone()),
        )
        .child(
            div()
                .text_size(px(12.))
                .text_color(muted_fg)
                .truncate()
                .child(status),
        );

    let show_in_folder_btn = can_open.then(|| {
        div()
            .id(ElementId::Name(format!("download-item-reveal-{id}").into()))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(ACTION_BUTTON_SIZE))
            .rounded(px(ACTION_BUTTON_SIZE * 0.5))
            .text_color(muted_fg)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg).text_color(fg))
            .flx("app.native-downloads.show-in-folder")
            .on_click(move |_, _, _| {
                if let Some(path) = &reveal_path {
                    crate::platform::reveal_in_folder(path);
                }
            })
            .child(Icon::new(AppIcon::FolderPlusFill).with_size(px(14.)))
    });

    let remove_btn = div()
        .id(ElementId::Name(format!("download-item-remove-{id}").into()))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(ACTION_BUTTON_SIZE))
        .rounded(px(ACTION_BUTTON_SIZE * 0.5))
        .text_color(muted_fg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(fg))
        .flx("app.native-downloads.remove")
        .on_click(cx.listener(move |this, _, _, cx| this.cancel_or_remove_download(id, cx)))
        .child(Icon::new(AppIcon::X).with_size(px(14.)));

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .flx("app.native-downloads.item")
        .child(body)
        .children(show_in_folder_btn)
        .child(remove_btn)
        .into_any_element()
}
