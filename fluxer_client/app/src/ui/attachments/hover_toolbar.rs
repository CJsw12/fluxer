//! Official hover media toolbar (`media/MediaContainer.tsx`, `MediaContainer.module.css`,
//! `ActionToolbar.module.css`): delete, download, favorite buttons at the top-right of a
//! media tile, visible while the tile is hovered. Shown only when the tile is large enough
//! for the buttons (`MediaOverlayFit.ts`).

use std::rc::Rc;

use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, ClickEvent, Hsla, SharedString, WeakEntity, Window, div, px};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::ui::l10n;
use crate::ui::media_context_menu::MediaContextMenuTarget;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;

const ITEM_SIZE: f32 = 28.0;
const ITEM_GAP: f32 = 2.0;
const PADDING: f32 = 3.0;
const BORDER: f32 = 1.0;
const INSET: f32 = 8.0;
const ICON_SIZE: f32 = 18.0;

/// Click handler shared with the tile (kept `Rc` so one closure can back a button).
pub(crate) type ToolbarHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Buttons of one tile toolbar; `delete` is `None` unless the viewer may delete the attachment.
pub(crate) struct ToolbarActions {
    pub delete: Option<ToolbarHandler>,
    pub download: ToolbarHandler,
    pub favorite: ToolbarHandler,
    pub download_tip: String,
    pub favorite_tip: String,
    pub delete_tip: String,
}

/// Official `getMediaOverlayFit`: the toolbar needs `n` buttons plus both-side insets in width
/// and one row plus both insets in height.
pub(crate) fn toolbar_fits(button_count: usize, tile_w: f32, tile_h: f32) -> bool {
    let n = button_count as f32;
    let width = n * ITEM_SIZE + (n - 1.0) * ITEM_GAP + 2.0 * PADDING + 2.0 * INSET;
    let height = ITEM_SIZE + 2.0 * PADDING + 2.0 * INSET;
    tile_w >= width && tile_h >= height
}

#[inline(never)]
fn toolbar_button(
    id: SharedString,
    handler: ToolbarHandler,
    tip: String,
    icon: AppIcon,
    color: Hsla,
    hover_bg: Hsla,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .size(px(ITEM_SIZE))
        .flex_none()
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(move |ev, window, cx| {
            cx.stop_propagation();
            handler(ev, window, cx);
        })
        .child(Icon::new(icon).with_size(px(ICON_SIZE)).text_color(color))
}

/// The toolbar element, or `None` when the tile is too small. `group` is the tile's hover group.
#[inline(never)]
pub(crate) fn media_hover_toolbar(
    key: &str,
    group: SharedString,
    theme: &Theme,
    tile_w: f32,
    tile_h: f32,
    actions: ToolbarActions,
) -> Option<AnyElement> {
    let count = 2 + usize::from(actions.delete.is_some());
    if !toolbar_fits(count, tile_w, tile_h) {
        return None;
    }
    let color = theme.text_secondary;
    let hover_bg = theme.hover_bg;
    let mut bar = div()
        .absolute()
        .top(px(INSET))
        .right(px(INSET))
        .p(px(PADDING))
        .gap(px(ITEM_GAP))
        .flex()
        .flex_row()
        .items_center()
        .rounded(px(8.))
        .border(px(BORDER))
        .border_color(theme.background_modifier_accent)
        .bg(theme.form_surface_background)
        .shadow_lg()
        .opacity(0.)
        .group_hover(group, |s| s.opacity(1.));
    if let Some(delete) = actions.delete {
        let danger_hover = theme.danger.opacity(0.12);
        bar = bar.child(
            toolbar_button(
                SharedString::from(format!("attachment-delete-{key}")),
                delete,
                actions.delete_tip,
                AppIcon::Trash,
                theme.danger,
                danger_hover,
            )
            .flx("channel.embeds.media.media-container.button.delete-click"),
        );
    }
    bar = bar
        .child(
            toolbar_button(
                SharedString::from(format!("attachment-download-{key}")),
                actions.download,
                actions.download_tip,
                AppIcon::DownloadSimple,
                color,
                hover_bg,
            )
            .flx("channel.embeds.media.media-container.button.download-click"),
        )
        .child(
            toolbar_button(
                SharedString::from(format!("attachment-favorite-{key}")),
                actions.favorite,
                actions.favorite_tip,
                AppIcon::Star,
                color,
                hover_bg,
            )
            .flx("channel.embeds.media.media-container.button.favorite-click"),
        );
    Some(bar.into_any_element())
}

/// Inputs for [`attachment_hover_toolbar`] (one image/GIF tile of a message).
pub(crate) struct AttachmentToolbarArgs<'a> {
    pub key: String,
    pub group: SharedString,
    pub theme: &'a Theme,
    pub tile: (f32, f32),
    pub can_delete: bool,
    pub animated: bool,
    pub target: &'a MediaContextMenuTarget,
    pub view: &'a WeakEntity<ClientView>,
}

/// Wires the official toolbar to the existing delete (confirm modal, Shift skips it), download
/// and favorite paths of the media viewer.
#[inline(never)]
pub(crate) fn attachment_hover_toolbar(args: AttachmentToolbarArgs<'_>) -> Option<AnyElement> {
    let view = args.view.clone();
    let target = args.target.clone();
    let download: ToolbarHandler = {
        let (view, target) = (view.clone(), target.clone());
        Rc::new(move |_, _, cx| {
            let _ = view.update(cx, |v, cx| v.download_media(&target, cx));
        })
    };
    let favorite: ToolbarHandler = {
        let (view, target) = (view.clone(), target.clone());
        Rc::new(move |_, window, cx| {
            let _ = view.update(cx, |v, cx| v.toggle_media_favorite(&target, window, cx));
        })
    };
    let delete: Option<ToolbarHandler> = args.can_delete.then(|| -> ToolbarHandler {
        let (view, target) = (view.clone(), target.clone());
        Rc::new(move |ev, window, cx| {
            let skip_confirm = ev.modifiers().shift;
            let _ = view.update(cx, |v, cx| v.request_delete_media_attachment(&target, skip_confirm, window, cx));
        })
    });
    media_hover_toolbar(
        &args.key,
        args.group,
        args.theme,
        args.tile.0,
        args.tile.1,
        ToolbarActions {
            delete,
            download,
            favorite,
            download_tip: l10n::tr(if args.animated { "Download GIF" } else { "Download image" }),
            favorite_tip: l10n::tr("Add to favorites"),
            delete_tip: l10n::tr("Delete"),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_thresholds_match_official_overlay_fit() {
        // 3 buttons: 3*28 + 2*2 + 2*3 = 94, plus 2*8 = 110 wide; 28 + 6 + 16 = 50 high.
        assert!(toolbar_fits(3, 110.0, 50.0));
        assert!(!toolbar_fits(3, 109.0, 50.0));
        assert!(!toolbar_fits(3, 110.0, 49.0));
        assert!(toolbar_fits(2, 80.0, 50.0));
    }
}
