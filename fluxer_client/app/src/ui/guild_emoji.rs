//! Community settings Emoji and Stickers tabs (`GuildEmojiTab.tsx` / `GuildStickersTab.tsx`): the list with a
//! search field and slot counter, emoji upload through the bulk endpoint, rename, and delete behind a
//! confirmation modal. Both tabs share this one modal.

use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use fluxer_client_core::state::{Snowflake, bits};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _};
use gpui_kit::{
    AnyElement, Context, Entity, ExternalPaths, Focusable as _, FontWeight, ObjectFit, PathPromptOptions, SharedString,
    StyledImage as _, Subscription, Window, div, img, prelude::*, px,
};

use crate::client_view::ClientView;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::alert_center::alert_margin_top;
use crate::ui::l10n;
use crate::ui::overlay::{self, Overlay};

/// `MAX_GUILD_EMOJIS` / `MAX_GUILD_STICKERS` (`LimitConstants.ts`).
const MAX_SLOTS: usize = 500;
/// `ASSET_FORMAT_POLICY.emoji.maxBytes`.
const EMOJI_MAX_BYTES: usize = 512 * 1024;
/// Static emoji are resized to fit 128x128 before upload (`optimizeEmojiImage(file, maxSize, 128)`).
const EMOJI_EDGE: u32 = 128;
/// Static stickers are resized to fit 320x320 before upload.
const STICKER_EDGE: u32 = 320;
/// Bulk upload batch limit (`MAX_EMOJIS_PER_UPLOAD`).
const MAX_PER_UPLOAD: usize = 50;

/// One emoji or sticker row of `GET /guilds/{g}/emojis` / `/stickers`.
#[derive(Debug, Clone, PartialEq)]
pub struct ExpressionItem {
    pub id: Snowflake,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub animated: bool,
    pub uploader: Option<String>,
}

impl ExpressionItem {
    /// Parses the raw list (`GuildEmojiWithUser[]` / `GuildStickerWithUserResponse[]`), newest first like the
    /// official tab (`sortBySnowflakeDesc`).
    pub fn parse_list(value: &serde_json::Value) -> Vec<Self> {
        let mut items: Vec<Self> = value
            .as_array()
            .map(|list| list.iter().filter_map(Self::parse).collect())
            .unwrap_or_default();
        items.sort_by_key(|item| std::cmp::Reverse(item.id.0));
        items
    }

    fn parse(value: &serde_json::Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
        let id = text("id")?.parse::<u64>().ok()?;
        let uploader = value.get("user").and_then(|user| {
            let text = |key: &str| user.get(key).and_then(serde_json::Value::as_str);
            text("global_name").or_else(|| text("username")).map(str::to_owned)
        });
        Some(Self {
            id: Snowflake(id),
            name: text("name").unwrap_or_default(),
            description: text("description").unwrap_or_default(),
            tags: value
                .get("tags")
                .and_then(serde_json::Value::as_array)
                .map(|tags| tags.iter().filter_map(|t| t.as_str().map(str::to_owned)).collect())
                .unwrap_or_default(),
            animated: value.get("animated").and_then(serde_json::Value::as_bool).unwrap_or(false),
            uploader,
        })
    }
}

pub struct GuildExpressionsModal {
    pub guild_id: Snowflake,
    /// `false` = Emoji tab, `true` = Stickers tab.
    pub sticker: bool,
    pub items: Vec<ExpressionItem>,
    pub loading: bool,
    /// An upload, rename or delete request is in flight.
    pub busy: bool,
    pub error: Option<String>,
    pub search_input: Entity<InputState>,
    pub rename_input: Entity<InputState>,
    pub renaming: Option<Snowflake>,
    pub grid_layout: bool,
    pub clone_saving: bool,
    pub clone_seq: u64,
    _subscription: Subscription,
}

/// Permission gate of both tabs (`GuildSettingsConstants.ts`: `CREATE_EXPRESSIONS` or `MANAGE_EXPRESSIONS`).
pub fn can_open(view: &ClientView, guild_id: Snowflake) -> bool {
    view.backend.state().guild_permissions(guild_id) & (bits::CREATE_EXPRESSIONS | bits::MANAGE_EXPRESSIONS) != 0
}

fn can_manage(view: &ClientView, guild_id: Snowflake) -> bool {
    view.backend.state().guild_permissions(guild_id) & bits::MANAGE_EXPRESSIONS != 0
}

fn can_create(view: &ClientView, guild_id: Snowflake) -> bool {
    view.backend.state().guild_permissions(guild_id) & bits::CREATE_EXPRESSIONS != 0
}

fn can_manage_guild(view: &ClientView, guild_id: Snowflake) -> bool {
    view.backend.state().guild_permissions(guild_id) & bits::MANAGE_GUILD != 0
}

impl ClientView {
    pub(crate) fn open_guild_expressions(
        &mut self,
        guild_id: Snowflake,
        sticker: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !can_open(self, guild_id) {
            return;
        }
        self.prepare_overlay_replace(cx);
        self.autocomplete = None;
        let placeholder = if sticker { l10n::tr("Search stickers") } else { l10n::tr("Search emojis") };
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&search_input, window, |_, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                cx.notify();
            }
        });
        self.overlay = Overlay::GuildExpressions(GuildExpressionsModal {
            guild_id,
            sticker,
            items: Vec::new(),
            loading: true,
            busy: false,
            error: None,
            search_input,
            rename_input,
            renaming: None,
            grid_layout: false,
            clone_saving: false,
            clone_seq: 0,
            _subscription: subscription,
        });
        let seq = self.next_invite_seq();
        self.backend.list_guild_expressions(seq, guild_id, sticker);
        cx.notify();
    }

    fn refresh_guild_expressions(&mut self, cx: &mut Context<Self>) {
        let Overlay::GuildExpressions(modal) = &mut self.overlay else { return };
        modal.loading = true;
        let (guild_id, sticker) = (modal.guild_id, modal.sticker);
        let seq = self.next_invite_seq();
        self.backend.list_guild_expressions(seq, guild_id, sticker);
        cx.notify();
    }

    pub(crate) fn guild_expressions_loaded(
        &mut self,
        _seq: u64,
        guild_id: Snowflake,
        sticker: bool,
        result: Result<serde_json::Value, String>,
        cx: &mut Context<Self>,
    ) {
        let Overlay::GuildExpressions(modal) = &mut self.overlay else { return };
        if modal.guild_id != guild_id || modal.sticker != sticker {
            return;
        }
        modal.loading = false;
        match result {
            Ok(value) => {
                modal.items = ExpressionItem::parse_list(&value);
                modal.error = None;
            }
            Err(err) => modal.error = Some(err),
        }
        cx.notify();
    }

    pub(crate) fn toggle_guild_clone_allowed(&mut self, next_allowed: bool, cx: &mut Context<Self>) {
        let (guild_id, sticker) = {
            let Overlay::GuildExpressions(modal) = &self.overlay else { return };
            if modal.clone_saving {
                return;
            }
            (modal.guild_id, modal.sticker)
        };
        if !can_manage_guild(self, guild_id) {
            return;
        }
        let seq = self.next_invite_seq();
        if let Overlay::GuildExpressions(modal) = &mut self.overlay {
            modal.clone_saving = true;
            modal.clone_seq = seq;
            modal.error = None;
        }
        self.backend.set_guild_clone_allowed(seq, guild_id, sticker, next_allowed);
        cx.notify();
    }

    pub(crate) fn guild_clone_allowed_updated(
        &mut self,
        seq: u64,
        guild_id: Snowflake,
        sticker: bool,
        _allowed: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Overlay::GuildExpressions(modal) = &mut self.overlay else { return };
        if modal.guild_id != guild_id || modal.sticker != sticker || modal.clone_seq != seq {
            return;
        }
        modal.clone_saving = false;
        modal.error = error;
        cx.notify();
    }

    pub(crate) fn guild_expression_changed(
        &mut self,
        _seq: u64,
        guild_id: Snowflake,
        sticker: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Overlay::GuildExpressions(modal) = &mut self.overlay else { return };
        if modal.guild_id != guild_id || modal.sticker != sticker {
            return;
        }
        modal.busy = false;
        modal.error = error;
        // The list is re-read either way: a bulk upload can succeed for some files and fail for others.
        self.refresh_guild_expressions(cx);
    }

    /// Opens the file picker and uploads the chosen images as emojis (`handleFileSelect`).
    pub(crate) fn upload_expression_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (guild_id, sticker, item_count) = {
            let Overlay::GuildExpressions(modal) = &self.overlay else { return };
            if modal.busy {
                return;
            }
            (modal.guild_id, modal.sticker, modal.items.len())
        };
        if !(can_create(self, guild_id) || can_manage(self, guild_id)) {
            return;
        }
        let free_slots = MAX_SLOTS.saturating_sub(item_count);
        if free_slots == 0 {
            if let Overlay::GuildExpressions(modal) = &mut self.overlay {
                modal.error = Some(if sticker {
                    l10n::tr("You can't add more stickers. Delete some existing stickers to make room.")
                } else {
                    l10n::tr("You can't add more emojis. Delete some existing emojis to make room.")
                });
                cx.notify();
            }
            return;
        }
        let paths: Vec<PathBuf> = paths.into_iter().take(free_slots.min(MAX_PER_UPLOAD)).collect();
        if paths.is_empty() {
            return;
        }
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    if sticker {
                        prepare_stickers(&paths)
                    } else {
                        prepare_emojis(&paths)
                    }
                })
                .await;
            let _ = window_handle.update(cx, |_, _, cx| {
                let _ = this.update(cx, |view, cx| view.submit_expression_upload(guild_id, sticker, prepared, cx));
            });
        })
        .detach();
    }

    pub(crate) fn pick_emoji_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::GuildExpressions(modal) = &mut self.overlay else { return };
        if modal.busy {
            return;
        }
        let sticker = modal.sticker;
        let free_slots = MAX_SLOTS.saturating_sub(modal.items.len());
        if free_slots == 0 {
            modal.error = Some(if sticker {
                l10n::tr("You can't add more stickers. Delete some existing stickers to make room.")
            } else {
                l10n::tr("You can't add more emojis. Delete some existing emojis to make room.")
            });
            cx.notify();
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(if sticker {
                l10n::tr("Upload sticker").into()
            } else {
                l10n::tr("Upload emoji").into()
            }),
        });
        let window_handle = window.window_handle();
        cx.spawn(async move |this, cx| {
            let paths = match picked.await {
                Ok(Ok(Some(paths))) => paths,
                Ok(Ok(None)) | Err(_) => return,
                Ok(Err(err)) => {
                    tracing::warn!(%err, "expression file picker failed");
                    return;
                }
            };
            let _ = window_handle.update(cx, |_, window, cx| {
                let _ = this.update(cx, |view, cx| view.upload_expression_paths(paths, window, cx));
            });
        })
        .detach();
    }

    fn submit_expression_upload(
        &mut self,
        guild_id: Snowflake,
        sticker: bool,
        prepared: PreparedEmojis,
        cx: &mut Context<Self>,
    ) {
        let Overlay::GuildExpressions(modal) = &mut self.overlay else { return };
        if modal.guild_id != guild_id || modal.sticker != sticker {
            return;
        }
        if prepared.ready.is_empty() {
            modal.error = Some(prepared.failures.join("; "));
            cx.notify();
            return;
        }
        modal.busy = true;
        // Files that could not be prepared are reported next to the server's own failures.
        modal.error = (!prepared.failures.is_empty()).then(|| prepared.failures.join("; "));
        let seq = self.next_invite_seq();
        if sticker {
            self.backend.upload_guild_stickers(seq, guild_id, prepared.ready);
        } else {
            self.backend.upload_guild_emojis(seq, guild_id, prepared.ready);
        }
        cx.notify();
    }

    pub(crate) fn begin_rename_expression(&mut self, id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let Overlay::GuildExpressions(modal) = &mut self.overlay else { return };
        let Some(item) = modal.items.iter().find(|item| item.id == id) else { return };
        let name = item.name.clone();
        modal.renaming = Some(id);
        modal.rename_input.update(cx, |input, cx| input.set_value(name, window, cx));
        let focus = modal.rename_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    pub(crate) fn cancel_rename_expression(&mut self, cx: &mut Context<Self>) {
        let Overlay::GuildExpressions(modal) = &mut self.overlay else { return };
        modal.renaming = None;
        cx.notify();
    }

    pub(crate) fn commit_rename_expression(&mut self, cx: &mut Context<Self>) {
        let (guild_id, sticker, id, name, description, tags) = {
            let Overlay::GuildExpressions(modal) = &mut self.overlay else { return };
            let Some(id) = modal.renaming else { return };
            let name = modal.rename_input.read(cx).value().trim().to_owned();
            let Some(item) = modal.items.iter().find(|item| item.id == id) else { return };
            // Official name rules: emoji 2-32 characters, sticker 2-30.
            let max = if modal.sticker { 30 } else { 32 };
            let length = name.chars().count();
            if length < 2 || length > max {
                modal.error = Some(if length < 2 {
                    l10n::tr("Name must be at least 2 characters long")
                } else {
                    l10n::tr_args("Name must be at most {max} characters long", &[("max", &max.to_string())])
                });
                cx.notify();
                return;
            }
            if name == item.name {
                modal.renaming = None;
                cx.notify();
                return;
            }
            let (description, tags) = (item.description.clone(), item.tags.clone());
            modal.renaming = None;
            modal.busy = true;
            modal.error = None;
            (modal.guild_id, modal.sticker, id, name, description, tags)
        };
        let seq = self.next_invite_seq();
        self.backend.rename_guild_expression(seq, guild_id, id, sticker, name, description, tags);
        cx.notify();
    }

    /// Delete asks first (`Delete :name:? Can't be undone.`); only the confirmed action sends the request.
    pub(crate) fn confirm_delete_expression(&mut self, id: Snowflake, window: &mut Window, cx: &mut Context<Self>) {
        let (guild_id, sticker, name) = {
            let Overlay::GuildExpressions(modal) = &self.overlay else { return };
            let Some(item) = modal.items.iter().find(|item| item.id == id) else { return };
            (modal.guild_id, modal.sticker, item.name.clone())
        };
        let handle = cx.weak_entity();
        let title = if sticker { l10n::tr("Delete sticker") } else { l10n::tr("Delete emoji") };
        let desc = if sticker {
            l10n::tr_args("Delete {name}? Can't be undone.", &[("name", &name)])
        } else {
            l10n::tr_args("Delete :{emojiName}:? Can't be undone.", &[("emojiName", &name)])
        };
        let ok_label = l10n::tr("Delete");
        window.open_alert_dialog(cx, move |alert, window, _| {
            let handle = handle.clone();
            alert
                .confirm()
                .margin_top(alert_margin_top(window, &desc, 0.0))
                .title(title.clone())
                .description(desc.clone())
                .ok_text(ok_label.clone())
                .on_ok(move |_, _, cx| {
                    let _ = handle.update(cx, |view, cx| view.submit_delete_expression(guild_id, sticker, id, cx));
                    true
                })
        });
    }

    fn submit_delete_expression(&mut self, guild_id: Snowflake, sticker: bool, id: Snowflake, cx: &mut Context<Self>) {
        let Overlay::GuildExpressions(modal) = &mut self.overlay else { return };
        if modal.guild_id != guild_id || modal.sticker != sticker {
            return;
        }
        modal.busy = true;
        modal.error = None;
        let seq = self.next_invite_seq();
        self.backend.delete_guild_expression(seq, guild_id, id, sticker);
        cx.notify();
    }
}

/// Result of preparing the picked files for the bulk endpoint.
pub struct PreparedEmojis {
    /// `(name, base64 data URL)` pairs.
    pub ready: Vec<(String, String)>,
    /// `file: reason` lines for files that could not be prepared.
    pub failures: Vec<String>,
}

/// `sanitizeEmojiName`: the file stem without non-word characters, padded to 2 and cut to 32.
pub fn sanitize_emoji_name(file_name: &str) -> String {
    sanitize_expression_name(file_name, 32)
}

/// Sticker name rules: stem without non-word characters, padded to 2 and cut to 30.
pub fn sanitize_sticker_name(file_name: &str) -> String {
    sanitize_expression_name(file_name, 30)
}

fn sanitize_expression_name(file_name: &str, max_len: usize) -> String {
    let stem = file_name.split('.').next().unwrap_or_default();
    let mut name: String = stem.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
    while name.chars().count() < 2 {
        name.push('_');
    }
    name.chars().take(max_len).collect()
}

fn prepare_emojis(paths: &[PathBuf]) -> PreparedEmojis {
    let mut ready = Vec::new();
    let mut failures = Vec::new();
    for path in paths {
        let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match prepare_asset(path, EMOJI_EDGE) {
            Ok(image) => ready.push((sanitize_emoji_name(&file_name), image)),
            Err(reason) => failures.push(format!("{file_name}: {reason}")),
        }
    }
    PreparedEmojis { ready, failures }
}

fn prepare_stickers(paths: &[PathBuf]) -> PreparedEmojis {
    let mut ready = Vec::new();
    let mut failures = Vec::new();
    for path in paths {
        let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match prepare_asset(path, STICKER_EDGE) {
            Ok(image) => ready.push((sanitize_sticker_name(&file_name), image)),
            Err(reason) => failures.push(format!("{file_name}: {reason}")),
        }
    }
    PreparedEmojis { ready, failures }
}

/// Static PNG/JPEG are resized to fit `max_edge`x`max_edge` and re-encoded as PNG; animated or other formats must
/// already fit the size limit and are sent unchanged.
fn prepare_asset(path: &std::path::Path, max_edge: u32) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|err| err.to_string())?;
    let extension = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let mime = match extension.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        _ => return Err(l10n::tr("Unsupported file type")),
    };
    if matches!(mime, "image/png" | "image/jpeg") {
        // A PNG can be animated (APNG); only plain static images are re-encoded.
        if mime == "image/png" && bytes.windows(4).any(|w| w == b"acTL") {
            return data_url_within_limit(mime, &bytes);
        }
        let decoded = image::load_from_memory(&bytes).map_err(|err| err.to_string())?;
        let resized = if decoded.width() > max_edge || decoded.height() > max_edge {
            decoded.resize(max_edge, max_edge, image::imageops::FilterType::Lanczos3)
        } else {
            decoded
        };
        let mut png = std::io::Cursor::new(Vec::new());
        resized.write_to(&mut png, image::ImageFormat::Png).map_err(|err| err.to_string())?;
        return data_url_within_limit("image/png", &png.into_inner());
    }
    data_url_within_limit(mime, &bytes)
}

fn data_url_within_limit(mime: &str, bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > EMOJI_MAX_BYTES {
        return Err(l10n::tr_args(
            "This file is {fileSize} KB, over the {maxSize} KB limit.",
            &[("fileSize", &(bytes.len() / 1024).to_string()), ("maxSize", &(EMOJI_MAX_BYTES / 1024).to_string())],
        ));
    }
    Ok(format!("data:{mime};base64,{}", BASE64_STANDARD.encode(bytes)))
}

/// Sidebar of the two expression tabs plus Close; the active tab is highlighted.
#[inline(never)]
fn sidebar(modal: &GuildExpressionsModal, can_emoji_tabs: bool, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let guild_id = modal.guild_id;
    let entry = |id: &'static str, label: &'static str, icon: AppIcon, active: bool, sticker: bool, cx: &mut Context<ClientView>| {
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .px_2()
            .py(px(6.))
            .rounded(px(6.))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .when(active, |d| d.bg(theme.accent).text_color(theme.foreground).font_weight(FontWeight::SEMIBOLD))
            .when(!active, |d| {
                d.cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_guild_expressions(guild_id, sticker, window, cx)))
            })
            .child(Icon::new(icon).small())
            .child(div().text_sm().truncate().child(l10n::tr(label)))
    };
    div()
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
                .when(can_emoji_tabs, |d| {
                    d.child(entry("guild-settings-tab-emoji", "Emoji", AppIcon::Smiley, !modal.sticker, false, cx))
                        .child(entry("guild-settings-tab-stickers", "Stickers", AppIcon::Sticker, modal.sticker, true, cx))
                }),
        )
        .child(
            div().flex_none().px_3().py_3().border_t_1().border_color(theme.border).child(
                Button::new("guild-expressions-close")
                    .ghost()
                    .small()
                    .w_full()
                    .label(l10n::tr("Close"))
                    .on_click(cx.listener(|this, _, window, cx| this.close_overlay(window, cx))),
            ),
        )
        .into_any_element()
}

pub fn render(view: &ClientView, modal: &GuildExpressionsModal, theme: &Theme, cx: &mut Context<ClientView>) -> AnyElement {
    let guild_id = modal.guild_id;
    let sticker = modal.sticker;
    let manage = can_manage(view, guild_id);
    let create = can_create(view, guild_id);
    let manage_guild = can_manage_guild(view, guild_id);
    let clone_allowed = view.backend.state().guilds.get(&guild_id).map(|g| {
        if sticker {
            g.clone_sticker_allowed
        } else {
            g.clone_emoji_allowed
        }
    });
    let media = view.backend.media().map(str::to_owned);
    let query = modal.search_input.read(cx).value().trim().to_lowercase();
    let me = view.backend.state().current_user_id();
    let shown: Vec<&ExpressionItem> = modal
        .items
        .iter()
        .filter(|item| {
            query.is_empty()
                || item.name.to_lowercase().contains(&query)
                || item.description.to_lowercase().contains(&query)
                || item.tags.iter().any(|tag| tag.to_lowercase().contains(&query))
        })
        .collect();
    let _ = me;

    let count_label = if sticker {
        l10n::tr_args(
            "{count} of {max} sticker slots used",
            &[("count", &modal.items.len().to_string()), ("max", &MAX_SLOTS.to_string())],
        )
    } else {
        l10n::tr_args(
            "{count} of {max} emoji slots used",
            &[("count", &modal.items.len().to_string()), ("max", &MAX_SLOTS.to_string())],
        )
    };
    let requirements = if sticker {
        l10n::tr("Stickers are saved at 320x320 pixels and must be under 512 KB. Static images are resized and compressed automatically. Animated stickers must already fit the limit.")
    } else {
        l10n::tr("Emoji names need at least 2 characters and can use letters, numbers, and underscores. Emojis must be under 512 KB. Static images are resized to 128x128 pixels and compressed automatically. Animated emojis must already fit the limit.")
    };

    let upload = create || manage;
    let slots = div()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .p_3()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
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
                        .child(if sticker { l10n::tr("Sticker slots") } else { l10n::tr("Emoji slots") }),
                )
                .child(div().text_xs().text_color(theme.muted_foreground).child(count_label))
                .child(div().text_xs().text_color(theme.muted_foreground).child(requirements)),
        )
        .when(upload, |d| {
            d.child(
                div().debug_selector(|| "guild-emoji-upload".to_owned()).flx("guild-emoji-upload").child(
                    Button::new("guild-emoji-upload")
                        .primary()
                        .small()
                        .disabled(modal.busy)
                        .label(if sticker { l10n::tr("Upload sticker") } else { l10n::tr("Upload emoji") })
                        .on_click(cx.listener(|this, _, window, cx| this.pick_emoji_files(window, cx))),
                ),
            )
        });

    let mut rows = if modal.grid_layout {
        div()
            .id("guild-expressions-grid")
            .debug_selector(|| "guild-expressions-grid".to_owned())
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2()
    } else {
        div()
            .id("guild-expressions-list")
            .debug_selector(|| "guild-expressions-list".to_owned())
            .flex()
            .flex_col()
            .gap_1()
    };
    if modal.loading && modal.items.is_empty() {
        rows = rows.child(div().p_4().text_sm().text_color(theme.muted_foreground).child(l10n::tr("Loading…")));
    } else if modal.items.is_empty() {
        rows = rows.child(
            div()
                .p_4()
                .debug_selector(|| "guild-expressions-empty".to_owned())
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(if sticker { l10n::tr("No stickers found") } else { l10n::tr("No emojis found") }),
        );
    } else if shown.is_empty() {
        rows = rows.child(
            div().p_4().text_sm().text_color(theme.muted_foreground).child(if sticker {
                l10n::tr("No stickers found matching your search.")
            } else {
                l10n::tr("No emojis found matching your search.")
            }),
        );
    }
    for (idx, item) in shown.iter().enumerate() {
        if modal.grid_layout {
            rows = rows.child(item_grid_card(idx, item, modal, manage, media.as_deref(), theme, cx));
        } else {
            rows = rows.child(item_row(idx, item, modal, manage, media.as_deref(), theme, cx));
        }
    }

    let layout_toggle = div()
        .flex()
        .flex_row()
        .gap_1()
        .child(
            div().debug_selector(|| "guild-emoji-layout-list".to_owned()).child(
                Button::new("guild-emoji-layout-list")
                    .ghost()
                    .small()
                    .selected(!modal.grid_layout)
                    .label(l10n::tr("List"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Overlay::GuildExpressions(m) = &mut this.overlay {
                            m.grid_layout = false;
                            cx.notify();
                        }
                    })),
            ),
        )
        .child(
            div().debug_selector(|| "guild-emoji-layout-grid".to_owned()).child(
                Button::new("guild-emoji-layout-grid")
                    .ghost()
                    .small()
                    .selected(modal.grid_layout)
                    .label(l10n::tr("Grid"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Overlay::GuildExpressions(m) = &mut this.overlay {
                            m.grid_layout = true;
                            cx.notify();
                        }
                    })),
            ),
        );

    let clone_card = clone_allowed.map(|allowed| {
        let (label, description) = if sticker {
            (
                l10n::tr("Let others clone your stickers"),
                l10n::tr("This is off until you turn it on. While it is on, members of other communities can use the in-app one-click \"Clone\" shortcut on your custom stickers. Turning it off does not prevent anyone from saving the image and uploading it themselves."),
            )
        } else {
            (
                l10n::tr("Let others clone your emojis"),
                l10n::tr("This is off until you turn it on. While it is on, members of other communities can use the in-app one-click \"Clone\" shortcut on your custom emojis. Turning it off does not prevent anyone from saving the image and uploading it themselves."),
            )
        };
        div()
            .rounded(px(8.))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background_secondary)
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .flx("guild.guild-tabs.clone-allowed-toggle.container")
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(label))
                            .child(div().text_xs().text_color(theme.muted_foreground).child(description)),
                    )
                    .child(
                        div()
                            .flex_none()
                            .debug_selector(|| "guild-clone-allowed-switch".to_owned())
                            .flx("guild.guild-tabs.clone-allowed-toggle.switch.change")
                            .child(
                                Switch::new("guild-clone-allowed-switch")
                                    .checked(allowed)
                                    .disabled(!manage_guild || modal.clone_saving)
                                    .on_change(cx.listener(move |this, next: &bool, _, cx| {
                                        this.toggle_guild_clone_allowed(*next, cx);
                                    })),
                            ),
                    ),
            )
            .when(!manage_guild, |d| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .flx("guild.guild-tabs.clone-allowed-toggle.permission-hint")
                        .child(l10n::tr("Only members with the \"Manage Community\" permission can change this.")),
                )
            })
    });

    let brand = theme.brand;
    let body = div()
        .id("guild-expressions-modal")
        .debug_selector(|| "guild-expressions-modal".to_owned())
        .flex()
        .flex_col()
        .gap_3()
        .when(upload && !modal.busy, |d| {
            d.drag_over::<ExternalPaths>(move |s, _, _, _| {
                s.border_1().border_color(brand).rounded(px(8.))
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.upload_expression_paths(paths.paths().to_vec(), window, cx);
            }))
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .debug_selector(|| "guild-expressions-search".to_owned())
                        .child(Input::new(&modal.search_input).small()),
                )
                .child(layout_toggle),
        )
        .child(slots)
        .children(clone_card)
        .when_some(modal.error.clone(), |d, err| {
            d.child(div().text_xs().text_color(theme.danger).child(err))
        })
        .child(rows);

    let can_tabs = can_open(view, guild_id);
    let title: SharedString = if sticker { l10n::tr("Stickers").into() } else { l10n::tr("Emoji").into() };
    let handle = cx.weak_entity();
    overlay::settings_modal(sidebar(modal, can_tabs, theme, cx), title, body, theme, move |window, cx| {
        let _ = handle.update(cx, |v, cx| v.close_overlay(window, cx));
    })
}

/// One emoji/sticker row: picture, `:name:`, uploader, and rename/delete buttons (or the inline rename field).
#[inline(never)]
fn item_row(
    idx: usize,
    item: &ExpressionItem,
    modal: &GuildExpressionsModal,
    manage: bool,
    media: Option<&str>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let id = item.id;
    let sticker = modal.sticker;
    let renaming = modal.renaming == Some(id);
    // Only members with Manage expressions edit every row; the uploader check of the official tab needs the
    // uploader id, which the list keeps only as a display name, so creators without it see rows read-only.
    let can_modify = manage;
    let picture = {
        let size = if sticker { 40. } else { 32. };
        let url = media.map(|media| {
            let media = media.trim_end_matches('/');
            if sticker {
                format!("{media}/stickers/{id}.webp?size=96")
            } else {
                format!("{media}/emojis/{id}.webp?size=44")
            }
        });
        match url {
            Some(url) => img(SharedString::from(url)).size(px(size)).object_fit(ObjectFit::Contain).into_any_element(),
            None => div().size(px(size)).into_any_element(),
        }
    };
    let label: SharedString = if sticker { item.name.clone().into() } else { format!(":{}:", item.name).into() };
    let mut name_cell = div().flex_1().min_w_0().flex().flex_col().gap_0p5();
    if renaming {
        name_cell = name_cell.child(Input::new(&modal.rename_input).small());
    } else {
        name_cell = name_cell.child(div().text_sm().font_weight(FontWeight::MEDIUM).truncate().child(label)).when_some(
            item.uploader.clone(),
            |d, uploader| {
                d.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .truncate()
                        .child(l10n::tr_args("Uploaded by {name}", &[("name", &uploader)])),
                )
            },
        );
    }
    let actions = if renaming {
        div()
            .flex()
            .flex_row()
            .gap_1()
            .child(
                Button::new(("guild-expression-save", idx))
                    .primary()
                    .small()
                    .label(l10n::tr("Save"))
                    .on_click(cx.listener(|this, _, _, cx| this.commit_rename_expression(cx))),
            )
            .child(
                Button::new(("guild-expression-cancel", idx))
                    .ghost()
                    .small()
                    .label(l10n::tr("Cancel"))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_rename_expression(cx))),
            )
    } else {
        div()
            .flex()
            .flex_row()
            .gap_1()
            .when(can_modify, |d| {
                d.child(
                    div().debug_selector(move || format!("guild-expression-rename-{idx}")).flx("guild-expression-rename").child(
                        Button::new(("guild-expression-rename", idx))
                            .ghost()
                            .small()
                            .disabled(modal.busy)
                            .icon(AppIcon::PencilSimple)
                            .accessibility_label(l10n::tr("Rename"))
                            .on_click(cx.listener(move |this, _, window, cx| this.begin_rename_expression(id, window, cx))),
                    ),
                )
                .child(
                    div().debug_selector(move || format!("guild-expression-delete-{idx}")).flx("guild-expression-delete").child(
                        Button::new(("guild-expression-delete", idx))
                            .ghost()
                            .small()
                            .disabled(modal.busy)
                            .icon(AppIcon::Trash)
                            .accessibility_label(l10n::tr("Delete"))
                            .on_click(cx.listener(move |this, _, window, cx| this.confirm_delete_expression(id, window, cx))),
                    ),
                )
            })
    };
    div()
        .id(("guild-expression-row", idx))
        .debug_selector(move || format!("guild-expression-row-{idx}"))
        .min_h(px(48.))
        .px_3()
        .py_1()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .hover(|s| s.bg(theme.hover_bg))
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .child(div().flex_none().w(px(40.)).h(px(40.)).flex().items_center().justify_center().child(picture))
        .child(name_cell)
        .child(actions)
        .into_any_element()
}

#[inline(never)]
fn item_grid_card(
    idx: usize,
    item: &ExpressionItem,
    modal: &GuildExpressionsModal,
    manage: bool,
    media: Option<&str>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let id = item.id;
    let sticker = modal.sticker;
    let size = if sticker { 64. } else { 44. };
    let url = media.map(|media| {
        let media = media.trim_end_matches('/');
        if sticker {
            format!("{media}/stickers/{id}.webp?size=96")
        } else {
            format!("{media}/emojis/{id}.webp?size=64")
        }
    });
    let picture = match url {
        Some(url) => img(SharedString::from(url)).size(px(size)).object_fit(ObjectFit::Contain).into_any_element(),
        None => div().size(px(size)).into_any_element(),
    };
    let label: SharedString = if sticker { item.name.clone().into() } else { format!(":{}:", item.name).into() };
    let delete_btn = manage.then(|| {
        let disabled = modal.busy;
        Button::new(("guild-expression-grid-delete", idx))
            .ghost()
            .xsmall()
            .disabled(disabled)
            .label(l10n::tr("Delete"))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.confirm_delete_expression(id, window, cx);
            }))
    });
    div()
        .id(("guild-expression-card", idx))
        .debug_selector(move || format!("guild-expression-card-{idx}"))
        .w(px(140.))
        .p_2()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.background_secondary)
        .hover(|s| s.bg(theme.hover_bg))
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .child(div().w_full().h(px(64.)).flex().items_center().justify_center().child(picture))
        .child(div().w_full().text_xs().font_weight(FontWeight::MEDIUM).truncate().text_center().child(label))
        .children(delete_btn)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_matches_the_official_rules() {
        assert_eq!(sanitize_emoji_name("party-parrot.gif"), "partyparrot");
        assert_eq!(sanitize_emoji_name("a.png"), "a_");
        assert_eq!(sanitize_emoji_name("!!.png"), "__");
        assert_eq!(sanitize_emoji_name(&format!("{}.png", "x".repeat(40))).chars().count(), 32);
        assert_eq!(sanitize_sticker_name("cool-sticker.png"), "coolsticker");
        assert_eq!(sanitize_sticker_name("s.png"), "s_");
        assert_eq!(sanitize_sticker_name(&format!("{}.png", "y".repeat(40))).chars().count(), 30);
    }

    #[test]
    fn list_parsing_sorts_newest_first_and_reads_uploaders() {
        let value = serde_json::json!([
            { "id": "10", "name": "old", "animated": false, "user": { "id": "1", "username": "ann" } },
            { "id": "20", "name": "new", "animated": true, "description": "d", "tags": ["x"], "user": { "id": "1", "username": "ann", "global_name": "Ann" } },
            { "name": "broken" },
        ]);
        let items = ExpressionItem::parse_list(&value);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "new");
        assert!(items[0].animated);
        assert_eq!(items[0].uploader.as_deref(), Some("Ann"));
        assert_eq!(items[0].tags, vec!["x".to_owned()]);
        assert_eq!(items[1].uploader.as_deref(), Some("ann"));
    }

    #[test]
    fn oversized_files_are_rejected_before_upload() {
        assert!(data_url_within_limit("image/gif", &vec![0; EMOJI_MAX_BYTES + 1]).is_err());
        let ok = data_url_within_limit("image/gif", &[1, 2, 3]).expect("small file");
        assert!(ok.starts_with("data:image/gif;base64,"));
    }

    #[gpui_kit::test]
    fn clone_allowed_toggle_checks_manage_guild_and_preserves_features(cx: &mut gpui_kit::TestAppContext) {
        use crate::backend::Backend;
        use crate::tests::{offline_rest, open_client, runtime};
        use fluxer_client_core::Dispatch;
        use serde_json::json;

        let guild_id = Snowflake(10);
        let owner_id = Snowflake(1);
        let member_id = Snowflake(2);
        let guild_json = |owner: Snowflake| {
            json!({
                "id": guild_id.to_string(),
                "name": "Clone Guild",
                "owner_id": owner.to_string(),
                "features": ["INVITES_DISABLED", "MEMBER_DMS_DISABLED"],
                "roles": [{
                    "id": guild_id.to_string(),
                    "name": "@everyone",
                    "permissions": (bits::MANAGE_EXPRESSIONS).to_string()
                }],
            })
        };

        let rt = runtime();
        let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "clone-test",
                "user": { "id": member_id.to_string(), "username": "member" },
                "guilds": [guild_json(owner_id)],
            }),
        });
        let (view, vcx) = open_client(cx, backend, events);

        // Without MANAGE_GUILD (not owner), toggling is a no-op.
        view.update_in(vcx, |v, window, cx| {
            v.open_guild_expressions(guild_id, false, window, cx);
            v.toggle_guild_clone_allowed(true, cx);
            assert!(v.backend.sent_guild_patches.lock().unwrap().is_empty());
        });

        // With MANAGE_GUILD (owner), Emoji tab sends CLONE_EMOJI_ENABLED and preserves other toggleable features.
        view.update_in(vcx, |v, window, cx| {
            v.backend.state().apply(&Dispatch {
                t: "GUILD_UPDATE".to_owned(),
                s: 2,
                d: guild_json(member_id),
            });
            v.open_guild_expressions(guild_id, false, window, cx);
            v.toggle_guild_clone_allowed(true, cx);
            let patches = v.backend.sent_guild_patches.lock().unwrap();
            assert_eq!(patches.len(), 1);
            let mut features = patches[0].1.features.clone().unwrap();
            features.sort();
            assert_eq!(
                features,
                vec!["CLONE_EMOJI_ENABLED", "INVITES_DISABLED", "MEMBER_DMS_DISABLED"]
            );
        });

        // Stickers tab sends CLONE_STICKER_ENABLED and preserves other toggleable features.
        view.update_in(vcx, |v, window, cx| {
            v.open_guild_expressions(guild_id, true, window, cx);
            v.toggle_guild_clone_allowed(true, cx);
            let patches = v.backend.sent_guild_patches.lock().unwrap();
            assert_eq!(patches.len(), 2);
            let mut features = patches[1].1.features.clone().unwrap();
            features.sort();
            assert_eq!(
                features,
                vec!["CLONE_STICKER_ENABLED", "INVITES_DISABLED", "MEMBER_DMS_DISABLED"]
            );
        });
    }

    #[gpui_kit::test]
    fn upload_expression_paths_checks_slots_and_permissions(cx: &mut gpui_kit::TestAppContext) {
        use crate::backend::Backend;
        use crate::tests::{offline_rest, open_client, runtime};
        use fluxer_client_core::Dispatch;
        use serde_json::json;

        let guild_id = Snowflake(10);
        let owner_id = Snowflake(1);
        let rt = runtime();
        let (backend, events) = Backend::new(rt.handle().clone(), offline_rest(), None);
        backend.state().apply(&Dispatch {
            t: "READY".to_owned(),
            s: 1,
            d: json!({
                "session_id": "upload-test",
                "user": { "id": owner_id.to_string(), "username": "owner" },
                "guilds": [{
                    "id": guild_id.to_string(),
                    "name": "Upload Guild",
                    "owner_id": owner_id.to_string(),
                    "roles": [{
                        "id": guild_id.to_string(),
                        "name": "@everyone",
                        "permissions": (bits::MANAGE_EXPRESSIONS).to_string()
                    }],
                }],
            }),
        });
        let (view, vcx) = open_client(cx, backend, events);
        view.update_in(vcx, |v, window, cx| {
            v.open_guild_expressions(guild_id, true, window, cx);
            if let Overlay::GuildExpressions(modal) = &mut v.overlay {
                modal.items = (0..MAX_SLOTS)
                    .map(|i| ExpressionItem {
                        id: Snowflake(1000 + i as u64),
                        name: format!("s{i}"),
                        description: String::new(),
                        tags: Vec::new(),
                        animated: false,
                        uploader: None,
                    })
                    .collect();
            }
            v.upload_expression_paths(vec![PathBuf::from("a.png")], window, cx);
            let Overlay::GuildExpressions(modal) = &v.overlay else { panic!("expected modal") };
            assert!(modal.error.as_deref().is_some_and(|e| e.contains("stickers")));
        });
    }
}
