#!/usr/bin/env python3
"""Generate Rust dimensions AND composable GPUI style functions from official CSS modules.

Reads selected `.module.css` files from `fluxer_app/src/` and emits
`fluxer_client/theme/src/css_generated.rs` containing:
  1. Backwards-compatible `f32` dimension constants (at default 16px root).
  2. Composable, zoom-aware GPUI style functions:
       `pub fn apply_<selector><E: Styled>(el: E, theme: &Theme) -> E`
     mapping CSS layout, spacing (`rem` -> `theme.rem(...)`), typography, borders,
     radii, opacity, cursor, and `var(--...)` colors directly to `Theme` fields.
  3. Explicit reporting of unsupported CSS declarations (never silently dropped).

Usage:
  python -I tools/client/codegen_css.py                      # generate css_generated.rs
  python -I tools/client/codegen_css.py --check              # fail if out of date
  python -I tools/client/codegen_css.py --report-unsupported # print unsupported CSS table
  python -I tools/client/codegen_css.py --report-unsupported-summary # count unsupported properties
"""

from __future__ import annotations

import argparse
from collections import Counter
from decimal import Decimal
from pathlib import Path
import re
import sys

REPO = Path(__file__).resolve().parents[2]
APP = REPO / "fluxer_app/src"
OUTPUT = REPO / "fluxer_client/theme/src/css_generated.rs"

MODULES: dict[str, str] = {
    "tooltip": "features/ui/tooltip/Tooltip.module.css",
    "button": "features/ui/button/Button.module.css",
    "modal": "features/app/components/dialogs/Modal.module.css",
    "form_switch": "features/ui/components/form/FormSwitch.module.css",
    "checkbox": "features/ui/checkbox/Checkbox.module.css",
    "radio_group": "features/ui/radio_group/RadioGroup.module.css",
    "slider": "features/ui/components/Slider.module.css",
    "form_combobox": "features/ui/components/form/FormCombobox.module.css",
    "context_menu": "features/ui/action_menu/ContextMenu.module.css",
    "menu_item": "features/ui/action_menu/MenuItem.module.css",
    "tabs": "features/ui/tabs/Tabs.module.css",
    "live_badge": "features/ui/components/LiveBadge.module.css",
    "mention_badge": "features/ui/components/MentionBadge.module.css",
    "channel_header": "features/channel/components/ChannelHeader.module.css",
    "textarea_input": "features/channel/components/textarea/TextareaInput.module.css",
    "textarea_button": "features/channel/components/textarea/TextareaButton.module.css",
    "input_wrapper": "features/channel/components/textarea/InputWrapper.module.css",
    "lexical_composer": "features/lexical/composer/LexicalMessageComposer.module.css",
    "user_area": "features/app/components/layout/UserArea.module.css",
    "channel_list_content": "features/app/components/layout/ChannelListContent.module.css",
    "channel_item": "features/app/components/layout/ChannelItem.module.css",
    "channel_item_surface": "features/app/components/layout/ChannelItemSurface.module.css",
    "channel_item_icon": "features/app/components/layout/ChannelItemIcon.module.css",
    "guild_list_dm_item": "features/app/components/layout/sidebar_nav/GuildListDMItem.module.css",
    "guild_list_action_button": "features/app/components/layout/sidebar_nav/GuildListActionButton.module.css",
    "member_list_container": "features/channel/components/MemberListContainer.module.css",
    "member_list_item": "features/channel/components/MemberListItem.module.css",
    "channel_members": "features/channel/components/ChannelMembers.module.css",
    "channel_search_results": "features/channel/components/ChannelSearchResults.module.css",
    "search_filter_chip": "features/search/components/search/SearchFilterChip.module.css",
    "friends_list": "features/channel/components/friends/views/FriendsList.module.css",
    "friends_list_section": "features/channel/components/friends/FriendsListSection.module.css",
    "direct_message_list": "features/channel/components/direct_message/DirectMessageList.module.css",
    "message_action_bar": "features/channel/components/MessageActionBar.module.css",
    "message_reactions": "features/channel/components/MessageReactions.module.css",
    "message_attachments": "features/channel/components/MessageAttachments.module.css",
    "voice_control_bar": "features/voice/components/VoiceControlBar.module.css",
    "voice_connection_status": "features/voice/components/VoiceConnectionStatus.module.css",
    "voice_call_view": "features/voice/components/VoiceCallView.module.css",
    "compact_voice_call_view": "features/voice/components/CompactVoiceCallView.module.css",
    "voice_participant_avatar_list": "features/voice/components/VoiceParticipantAvatarList.module.css",
    "voice_participant_tile": "features/voice/components/VoiceParticipantTile.module.css",
    "signal_strength_icon": "features/voice/components/SignalStrengthIcon.module.css",
    "voice_e2ee_indicator": "features/voice/components/VoiceE2EEIndicator.module.css",
    "voice_settings_menus": "features/voice/components/VoiceSettingsMenus.module.css",
    "popped_out_overlay": "features/voice/components/popout/PoppedOutOverlay.module.css",
    "voice_popout_host": "features/voice/components/popout/VoicePopoutHost.module.css",
    "popout_titlebar": "features/ui/popout_window/PopoutTitlebar.module.css",
    "pip_overlay": "features/voice/components/PiPOverlay.module.css",
    "screen_share_picker_modal": "features/voice/components/modals/ScreenSharePickerModal.module.css",
    "stream_settings_menu_content": "features/voice/components/StreamSettingsMenuContent.module.css",
    "stream_info_pill": "features/voice/components/StreamInfoPill.module.css",
    "stream_watch_hover_card": "features/voice/components/StreamWatchHoverCard.module.css",
    "stream_spectators_popout": "features/voice/components/StreamSpectatorsPopout.module.css",
    "desktop_settings_view": "features/app/components/dialogs/components/DesktopSettingsView.module.css",
    "settings_modal_header": "features/app/components/dialogs/components/SettingsModalHeader.module.css",
    "settings_search": "features/app/components/dialogs/components/SettingsSearch.module.css",
    "settings_modal_layout": "features/app/components/dialogs/shared/SettingsModalLayout.module.css",
    "settings_tab_layout": "features/app/components/dialogs/shared/SettingsTabLayout.module.css",
    "settings_section": "features/app/components/dialogs/shared/SettingsSection.module.css",
    "status_slate": "features/app/components/dialogs/shared/StatusSlate.module.css",
    "user_settings_modal": "features/user/components/modals/UserSettingsModal.module.css",
    "account_security_card": "features/user/components/modals/tabs/account_security_tab/AccountSecurityCard.module.css",
    "account_tab": "features/user/components/modals/tabs/account_security_tab/AccountTab.module.css",
    "my_profile_tab": "features/user/components/modals/tabs/MyProfileTab.module.css",
    "avatar_uploader": "features/user/components/modals/tabs/my_profile_tab/AvatarUploader.module.css",
    "profile_preview": "features/user/components/profile/ProfilePreview.module.css",
    "user_profile_popout": "features/user/components/popouts/UserProfilePopout.module.css",
    "profile_card_layout": "features/user/components/profile/profile_card/ProfileCardLayout.module.css",
    "profile_card_banner": "features/user/components/profile/profile_card/ProfileCardBanner.module.css",
    "profile_card_content": "features/user/components/profile/profile_card/ProfileCardContent.module.css",
    "profile_card_footer": "features/user/components/profile/profile_card/ProfileCardFooter.module.css",
    "profile_card_user_info": "features/user/components/profile/profile_card/ProfileCardUserInfo.module.css",
    "tab_inline": "features/user/components/modals/tabs/TabInline.module.css",
    "advanced_settings_tab": "features/user/components/modals/tabs/AdvancedSettingsTab.module.css",
    "keybinds_tab": "features/user/components/modals/tabs/KeybindsTab.module.css",
    "accessibility_tab": "features/user/components/modals/tabs/AccessibilityTab.module.css",
    "notifications_tab_notifications": "features/user/components/modals/tabs/notifications_tab/Notifications.module.css",
    "notifications_tab_sounds": "features/user/components/modals/tabs/notifications_tab/NotificationsTabSounds.module.css",
    "notifications_tab_push_settings": "features/user/components/modals/tabs/notifications_tab/PushSettings.module.css",
    "notifications_tab_text_to_speech": "features/user/components/modals/tabs/notifications_tab/TextToSpeech.module.css",
    "appearance_tab": "features/user/components/modals/tabs/AppearanceTab.module.css",
    "appearance_messages_tab": "features/user/components/modals/tabs/appearance_tab/MessagesTab.module.css",
    "appearance_step_slider_row": "features/user/components/modals/tabs/appearance_tab/StepSliderRow.module.css",
    "appearance_streamer_mode_tab": "features/user/components/modals/tabs/appearance_tab/StreamerModeTab.module.css",
    "appearance_themes_link": "features/user/components/modals/tabs/appearance_tab/ThemesLinkContent.module.css",
    "appearance_interface_tab": "features/user/components/modals/tabs/appearance_tab/InterfaceTab.module.css",
    "chat_display_tab": "features/user/components/modals/tabs/chat_settings_tab/DisplayTab.module.css",
    "active_now_tab": "features/user/components/modals/tabs/privacy_safety_tab/ActiveNowTab.module.css",
    "connections_tab": "features/user/components/modals/tabs/privacy_safety_tab/ConnectionsTab.module.css",
    "data_deletion_tab": "features/user/components/modals/tabs/privacy_safety_tab/DataDeletionTab.module.css",
    "sensitive_content_tab": "features/user/components/modals/tabs/privacy_safety_tab/SensitiveContentTab.module.css",
    "warning_alert": "features/ui/warning_alert/WarningAlert.module.css",
    "compact_combobox_row": "features/user/components/modals/tabs/components/CompactComboboxRow.module.css",
    "user_voice_tab": "features/user/components/modals/tabs/UserVoiceTab.module.css",
    "user_video_tab": "features/user/components/modals/tabs/UserVideoTab.module.css",
    "mic_test_section": "features/user/components/modals/tabs/components/MicTestSection.module.css",
    "audio_level_meter": "features/user/components/modals/tabs/components/AudioLevelMeter.module.css",
    "entrance_sound_section": "features/user/components/modals/tabs/components/EntranceSoundSection.module.css",
    "camera_preview_modal": "features/voice/components/modals/CameraPreviewModal.module.css",
    "media_modal": "features/messaging/components/modals/MediaModal.module.css",
    "expression_picker_popout": "features/expressions/components/popouts/ExpressionPickerPopout.module.css",
    "emoji_picker": "features/channel/components/EmojiPicker.module.css",
    "message": "features/theme/styles/Message.module.css",
    "channel_messages": "features/channel/components/ChannelMessages.module.css",
}

INHERITED_SELECTORS = {
    "tooltip": ".tooltip",
    "radio_group": ".group",
    "slider": ".slider",
    "form_combobox": ".listScroller",
    "context_menu": ".contextMenu",
    "menu_item": ".sliderItem",
    "channel_header": ".headerContainer",
    "input_wrapper": ".composerRoot",
    "voice_control_bar": ".container",
    "voice_call_view": ":global(:root)",
    "compact_voice_call_view": ".container",
    "voice_participant_avatar_list": ".wrapContainer",
    "screen_share_picker_modal": ".root[class]",
    "settings_modal_layout": ".container",
    "message": ":root",
}

# CSS custom properties mapped to `fluxer_client_theme::Theme` fields.
THEME_COLOR_MAP: dict[str, str] = {
    "--background-primary": "theme.background",
    "--background-secondary": "theme.background_secondary",
    "--background-secondary-alt": "theme.background_secondary_alt",
    "--background-secondary-lighter": "theme.background_secondary_lighter",
    "--background-tertiary": "theme.background_tertiary",
    "--background-header-secondary": "theme.background_header_secondary",
    "--guild-list-foreground": "theme.guild_list_foreground",
    "--background-textarea": "theme.background_textarea",
    "--background-modifier-hover": "theme.hover_bg",
    "--surface-interactive-hover-bg": "theme.hover_bg",
    "--background-modifier-selected": "theme.accent",
    "--background-modifier-accent": "theme.background_modifier_accent",
    "--border-color": "theme.border",
    "--brand-primary": "theme.brand",
    "--brand-primary-fill": "theme.on_fill",
    "--focus-primary": "theme.focus_primary",
    "--form-surface-background": "theme.form_surface_background",
    "--status-danger": "theme.danger",
    "--status-online": "theme.status_online",
    "--status-idle": "theme.status_idle",
    "--status-dnd": "theme.status_dnd",
    "--status-offline": "theme.status_offline",
    "--text-primary": "theme.foreground",
    "--text-primary-muted": "theme.muted_foreground",
    "--text-secondary": "theme.text_secondary",
    "--text-tertiary": "theme.text_tertiary",
    "--text-tertiary-muted": "theme.text_tertiary_muted",
    "--text-chat": "theme.text_chat",
    "--text-code": "theme.text_code",
    "--text-link": "theme.text_link",
    "--alert-warning-color": "theme.alert_warning",
    "--user-area-divider-color": "theme.user_area_divider",
    "--text-muted": "theme.muted_foreground",
    "--interactive-muted": "theme.muted_foreground",
    "--tooltip-danger-text": "theme.on_fill",
    "--brand-primary-light": "theme.brand",
    # `VoiceCallView.module.css` :global(:root) voice surface/overlay palette.
    "--voice-surface-0": "crate::rgba_u32(0x0D0D0FFF)",
    "--voice-surface-1": "crate::rgba_u32(0x151517FF)",
    "--voice-surface-2": "crate::rgba_u32(0x1C1C1EFF)",
    "--voice-surface-3": "crate::rgba_u32(0x232326FF)",
    "--voice-surface-4": "crate::rgba_u32(0x2A2A2DFF)",
    "--voice-overlay-strong": "crate::rgba_u32(0x000000C7)",
    "--voice-overlay": "crate::rgba_u32(0x0000009E)",
    "--voice-overlay-soft": "crate::rgba_u32(0x00000075)",
    "--voice-overlay-light": "crate::rgba_u32(0xFFFFFF1F)",
    "--voice-overlay-light-strong": "crate::rgba_u32(0xFFFFFF33)",
    "--voice-text-strong": "gpui_kit::white()",
    "--voice-text-muted": "crate::rgba_u32(0xFFFFFFB8)",
    "--voice-shadow-base": "gpui_kit::black()",
    "--voice-shadow-strong": "crate::rgba_u32(0x00000066)",
    "--voice-shadow-medium": "crate::rgba_u32(0x0000004D)",
    "--voice-shadow-soft": "crate::rgba_u32(0x00000033)",
    "--voice-hud-material-border": "crate::rgba_u32(0xFFFFFF1A)",
    "--voice-hud-button-bg": "gpui_kit::black()",
    "--voice-hud-button-bg-hover": "crate::rgba_u32(0x111111FF)",
    "--voice-edge-gradient-base": "crate::rgba_u32(0x000000D6)",
    "--voice-edge-gradient-mid": "crate::rgba_u32(0x00000094)",
    "--voice-edge-gradient-feather": "crate::rgba_u32(0x0000003D)",
    "--voice-status-success": "theme.status_online",
    "--voice-status-warning": "theme.alert_warning",
    "--voice-status-danger": "theme.danger",
}

# Exact compound color expressions mapped to Theme fields.
EXACT_COLOR_EXPR_MAP: dict[str, str] = {
    "color-mix(in srgb, var(--brand-primary) 82%, white 18%)": "theme.brand_button_border",
    "rgb(107 114 128)": "theme.switch_off",
    "rgb(220 38 38)": "crate::rgba_u32(0xDC2626FF)",
    "white": "gpui_kit::white()",
    "#fff": "gpui_kit::white()",
    "#ffffff": "gpui_kit::white()",
    "black": "gpui_kit::black()",
    "#000": "gpui_kit::black()",
    "#000000": "gpui_kit::black()",
    "transparent": "gpui_kit::transparent_black()",
}

# Auto-map tokens from theme_tokens_generated.rs across all 4 theme palettes.
_tokens = (REPO / "fluxer_client/theme/src/theme_tokens_generated.rs").read_text(encoding="utf-8")
_PALETTES = ("dark", "light", "coal", "dark_legacy")
_token_by_palette: dict[str, dict[str, int]] = {}
_current_palette: str | None = None
for _line in _tokens.splitlines():
    _m_mod = re.match(r"^pub mod (\w+)\s*\{", _line)
    if _m_mod:
        _current_palette = _m_mod.group(1) if _m_mod.group(1) in _PALETTES else None
        continue
    if _current_palette is None:
        continue
    _m_const = re.match(r"^\s+pub const ([A-Z0-9_]+)_RGBA: u32 = (0x[0-9A-Fa-f]+);", _line)
    if _m_const:
        _token_by_palette.setdefault(_m_const.group(1), {})[_current_palette] = int(_m_const.group(2), 16)
for _name, _by_pal in _token_by_palette.items():
    if len(_by_pal) != len(_PALETTES):
        continue
    _var = f"--{_name.lower().replace('_', '-')}"
    if _var in THEME_COLOR_MAP:
        continue
    _vals = [_by_pal[p] for p in _PALETTES]
    if len(set(_vals)) == 1:
        THEME_COLOR_MAP[_var] = (
            "gpui_kit::white()"
            if _vals[0] == 0xFFFFFFFF
            else f"crate::rgba_u32(crate::generated_tokens::dark::{_name}_RGBA)"
        )
    else:
        THEME_COLOR_MAP[_var] = (
            "super::palette_rgba(theme, "
            f"crate::generated_tokens::dark::{_name}_RGBA, "
            f"crate::generated_tokens::light::{_name}_RGBA, "
            f"crate::generated_tokens::coal::{_name}_RGBA, "
            f"crate::generated_tokens::dark_legacy::{_name}_RGBA)"
        )

# Web-only / browser-only properties that are intentionally no-ops in GPUI (not reported as gaps).
WEB_ONLY_PROPS = {
    "appearance",
    "-webkit-appearance",
    "box-sizing",
    "outline",
    "outline-offset",
    "text-decoration",
    "transition",
    "transition-property",
    "transition-duration",
    "transition-timing-function",
    "user-select",
    "-webkit-user-select",
    "will-change",
    "touch-action",
    "pointer-events",
    "white-space",
    "vertical-align",
    "list-style",
    "scrollbar-width",
    "scrollbar-color",
    "scrollbar-gutter",
    "scroll-padding-block",
    "scroll-padding-top",
    "overscroll-behavior",
    "overflow-anchor",
    "-webkit-overflow-scrolling",
    "-ms-overflow-style",
    "-webkit-app-region",
    "-webkit-tap-highlight-color",
    "contain",
    "container-type",
    "isolation",
    "unicode-bidi",
    "caret-color",
    "word-break",
    "overflow-wrap",
    "word-wrap",
    "text-indent",
    "font-variant-numeric",
    "image-rendering",
    "transform-origin",
    "transform-box",
    "transform-style",
    "backface-visibility",
    "-webkit-backface-visibility",
    "background-repeat",
    "background-size",
    "background-position",
    "background-clip",
    "object-position",
    "dominant-baseline",
    "text-anchor",
    "stroke-linecap",
    "stroke-linejoin",
}

NUMBER = r"[+-]?(?:\d+(?:\.\d+)?|\.\d+)"
PROPERTY = re.compile(
    r"(?:(?:(?:min|max)-)?(?:width|height)|(?:padding|margin)(?:-[a-z-]+)?|"
    r"(?:row-|column-)?gap|border(?:-[a-z-]+)?-(?:width|radius)|"
    r"font-size|font-weight|line-height|letter-spacing)"
)
BORDER = re.compile(r"border(?:-(?:top|right|bottom|left|block|inline)(?:-(?:start|end))?)?")
TOKEN = re.compile(r""" "(?:\\.|[^"\\])*" | '(?:\\.|[^'\\])*' | [()[\]{};,]|\s+ """, re.X)


def separators(source: str, delimiters: str):
    depth = 0
    for match in TOKEN.finditer(source):
        token = match[0]
        if token in ("(", "["):
            depth += 1
        elif token in (")", "]"):
            depth -= 1
        elif depth == 0 and (token in delimiters or (token.isspace() and " " in delimiters)):
            yield match


def split(source: str, delimiters: str):
    start = 0
    for match in separators(source, delimiters):
        yield source[start:match.start()].strip()
        start = match.end()
    yield source[start:].strip()


def rules(source: str):
    """Read flat class rules and grouping at-rules."""
    source = re.sub(r"/\*.*?\*/", "", source, flags=re.S)
    stack: list[tuple[str, int]] = []
    start = 0
    for match in separators(source, "{};"):
        token = match[0]
        if token == "{" or (token == ";" and not stack):
            if token == "{":
                stack.append((" ".join(source[start:match.start()].split()), match.end()))
            start = match.end()
        elif token == "}":
            selector, body = stack.pop()
            if not selector.startswith("@"):
                context = tuple(header for header, _ in stack)
                decls = dict(
                    (key.strip(), " ".join(value.split()))
                    for item in split(source[body:match.start()], ";")
                    for key, colon, value in [item.partition(":")]
                    if colon
                )
                yield context, selector, decls
            start = match.end()
    if stack:
        raise ValueError("unclosed CSS rule")


def custom_properties(declarations: dict[str, str]) -> dict[str, str]:
    return {prop: value for prop, value in declarations.items() if prop.startswith("--")}


def substitute(value: str, tokens: dict[str, str], active: tuple[str, ...] = ()) -> str:
    # Desktop GPUI windows have zero mobile safe-area insets; resolve env(safe-area-inset-*, fallback).
    value = re.sub(
        r"env\(\s*safe-area-inset-[a-z-]+\s*(?:,\s*([^)]+))?\)",
        lambda m: m.group(1).strip() if m.group(1) else "0px",
        value,
    )
    pattern = re.compile(r"var\(\s*(--[\w-]+)\s*(?:,\s*((?:[^()]|\([^()]*\))*))?\)")

    def replace(match: re.Match[str]) -> str:
        name, fallback = match.groups()
        if name in tokens and name not in active:
            resolved = substitute(tokens[name], tokens, (*active, name))
            if "var(" not in resolved or fallback is None or color_expr(resolved) is not None:
                return resolved
        return substitute(fallback, tokens, active) if fallback is not None else match[0]

    return pattern.sub(replace, value)


_CALC_TOKEN = re.compile(
    r"\s*(?:(?P<num>(?:\d+(?:\.\d+)?|\.\d+))(?P<unit>[a-zA-Z%]+)?|(?P<ident>[a-zA-Z_][\w-]*)|(?P<op>[+\-*/(),]))"
)


def _unify_length_units(
    a: tuple[Decimal, str | None], b: tuple[Decimal, str | None]
) -> tuple[Decimal, Decimal, str | None] | None:
    (v1, u1), (v2, u2) = a, b
    if u1 == u2:
        return v1, v2, u1
    if v1 == 0 and u1 is None:
        return Decimal(0), v2, u2
    if v2 == 0 and u2 is None:
        return v1, Decimal(0), u1
    if {u1, u2} == {"px", "rem"}:
        if u1 == "px":
            v1 = v1 / Decimal(16)
        if u2 == "px":
            v2 = v2 / Decimal(16)
        return v1, v2, "rem"
    return None


def eval_length(expr: str) -> tuple[Decimal, str | None] | None:
    """Evaluate a pure CSS length/math expression (px, rem, 0, calc/min/max, +-*/)."""
    tokens: list[tuple[str, str, str | None]] = []
    pos = 0
    n = len(expr)
    while pos < n:
        if expr[pos].isspace():
            pos += 1
            continue
        m = _CALC_TOKEN.match(expr, pos)
        if not m:
            return None
        pos = m.end()
        if m.group("num") is not None:
            unit = m.group("unit")
            if unit is not None:
                unit = unit.lower()
                if unit not in ("px", "rem"):
                    return None
            tokens.append(("num", m.group("num"), unit))
        elif m.group("ident") is not None:
            ident = m.group("ident").lower()
            if ident not in ("calc", "min", "max", "clamp"):
                return None
            tokens.append(("ident", ident, None))
        else:
            tokens.append(("op", m.group("op"), None))
    if not tokens:
        return None

    idx = 0

    def peek() -> tuple[str, str, str | None] | None:
        return tokens[idx] if idx < len(tokens) else None

    def consume(expected_op: str | None = None) -> tuple[str, str, str | None] | None:
        nonlocal idx
        tok = peek()
        if tok is None or (expected_op is not None and (tok[0] != "op" or tok[1] != expected_op)):
            return None
        idx += 1
        return tok

    def parse_expr() -> tuple[Decimal, str | None] | None:
        left = parse_term()
        if left is None:
            return None
        while (tok := peek()) is not None and tok[0] == "op" and tok[1] in ("+", "-"):
            op = consume()[1]  # type: ignore[index]
            right = parse_term()
            if right is None:
                return None
            unified = _unify_length_units(left, right)
            if unified is None:
                return None
            v1, v2, unit = unified
            left = (v1 + v2 if op == "+" else v1 - v2, unit)
        return left

    def parse_term() -> tuple[Decimal, str | None] | None:
        left = parse_unary()
        if left is None:
            return None
        while (tok := peek()) is not None and tok[0] == "op" and tok[1] in ("*", "/"):
            op = consume()[1]  # type: ignore[index]
            right = parse_unary()
            if right is None:
                return None
            (v1, u1), (v2, u2) = left, right
            if op == "*":
                if u1 is None:
                    left = (v1 * v2, u2)
                elif u2 is None:
                    left = (v1 * v2, u1)
                else:
                    return None
            else:
                if v2 == 0 or u2 is not None:
                    return None
                left = (v1 / v2, u1)
        return left

    def parse_unary() -> tuple[Decimal, str | None] | None:
        tok = peek()
        if tok is not None and tok[0] == "op" and tok[1] in ("+", "-"):
            op = consume()[1]  # type: ignore[index]
            val = parse_unary()
            if val is None:
                return None
            return (-val[0] if op == "-" else val[0], val[1])
        return parse_primary()

    def parse_primary() -> tuple[Decimal, str | None] | None:
        tok = peek()
        if tok is None:
            return None
        kind, text, unit = tok
        if kind == "num":
            consume()
            return Decimal(text), unit
        if kind == "op" and text == "(":
            consume("(")
            val = parse_expr()
            if val is None or consume(")") is None:
                return None
            return val
        if kind == "ident":
            consume()
            if consume("(") is None:
                return None
            first = parse_expr()
            if first is None:
                return None
            if text == "calc":
                return first if consume(")") is not None else None
            if text == "clamp":
                if consume(",") is None:
                    return None
                mid = parse_expr()
                if mid is None or consume(",") is None:
                    return None
                high = parse_expr()
                if high is None or consume(")") is None:
                    return None
                u1 = _unify_length_units(first, mid)
                if u1 is None:
                    return None
                min_v, mid_v, unit = u1
                u2 = _unify_length_units((mid_v, unit), high)
                if u2 is None:
                    return None
                mid_v2, max_v, unit2 = u2
                u3 = _unify_length_units((min_v, unit), (mid_v2, unit2))
                if u3 is None:
                    return None
                min_v2, _, unit3 = u3
                return (max(min_v2, min(mid_v2, max_v)), unit3)
            acc = first
            while (p := peek()) is not None and p[0] == "op" and p[1] == ",":
                consume(",")
                nxt = parse_expr()
                if nxt is None:
                    return None
                unified = _unify_length_units(acc, nxt)
                if unified is None:
                    return None
                v1, v2, u = unified
                acc = (min(v1, v2) if text == "min" else max(v1, v2), u)
            return acc if consume(")") is not None else None
        return None

    res = parse_expr()
    if res is None or idx != len(tokens):
        return None
    val, unit = res
    if isinstance(val.as_tuple().exponent, int) and val.as_tuple().exponent < -6:
        val = val.quantize(Decimal("0.000001"))
    return val, unit


def scalar(value: str, prop: str) -> Decimal | None:
    evaluated = eval_length(value)
    if evaluated is None:
        return None
    result, unit = evaluated
    if unit == "rem":
        return result * 16
    if unit == "px" or result == 0 or prop == "font-weight":
        return result
    return None


def dimensions(prop: str, value: str) -> dict[str, Decimal]:
    parts = list(split(value, " "))
    if BORDER.fullmatch(prop):
        for part in parts:
            if (width := scalar(part, prop)) is not None:
                return {f"{prop}-width": width}
        return {}
    values = [scalar(part, prop) for part in parts]
    if any(n is None for n in values):
        return {}
    if len(values) == 1:
        return {prop: values[0]}  # type: ignore[dict-item]
    if prop in ("padding", "margin", "border-width", "border-radius") and 2 <= len(values) <= 4:
        if len(values) == 2:
            values *= 2
        if len(values) == 3:
            values.append(values[1])
        names = {
            "border-radius": [
                f"border-{corner}-radius"
                for corner in ("top-left", "top-right", "bottom-right", "bottom-left")
            ],
            "border-width": [f"border-{side}-width" for side in ("top", "right", "bottom", "left")],
        }
        sides = names.get(prop, [f"{prop}-{side}" for side in ("top", "right", "bottom", "left")])
        return dict(zip(sides, values))  # type: ignore[arg-type]
    if len(values) == 2 and prop.endswith(("-block", "-inline")):
        return dict(zip((f"{prop}-start", f"{prop}-end"), values))  # type: ignore[arg-type]
    if prop == "gap" and len(values) == 2:
        return dict(zip(("row-gap", "column-gap"), values))  # type: ignore[arg-type]
    return {}


def identifier(text: str) -> str:
    text = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", text)
    return re.sub(r"[^a-zA-Z0-9]+", "_", text).strip("_").upper()


def format_f32(value: Decimal) -> str:
    text = format(value.normalize(), "f")
    return f"{text}.0" if "." not in text else text


def length_expr(token: str) -> str | None:
    """Convert a CSS length or pure calc/min/max expression to a zoom-aware GPUI Pixels expression."""
    evaluated = eval_length(token.strip())
    if evaluated is None:
        return None
    num, unit = evaluated
    if num == 0:
        return "gpui_kit::px(0.0)"
    if unit == "rem":
        return f"theme.rem({format_f32(num)})"
    if unit == "px":
        return f"theme.scaled_px({format_f32(num)})"
    return None


def _parse_mix_stop(part: str) -> tuple[str, Decimal | None] | None:
    tokens = [t for t in split(part, " ") if t]
    if not tokens:
        return None
    pct: Decimal | None = None
    color_tokens: list[str] = []
    for tok in tokens:
        m_pct = re.fullmatch(rf"({NUMBER})%", tok)
        if m_pct and pct is None:
            pct = Decimal(m_pct.group(1))
        else:
            color_tokens.append(tok)
    if not color_tokens:
        return None
    return " ".join(color_tokens), pct


def color_expr(raw_value: str) -> str | None:
    """Map CSS color value, hex/rgb(a), var(--...), or color-mix(in srgb, ...) to GPUI color."""
    v = " ".join(raw_value.strip().split())
    low = v.lower()
    if low in EXACT_COLOR_EXPR_MAP:
        return EXACT_COLOR_EXPR_MAP[low]
    if v in EXACT_COLOR_EXPR_MAP:
        return EXACT_COLOR_EXPR_MAP[v]
    if low.startswith("var(") and v.endswith(")"):
        var_args = list(split(v[4:-1], ","))
        if var_args and re.fullmatch(r"--[\w-]+", var_args[0]):
            var_name = var_args[0]
            if var_name in THEME_COLOR_MAP:
                return THEME_COLOR_MAP[var_name]
            if len(var_args) >= 2:
                return color_expr(",".join(var_args[1:]))
            return None
    m_hex = re.fullmatch(r"#([0-9a-fA-F]{3}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})", v)
    if m_hex:
        hx = m_hex.group(1)
        if len(hx) == 3:
            hx = "".join(ch * 2 for ch in hx) + "FF"
        elif len(hx) == 6:
            hx = hx + "FF"
        return f"crate::rgba_u32(0x{hx.upper()})"
    m_rgba = re.fullmatch(
        rf"rgba?\(\s*(\d+)\s*[,\s]\s*(\d+)\s*[,\s]\s*(\d+)\s*(?:[,/]\s*({NUMBER})(%?)\s*)?\)",
        low,
    )
    if m_rgba:
        r, g, b = (int(m_rgba.group(i)) for i in (1, 2, 3))
        if all(0 <= ch <= 255 for ch in (r, g, b)):
            if m_rgba.group(4) is None:
                a = 255
            else:
                alpha = Decimal(m_rgba.group(4))
                if m_rgba.group(5) == "%":
                    alpha /= Decimal(100)
                if not (Decimal(0) <= alpha <= Decimal(1)):
                    return None
                a = int((alpha * Decimal(255)).to_integral_value())
            return f"crate::rgba_u32(0x{r:02X}{g:02X}{b:02X}{a:02X})"
    m_hsla = re.fullmatch(
        rf"hsla?\(\s*({NUMBER})(?:deg)?\s*[,\s]\s*({NUMBER})%\s*[,\s]\s*({NUMBER})%\s*(?:[,/]\s*({NUMBER})(%?)\s*)?\)",
        low,
    )
    if m_hsla:
        h = (Decimal(m_hsla.group(1)) % Decimal(360)) / Decimal(360)
        s = Decimal(m_hsla.group(2)) / Decimal(100)
        l = Decimal(m_hsla.group(3)) / Decimal(100)
        if m_hsla.group(4) is None:
            a = Decimal(1)
        else:
            a = Decimal(m_hsla.group(4))
            if m_hsla.group(5) == "%":
                a /= Decimal(100)
        if all(Decimal(0) <= x <= Decimal(1) for x in (s, l, a)):
            return (
                f"gpui_kit::hsla({format_f32(h.quantize(Decimal('0.0001')))}, "
                f"{format_f32(s.quantize(Decimal('0.0001')))}, "
                f"{format_f32(l.quantize(Decimal('0.0001')))}, "
                f"{format_f32(a.quantize(Decimal('0.0001')))})"
            )
    if low.startswith("color-mix(") and v.endswith(")"):
        args = list(split(v[len("color-mix(") : -1], ","))
        if len(args) == 3 and " ".join(args[0].lower().split()) == "in srgb":
            s1 = _parse_mix_stop(args[1])
            s2 = _parse_mix_stop(args[2])
            if s1 and s2:
                raw1, p1 = s1
                raw2, p2 = s2
                if p1 is not None and p2 is not None:
                    if p1 + p2 != Decimal(100):
                        return None
                    w1, w2 = p1 / Decimal(100), p2 / Decimal(100)
                elif p1 is not None:
                    w1 = p1 / Decimal(100)
                    w2 = Decimal(1) - w1
                elif p2 is not None:
                    w2 = p2 / Decimal(100)
                    w1 = Decimal(1) - w2
                else:
                    w1 = w2 = Decimal("0.5")
                if Decimal(0) <= w1 <= Decimal(1) and Decimal(0) <= w2 <= Decimal(1):
                    c1 = color_expr(raw1)
                    c2 = color_expr(raw2)
                    if c1 and c2:
                        if raw2.lower() == "transparent" and raw1.lower() != "transparent":
                            return f"({c1}).opacity({format_f32(w1)})"
                        if raw1.lower() == "transparent" and raw2.lower() != "transparent":
                            return f"({c2}).opacity({format_f32(w2)})"
                        return f"crate::mix_srgb({c1}, {format_f32(w1)}, {c2})"
    return None


def _translate_box_shadow(raw_value: str, resolved_value: str) -> tuple[list[str], str | None]:
    """Translate CSS box-shadow layer list into GPUI `.shadow(vec![BoxShadow { ... }])`."""
    val = re.sub(r"\s*!important$", "", resolved_value.strip())
    if val.lower() == "none":
        return [".shadow(vec![])"], None
    raw_clean = re.sub(r"\s*!important$", "", raw_value.strip())
    raw_layers = [layer for layer in split(raw_clean, ",") if layer]
    res_layers = [layer for layer in split(val, ",") if layer]
    if not raw_layers or len(raw_layers) != len(res_layers):
        return [], f"unsupported box-shadow:{raw_value}"
    shadows: list[str] = []
    for raw_layer, res_layer in zip(raw_layers, res_layers):
        raw_tokens = [t for t in split(raw_layer, " ") if t]
        res_tokens = [t for t in split(res_layer, " ") if t]
        inset = False
        lengths: list[str] = []
        col: str | None = None
        for tok in raw_tokens:
            if tok.lower() == "inset":
                inset = True
                continue
            if col is None and length_expr(tok) is None and (ce := color_expr(tok)):
                col = ce
        for tok in res_tokens:
            if tok.lower() == "inset":
                inset = True
                continue
            if (le := length_expr(tok)):
                lengths.append(le)
            elif col is None and (ce := color_expr(tok)):
                col = ce
        if not (2 <= len(lengths) <= 4) or col is None:
            return [], f"unsupported box-shadow:{raw_value}"
        ox, oy = lengths[0], lengths[1]
        blur = lengths[2] if len(lengths) >= 3 else "gpui_kit::px(0.0)"
        spread = lengths[3] if len(lengths) >= 4 else "gpui_kit::px(0.0)"
        shadows.append(
            f"gpui_kit::BoxShadow {{ color: {col}, offset: gpui_kit::point({ox}, {oy}), "
            f"blur_radius: {blur}, spread_radius: {spread}, inset: {'true' if inset else 'false'} }}"
        )
    return [f".shadow(vec![{', '.join(shadows)}])"], None


def _grid_track_count(val: str) -> int | None:
    """Return fixed GPUI grid track count for repeat(N, ...) or explicit track lists."""
    v = " ".join(val.strip().split())
    m_rep = re.fullmatch(r"repeat\(\s*(\d+)\s*,.*\)", v)
    if m_rep:
        n = int(m_rep.group(1))
        return n if 1 <= n <= 12 else None
    tracks = [t for t in split(v, " ") if t]
    if 1 <= len(tracks) <= 12 and not any(t.startswith("repeat(") for t in tracks):
        return len(tracks)
    return None


def _translate_grid_placement(prop: str, val: str) -> tuple[list[str], str | None]:
    axis = "col" if prop == "grid-column" else "row"
    v = " ".join(val.strip().split())
    if v == "1 / -1":
        return [f".{axis}_span_full()"], None
    if re.fullmatch(r"-?\d+", v):
        return [f".{axis}_start({int(v)})"], None
    m_span = re.fullmatch(r"span\s+(\d+)", v)
    if m_span and int(m_span.group(1)) >= 1:
        return [f".{axis}_span({int(m_span.group(1))})"], None
    m_range = re.fullmatch(r"(-?\d+)\s*/\s*(-?\d+)", v)
    if m_range:
        return [f".{axis}_start({int(m_range.group(1))})", f".{axis}_end({int(m_range.group(2))})"], None
    m_start_span = re.fullmatch(r"(-?\d+)\s*/\s*span\s+(\d+)", v)
    if m_start_span and int(m_start_span.group(2)) >= 1:
        return [f".{axis}_start({int(m_start_span.group(1))})", f".{axis}_span({int(m_start_span.group(2))})"], None
    return [], f"unsupported {prop}:{val}"


def _parse_grid_template_areas(val: str) -> dict[str, tuple[int, int, int, int]]:
    """Parse CSS grid-template-areas into {name: (col_start, col_span, row_start, row_span)} (1-based)."""
    rows = [m.group(1).split() for m in re.finditer(r"""['"]([^'"]+)['"]""", val)]
    if not rows or any(not r for r in rows) or len({len(r) for r in rows}) != 1:
        return {}
    coords: dict[str, list[tuple[int, int]]] = {}
    for r_idx, cols in enumerate(rows, 1):
        for c_idx, cell in enumerate(cols, 1):
            if cell != "." and not set(cell) == {"."}:
                coords.setdefault(cell, []).append((c_idx, r_idx))
    areas: dict[str, tuple[int, int, int, int]] = {}
    for area, pts in coords.items():
        cs = [c for c, _ in pts]
        rs = [r for _, r in pts]
        c0, c1 = min(cs), max(cs)
        r0, r1 = min(rs), max(rs)
        if len(pts) != (c1 - c0 + 1) * (r1 - r0 + 1):
            return {}
        areas[area] = (c0, c1 - c0 + 1, r0, r1 - r0 + 1)
    return areas


def _translate_linear_gradient(raw_value: str) -> str | None:
    """Translate a single-layer 2-stop CSS linear-gradient(...) into GPUI linear_gradient(angle, stop1, stop2)."""
    layers = [layer for layer in split(raw_value.strip(), ",") if layer]
    if len(layers) != 1:
        return None
    first = layers[0].strip()
    low = first.lower()
    if not (low.startswith("linear-gradient(") and first.endswith(")")):
        return None
    inner = first[len("linear-gradient(") : -1]
    parts = [p.strip() for p in split(inner, ",") if p.strip()]
    if len(parts) < 2:
        return None
    angle = Decimal(180)
    idx = 0
    first_low = parts[0].lower()
    m_deg = re.fullmatch(rf"({NUMBER})deg", first_low)
    dir_angles = {
        "to top": Decimal(0),
        "to right": Decimal(90),
        "to bottom": Decimal(180),
        "to left": Decimal(270),
    }
    if m_deg:
        angle = Decimal(m_deg.group(1))
        idx = 1
    elif first_low in dir_angles:
        angle = dir_angles[first_low]
        idx = 1
    stops_raw = parts[idx:]
    if len(stops_raw) != 2:
        return None
    stops: list[tuple[str, Decimal]] = []
    for i, sr in enumerate(stops_raw):
        ms = _parse_mix_stop(sr)
        if not ms:
            return None
        col_str, pct = ms
        col = color_expr(col_str)
        if not col:
            return None
        p = (pct / Decimal(100)) if pct is not None else Decimal(i)
        stops.append((col, p))
    (c1, p1), (c2, p2) = stops
    return (
        f"gpui_kit::linear_gradient({format_f32(angle)}, "
        f"gpui_kit::linear_color_stop({c1}, {format_f32(p1)}), "
        f"gpui_kit::linear_color_stop({c2}, {format_f32(p2)}))"
    )


def translate_declaration(
    prop: str,
    raw_value: str,
    resolved_value: str,
    grid_areas: dict[str, tuple[int, int, int, int]] | None = None,
    ambiguous_grid_areas: set[str] | None = None,
) -> tuple[list[str], str | None]:
    """Translate one CSS declaration to GPUI Styled builder calls, or return an unsupported reason."""
    if prop.startswith("--") or prop in WEB_ONLY_PROPS:
        return [], None

    val = re.sub(r"\s*!important$", "", resolved_value.strip())
    if prop == "display":
        if val in ("flex", "inline-flex"):
            return [".flex()"], None
        if val in ("grid", "inline-grid"):
            return [".grid()"], None
        if val == "none":
            return [".hidden()"], None
        if val in ("block", "inline-block"):
            return [".block()"], None
        return [], f"unsupported display:{val}"

    if prop == "grid-template-columns":
        n = _grid_track_count(val)
        if n is not None:
            return [f".grid_cols({n})"], None
        return [], f"unsupported grid-template-columns:{val}"

    if prop == "grid-template-rows":
        n = _grid_track_count(val)
        if n is not None:
            return [f".grid_rows({n})"], None
        return [], f"unsupported grid-template-rows:{val}"

    if prop in ("grid-column", "grid-row"):
        return _translate_grid_placement(prop, val)

    if prop == "grid-template-areas":
        parsed_areas = _parse_grid_template_areas(val)
        if not parsed_areas:
            return [], f"unsupported grid-template-areas:{val}"
        if ambiguous_grid_areas and any(area in ambiguous_grid_areas for area in parsed_areas):
            return [], f"ambiguous grid-template-areas:{val}"
        return [], None

    if prop == "grid-area":
        if ambiguous_grid_areas and val in ambiguous_grid_areas:
            return [], f"ambiguous grid-area:{val}"
        if grid_areas and val in grid_areas:
            c0, cw, r0, rh = grid_areas[val]
            calls = [f".col_start({c0})", f".row_start({r0})"]
            if cw > 1:
                calls.append(f".col_span({cw})")
            if rh > 1:
                calls.append(f".row_span({rh})")
            return calls, None
        return [], f"unsupported grid-area:{val}"

    if prop == "box-shadow":
        return _translate_box_shadow(raw_value, resolved_value)

    if prop == "visibility":
        if val == "hidden":
            return [".invisible()"], None
        if val == "visible":
            return [".visible()"], None
        return [], f"unsupported visibility:{val}"

    if prop == "text-decoration-line":
        if val == "underline":
            return [".underline()"], None
        if val == "line-through":
            return [".line_through()"], None
        if val == "none":
            return [".text_decoration_none()"], None
        return [], f"unsupported text-decoration-line:{val}"

    if prop == "flex-direction":
        mapping = {
            "row": ".flex_row()",
            "column": ".flex_col()",
            "row-reverse": ".flex_row_reverse()",
            "column-reverse": ".flex_col_reverse()",
        }
        if val in mapping:
            return [mapping[val]], None
        return [], f"unsupported flex-direction:{val}"

    if prop == "align-items":
        mapping = {
            "center": ".items_center()",
            "flex-start": ".items_start()",
            "start": ".items_start()",
            "flex-end": ".items_end()",
            "end": ".items_end()",
            "baseline": ".items_baseline()",
            "stretch": ".items_stretch()",
        }
        if val in mapping:
            return [mapping[val]], None
        return [], f"unsupported align-items:{val}"

    if prop == "align-self":
        mapping = {
            "center": ".self_center()",
            "flex-start": ".self_start()",
            "start": ".self_start()",
            "flex-end": ".self_end()",
            "end": ".self_end()",
            "baseline": ".self_baseline()",
            "stretch": ".self_stretch()",
        }
        if val in mapping:
            return [mapping[val]], None
        return [], f"unsupported align-self:{val}"

    if prop == "justify-content":
        mapping = {
            "center": ".justify_center()",
            "flex-start": ".justify_start()",
            "start": ".justify_start()",
            "flex-end": ".justify_end()",
            "end": ".justify_end()",
            "space-between": ".justify_between()",
            "space-around": ".justify_around()",
            "stretch": ".justify_start()",
        }
        if val in mapping:
            return [mapping[val]], None
        return [], f"unsupported justify-content:{val}"

    if prop == "flex":
        if val in ("1", "1 1 0", "1 1 0%", "1 1 0px"):
            return [".flex_1()"], None
        if val in ("0 0 auto", "none"):
            return [".flex_none()"], None
        if val in ("auto", "1 1 auto"):
            return [".flex_auto()"], None
        if val == "1 0 auto":
            return [".flex_grow(1.0)", ".flex_shrink_0()", ".flex_basis(gpui_kit::auto())"], None
        if val in ("initial", "0 1 auto"):
            return [".flex_initial()"], None
        parts = list(split(val, " "))
        if len(parts) == 3 and parts[0] == "0" and parts[1] == "0":
            if (basis := length_expr(parts[2])):
                return [".flex_none()", f".flex_basis({basis})"], None
        if len(parts) == 3 and parts[0] == "0" and parts[1] == "1":
            if (basis := length_expr(parts[2])):
                return [".flex_shrink(1.0)", f".flex_basis({basis})"], None
        if len(parts) == 3 and parts[0] == "1" and parts[1] == "0":
            if (basis := length_expr(parts[2])):
                return [".flex_grow(1.0)", ".flex_shrink_0()", f".flex_basis({basis})"], None
        if len(parts) == 3 and re.fullmatch(NUMBER, parts[0]) and re.fullmatch(NUMBER, parts[1]):
            if (basis := length_expr(parts[2])):
                return [
                    f".flex_grow({format_f32(Decimal(parts[0]))})",
                    f".flex_shrink({format_f32(Decimal(parts[1]))})",
                    f".flex_basis({basis})",
                ], None
        return [], f"unsupported flex:{val}"

    if prop == "flex-shrink":
        if val == "0":
            return [".flex_shrink_0()"], None
        if re.fullmatch(NUMBER, val):
            return [f".flex_shrink({format_f32(Decimal(val))})"], None
        return [], f"unsupported flex-shrink:{val}"

    if prop == "flex-grow":
        if re.fullmatch(NUMBER, val):
            return [f".flex_grow({format_f32(Decimal(val))})"], None
        return [], f"unsupported flex-grow:{val}"

    if prop == "flex-wrap":
        if val == "wrap":
            return [".flex_wrap()"], None
        if val == "nowrap":
            return [".flex_nowrap()"], None
        return [], f"unsupported flex-wrap:{val}"

    if prop == "position":
        if val == "relative":
            return [".relative()"], None
        if val in ("absolute", "fixed"):
            return [".absolute()"], None
        return [], f"unsupported position:{val}"

    edges = {
        "top": ("top",), "right": ("right",), "bottom": ("bottom",), "left": ("left",),
        "inset-inline-start": ("left",), "inset-inline-end": ("right",),
        "inset-block-start": ("top",), "inset-block-end": ("bottom",),
        "inset-inline": ("left", "right"), "inset-block": ("top", "bottom"),
        "inset": ("top", "right", "bottom", "left"),
    }
    if prop in edges:
        parts = list(split(val, " "))
        exprs = []
        for part in parts:
            if re.fullmatch(rf"{NUMBER}%", part):
                exprs.append(f"gpui_kit::relative({format_f32(Decimal(part[:-1]) / 100)})")
            else:
                exprs.append(length_expr(part))
        limit = 4 if prop == "inset" else 2 if prop in ("inset-inline", "inset-block") else 1
        if 1 <= len(exprs) <= limit and all(expr is not None for expr in exprs):
            if prop == "inset":
                exprs = {1: exprs * 4, 2: exprs * 2, 3: exprs + exprs[1:2], 4: exprs}[len(exprs)]
            elif prop in ("inset-inline", "inset-block") and len(exprs) == 1:
                exprs *= 2
            return [f".{edge}({expr})" for edge, expr in zip(edges[prop], exprs)], None
        return [], f"unsupported {prop}:{val}"

    if prop == "text-overflow":
        if val == "ellipsis":
            return [".text_ellipsis()"], None
        return [], f"unsupported text-overflow:{val}"

    if prop == "overflow":
        ov = val.strip("'\"")
        if ov == "hidden":
            return [".overflow_hidden()"], None
        if ov == "visible":
            return [], None
        return [], f"unsupported overflow:{val}"

    if prop == "overflow-x":
        ov = val.strip("'\"")
        if ov == "hidden":
            return [".overflow_x_hidden()"], None
        if ov == "visible":
            return [], None
        return [], f"unsupported overflow-x:{val}"

    if prop == "overflow-y":
        ov = val.strip("'\"")
        if ov == "hidden":
            return [".overflow_y_hidden()"], None
        if ov == "visible":
            return [], None
        return [], f"unsupported overflow-y:{val}"

    if prop == "cursor":
        mapping = {
            "pointer": ".cursor_pointer()",
            "not-allowed": ".cursor_not_allowed()",
            "default": ".cursor_default()",
            "text": ".cursor_text()",
            "grab": ".cursor_grab()",
            "grabbing": ".cursor_grabbing()",
            "ns-resize": ".cursor_ns_resize()",
            "ew-resize": ".cursor_ew_resize()",
            "nesw-resize": ".cursor_nesw_resize()",
            "nwse-resize": ".cursor_nwse_resize()",
        }
        if val in mapping:
            return [mapping[val]], None
        return [], f"unsupported cursor:{val}"

    if prop == "opacity":
        if re.fullmatch(NUMBER, val):
            return [f".opacity({format_f32(Decimal(val))})"], None
        return [], f"unsupported opacity:{val}"

    if prop == "text-align":
        mapping = {
            "left": ".text_left()",
            "start": ".text_left()",
            "center": ".text_center()",
            "right": ".text_right()",
            "end": ".text_right()",
        }
        if val in mapping:
            return [mapping[val]], None
        return [], f"unsupported text-align:{val}"

    if prop in (
        "color",
        "background-color",
        "border-color",
        "border-top-color",
        "border-right-color",
        "border-bottom-color",
        "border-left-color",
    ):
        if prop == "color" and val.lower() in ("inherit", "currentcolor"):
            return [], None
        c = color_expr(raw_value) or color_expr(val)
        if c:
            fn = ".text_color" if prop == "color" else ".bg" if prop == "background-color" else ".border_color"
            return [f"{fn}({c})"], None
        return [], f"unmapped color {prop}:{raw_value}"

    if prop == "background":
        if val.lower() in ("none", "transparent"):
            return [".bg(gpui_kit::transparent_black())"], None
        if (grad := _translate_linear_gradient(raw_value)) or (grad := _translate_linear_gradient(val)):
            return [f".bg({grad})"], None
        c = color_expr(raw_value) or color_expr(val)
        if c:
            return [f".bg({c})"], None
        return [], f"unsupported background:{raw_value}"

    if prop == "font-weight":
        weights = {
            "300": "gpui_kit::FontWeight::LIGHT",
            "400": "gpui_kit::FontWeight::NORMAL",
            "normal": "gpui_kit::FontWeight::NORMAL",
            "500": "gpui_kit::FontWeight::MEDIUM",
            "600": "gpui_kit::FontWeight::SEMIBOLD",
            "700": "gpui_kit::FontWeight::BOLD",
            "bold": "gpui_kit::FontWeight::BOLD",
            "800": "gpui_kit::FontWeight::EXTRA_BOLD",
        }
        if val in weights:
            return [f".font_weight({weights[val]})"], None
        return [], f"unsupported font-weight:{val}"

    if prop == "font-style":
        if val == "italic":
            return [".italic()"], None
        if val == "normal":
            return [".not_italic()"], None
        return [], f"unsupported font-style:{val}"

    if prop == "font-size":
        expr = length_expr(val)
        if expr:
            return [f".text_size({expr})"], None
        return [], f"unsupported font-size:{val}"

    if prop == "line-height":
        if re.fullmatch(NUMBER, val):
            return [f".line_height(gpui_kit::relative({format_f32(Decimal(val))}))"], None
        expr = length_expr(val)
        if expr:
            return [f".line_height({expr})"], None
        return [], f"unsupported line-height:{val}"

    # Size properties (physical + CSS logical) with % / length / auto support
    size_methods = {
        "width": (".w", ".w_full()", ".w_auto()"),
        "inline-size": (".w", ".w_full()", ".w_auto()"),
        "height": (".h", ".h_full()", ".h_auto()"),
        "block-size": (".h", ".h_full()", ".h_auto()"),
        "min-width": (".min_w", ".min_w_full()", ".min_w(gpui_kit::auto())"),
        "min-inline-size": (".min_w", ".min_w_full()", ".min_w(gpui_kit::auto())"),
        "min-height": (".min_h", ".min_h_full()", ".min_h(gpui_kit::auto())"),
        "min-block-size": (".min_h", ".min_h_full()", ".min_h(gpui_kit::auto())"),
        "max-width": (".max_w", ".max_w_full()", None),
        "max-inline-size": (".max_w", ".max_w_full()", None),
        "max-height": (".max_h", ".max_h_full()", None),
        "max-block-size": (".max_h", ".max_h_full()", None),
    }
    if prop in size_methods:
        fn, full, auto_call = size_methods[prop]
        if val == "100%":
            return [full], None
        if re.fullmatch(rf"{NUMBER}%", val):
            return [f"{fn}(gpui_kit::relative({format_f32(Decimal(val[:-1]) / 100)}))"], None
        if val == "auto" and auto_call is not None:
            return [auto_call], None
        if val == "unset" and prop in ("min-height", "min-block-size"):
            return [".min_h(gpui_kit::px(0.0))"], None
        if val == "none" and prop in ("max-width", "max-inline-size", "max-height", "max-block-size"):
            return [], None
        if val in ("fit-content", "max-content", "min-content") and prop in (
            "width", "inline-size", "height", "block-size", "min-width", "min-inline-size", "min-height", "min-block-size"
        ):
            return [], None
        # Safe upper bound for `min(<fixed-len>, 100%|calc(100vw - ...))` on max-width/max-height
        if prop in ("max-width", "max-inline-size", "max-height", "max-block-size") and val.lower().startswith("min(") and val.endswith(")"):
            min_args = [a.strip() for a in split(val[4:-1], ",") if a.strip()]
            fixed_exprs = [length_expr(a) for a in min_args if length_expr(a) is not None]
            if fixed_exprs and any(any(u in a for u in ("%", "vw", "vh", "dvw", "dvh")) for a in min_args):
                return [f"{fn}({fixed_exprs[0]})"], None
        expr = length_expr(val)
        if expr:
            return [f"{fn}({expr})"], None
        return [], f"unsupported {prop}:{val}"

    if prop == "gap":
        parts = list(split(val, " "))
        if len(parts) == 1 and (expr := length_expr(parts[0])):
            return [f".gap({expr})"], None
        if len(parts) == 2 and (r := length_expr(parts[0])) and (c := length_expr(parts[1])):
            return [f".gap_y({r})", f".gap_x({c})"], None
        return [], f"unsupported gap:{val}"

    if prop == "row-gap" and (expr := length_expr(val)):
        return [f".gap_y({expr})"], None
    if prop == "column-gap" and (expr := length_expr(val)):
        return [f".gap_x({expr})"], None

    if prop == "border-radius":
        parts = list(split(val, " "))
        if len(parts) == 1:
            if parts[0] == "50%":
                return [".rounded_full()"], None
            if (px_val := scalar(parts[0], prop)) is not None and px_val >= Decimal(999):
                return [".rounded_full()"], None
            if (expr := length_expr(parts[0])):
                return [f".rounded({expr})"], None
        if 2 <= len(parts) <= 4 and all(length_expr(part) for part in parts):
            if len(parts) == 2:
                parts *= 2
            elif len(parts) == 3:
                parts.append(parts[1])
            return [f".rounded_{corner}({length_expr(part)})" for corner, part in
                    zip(("tl", "tr", "br", "bl"), parts)], None
        return [], f"unsupported border-radius:{val}"

    corner_radius_map = {
        "border-top-left-radius": ".rounded_tl",
        "border-start-start-radius": ".rounded_tl",
        "border-top-right-radius": ".rounded_tr",
        "border-start-end-radius": ".rounded_tr",
        "border-bottom-right-radius": ".rounded_br",
        "border-end-end-radius": ".rounded_br",
        "border-bottom-left-radius": ".rounded_bl",
        "border-end-start-radius": ".rounded_bl",
    }
    if prop in corner_radius_map:
        if (expr := length_expr(val)):
            return [f"{corner_radius_map[prop]}({expr})"], None
        return [], f"unsupported {prop}:{val}"

    border_width_map = {
        "border-width": ".border",
        "border-top-width": ".border_t",
        "border-right-width": ".border_r",
        "border-bottom-width": ".border_b",
        "border-left-width": ".border_l",
        "border-block-start-width": ".border_t",
        "border-block-end-width": ".border_b",
        "border-inline-start-width": ".border_l",
        "border-inline-end-width": ".border_r",
    }
    if prop in border_width_map:
        if (expr := length_expr(val)):
            return [f"{border_width_map[prop]}({expr})"], None
        return [], f"unsupported {prop}:{val}"

    border_side_methods = {
        "border": ".border",
        "border-top": ".border_t",
        "border-right": ".border_r",
        "border-bottom": ".border_b",
        "border-left": ".border_l",
        "border-block-start": ".border_t",
        "border-block-end": ".border_b",
        "border-inline-start": ".border_l",
        "border-inline-end": ".border_r",
    }
    if prop in border_side_methods:
        raw_clean = re.sub(r"\s*!important$", "", raw_value.strip())
        parts = list(split(val, " "))
        raw_parts = list(split(raw_clean, " "))
        calls: list[str] = []
        if val in ("none", "hidden", "0"):
            return [f"{border_side_methods[prop]}(gpui_kit::px(0.0))"], None
        width_expr = None
        col_expr = None
        for part in raw_parts:
            if part in ("solid", "dashed", "dotted", "none"):
                continue
            if col_expr is None and length_expr(part) is None and (ce := color_expr(part)):
                col_expr = ce
        for part in parts:
            if part in ("solid", "dashed", "dotted", "none"):
                continue
            if width_expr is None and (le := length_expr(part)):
                width_expr = le
            elif col_expr is None and (ce := color_expr(part)):
                col_expr = ce
        if width_expr:
            calls.append(f"{border_side_methods[prop]}({width_expr})")
        if col_expr:
            calls.append(f".border_color({col_expr})")
        if calls:
            return calls, None
        return [], f"unsupported {prop}:{raw_value}"

    # Padding / margin shorthands & logical edges
    edge_map = {
        "padding-top": ".pt",
        "padding-right": ".pr",
        "padding-bottom": ".pb",
        "padding-left": ".pl",
        "padding-block-start": ".pt",
        "padding-block-end": ".pb",
        "padding-inline-start": ".pl",
        "padding-inline-end": ".pr",
        "margin-top": ".mt",
        "margin-right": ".mr",
        "margin-bottom": ".mb",
        "margin-left": ".ml",
        "margin-block-start": ".mt",
        "margin-block-end": ".mb",
        "margin-inline-start": ".ml",
        "margin-inline-end": ".mr",
    }
    if prop in edge_map:
        if val == "auto" and prop.startswith("margin-"):
            return [f"{edge_map[prop]}_auto()"], None
        if (expr := length_expr(val)):
            return [f"{edge_map[prop]}({expr})"], None
        return [], f"unsupported {prop}:{val}"

    logical_shorthand = {
        "padding-inline": (".px", ".pl", ".pr"),
        "padding-block": (".py", ".pt", ".pb"),
        "margin-inline": (".mx", ".ml", ".mr"),
        "margin-block": (".my", ".mt", ".mb"),
    }
    if prop in logical_shorthand:
        both_fn, start_fn, end_fn = logical_shorthand[prop]
        parts = list(split(val, " "))
        if prop.startswith("margin-") and parts == ["auto"]:
            return [f"{both_fn}_auto()"], None
        if prop.startswith("margin-") and len(parts) == 2 and any(p == "auto" for p in parts):
            calls = []
            for fn, p in zip((start_fn, end_fn), parts):
                if p == "auto":
                    calls.append(f"{fn}_auto()")
                elif (e := length_expr(p)):
                    calls.append(f"{fn}({e})")
                else:
                    return [], f"unsupported {prop}:{val}"
            return calls, None
        exprs = [length_expr(p) for p in parts]
        if all(e is not None for e in exprs):
            if len(exprs) == 1:
                return [f"{both_fn}({exprs[0]})"], None
            if len(exprs) == 2:
                return [f"{start_fn}({exprs[0]})", f"{end_fn}({exprs[1]})"], None
        return [], f"unsupported {prop}:{val}"

    if prop in ("padding", "margin"):
        prefix = "p" if prop == "padding" else "m"
        parts = list(split(val, " "))
        if prop == "margin" and any(p == "auto" for p in parts) and 1 <= len(parts) <= 4:
            if parts == ["auto"]:
                return [".m_auto()"], None
            if len(parts) == 2 and parts[1] == "auto" and (y_e := length_expr(parts[0])):
                return [f".my({y_e})", ".mx_auto()"], None
            if len(parts) == 3 and parts[1] == "auto" and (t_e := length_expr(parts[0])) and (b_e := length_expr(parts[2])):
                return [f".mt({t_e})", ".mx_auto()", f".mb({b_e})"], None
        exprs = [length_expr(p) for p in parts]
        if all(e is not None for e in exprs):
            if len(exprs) == 1:
                return [f".{prefix}({exprs[0]})"], None
            if len(exprs) == 2:
                return [f".{prefix}y({exprs[0]})", f".{prefix}x({exprs[1]})"], None
            if len(exprs) == 3:
                return [f".{prefix}t({exprs[0]})", f".{prefix}x({exprs[1]})", f".{prefix}b({exprs[2]})"], None
            if len(exprs) == 4:
                return [
                    f".{prefix}t({exprs[0]})",
                    f".{prefix}r({exprs[1]})",
                    f".{prefix}b({exprs[2]})",
                    f".{prefix}l({exprs[3]})",
                ], None
        return [], f"unsupported {prop}:{val}"

    # Default-valued declarations that have no visual effect and need no GPUI call.
    if prop == "letter-spacing" and val.lower() in ("0", "normal", "0px", "0rem"):
        return [], None
    if prop == "text-transform" and val.lower() == "none":
        return [], None
    if prop in ("transform", "filter", "backdrop-filter", "-webkit-backdrop-filter") and val.lower() == "none":
        return [], None

    return [], f"unsupported {prop}:{raw_value}"


def selector_to_fn_name(selector: str) -> str | None:
    """Convert a simple component selector into a deterministic Rust helper name."""
    s = selector.strip()
    if any(bad in s for bad in (":global(", ":not(", ">", "+", "~", "::", " ")):
        return None
    # Strip attribute quotes cleanly: `[data-state='checked']` -> `_data_state_checked`
    name = identifier(s).lower()
    if not name or name[0].isdigit():
        return None
    return f"apply_{name}"


def load_global_dimension_tokens() -> dict[str, str]:
    """Load `:root` dimension custom properties (spacing, radius, etc.) from globals.css."""
    globals_css = APP / "app/globals.css"
    if not globals_css.is_file():
        return {}
    raw: dict[str, str] = {}
    for context, selector, decls in rules(globals_css.read_text(encoding="utf-8")):
        if not context and ":root" in list(split(selector, ",")):
            for k, v in decls.items():
                if k.startswith("--"):
                    raw[k] = v.strip()
    manifest_ts = APP / "features/theme/variables/ThemeVariableManifest.ts"
    if manifest_ts.is_file():
        manifest_prefixes = (
            "--message-",
            "--system-message-",
            "--chat-",
            "--scroller-spacer-height",
            "--typing-",
        )
        text = manifest_ts.read_text(encoding="utf-8")
        marker = "THEME_DARK_DEFAULT_VARIABLE_VALUES"
        idx = text.find(marker)
        if idx != -1:
            for m in re.finditer(r'"(--[\w-]+)"\s*:\s*"([^"]+)"', text[idx:]):
                k, v = m.group(1), m.group(2).strip()
                if k not in raw and k.startswith(manifest_prefixes):
                    raw[k] = v
    out: dict[str, str] = {
        "--safe-area-inset-inline-start": "0px",
        "--safe-area-inset-inline-end": "0px",
        "--safe-area-inset-top": "0px",
        "--safe-area-inset-bottom": "0px",
    }
    for k, v in raw.items():
        resolved = substitute(v, raw).strip()
        evaluated = eval_length(resolved)
        if evaluated is not None:
            num, unit = evaluated
            if num == 0 and unit is None:
                out[k] = "0"
            elif unit is not None:
                out[k] = f"{format_f32(num)}{unit}"
            else:
                out[k] = format_f32(num)
    return out


def process_module(
    name: str, rel_path: str, global_tokens: dict[str, str]
) -> tuple[dict[str, Decimal], list[str], dict[str, list[str]], list[tuple[str, str, str]]]:
    source = (APP / rel_path).read_text(encoding="utf-8")
    parsed = list(rules(source))
    inherited: dict[str, str] = dict(global_tokens)
    module_grid_areas: dict[str, tuple[int, int, int, int]] = {}
    ambiguous_grid_areas: set[str] = set()
    for context, selector, decls in parsed:
        if not context and INHERITED_SELECTORS.get(name) in list(split(selector, ",")):
            inherited.update(custom_properties(decls))
        if "grid-template-areas" in decls:
            for area, rect in _parse_grid_template_areas(decls["grid-template-areas"]).items():
                if area in ambiguous_grid_areas:
                    continue
                if area in module_grid_areas and module_grid_areas[area] != rect:
                    ambiguous_grid_areas.add(area)
                    del module_grid_areas[area]
                else:
                    module_grid_areas[area] = rect

    constants: dict[str, Decimal] = {}
    unresolved_dims: list[str] = []
    style_fns: dict[str, list[str]] = {}
    compositions: dict[str, list[tuple[str, str]]] = {}
    unsupported: list[tuple[str, str, str]] = []

    for context, selector_list, decls in parsed:
        if context:
            continue
        tokens = {**inherited, **custom_properties(decls)}
        for selector in split(selector_list, ","):
            if not selector:
                continue
            prefix = identifier(selector)
            # 1. Legacy f32 dimension constants
            for prop, raw_value in decls.items():
                if not PROPERTY.fullmatch(prop) and not BORDER.fullmatch(prop):
                    continue
                resolved = substitute(raw_value, tokens)
                extracted = dimensions(prop, resolved)
                if extracted:
                    for dim_prop, value in extracted.items():
                        constants[f"{prefix}_{identifier(dim_prop)}"] = value
                else:
                    unresolved_dims.append(f"{selector} {{ {prop}: {raw_value}; }}")

            # 2. Composable GPUI style functions for clean class/state selectors
            fn_name = selector_to_fn_name(selector)
            if fn_name is None:
                continue
            calls = style_fns.setdefault(fn_name, [])
            for prop, raw_value in decls.items():
                if prop == "composes":
                    compositions.setdefault(fn_name, []).append((selector, raw_value.strip()))
                    continue
                resolved = substitute(raw_value, tokens)
                emitted, reason = translate_declaration(
                    prop,
                    raw_value,
                    resolved,
                    grid_areas=module_grid_areas,
                    ambiguous_grid_areas=ambiguous_grid_areas,
                )
                for call in emitted:
                    if call not in calls:
                        calls.append(call)
                if reason:
                    unsupported.append((selector, prop, reason))

    def expand(fn_name: str, active: tuple[str, ...] = ()) -> list[str]:
        calls: list[str] = []
        for selector, value in compositions.get(fn_name, []):
            names = value.split()
            targets = [selector_to_fn_name(f".{item}") for item in names]
            if not names or any(not re.fullmatch(r"[\w-]+", item) for item in names) or any(
                target not in style_fns or target in (*active, fn_name) for target in targets
            ):
                unsupported.append((selector, "composes", f"unsupported composes:{value}"))
                continue
            for target in targets:
                calls.extend(expand(target, (*active, fn_name)))  # type: ignore[arg-type]
        calls.extend(style_fns[fn_name])
        return calls

    # Preserve CSS line-height inheritance: do not force `.line_height(relative(1.5))`
    # onto rules that only set `font-size`, because that would overwrite an explicit
    # parent `line-height` in GPUI. Root `html { line-height: 1.5 }` is inherited from
    # the app root container instead.
    style_fns = {name: expand(name) for name in style_fns}
    # Drop empty style functions
    style_fns = {k: v for k, v in style_fns.items() if v}
    return constants, unresolved_dims, style_fns, unsupported


def generate() -> tuple[str, dict[str, list[tuple[str, str, str]]]]:
    lines = [
        "// @generated by tools/client/codegen_css.py. Do not edit.",
        "// Absolute dimension constants use CSS pixels at the default 16px root font size.",
        "// `apply_*` functions map CSS rules to zoom-aware GPUI Styled builders + Theme colors.",
        "#![allow(dead_code, unused_variables)]",
        "",
        "use gpui_kit::Styled;",
        "use crate::Theme;",
        "",
        "#[inline]",
        "pub(crate) fn palette_rgba(",
        "    theme: &Theme,",
        "    dark: u32,",
        "    light: u32,",
        "    coal: u32,",
        "    dark_legacy: u32,",
        ") -> gpui_kit::Hsla {",
        "    if theme.background == crate::rgba_u32(crate::generated_tokens::light::BACKGROUND_PRIMARY_RGBA) {",
        "        crate::rgba_u32(light)",
        "    } else if theme.background == crate::rgba_u32(crate::generated_tokens::coal::BACKGROUND_PRIMARY_RGBA) {",
        "        crate::rgba_u32(coal)",
        "    } else if theme.background == crate::rgba_u32(crate::generated_tokens::dark_legacy::BACKGROUND_PRIMARY_RGBA) {",
        "        crate::rgba_u32(dark_legacy)",
        "    } else {",
        "        crate::rgba_u32(dark)",
        "    }",
        "}",
        "",
    ]
    all_unsupported: dict[str, list[tuple[str, str, str]]] = {}
    global_tokens = load_global_dimension_tokens()

    for name, rel_path in MODULES.items():
        constants, unresolved_dims, style_fns, unsupported = process_module(name, rel_path, global_tokens)
        all_unsupported[name] = unsupported
        lines.append(f"// {rel_path}")
        lines.append(f"pub mod {name} {{")
        lines.append("    use super::{Styled, Theme};")
        lines.append("")
        for const_name, value in sorted(constants.items()):
            lines.append(f"    pub const {const_name}: f32 = {format_f32(value)};")
        if style_fns:
            lines.append("")
        for fn_name, calls in sorted(style_fns.items()):
            lines.append(f"    pub fn {fn_name}<E: Styled>(el: E, theme: &Theme) -> E {{")
            lines.append("        el")
            for call in calls:
                lines.append(f"            {call}")
            lines.append("    }")
            lines.append("")
        for note in sorted(set(unresolved_dims)):
            lines.append(f"    // Unresolved dim: {note}")
        if unsupported:
            lines.append(f"    // Unsupported GPUI style declarations ({len(unsupported)}):")
            for sel, prop, reason in sorted(set(unsupported)):
                lines.append(f"    //   {sel} -> {reason}")
        lines.append("}")
        lines.append("")

    return "\n".join(lines), all_unsupported


def main(argv: list[str] | None = None) -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Exit non-zero if css_generated.rs is out of date")
    parser.add_argument("--report-unsupported", action="store_true", help="Print unsupported CSS declarations")
    parser.add_argument("--report-unsupported-summary", action="store_true", help="Count unsupported declarations by property")
    args = parser.parse_args(argv)

    rendered, unsupported = generate()
    if args.report_unsupported or args.report_unsupported_summary:
        total = sum(len(v) for v in unsupported.values())
        print(f"Unsupported GPUI declarations across {len(MODULES)} managed CSS modules: {total}")
        if args.report_unsupported_summary:
            counts = Counter(prop for items in unsupported.values() for _, prop, _ in items)
            for prop, count in sorted(counts.items(), key=lambda item: (-item[1], item[0])):
                print(f"  {prop}: {count}")
            return 0
        for mod, items in unsupported.items():
            print(f"  [{mod}] ({len(items)})")
            for sel, _prop, reason in sorted(set(items))[:15]:
                print(f"    {sel}: {reason}")
        return 0

    if args.check:
        if not OUTPUT.is_file() or OUTPUT.read_text(encoding="utf-8") != rendered:
            print(f"{OUTPUT.relative_to(REPO).as_posix()} is out of date. Run: python -I tools/client/codegen_css.py", file=sys.stderr)
            return 1
        print(f"css ok: {OUTPUT.relative_to(REPO).as_posix()}")
        return 0

    OUTPUT.write_text(rendered, encoding="utf-8", newline="\n")
    fn_count = rendered.count("    pub fn apply_")
    print(f"wrote {OUTPUT.relative_to(REPO).as_posix()} ({len(MODULES)} modules, {fn_count} style functions)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
