//! GPUI rendering of a [`Document`] through gpui-kit's `TextView`.
//!
//! The document is written as `TextView` Markdown (see `source.rs`); a
//! `MarkdownPlugin` draws mentions, emoji, timestamps and hidden spoiler
//! words as inline elements. `TextView` brings the window-scoped text
//! selection (drag across messages, copy) and syntax-highlighted code
//! blocks (gpui-component's syntect highlighter, installed with the theme).

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::{Arc, Weak};

use gpui_kit::component::highlighter::HighlightTheme;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownExtensions, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    TextView, TextViewStyle, markdown_ast,
};
use gpui_kit::{
    App, ElementId, Entity, FontWeight, Hsla, IntoElement, ObjectFit, Pixels, RenderOnce, SharedString,
    StyleRefinement, Window, div, hsla, img, prelude::*, px, rgb,
};

use gpui_kit::base::TextSelection;

use crate::model::{Document, MentionTarget, SpoilerId};
use crate::source::{InlineObject, OBJECT_SCHEME, WriteOptions, write_with_options};

/// Size of a jumbo emoji (`3rem`).
const JUMBO_EMOJI_SIZE: Pixels = px(48.);

/// Name of the inline-object Markdown node.
const OBJECT_NODE: &str = "fluxer-md-object";

/// Spoilers the viewer opened in one message.
#[derive(Debug, Default)]
pub struct SpoilerReveals {
    revealed: HashSet<SpoilerId>,
}

impl SpoilerReveals {
    pub fn is_revealed(&self, id: SpoilerId) -> bool {
        self.revealed.contains(&id)
    }

    pub fn reveal(&mut self, id: SpoilerId) {
        self.revealed.insert(id);
    }
}

/// Colors of the Fluxer-specific inline elements.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkdownStyle {
    pub mention_background: Hsla,
    pub mention_foreground: Hsla,
    /// Cover of a hidden spoiler.
    pub spoiler_hidden: Hsla,
    /// Background behind a revealed inline spoiler.
    pub spoiler_revealed: Hsla,
    pub timestamp_background: Hsla,
    pub subtext: Hsla,
    /// `--bg-code-block` behind a fenced code block.
    pub code_background: Hsla,
    /// `--code-block-border`.
    pub code_border: Hsla,
    pub inline_code_background: Hsla,
    pub code_foreground: Hsla,
    pub code_highlight: Arc<HighlightTheme>,
    /// `--interactive-muted`, the blockquote bar.
    pub quote_bar: Hsla,
    /// `--text-chat-muted`, blockquote text.
    pub quote_text: Hsla,
    /// List marker color (the body text color).
    pub list_marker: Hsla,
    /// Color of dimmed strikethrough text (`dimStrikethroughText`).
    pub strikethrough_dim: Hsla,
    /// Always underline links in chat (`alwaysUnderlineLinks`).
    pub always_underline_links: bool,
    /// Dim struck-through text in chat (`dimStrikethroughText`).
    pub dim_strikethrough_text: bool,
    /// Mask community invite links in message bodies (Streamer Mode).
    pub mask_invite_links: bool,
}

impl Default for MarkdownStyle {
    /// Fluxer's dark theme (`Markup.module.css` mention / spoiler tokens).
    fn default() -> Self {
        Self {
            mention_background: hsla(235. / 360., 0.86, 0.65, 0.3),
            mention_foreground: hsla(235. / 360., 0.86, 0.85, 1.),
            spoiler_hidden: hsla(0., 0., 0.93, 0.16),
            spoiler_revealed: hsla(0., 0., 0.5, 0.15),
            timestamp_background: hsla(0., 0., 0.5, 0.12),
            subtext: hsla(220. / 360., 0.05, 0.6, 1.),
            code_background: hsla(270. / 360., 0.10, 0.135, 1.),
            code_border: hsla(250. / 360., 0.08, 0.20, 1.),
            inline_code_background: hsla(270. / 360., 0.10, 0.145, 1.),
            code_foreground: hsla(270. / 360., 0.10, 0.90, 1.),
            code_highlight: HighlightTheme::default_light(),
            quote_bar: hsla(232. / 360., 0.12, 0.46, 1.),
            quote_text: hsla(265. / 360., 0.08, 0.80, 1.),
            list_marker: hsla(260. / 360., 0.12, 0.94, 1.),
            strikethrough_dim: hsla(220. / 360., 0.05, 0.6, 1.),
            always_underline_links: false,
            dim_strikethrough_text: true,
            mask_invite_links: false,
        }
    }
}

/// Called with a clicked mention whose target is known.
pub type MentionClickHandler = Arc<dyn Fn(&MentionTarget, &mut Window, &mut App) + Send + Sync>;
/// Called with the URL of a clicked link.
pub type LinkClickHandler = Arc<dyn Fn(&SharedString, &mut Window, &mut App) + Send + Sync>;

/// A message body: selectable rich text with Fluxer's inline elements.
#[derive(IntoElement)]
pub struct MessageMarkdown {
    id: ElementId,
    document: Arc<Document>,
    style: MarkdownStyle,
    on_link_click: Option<LinkClickHandler>,
    on_mention_click: Option<MentionClickHandler>,
    spoilers: Option<Entity<SpoilerReveals>>,
}

struct LoweredMessage {
    document: Weak<Document>,
    revealed: HashSet<SpoilerId>,
    revealed_color: Hsla,
    options: WriteOptions,
    segments: Arc<[(bool, SharedString)]>,
    objects: Arc<Vec<InlineObject>>,
}

impl MessageMarkdown {
    /// `id` must be unique among its siblings (e.g. the message id); the
    /// revealed spoilers are kept under it while the element is drawn.
    pub fn new(id: impl Into<ElementId>, document: Arc<Document>) -> Self {
        Self {
            id: id.into(),
            document,
            style: MarkdownStyle::default(),
            on_link_click: None,
            on_mention_click: None,
            spoilers: None,
        }
    }

    pub fn style(mut self, style: MarkdownStyle) -> Self {
        self.style = style;
        self
    }

    /// Without a handler links open with `App::open_url`.
    pub fn on_link_click(mut self, handler: impl Fn(&SharedString, &mut Window, &mut App) + Send + Sync + 'static) -> Self {
        self.on_link_click = Some(Arc::new(handler));
        self
    }

    /// Keeps the revealed spoilers in `state` instead of element state, so
    /// they survive the message scrolling out of a virtual list.
    pub fn spoiler_state(mut self, state: Entity<SpoilerReveals>) -> Self {
        self.spoilers = Some(state);
        self
    }

    pub fn on_mention_click(
        mut self,
        handler: impl Fn(&MentionTarget, &mut Window, &mut App) + Send + Sync + 'static,
    ) -> Self {
        self.on_mention_click = Some(Arc::new(handler));
        self
    }
}

impl RenderOnce for MessageMarkdown {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let reveals = match self.spoilers {
            Some(state) => state,
            None => {
                let state_id = ElementId::NamedChild(Arc::new(self.id.clone()), "spoilers".into());
                window.use_keyed_state(state_id, cx, |_, _| SpoilerReveals::default())
            }
        };
        let (segments, objects) = {
            let cache_id = ElementId::NamedChild(Arc::new(self.id.clone()), "lowered-markdown".into());
            let cached = window.use_keyed_state(cache_id, cx, |_, _| RefCell::new(None::<LoweredMessage>));
            let mut cached = cached.read(cx).borrow_mut();
            let reveals = reveals.read(cx);
            let document = Arc::downgrade(&self.document);
            let revealed_color = self.style.spoiler_revealed;
            let options = WriteOptions {
                always_underline_links: self.style.always_underline_links,
                dim_strikethrough: self.style.dim_strikethrough_text,
                mask_invite_links: self.style.mask_invite_links,
            };
            if cached.as_ref().is_none_or(|entry| {
                !entry.document.ptr_eq(&document)
                    || entry.revealed != reveals.revealed
                    || entry.revealed_color != revealed_color
                    || entry.options != options
            }) {
                let lowered = write_with_options(&self.document, &|id| reveals.is_revealed(id), &hex_color(revealed_color), options);
                *cached = Some(LoweredMessage {
                    document,
                    revealed: reveals.revealed.clone(),
                    revealed_color,
                    options,
                    segments: lowered.segments.into_iter().map(|segment| (segment.subtext, segment.source.into())).collect(),
                    objects: Arc::new(lowered.objects),
                });
            }
            cached.as_ref().map(|entry| (entry.segments.clone(), entry.objects.clone())).unwrap_or_default()
        };
        let plugin = ObjectPlugin {
            objects,
            reveals,
            style: self.style.clone(),
            jumbo: self.document.jumbo,
            on_mention_click: self.on_mention_click,
        };
        let extensions = MarkdownExtensions::default().plugin(plugin);
        let subtext = self.style.subtext;
        let on_link_click = self.on_link_click;
        let block_style = self.style;
        let text_style = text_view_style(&block_style);
        // shortcut: a layout border adds vertical insets, switch to an inset shadow when TextView supports it.
        let inline_code = StyleRefinement::default()
            .text_color(block_style.code_foreground)
            .bg(block_style.inline_code_background)
            .rounded(px(4.))
            .border_1()
            .border_color(block_style.code_border)
            .px(px(2.4));
        let quote_style = blockquote_refinement(&block_style);
        let list_style = StyleRefinement::default().text_color(block_style.list_marker);
        div().id(self.id).flex().flex_col().min_w_0().children(segments.iter().enumerate().map(
            move |(i, (is_subtext, source))| {
                let mut view = TextView::markdown(ElementId::named_usize("fluxer-md-segment", i), source.clone())
                    .markdown_extensions(extensions.clone())
                    .style(text_style.clone())
                    .inline_code_style(inline_code.clone())
                    .blockquote_style(quote_style.clone())
                    .list_style(list_style.clone())
                    // Official code blocks show no language label; provide a copy button
                    // in the actions slot (`CodeElements.tsx:152-159`).
                    .code_block_actions(move |code_block, _window, _cx| {
                        let code: SharedString = code_block.code().clone();
                        let fg = block_style.code_foreground;
                        let bg = block_style.inline_code_background;
                        let border = block_style.code_border;
                        div()
                            .id("code-block-copy-btn")
                            .cursor_pointer()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(bg)
                            .border_1()
                            .border_color(border)
                            .text_xs()
                            .text_color(fg)
                            .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(code.to_string()));
                            })
                            .child("Copy")
                    })
                    .selectable(true);
                if let Some(handler) = on_link_click.clone() {
                    view = view.on_link_click(move |url, _, window, cx| handler(url, window, cx));
                }
                if *is_subtext {
                    div().text_xs().text_color(subtext).child(view).into_any_element()
                } else {
                    view.into_any_element()
                }
            },
        ))
    }
}

/// Official heading sizes (`Markup.module.css`: h1 1.375em .. h6 .875em of 16px).
/// A code block is 14px padded, radius 6, 12px/16px mono.
fn text_view_style(style: &MarkdownStyle) -> TextViewStyle {
    let code_block = StyleRefinement::default()
        // 14px padding; the vertical 18 adds `.hljs`'s 4px top and bottom padding.
        .px(px(14.))
        .py(px(18.))
        .rounded(px(6.))
        .bg(style.code_background)
        .border_color(style.code_border)
        .text_color(style.code_foreground)
        .text_size(px(12.))
        .line_height(px(16.));
    let mut text_style = TextViewStyle::default().code_block(code_block).heading_font_size(|level, _| {
        px(match level {
            1 => 22.,
            2 => 20.,
            3 => 18.,
            4 => 16.,
            5 => 15.,
            _ => 14.,
        })
    });
    text_style.highlight_theme = style.code_highlight.clone();
    text_style
}

/// `.blockquoteDivider` (4px bar, 12px gap) and `.blockquoteContent` (4px
/// vertical padding, muted text).
fn blockquote_refinement(style: &MarkdownStyle) -> StyleRefinement {
    StyleRefinement::default()
        .border_l(px(4.))
        .border_color(style.quote_bar)
        .pl(px(12.))
        .py(px(4.))
        // `.blockquoteContainer` margin-top.
        .mt(px(4.))
        .text_color(style.quote_text)
}

/// `#rrggbbaa`, the form `<mark color>` takes.
fn hex_color(color: Hsla) -> String {
    let rgba = color.to_rgb();
    let byte = |v: f32| (v.clamp(0., 1.) * 255.).round() as u8;
    format!("#{:02x}{:02x}{:02x}{:02x}", byte(rgba.r), byte(rgba.g), byte(rgba.b), byte(rgba.a))
}

/// Draws the `fluxer-md:<index>` links of one message.
struct ObjectPlugin {
    objects: Arc<Vec<InlineObject>>,
    reveals: Entity<SpoilerReveals>,
    style: MarkdownStyle,
    jumbo: bool,
    on_mention_click: Option<MentionClickHandler>,
}

impl MarkdownPlugin for ObjectPlugin {
    fn name(&self) -> &str {
        OBJECT_NODE
    }

    fn parse(&self, node: &markdown_ast::Node, _cx: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let markdown_ast::Node::Link(link) = node else { return None };
        let index: usize = link.url.strip_prefix(OBJECT_SCHEME)?.parse().ok()?;
        Some(MarkdownNode::new(OBJECT_NODE, index).text(node.to_string()))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Option<InlineElement> {
        let index = *node.data::<usize>()?;
        let object = self.objects.get(index)?;
        let font_size = context.font_size();
        let line_height = context.line_height();
        let element = match object {
            InlineObject::Mention(mention) => {
                let (background, foreground) = match mention.color {
                    Some(color) => {
                        let color: Hsla = rgb(color).into();
                        (color.opacity(0.1), color)
                    }
                    None => (self.style.mention_background, self.style.mention_foreground),
                };
                let label = match mention.target {
                    MentionTarget::Channel(_) => format!("#{}", mention.label),
                    _ => mention.label.clone(),
                };
                let mut pill = div()
                    .id(ElementId::named_usize("fluxer-md-mention", index))
                    .px(px(2.))
                    .rounded(px(3.))
                    .bg(background)
                    .text_color(foreground)
                    .font_weight(FontWeight::MEDIUM)
                    .text_size(font_size)
                    .line_height(line_height)
                    .child(label);
                if let Some(handler) = self.on_mention_click.clone().filter(|_| mention.resolved) {
                    let target = mention.target.clone();
                    pill = pill
                        .cursor_pointer()
                        .on_mouse_down(gpui_kit::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            handler(&target, window, cx);
                        });
                }
                pill.into_any_element()
            }
            InlineObject::Emoji(emoji) => {
                // `.emoji` is 1.375em; jumbo emoji 3rem.
                let size = if self.jumbo { JUMBO_EMOJI_SIZE } else { font_size * 1.375 };
                match &emoji.url {
                    Some(url) => {
                        let fallback = emoji.text.clone();
                        img(SharedString::from(url.clone()))
                            .size(size)
                            .object_fit(ObjectFit::Contain)
                            .with_fallback(move || div().child(fallback.clone()).into_any_element())
                            .into_any_element()
                    }
                    None => div()
                        .text_size(if self.jumbo { size } else { font_size })
                        .line_height(if self.jumbo { size } else { line_height })
                        .child(emoji.text.clone())
                        .into_any_element(),
                }
            }
            InlineObject::Edited(edited) => {
                // `.editedLabel`: 10px (`--message-edited-label-font-size`), normal weight, muted,
                // after a space; the tooltip is the edit time (`TimestampWithTooltip`).
                let tooltip = edited.tooltip.clone();
                div()
                    .id(ElementId::named_usize("fluxer-md-edited", index))
                    .ml(px(4.))
                    .text_size(px(10.))
                    .line_height(line_height)
                    .font_weight(FontWeight::NORMAL)
                    .text_color(self.style.quote_text)
                    .when_some(tooltip, |d, tip| {
                        d.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                    })
                    .child(edited.label.clone())
                    .into_any_element()
            }
            InlineObject::Timestamp(timestamp) => div()
                .px(px(2.))
                .rounded(px(3.))
                .bg(self.style.timestamp_background)
                .text_size(font_size)
                .line_height(line_height)
                .child(timestamp.text.clone())
                .into_any_element(),
            InlineObject::HiddenSpoiler { spoiler, text, start, end } => {
                let (spoiler, start, end) = (*spoiler, *start, *end);
                let reveals = self.reveals.clone();
                // `.spoiler:not([data-revealed])`: currentColor 16% fill, a 1px
                // inset ring at 10%, `--spoiler-border-radius` 0.375rem, 0.2em
                // inline padding; the content is transparent.
                let cover = self.style.spoiler_hidden;
                div()
                    .id(ElementId::named_usize("fluxer-md-spoiler", index))
                    .relative()
                    .when(start, |d| d.pl(px(3.2)).rounded_l(px(6.)))
                    .when(end, |d| d.pr(px(3.2)).rounded_r(px(6.)))
                    .bg(cover)
                    .text_color(hsla(0., 0., 0., 0.))
                    .text_size(font_size)
                    .line_height(line_height)
                    .cursor_pointer()
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .when(start, |d| d.rounded_l(px(6.)).border_l_1())
                            .when(end, |d| d.rounded_r(px(6.)).border_r_1())
                            .border_t_1()
                            .border_b_1()
                            .border_color(cover.opacity(0.625)),
                    )
                    .on_click(move |_, window, cx| {
                        reveals.update(cx, |state, cx| {
                            state.reveal(spoiler);
                            cx.notify();
                        });
                        // The text is re-laid out: a selection begun by this
                        // click would point into the old layout (and the next
                        // drag would select nothing).
                        TextSelection::clear(window, cx);
                        // An app-owned state is not observed by the view.
                        window.refresh();
                    })
                    .child(text.clone())
                    .into_any_element()
            }
            InlineObject::DimmedStrikethrough { text, bold, italic, underline } => div()
                .text_color(self.style.strikethrough_dim)
                .text_size(font_size)
                .line_height(line_height)
                .line_through()
                .when(*bold, |d| d.font_weight(FontWeight::BOLD))
                .when(*italic, |d| d.italic())
                .when(*underline, |d| d.underline())
                .child(text.clone())
                .into_any_element(),
        };
        Some(InlineElement::new(element))
    }
}
