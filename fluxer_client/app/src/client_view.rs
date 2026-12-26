//! Main layout after login: owns the shared view state (selection,
//! snapshots, scroller, composer) and the actions; the pieces are rendered
//! by `crate::ui`.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use fluxer_client_core::rest::{DiscoveryGuild, DiscoveryGuildQuery};
use fluxer_client_core::state::{MessageState, PartialEmoji, Snowflake, Status, Unread};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputContent, InputEvent, InputState, TextareaState};
use gpui_kit::component::message_scroller::MessageScrollerState;
use gpui_kit::{
    AnyElement, AnyWindowHandle, Context, Entity, EntityInputHandler as _, EventEmitter, ExternalPaths, FocusHandle,
    Focusable as _, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, RenderImage, ScrollHandle,
    SharedString, Subscription, Task, UniformListScrollHandle, Window, div, prelude::*, px, rgb,
};
use tokio::sync::mpsc;

use crate::parity_probe::FlxExt as _;
use crate::ack::AckScheduler;
use crate::backend::{Backend, ErrorModalKind, GatewayStatus, TypingSender, UiEvent};
use crate::frecency::FrecencyStore;
use crate::nav;
use crate::notify::Notifier;
use crate::prefs::{
    EMOJI_PICKER_HEIGHT_DEFAULT, EMOJI_PICKER_HEIGHT_MIN, EMOJI_PICKER_WIDTH_DEFAULT,
    EMOJI_PICKER_WIDTH_MIN, PrefsStore, SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX,
    SIDEBAR_WIDTH_MIN, VOICE_CALL_HEIGHT_DEFAULT, VOICE_CALL_HEIGHT_MAX, VOICE_CALL_HEIGHT_MIN,
    snap_emoji_picker_width,
};
use crate::shortcuts;
use crate::theme::{self, Theme, ThemeKind};
use crate::ui;
use crate::ui::attachments::AttachmentTray;
use crate::ui::autocomplete::Autocomplete;
use crate::ui::composer::{
    ComposerController, ComposerKeys, ComposerMode, EditTarget, EscapeOutcome, Submit, TypingSignal,
    last_own_message,
};
use crate::ui::composer_text;
use crate::ui::friends::{self, FriendRow, FriendsTab};
use crate::ui::l10n;
use crate::ui::overlay::Overlay;
use crate::ui::member_list::{self, MemberListSubscriptions, MemberPanel};
use crate::ui::message_actions::{self, ActionTarget, MessageAction};
use crate::ui::reply::ReplyingTo;
use crate::view_model::{
    ChannelIcon, ChannelItem, GuildItem, MessageRow, Place, UserSummary, channel_items_with_active, channel_name,
    current_user,
    dm_unread, guild_items_with_media, opens_message_pane,
};

/// Gateway connection as shown by the user panel's status dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Online,
    Offline,
}

/// Which inline voice popout (`VoiceControlBar.tsx` / `VoiceConnectionStatusInner.tsx`) is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VoicePopoutKind {
    Input,
    Output,
    Camera,
    Stream,
    Details,
    StageDetails,
}

/// Which left Guild Rail item is currently hovered (`GuildListIndicator.ts` / `GuildsLayout.module.css`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RailHoverTarget {
    Home,
    Favorites,
    Guild(Snowflake),
    Discover,
    Join,
}

/// Which channel header right-section icon button is currently hovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HeaderHoverTarget {
    Mute,
    VoiceCall,
    VideoCall,
    Threads,
    Pins,
    Favorite,
    Members,
    Inbox,
    Update,
}

/// Which bottom-left user-area control button is currently hovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UserControlHoverTarget {
    Mute,
    Deafen,
    Settings,
}

/// Drag edge for resizable popouts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResizeEdge {
    Top,
    Left,
    TopLeft,
    Bottom,
    BottomLeft,
}

/// Active interactive in-app layout resize operation.
#[derive(Debug, Clone, Copy)]
pub(crate) enum ActiveResize {
    Sidebar { start_x: f32, start_width: f32 },
    VoiceCallHeight { start_y: f32, start_height: f32 },
    VoiceFocusMembersHeight { start_y: f32, start_height: f32 },
    EmojiPicker { edge: ResizeEdge, start_x: f32, start_y: f32, start_w: f32, start_h: f32 },
    PinsPopout { edge: ResizeEdge, start_x: f32, start_y: f32, start_w: f32, start_h: f32 },
    InboxPopout { edge: ResizeEdge, start_x: f32, start_y: f32, start_w: f32, start_h: f32 },
    PipDrag { start_x: f32, start_y: f32, origin_x: f32, origin_y: f32 },
    PipResize { start_x: f32, start_w: f32, grows_right: bool },
}

/// Emitted to the window root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientEvent {
    /// The user logged out; the session is closed and REST logout was sent.
    LoggedOut,
    /// Switch to another saved account by storage key (preserves current token).
    SwitchAccount(String),
    /// Open login view to add another account (preserves current saved accounts).
    AddAccount,
    /// Remove a saved inactive account from local storage.
    RemoveAccount(String),
}

pub struct ClientView {
    pub(crate) backend: Backend,
    pub(crate) place: Place,
    pub(crate) selected_channel: Option<Snowflake>,
    pub(crate) guilds: Vec<GuildItem>,
    pub(crate) home_unread: Unread,
    pub(crate) channels: Vec<ChannelItem>,
    pub(crate) channel_title: SharedString,
    /// Trimmed non-empty topic of the selected channel, if any.
    pub(crate) channel_topic: Option<SharedString>,
    /// Glyph of the selected channel (`#`, `@`...), for the window title.
    pub(crate) channel_glyph: &'static str,
    /// Current user holds guild-level `MANAGE_CHANNELS` in the active guild.
    pub(crate) can_manage_guild_channels: bool,
    /// Current user holds guild-level `BAN_MEMBERS` in the active guild.
    pub(crate) can_ban_members: bool,
    /// Current user holds channel-level `MANAGE_CHANNELS` on `selected_channel`.
    pub(crate) can_manage_selected_channel: bool,
    /// Last title given to the OS window.
    pub(crate) window_title: String,
    acks: AckScheduler,
    _ack_timer: Option<Task<()>>,
    /// Timestamp of last user keyboard/mouse/local-voice activity for AFK voice auto-move.
    pub(crate) last_input_at: std::time::Instant,
    /// Periodic 10-second timer checking guild AFK channel auto-move while connected to guild voice.
    _afk_timer: Option<Task<()>>,
    /// Entrance effects waiting for the sender's join chime (`waitForVoiceJoinChimeSequence`).
    entrance_gate: crate::notify::entrance::ChimeGate,
    /// Ticks while an entrance effect waits or its speaking ring is on.
    _entrance_tick: Option<Task<()>>,
    /// Success toast (official `ToastCommands.createToast`), cleared by `_toast_timer`.
    pub(crate) toast: Option<SharedString>,
    /// Failure toast (warning icon) and an optional "Show in folder" action for a saved download.
    pub(crate) toast_error: bool,
    pub(crate) toast_epoch: u64,
    pub(crate) session_error_scope: Option<(Option<Snowflake>, u64, Vec<(Snowflake, u64)>, SharedString)>,
    pub(crate) session_toast_scope: Option<(Option<Snowflake>, u64, Vec<(Snowflake, u64)>, u64)>,
    pub(crate) toast_reveal: Option<std::path::PathBuf>,
    /// The toast offers "View backup codes" (`pending_backup_codes` was filled after Settings closed).
    pub(crate) toast_codes: bool,
    /// Backup codes a finished enable/regenerate returned while its dialog was gone; shown once.
    /// Dropped after `PENDING_BACKUP_CODES_TTL`, on log out and on account switch.
    pub(crate) pending_backup_codes: Option<ui::settings::PendingBackupCodes>,
    pub(crate) _pending_codes_timer: Option<Task<()>>,
    _toast_timer: Option<Task<()>>,
    /// Session-tracked favorite memes saved from media viewer / context menu (`POST .../memes`).
    pub(crate) favorite_memes: Vec<ui::media_viewer::SavedFavoriteMeme>,
    /// GIF favorite URLs with an in-flight star/remove request mapped to the saved-meme id
    /// when a saved-media delete is pending (prevents duplicate saves and cross-clearing).
    pub(crate) gif_favorite_pending: BTreeMap<String, Option<String>>,
    /// Tracks the last `ClientState::ready_generation()` seen on `GatewayStatus::Ready`
    /// so `RESUMED` does not clear in-flight `gif_favorite_pending` entries.
    pub(crate) last_ready_generation: u64,
    /// Sound ids (`"message"`, `"mute"`, ...) that currently have a local custom audio file.
    pub(crate) custom_sounds: std::collections::HashSet<String>,
    /// Active desktop Voice Message composer modal (recording / review).
    pub(crate) voice_message_modal: Option<voice_message::VoiceMessageModal>,
    _voice_record_timer: Option<Task<()>>,
    /// Debounced write of the composer draft to `prefs.json` (400 ms, like the web client).
    _draft_flush: Option<Task<()>>,
    /// Received voice message playback engine.
    pub(crate) voice_message_player: voice_message::VoiceMessagePlayer,
    /// Video attachment playback (inline card + media viewer, one active video).
    pub(crate) video_playback: video_playback::VideoPlayback,
    /// Active incoming DM / group DM call banner (`CALL_CREATE`/`CALL_UPDATE`).
    pub(crate) active_incoming_call: Option<ui::incoming_call::IncomingCallBanner>,
    /// DM / group DM channels whose current call was locally ignored or rejected.
    pub(crate) ignored_incoming_calls: std::collections::BTreeSet<Snowflake>,
    /// Recipients this client has rung for active DM / group DM calls (stopped on leave).
    pub(crate) outgoing_ring_targets: std::collections::BTreeMap<Snowflake, Vec<Snowflake>>,
    /// Sidebar LIVE participant hover card (`ui::stream_hover`).
    pub(crate) stream_hover: ui::stream_hover::StreamHover,
    /// Reaction pill hover tooltip (`ui::reaction_tooltip`).
    pub(crate) reaction_hover: ui::reaction_tooltip::ReactionHover,
    /// First gateway connection attempt (drives the 3 s boot-stall connection banner).
    pub(crate) boot_started: std::time::Instant,
    /// A gateway READY was seen, so later drops read as "Connection lost".
    pub(crate) gateway_ever_ready: bool,
    _boot_notice_timer: Option<Task<()>>,
    /// Rows shown by the scroller; shared with its row renderer.
    pub(crate) rows: Rc<RefCell<Vec<MessageRow>>>,
    /// Contiguous ranges in [`Self::rows`] rendered as `channel.message-group.group`
    /// items by [`Self::scroller`].
    pub(crate) row_groups: Rc<RefCell<Vec<std::ops::Range<usize>>>>,
    has_more_before: bool,
    /// Newer messages were trimmed from the window (pages back towards the
    /// newest load when the list reaches its bottom).
    pub(crate) has_more_after: bool,
    /// `ClientState::unread_anchor` of the selected channel when it was
    /// opened; places the "NEW" divider until another channel is opened.
    pub(crate) unread_anchor: Option<Snowflake>,
    /// Derived count of unread messages in the selected channel (computed in `ack_updates.rs`).
    pub(crate) unread_count: usize,
    pub(crate) loading_history: bool,
    /// Last message-history load error for the selected channel (drives the retry bar).
    pub(crate) history_load_error: Option<SharedString>,
    pub(crate) can_send: bool,
    /// Per-channel slowmode cooldown expiry (when the user cannot send again yet).
    pub(crate) slowmode_until: BTreeMap<Snowflake, std::time::Instant>,
    _slowmode_timer: Option<Task<()>>,
    /// Pending mass-mention (`@everyone`/`@here`) confirmation target before sending.
    pub(crate) pending_mass_mention: Option<String>,
    pub(crate) guild_unavailable: bool,
    pub(crate) gateway_status: GatewayStatus,
    pub(crate) status: SharedString,
    pub(crate) connection: Connection,
    /// The logged-in user (user panel); `None` before READY.
    pub(crate) user: Option<UserSummary>,
    pub(crate) error: Option<SharedString>,
    pub(crate) scroller: Entity<MessageScrollerState>,
    pub(crate) composer: Entity<TextareaState>,
    /// Normal / replying / editing, driven by the composer's keys.
    pub(crate) composer_mode: ComposerController,
    /// Paces the typing signal of the composer.
    typing: TypingSender,
    /// "X is typing…" for the selected channel.
    pub(crate) typing_text: Option<SharedString>,
    /// Drops expired typers and redraws; armed by `refresh`.
    _typing_timer: Option<Task<()>>,
    /// Message whose quick reactions are open (the action bar's React).
    pub(crate) reaction_picker: Option<Snowflake>,
    /// Message row under the pointer: only it shows the action bar.
    pub(crate) hovered_message: Option<Snowflake>,
    pub(crate) shift_held: bool,
    /// Message row selected by keyboard message navigation/actions.
    pub(crate) keyboard_message: Option<Snowflake>,
    /// True while keyboard message-list focus mode (Up/Down) is active.
    pub(crate) keyboard_nav_active: bool,
    /// For composer updates outside a window callback.
    pub(crate) window_handle: AnyWindowHandle,
    /// Own status (user panel dot); `user_settings.status`.
    pub(crate) own_status: Status,
    /// Member list panel toggle (header button); the panel shows only when
    /// `member_target` is set too.
    pub(crate) member_list_open: bool,
    /// (guild, channel) whose member list the panel shows: the selected
    /// channel when it is a guild channel; `None` for DMs.
    pub(crate) member_target: Option<(Snowflake, Snowflake)>,
    /// Member list snapshot; shared with the list's row renderer.
    pub(crate) member_panel: Rc<RefCell<MemberPanel>>,
    /// Last visible member rows (first, last) reported by the list.
    pub(crate) member_visible: Rc<Cell<Option<(usize, usize)>>>,
    pub(crate) member_scroll: UniformListScrollHandle,
    /// Member list LAZY_REQUEST bookkeeping (tests swap the sink).
    pub(crate) member_subscriptions: MemberListSubscriptions,
    /// The modal / popover slot (quick switcher, emoji picker, profile, settings).
    pub(crate) overlay: Overlay,
    /// Modal that stays underneath a profile popout opened from it (server settings Members list); restored
    /// when the profile is dismissed with Escape or an outside click.
    pub(crate) overlay_parent: Option<Overlay>,
    /// Custom status edit parked while the emoji picker is open (`ui::custom_status_modal`).
    pub(crate) custom_status_draft: Option<crate::ui::custom_status_modal::CustomStatusDraft>,
    /// Fetched user profiles keyed by `(user_id, guild_id)`.
    pub(crate) profile_cache: crate::ui::profile_popout::ProfileCache,
    /// In-flight profile fetches to coalesce duplicate opens.
    pub(crate) profile_in_flight: BTreeSet<(Snowflake, Option<Snowflake>)>,
    /// Device-local settings persisted next to the session store.
    pub(crate) prefs: PrefsStore,
    /// Opened channels, most recent first (quick switcher "Previous").
    pub(crate) recent_visits: Vec<Snowflake>,
    /// Last opened channel per place (`None` = Home), reopened when the
    /// place is selected again.
    last_channel: BTreeMap<Option<Snowflake>, Snowflake>,
    /// Unsent composer text and tokens per channel (`MAX_DRAFTS` cap).
    pub(crate) drafts: BTreeMap<Snowflake, InputContent>,
    /// Latest deferred composer value not yet applied to `composer`.
    pending_composer: Option<InputContent>,
    /// Monotonic token so older `set_composer_later` defers do not clobber newer switches.
    composer_seq: Rc<Cell<u64>>,
    /// Back/forward navigation stack across visited channels.
    pub(crate) nav_history: nav::NavHistory,
    /// Suppresses pushing a duplicate entry while stepping through history.
    navigating_history: bool,
    /// Most recently visited guild, used by Ctrl+Alt+Right (`ToggleLastGuild`).
    pub(crate) last_guild: Option<Snowflake>,
    /// Active tab in the home Friends surface.
    pub(crate) friends_tab: FriendsTab,
    /// Filtered & sorted rows currently displayed in Friends.
    pub(crate) friend_rows: Vec<FriendRow>,
    /// Count of incoming friend requests (shown on Home / Pending badges).
    pub(crate) pending_incoming: u32,
    /// Username/tag input inside the "Add friend" tab.
    pub(crate) add_friend_input: Entity<InputState>,
    /// Live search filter input for Home Friends tabs.
    pub(crate) friends_search_input: Entity<InputState>,
    /// Result banner for the most recent "Add friend" request.
    pub(crate) friends_status: Option<Result<String, String>>,
    /// Newly joined guild awaiting its `GUILD_CREATE` gateway snapshot.
    pub(crate) pending_joined_guild: Option<Snowflake>,
    /// Newly joined group DM channel awaiting its `CHANNEL_CREATE` gateway event.
    pub(crate) pending_joined_channel: Option<Snowflake>,
    /// Invite code for the active in-flight accept request.
    pub(crate) pending_accept_code: Option<String>,
    /// The composer's @ / # / : popup.
    pub(crate) autocomplete: Option<Autocomplete>,
    pub(crate) autocomplete_scroll: ScrollHandle,
    /// Scroll handle for the guild/DM channel list sidebar (floating unread indicators).
    pub(crate) channel_list_scroll: ScrollHandle,
    /// Emoji usage for autocomplete ranking.
    pub(crate) frecency: FrecencyStore,
    /// Toasts and sounds for incoming messages (tests swap the seams).
    pub(crate) notifier: Notifier,
    /// Whether the OS window is active (notification decision, title).
    pub(crate) window_active: bool,
    /// When the window last lost focus (for idle/sleep foreground reconnect probe).
    pub(crate) last_deactivated_at: Option<std::time::Instant>,
    /// Parity-probe bookkeeping (forced focus, gateway/notification records).
    pub(crate) probe: probe_app::ProbeLog,
    /// Unread mentions over all guilds and DMs ("(N) " title prefix).
    pub(crate) mention_total: u32,
    /// Files queued for the next message, per channel.
    pub(crate) attachments: AttachmentTray,
    /// Upload progress (percent) of pending messages with files, by nonce.
    pub(crate) uploads: BTreeMap<Snowflake, u8>,
    /// Files of uploads in flight, by nonce; back to the tray on failure.
    pub(crate) sent_files: BTreeMap<Snowflake, (Snowflake, Vec<ui::attachments::PendingAttachment>)>,
    /// Right-hand message search drawer (Ctrl+F).
    pub(crate) search: Option<ui::search_panel::SearchPanelState>,
    /// Right-hand split thread panel (`ThreadSidePanel.tsx`).
    pub(crate) thread_panel: Option<ui::thread_panel::ThreadPanelState>,
    /// Monotonic counter shared across open/close of the search panel so stale
    /// responses from an earlier panel never apply to a reopened panel.
    pub(crate) search_seq: u64,
    /// Historical jump waiting for its `?around=` page.
    pub(crate) pending_jump: Option<(Snowflake, unread::JumpTarget)>,
    /// Currently highlighted message `(channel_id, message_id)` after jumping.
    pub(crate) highlighted_message: Option<(Snowflake, Snowflake)>,
    /// Ignores transient pre-layout scroller observer ticks right after a programmatic jump.
    pub(crate) suppress_jump_scroll: bool,
    /// Group DM right-hand panel toggle (independent of guild `member_list_open`).
    pub(crate) group_dm_panel_open: bool,
    /// Sequence counter for `CreateGroupDm` responses.
    create_group_dm_seq: u64,
    /// Sequence counter for guild channel create/edit/delete responses.
    channel_mgmt_seq: u64,
    pub(crate) access_pending: Option<u64>,
    /// Sequence counter for guild member moderation / ban list responses.
    moderation_seq: u64,
    /// Sequence counter for message forward requests.
    forward_seq: u64,
    /// Sequence counter for thread creation from a message.
    thread_seq: u64,
    /// Sequence counter for guild invite creation requests.
    invite_seq: u64,
    /// Sequence counter for bulk-delete-my-messages requests.
    guild_delete_seq: u64,
    /// Sequence counter for purging personal notes messages.
    purge_notes_seq: u64,
    /// Explore communities directory state and inputs.
    pub(crate) explore: ui::explore::ExploreState,
    /// Text-to-speech playback state for "Speak message".
    pub(crate) tts: crate::tts::TtsPlayer,
    /// Channel explicitly marked unread by the user; suppresses auto-ack until cleared.
    pub(crate) manual_unread_channel: Option<Snowflake>,
    /// Snapshot of the open Group DM channel (members, owner, addable friends).
    pub(crate) group_dm: Option<ui::group_dm::GroupDmSnapshot>,
    /// Persistent inline Group DM rename input (reused across frames).
    pub(crate) group_dm_rename: Entity<InputState>,
    /// Whether the inline "Add friends" picker is open in the Group DM panel.
    pub(crate) group_dm_adding: bool,
    /// `(channel_id, custom_name)` last synced into `group_dm_rename`.
    group_dm_rename_synced: Option<(Snowflake, Option<String>)>,
    /// True when backed by a persistent `SessionStore` (false under `--token-env`).
    pub(crate) accounts_enabled: bool,
    /// Token-free list of saved accounts for switching/removing in the UI.
    pub(crate) saved_accounts: Vec<crate::accounts::SavedAccountItem>,
    /// UI-safe snapshot of the active voice session and channel voice members.
    pub(crate) voice: crate::backend::voice::VoiceSnapshot,
    /// When the local user last joined a voice channel (silences the initial roster's join sounds).
    pub(crate) voice_joined_at: Option<std::time::Instant>,
    /// The app badge last pushed to the taskbar and tray (measurement probe).
    pub(crate) applied_badge: i32,
    /// When true and voice is active, the central pane renders `ui::voice_stage`.
    pub(crate) voice_stage_open: bool,
    /// Voice channel selected in the sidebar but not joined (shows the join screen).
    pub(crate) voice_join_preview: Option<Snowflake>,
    /// When true, `ui::voice_stage` fills the central pane; when false, renders top call stage + bottom text chat split view.
    pub(crate) voice_stage_expanded: bool,
    pub(crate) voice_context_menu: Option<ui::voice_panel::VoiceContextMenu>,
    pub(crate) sidebar_context_menu: Option<ui::sidebar_menus::SidebarContextMenu>,
    pub(crate) channel_drag: ui::channel_list::ChannelDragState,
    pub(crate) voice_show_call_avatars: bool,
    pub(crate) voice_focus_participants_expanded: bool,
    pub(crate) voice_focus_members_visible: bool,
    pub(crate) voice_focus_members_height: Option<f32>,
    /// Focus target is the user's own screen share (`VoiceCallLayout` pin on the local tile).
    pub(crate) voice_focus_local_screen: bool,
    /// A stream is watched but the call shows the participant grid instead of the focused stream.
    pub(crate) voice_stream_grid: bool,
    /// The call stage fills the whole window (`useVoiceCallAppFullscreen`): OS fullscreen, sidebars hidden.
    pub(crate) voice_call_fullscreen: bool,
    /// Last pointer activity over the call stage; the HUD fades after `VOICE_HUD_IDLE`.
    pub(crate) voice_hud_active_at: Option<std::time::Instant>,
    /// Call HUD fade state: (visible target, time of the last flip, opacity at that flip); see `voice_hud_opacity`.
    pub(crate) voice_hud_fade: std::cell::Cell<(bool, Option<std::time::Instant>, f32)>,
    pub(crate) voice_hud_fade_running: std::cell::Cell<bool>,
    /// Keyboard focus of the call stage tiles: Enter / Space activate `voice_tile_target`.
    pub(crate) voice_tile_focus: FocusHandle,
    /// Owner of the watched stream, kept to label a stream that ends while watched.
    pub(crate) watched_video_owner: Option<Snowflake>,
    /// A watched stream ended on the sender's side ("Stream ended" on the sender's tile).
    pub(crate) stream_ended: Option<(Snowflake, std::time::Instant)>,
    _stream_ended_task: Option<Task<()>>,
    pub(crate) voice_tile_target: Option<crate::ui::voice_stage::StageTile>,
    _voice_hud_task: Option<Task<()>>,
    /// Deferred watch-and-focus after double-clicking a sidebar stream row or hover card while disconnected.
    pub(crate) pending_watch_stream: Option<(Snowflake, Snowflake)>,
    /// Own screen-share preview visibility ("Show my screen share", `VoiceParticipantStreamMenuBuilder.tsx`).
    pub(crate) voice_show_my_screen_share: bool,
    /// Hide own camera preview ("Camera hidden" + Show camera button).
    pub(crate) voice_hide_my_camera: bool,
    /// Remote users whose video tracks are locally disabled ("Disable video locally").
    pub(crate) voice_locally_disabled_videos: std::collections::BTreeSet<Snowflake>,
    /// Show participants without active video in the call stage grid ("Show non-video participants").
    pub(crate) voice_show_non_video_participants: bool,
    /// Last stream watch failure (`(track_sid, message)`) shown as "Watching failed :(".
    pub(crate) voice_watch_error: Option<(String, String)>,
    /// Latest rendered frames for additional watched video tracks (multi-stream + auto-played cameras).
    pub(crate) extra_video_frames: std::collections::BTreeMap<String, (u32, u32, Arc<RenderImage>)>,
    /// Floating stream PiP: live geometry while dragging/resizing (`ui::pip_overlay`).
    pub(crate) pip: crate::ui::pip_overlay::PipState,
    pub(crate) voice_show_connection_id: bool,
    pub(crate) voice_details_advanced_open: bool,
    pub(crate) voice_screen_share_pip_enabled: bool,
    /// When true, the dedicated bottom-left `UserAreaPopout` menu (`UserArea.tsx`) is open above the user row.
    pub(crate) user_area_popout_open: bool,
    /// Expression picker tab closed on the current `MouseDown` outside click so repeat clicks toggle instead of reopening.
    pub(crate) dismissed_expression_tab: Option<(crate::ui::emoji_picker::sections::PickerTarget, crate::ui::emoji_picker::ExpressionTab)>,
    /// Header/composer popout key closed on the current `MouseDown` outside click so repeat clicks toggle cleanly.
    pub(crate) dismissed_channel_popout: Option<&'static str>,
    pub(crate) pins_seq: u64,
    /// Hovered `UserAreaPopout` submenu (status / expiry / accounts).
    pub(crate) user_area_submenu: Option<crate::ui::user_panel::UserAreaSubmenu>,
    /// When true, the Guild Header dropdown menu (`GuildHeaderPopout.tsx`) is open below the guild header.
    pub(crate) guild_header_popout_open: bool,
    /// Session download history and active transfers (`NativeDownloads`).
    pub(crate) downloads: crate::downloads::DownloadStore,
    /// When true, the floating Downloads popout panel is open below the titlebar trigger.
    pub(crate) downloads_panel_open: bool,
    /// Currently hovered item in the left Guild Rail (`GuildListIndicator.ts`).
    pub(crate) hovered_rail_item: Option<RailHoverTarget>,
    /// Currently hovered icon button in the channel header.
    pub(crate) hovered_header_item: Option<HeaderHoverTarget>,
    /// Currently hovered control button in the bottom-left user area.
    pub(crate) hovered_user_control: Option<UserControlHoverTarget>,
    /// True when the `Favorites` virtual rail button (`FavoritesGuildButton`) is selected.
    pub(crate) favorites_selected: bool,
    /// Categories collapsed in this session (`None` = as stored in the synced favorites).
    pub(crate) favorites_collapsed: Option<std::collections::HashSet<String>>,
    /// Last channel opened from the Favorites list (restored when the rail button is clicked again).
    pub(crate) favorites_last: Option<Snowflake>,
    /// True while the user is running the interactive Microphone Test monitor in Settings -> Voice & Video.
    pub(crate) mic_test_active: bool,
    /// Input capture feeding the mic test meter while the test runs (`mic_meter.rs`).
    pub(crate) mic_meter: Option<crate::mic_meter::MicMeter>,
    pub(crate) _mic_meter_task: Option<Task<()>>,
    /// Active inline voice settings/details popout (`VoiceControlBar.tsx` / `VoiceConnectionStatusInner.tsx`).
    pub(crate) voice_popout: Option<VoicePopoutKind>,
    /// Open call pop-out window (`ui/call_popout.rs`).
    pub(crate) call_popout: Option<crate::ui::call_popout::CallPopoutHandle>,
    /// Open per-tile pop-out windows (`ui/call_popout.rs`, `ui/stream_popout.rs`).
    pub(crate) tile_popouts: Vec<crate::ui::call_popout::TilePopoutHandle>,
    /// Enumerated OS audio input/output devices for the settings modal.
    pub(crate) audio_devices: crate::audio_devices::AudioDeviceLists,
    /// Server-side entrance sound library and scope overrides.
    pub(crate) entrance_sound_library: fluxer_client_core::rest::EntranceSoundLibrary,
    /// Selected scope tab in Settings -> Voice & Video -> Entrance sound.
    pub(crate) entrance_sound_scope_tab: fluxer_client_core::rest::EntranceSoundScope,
    /// Upload trimmer, rename and busy state of the entrance sound library card.
    pub(crate) entrance_sound_ui: crate::ui::entrance_sound::EntranceSoundUi,
    /// Background task monitoring audio device hotplug and Windows notification availability.
    pub(crate) _desktop_monitor: Task<()>,
    /// Track SID currently synced into `watched_video_frame`.
    pub(crate) watched_video_track_sid: Option<String>,
    /// Generation sequence of the last decoded frame converted for display.
    pub(crate) watched_video_frame_seq: u64,
    pub(crate) local_screen_preview: Option<(u64, std::sync::Arc<gpui_kit::RenderImage>)>,
    pub(crate) local_camera_preview: Option<(u64, std::sync::Arc<gpui_kit::RenderImage>)>,
    pub(crate) standalone_camera_preview: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    /// Latest decoded remote video frame `(width, height, RenderImage)`.
    pub(crate) watched_video_frame: Option<(u32, u32, Arc<RenderImage>)>,
    /// Replaced remote video textures drained with `cx.drop_image` on the next render pass.
    pub(crate) pending_drop_video_images: Vec<Arc<RenderImage>>,
    /// Recent frame arrival timestamps (2s sliding window) for live FPS calculation.
    pub(crate) watched_video_frame_times: std::collections::VecDeque<std::time::Instant>,
    /// Computed live FPS of the currently watched remote video stream.
    pub(crate) watched_video_fps: u32,
    /// Deep link deferred until READY completes (`self.user.is_some()`) and target arrives.
    pub(crate) pending_deep_link: Option<(crate::deep_links::DeepLink, std::time::Instant)>,
    /// Latest update check state for Settings -> About & Updates.
    pub(crate) update_status: crate::updater::UpdateStatus,
    pub(crate) _update_task: Option<Task<()>>,
    pub(crate) _auto_update_task: Option<Task<()>>,
    pub(crate) _streamer_detect_task: Option<Task<()>>,
    /// Persisted interactive layout sizes and active resize drag state.
    pub(crate) sidebar_width: f32,
    pub(crate) voice_call_height: f32,
    /// Saved `voice_call_height` stashed by the `voice-split` scene deep link so measurement drags do not clobber it.
    pub(crate) voice_split_saved_height: Option<u16>,
    pub(crate) emoji_picker_width: f32,
    pub(crate) emoji_picker_height: f32,
    pub(crate) pins_popout_width: f32,
    pub(crate) pins_popout_height: f32,
    pub(crate) inbox_popout_width: f32,
    pub(crate) inbox_popout_height: f32,
    pub(crate) active_resize: Option<ActiveResize>,
    pub(crate) sidebar_resize_hovered: bool,
    pub(crate) voice_resize_hovered: bool,
    pub(crate) sidebar_resize_focus: FocusHandle,
    pub(crate) voice_resize_focus: FocusHandle,
    pub(crate) emoji_resize_focus: FocusHandle,
    /// Keeps the layout's key context reachable when nothing inside has focus.
    focus: FocusHandle,
    /// Push-to-talk key state while the app window has focus (the gate lives in the voice backend).
    pub(crate) ptt_held: bool,
    pub(crate) ptm_held: bool,
    ptm_local_key: Option<String>,
    /// Priority-speaker VAD hold (`voice_priority_vad`): true while its key is down.
    pub(crate) priority_vad_held: bool,
    priority_vad_local_key: Option<String>,
    /// DM video call started from the header button: the camera starts once the call connects.
    pub(crate) pending_dm_video_call: Option<Snowflake>,
    /// Camera notice of a DM video call, shown as a toast by `flush_dm_video_notice`.
    pub(crate) dm_video_notice: Option<String>,
    ptt_release_generation: u64,
    _ptt_release_task: Option<Task<()>>,
    _global_ptt_task: Option<Task<()>>,
    /// Captured external URLs opened via `launch_external_url` in headless tests.
    #[cfg(test)]
    pub(crate) opened_urls: Vec<String>,
    _subscriptions: Vec<Subscription>,
    _events: Task<()>,
}

impl ClientView {
    pub fn new(
        backend: Backend,
        mut events: mpsc::UnboundedReceiver<UiEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let scroller = cx.new(|cx| MessageScrollerState::new(0, cx));
        // The official composer caps its 22px lines at 50% of the viewport height.
        let rows = (f32::from(window.viewport_size().height) / 44.).floor().max(1.) as usize;
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(l10n::tr("Select a channel")).auto_grow(1, rows).submit_on_enter(true)
        });
        composer.update(cx, |s, cx| s.set_disabled(true, cx));
        let add_friend_input = cx.new(|cx| InputState::new(window, cx).placeholder("username#0000"));
        let friends_search_input = cx.new(|cx| InputState::new(window, cx).placeholder(ui::friends::friends_search_placeholder(FriendsTab::Online)));
        let explore_search_input = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Search communities")));
        let group_dm_rename = cx.new(|cx| InputState::new(window, cx).placeholder(l10n::tr("Group name")));
        let subscriptions = vec![
            cx.subscribe_in(&add_friend_input, window, |this: &mut Self, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    this.submit_add_friend(cx);
                }
            }),
            cx.subscribe_in(&friends_search_input, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&explore_search_input, window, |this: &mut Self, _, ev: &InputEvent, _, cx| match ev {
                InputEvent::PressEnter { shift: false, .. } => this.submit_explore_search(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
            cx.subscribe_in(&group_dm_rename, window, |this: &mut Self, input_entity, ev: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { shift: false, .. } = ev {
                    if input_entity.update(cx, |s, cx| s.marked_text_range(window, cx)).is_some() {
                        return;
                    }
                    this.group_dm_save_name(cx);
                }
            }),
            cx.subscribe_in(&composer, window, |this: &mut Self, _, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.pending_mass_mention = None;
                    this.composer_changed(cx);
                    this.update_autocomplete(cx);
                }
            }),
            // The textarea focus ring is drawn by the parent, so it must redraw when the textarea gains or loses focus.
            cx.on_focus(&composer.read(cx).focus_handle(cx), window, |_, _, cx| cx.notify()),
            cx.on_blur(&composer.read(cx).focus_handle(cx), window, |_, _, cx| cx.notify()),
            cx.observe_window_bounds(window, |this: &mut Self, window, cx| {
                let rows = (f32::from(window.viewport_size().height) / 44.).floor().max(1.) as usize;
                this.composer.update(cx, |s, cx| s.set_auto_grow(1, rows, cx));
            }),
            cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                this.window_activation_changed(window.is_window_active(), cx);
            }),
            cx.observe_window_appearance(window, |_, window, cx| {
                if theme::kind(cx) == ThemeKind::System {
                    theme::apply(ThemeKind::System, window, cx);
                    cx.notify();
                }
            }),
            cx.observe(&scroller, |this: &mut Self, scroller, cx| {
                let s = scroller.read(cx);
                let scrolled_up = s.is_scrolled_up();
                let at_top = scrolled_up && s.logical_scroll_top().item_ix == 0;
                this.scrolled(scrolled_up, at_top, cx);
            }),
        ];
        let weak_for_keys = cx.weak_entity();
        let target_window = window.window_handle();
        let mut subscriptions = subscriptions;
        subscriptions.push(cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != target_window {
                return;
            }
            let handled = weak_for_keys
                .update(cx, |this, cx| this.intercept_keystroke(&event.keystroke, window, cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        }));
        // tokio -> gpui: the receiver is runtime-agnostic, so it is awaited on
        // the GPUI foreground executor. Bursts are coalesced into one refresh.
        let events_task = cx.spawn(async move |this, cx| {
            while let Some(first) = events.recv().await {
                let mut batch = vec![first];
                while let Ok(more) = events.try_recv() {
                    batch.push(more);
                }
                if this.update(cx, |view, cx| view.handle_events(batch, cx)).is_err() {
                    break;
                }
            }
        });
        // Created here, not first in a render.
        ui::embed::image_cache(cx);
        let (member_panel, member_visible, member_scroll) = member_list::new_panel_state();
        let sink_backend = backend.clone();
        let member_subscriptions = MemberListSubscriptions::with_sink(Box::new(move |r| {
            sink_backend.send_member_list(r.guild_id, r.channel_id, &r.ranges, r.sync)
        }));
        let window_active = window.is_window_active();
        backend.notify_focus().set_focused(window_active);
        let notifier = Self::system_notifier(&backend);
        let mut view = Self {
            backend,
            place: Place::Home,
            selected_channel: None,
            guilds: Vec::new(),
            home_unread: Unread::default(),
            channels: Vec::new(),
            channel_title: SharedString::default(),
            channel_topic: None,
            channel_glyph: "",
            can_manage_guild_channels: false,
            can_ban_members: false,
            can_manage_selected_channel: false,
            window_title: String::new(),
            acks: AckScheduler::default(),
            _ack_timer: None,
            last_input_at: std::time::Instant::now(),
            _afk_timer: None,
            entrance_gate: crate::notify::entrance::ChimeGate::default(),
            _entrance_tick: None,
            toast: None,
            toast_error: false,
            toast_epoch: 0,
            session_error_scope: None,
            session_toast_scope: None,
            toast_reveal: None,
            toast_codes: false,
            pending_backup_codes: None,
            _pending_codes_timer: None,
            _toast_timer: None,
            favorite_memes: Vec::new(),
            gif_favorite_pending: BTreeMap::new(),
            last_ready_generation: 0,
            custom_sounds: std::collections::HashSet::new(),
            voice_message_modal: None,
            _voice_record_timer: None,
            _draft_flush: None,
            voice_message_player: voice_message::VoiceMessagePlayer::default(),
            video_playback: video_playback::VideoPlayback::default(),
            active_incoming_call: None,
            ignored_incoming_calls: std::collections::BTreeSet::new(),
            outgoing_ring_targets: std::collections::BTreeMap::new(),
            stream_hover: Default::default(),
            reaction_hover: Default::default(),
            boot_started: std::time::Instant::now(),
            gateway_ever_ready: false,
            _boot_notice_timer: Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(ui::connection_notice::BOOT_NOTICE_DELAY).await;
                let _ = this.update(cx, |_, cx| cx.notify());
            })),
            rows: Rc::new(RefCell::new(Vec::new())),
            row_groups: Rc::new(RefCell::new(Vec::new())),
            has_more_before: false,
            has_more_after: false,
            unread_anchor: None,
            unread_count: 0,
            loading_history: false,
            history_load_error: None,
            can_send: false,
            slowmode_until: BTreeMap::new(),
            _slowmode_timer: None,
            pending_mass_mention: None,
            guild_unavailable: false,
            gateway_status: GatewayStatus::Connecting,
            status: l10n::tr("Connecting…").into(),
            connection: Connection::Connecting,
            user: None,
            error: None,
            scroller,
            composer,
            composer_mode: ComposerController::new(),
            typing: TypingSender::new(),
            typing_text: None,
            _typing_timer: None,
            reaction_picker: None,
            hovered_message: None,
            shift_held: false,
            keyboard_message: None,
            keyboard_nav_active: false,
            window_handle: window.window_handle(),
            own_status: Status::Online,
            member_list_open: true,
            member_target: None,
            member_panel,
            member_visible,
            member_scroll,
            member_subscriptions,
            overlay: Overlay::None,
            overlay_parent: None,
            custom_status_draft: None,
            profile_cache: crate::ui::profile_popout::ProfileCache::default(),
            profile_in_flight: BTreeSet::new(),
            prefs: PrefsStore::default(),
            recent_visits: Vec::new(),
            last_channel: BTreeMap::new(),
            drafts: BTreeMap::new(),
            pending_composer: None,
            composer_seq: Rc::new(Cell::new(0)),
            nav_history: nav::NavHistory::default(),
            navigating_history: false,
            last_guild: None,
            friends_tab: FriendsTab::Online,
            friend_rows: Vec::new(),
            pending_incoming: 0,
            add_friend_input,
            friends_search_input,
            friends_status: None,
            pending_joined_guild: None,
            pending_joined_channel: None,
            pending_accept_code: None,
            autocomplete: None,
            autocomplete_scroll: ScrollHandle::new(),
            channel_list_scroll: ScrollHandle::new(),
            frecency: FrecencyStore::default(),
            notifier,
            window_active,
            last_deactivated_at: None,
            probe: probe_app::ProbeLog::default(),
            mention_total: 0,
            attachments: AttachmentTray::default(),
            uploads: BTreeMap::new(),
            sent_files: BTreeMap::new(),
            search: None,
            thread_panel: None,
            search_seq: 0,
            pending_jump: None,
            highlighted_message: None,
            suppress_jump_scroll: false,
            group_dm_panel_open: true,
            create_group_dm_seq: 0,
            channel_mgmt_seq: 0,
            access_pending: None,
            moderation_seq: 0,
            forward_seq: 0,
            thread_seq: 0,
            invite_seq: 0,
            guild_delete_seq: 0,
            purge_notes_seq: 0,
            explore: ui::explore::ExploreState::new(explore_search_input),
            tts: crate::tts::TtsPlayer::new(),
            manual_unread_channel: None,
            group_dm: None,
            group_dm_rename,
            group_dm_adding: false,
            group_dm_rename_synced: None,
            accounts_enabled: false,
            saved_accounts: Vec::new(),
            voice: crate::backend::voice::VoiceSnapshot::default(),
            voice_joined_at: None,
            applied_badge: 0,
            voice_stage_open: false,
            voice_join_preview: None,
            voice_stage_expanded: true,
            voice_context_menu: None,
            sidebar_context_menu: None,
            channel_drag: ui::channel_list::ChannelDragState::default(),
            voice_show_call_avatars: true,
            voice_focus_participants_expanded: false,
            voice_focus_members_visible: true,
            voice_focus_members_height: None,
            voice_focus_local_screen: false,
            voice_stream_grid: false,
            voice_call_fullscreen: false,
            voice_hud_active_at: None,
            voice_hud_fade: std::cell::Cell::new((false, None, 0.0)),
            voice_hud_fade_running: std::cell::Cell::new(false),
            voice_tile_focus: cx.focus_handle(),
            watched_video_owner: None,
            stream_ended: None,
            _stream_ended_task: None,
            voice_tile_target: None,
            _voice_hud_task: None,
            pending_watch_stream: None,
            voice_show_my_screen_share: true,
            voice_hide_my_camera: false,
            voice_locally_disabled_videos: std::collections::BTreeSet::new(),
            voice_show_non_video_participants: true,
            voice_watch_error: None,
            extra_video_frames: std::collections::BTreeMap::new(),
            pip: crate::ui::pip_overlay::PipState::default(),
            voice_show_connection_id: true,
            voice_details_advanced_open: false,
            voice_screen_share_pip_enabled: true,
            user_area_popout_open: false,
            dismissed_expression_tab: None,
            dismissed_channel_popout: None,
            pins_seq: 0,
            user_area_submenu: None,
            guild_header_popout_open: false,
            downloads: crate::downloads::DownloadStore::default(),
            downloads_panel_open: false,
            hovered_rail_item: None,
            hovered_header_item: None,
            hovered_user_control: None,
            favorites_selected: false,
            favorites_collapsed: None,
            favorites_last: None,
            mic_test_active: false,
            mic_meter: None,
            _mic_meter_task: None,
            voice_popout: None,
            call_popout: None,
            tile_popouts: Vec::new(),
            audio_devices: crate::audio_devices::AudioDeviceLists::default(),
            entrance_sound_library: fluxer_client_core::rest::EntranceSoundLibrary::default(),
            entrance_sound_scope_tab: fluxer_client_core::rest::EntranceSoundScope::Global,
            entrance_sound_ui: crate::ui::entrance_sound::EntranceSoundUi::default(),
            _desktop_monitor: Self::monitor_desktop_status(cx),
            watched_video_track_sid: None,
            watched_video_frame_seq: 0,
            local_screen_preview: None,
            local_camera_preview: None,
            standalone_camera_preview: None,
            watched_video_frame: None,
            pending_drop_video_images: Vec::new(),
            watched_video_frame_times: std::collections::VecDeque::new(),
            watched_video_fps: 0,
            pending_deep_link: None,
            update_status: crate::updater::UpdateStatus::Idle,
            _update_task: None,
            _auto_update_task: None,
            _streamer_detect_task: None,
            sidebar_width: SIDEBAR_WIDTH_DEFAULT as f32,
            voice_call_height: VOICE_CALL_HEIGHT_DEFAULT as f32,
            voice_split_saved_height: None,
            emoji_picker_width: EMOJI_PICKER_WIDTH_DEFAULT as f32,
            emoji_picker_height: EMOJI_PICKER_HEIGHT_DEFAULT as f32,
            pins_popout_width: crate::ui::channel_popouts::PINS_POPOUT_WIDTH_DEFAULT,
            pins_popout_height: crate::ui::channel_popouts::PINS_POPOUT_HEIGHT_DEFAULT,
            inbox_popout_width: crate::ui::channel_popouts::INBOX_POPOUT_WIDTH_DEFAULT,
            inbox_popout_height: crate::ui::channel_popouts::INBOX_POPOUT_HEIGHT_DEFAULT,
            active_resize: None,
            sidebar_resize_hovered: false,
            voice_resize_hovered: false,
            sidebar_resize_focus: cx.focus_handle(),
            voice_resize_focus: cx.focus_handle(),
            emoji_resize_focus: cx.focus_handle(),
            focus: cx.focus_handle(),
            ptt_held: false,
            ptm_held: false,
            ptm_local_key: None,
            priority_vad_held: false,
            priority_vad_local_key: None,
            pending_dm_video_call: None,
            dm_video_notice: None,
            ptt_release_generation: 0,
            _ptt_release_task: None,
            _global_ptt_task: None,
            #[cfg(test)]
            opened_urls: Vec::new(),
            _subscriptions: subscriptions,
            _events: events_task,
        };
        view.refresh(cx);
        view
    }

    pub(crate) fn refresh_audio_devices(&mut self, cx: &mut Context<Self>) {
        self.audio_devices = crate::audio_devices::enumerate_audio_devices();
        cx.notify();
    }

    pub(crate) fn refresh_entrance_sounds(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        let task = self.backend.fetch_entrance_sounds();
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(library)) = task.await {
                let _ = this.update(cx, |view, cx| {
                    view.entrance_sound_library = library;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    pub(crate) fn select_entrance_sound(
        &mut self,
        scope: fluxer_client_core::rest::EntranceSoundScope,
        sound_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let task = self.backend.set_entrance_sound(scope, sound_id);
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|err| Err(err.to_string()));
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => view.refresh_entrance_sounds(cx),
                Err(err) => {
                    view.show_error_toast(err, cx);
                }
            });
        })
        .detach();
    }

    /// Applies device-local preferences loaded from the session directory.
    pub(crate) fn apply_prefs(&mut self, prefs: PrefsStore, window: &mut Window, cx: &mut Context<Self>) {
        self.notifier.enabled = prefs.data.notifications;
        self.notifier.sounds_enabled = prefs.data.sounds;
        self.notifier.sync_streamer_mode(&prefs.data.streamer_mode);
        self.notifier.disabled_sounds = prefs.data.disabled_sounds.iter().cloned().collect();
        self.voice_show_connection_id = prefs.data.show_voice_connection_id;
        self.voice_screen_share_pip_enabled = !prefs.data.disable_screen_share_pip_popout;
        self.voice_focus_members_visible = !prefs.data.voice_focus_members_hidden;
        self.voice_focus_members_height = prefs.data.voice_focus_members_row_height.map(f32::from);
        if let Some(dir) = prefs.dir() {
            crate::notify::custom_sounds::set_base_dir(dir.to_path_buf());
            self.custom_sounds = crate::notify::custom_sounds::list_custom_sounds(dir);
        }
        crate::notify::set_master_volume(prefs.data.notification_volume);
        crate::tray::set_close_to_tray(prefs.data.close_to_tray);
        crate::tray::set_minimize_to_tray(prefs.data.minimize_to_tray);
        crate::tray::apply(&prefs.data, cx);
        cx.set_reduce_motion(crate::platform::resolve_reduced_motion(prefs.data.reduced_motion));
        crate::platform::set_wheel_smoothing_disabled(matches!(prefs.data.reduced_motion, crate::prefs::ReducedMotionPref::On));
        theme::set_display(prefs.data.display(), cx);
        if std::env::var_os("FLUXER_THEME").is_none() {
            theme::set_kind(prefs.data.theme, cx);
            theme::apply(prefs.data.theme, window, cx);
        }
        if std::env::var_os("FLUXER_LOCALE").is_none() {
            l10n::set_locale(&prefs.data.locale);
            self.refresh_status_text();
        }
        self.prefs = prefs;
        // The worker's marker files preserve explicit choices across the default change.
        self.prefs.data.voice_native_audio = crate::backend::voice_ipc::native_audio_enabled();
        crate::backend::set_sequential_file_send(self.prefs.data.sequential_file_send);
        self.voice = self.backend.restore_voice_participants(&self.prefs.data.voice_participants);
        self.sync_ptt_gate();
        #[cfg(not(test))]
        self.start_global_ptt_listener(cx);
        #[cfg(not(test))]
        self.start_auto_update_checks(cx);
        #[cfg(not(test))]
        self.start_streamer_detection(cx);
        self.sidebar_width = self.prefs.data.sidebar_width as f32;
        self.voice_call_height = self.prefs.data.voice_call_height as f32;
        self.emoji_picker_width = self.prefs.data.emoji_picker_width as f32;
        // 686 was the previous default; the official default is 690.
        self.emoji_picker_height = match self.prefs.data.emoji_picker_height {
            686 => EMOJI_PICKER_HEIGHT_DEFAULT as f32,
            h => h as f32,
        };
        if let crate::ui::overlay::Overlay::EmojiPicker(picker) = &mut self.overlay {
            picker.set_width(self.emoji_picker_width);
        }
        self.refresh(cx);
    }

    pub(crate) fn current_guild_id(&self) -> Option<Snowflake> {
        match self.place {
            Place::Guild(id) => Some(id),
            Place::Home | Place::Explore => None,
        }
    }

    pub(crate) fn prepare_overlay_replace(&mut self, cx: &mut Context<Self>) {
        self.voice_context_menu = None;
        self.sidebar_context_menu = None;
        if matches!(self.overlay, Overlay::Profile(_)) {
            self.save_profile_note(cx);
        }
        if matches!(self.overlay, Overlay::JoinGuild(_)) {
            self.pending_accept_code = None;
        }
    }

    pub(crate) fn close_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_message_modal.is_some() {
            self.close_voice_message_modal(cx);
            return;
        }
        if !self.overlay.is_open() {
            return;
        }
        // The emoji picker of the custom status editor hands back to the editor, picked or dismissed.
        if matches!(&self.overlay, Overlay::EmojiPicker(p) if p.target == ui::emoji_picker::sections::PickerTarget::CustomStatus) {
            self.custom_status_emoji_picked(None, window, cx);
            return;
        }
        self.prepare_overlay_replace(cx);
        // A moderation modal or image crop modal opened over a parent modal returns to it.
        let parent_modal = if matches!(self.overlay, Overlay::MemberModeration(_) | Overlay::ImageCrop(_) | Overlay::MessageHistory(_) | Overlay::ErrorModal(_) | Overlay::SaveMedia(_)) {
            self.overlay_parent.take()
        } else {
            None
        };
        self.overlay_parent = None;
        let restore_composer = matches!(
            self.overlay,
            Overlay::QuickSwitcher(_)
                | Overlay::EmojiPicker(_)
                | Overlay::ChannelPopout(_)
                | Overlay::AccountSwitcher(_)
                | Overlay::AddGuild(_)
                | Overlay::CreateGuild(_)
                | Overlay::JoinGuild(_)
                | Overlay::LeaveGuild(_)
                | Overlay::CreateGroupDm(_)
                | Overlay::LeaveGroupDm(_)
                | Overlay::MediaViewer(_)
                | Overlay::SaveMedia(_)
                | Overlay::LinkWarning(_)
                | Overlay::ErrorModal(_)
                | Overlay::CreateChannel(_)
                | Overlay::EditChannel(_)
                | Overlay::MemberModeration(_)
                | Overlay::GuildBans(_)
                | Overlay::GuildMembers(_)
                | Overlay::GuildInvites(_)
                | Overlay::GuildAuditLog(_)
                | Overlay::GuildWebhooks(_)
                | Overlay::GuildOverview(_)
                | Overlay::Access(_)
                | Overlay::ForwardMessage(_)
                | Overlay::CreateThread(_)
                | Overlay::CustomStatus(_)
                | Overlay::MessageHistory(_)
                | Overlay::InviteMembers(_)
                | Overlay::GuildNotifications(_)
                | Overlay::GuildPrivacy(_)
                | Overlay::GuildProfile(_)
                | Overlay::DeleteMyGuildMessages(_)
                | Overlay::PurgePersonalNotes(_)
                | Overlay::DiscoveryPreview(_)
                | Overlay::ScreenSharePicker(_)
                | Overlay::AudioProcessing(_)
                | Overlay::CameraPreview(_)
                | Overlay::ImageCrop(_)
                | Overlay::ReactionsModal(_)
                | Overlay::ReportMessage(_)
                | Overlay::FavoriteName(_)
                | Overlay::AddFavoriteChannel(_)
        );
        if matches!(self.overlay, Overlay::MediaViewer(_)) {
            self.stop_video_playback(cx);
        }
        if matches!(self.overlay, Overlay::CameraPreview(_)) {
            self.backend.stop_camera_preview();
            if let Some(previous) = self.standalone_camera_preview.take() {
                cx.drop_image(previous, Some(window));
            }
        }
        self.overlay = Overlay::None;
        if let Some(parent) = parent_modal {
            if let Overlay::GuildMembers(modal) = &parent {
                modal.focus_search(window, cx);
            }
            if let Overlay::MediaViewer(modal) = &parent {
                window.focus(&modal.focus, cx);
            }
            self.overlay = parent;
        } else if restore_composer {
            self.focus_composer(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn focus_composer_later(&self, cx: &mut Context<Self>) {
        let (composer, handle) = (self.composer.clone(), self.window_handle);
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let focus = composer.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
            });
        });
    }

    pub(crate) fn refresh_status_text(&mut self) {
        self.status = match &self.gateway_status {
            GatewayStatus::Connecting => l10n::tr("Connecting…").into(),
            GatewayStatus::Ready => l10n::tr("Connected").into(),
            GatewayStatus::Reconnecting { attempt } => {
                format!("{} ({attempt})", l10n::tr("Reconnecting…")).into()
            }
            GatewayStatus::Closed { reason } => {
                format!("{}: {reason}", l10n::tr("Disconnected")).into()
            }
        };
    }

    pub(crate) fn next_search_seq(&mut self) -> u64 {
        self.search_seq = self.search_seq.saturating_add(1);
        self.search_seq
    }

    pub(crate) fn next_group_dm_seq(&mut self) -> u64 {
        self.create_group_dm_seq = self.create_group_dm_seq.saturating_add(1);
        self.create_group_dm_seq
    }

    pub(crate) fn next_channel_mgmt_seq(&mut self) -> u64 {
        self.channel_mgmt_seq = self.channel_mgmt_seq.saturating_add(1);
        self.channel_mgmt_seq
    }

    pub(crate) fn next_moderation_seq(&mut self) -> u64 {
        self.moderation_seq = self.moderation_seq.saturating_add(1);
        self.moderation_seq
    }

    pub(crate) fn next_forward_seq(&mut self) -> u64 {
        self.forward_seq = self.forward_seq.saturating_add(1);
        self.forward_seq
    }

    pub(crate) fn next_thread_seq(&mut self) -> u64 {
        self.thread_seq = self.thread_seq.saturating_add(1);
        self.thread_seq
    }

    pub(crate) fn next_invite_seq(&mut self) -> u64 {
        self.invite_seq = self.invite_seq.saturating_add(1);
        self.invite_seq
    }

    pub(crate) fn next_guild_delete_seq(&mut self) -> u64 {
        self.guild_delete_seq = self.guild_delete_seq.saturating_add(1);
        self.guild_delete_seq
    }

    pub(crate) fn next_purge_notes_seq(&mut self) -> u64 {
        self.purge_notes_seq = self.purge_notes_seq.saturating_add(1);
        self.purge_notes_seq
    }

    pub(crate) fn on_header_update_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.update_status {
            crate::updater::UpdateStatus::Available {
                asset_name: Some(_),
                asset_url: Some(_),
                ..
            } => self.download_available_update(cx),
            #[cfg(windows)]
            crate::updater::UpdateStatus::Downloaded { manifest: Some(_), .. } => self.confirm_apply_update(window, cx),
            crate::updater::UpdateStatus::Available { .. } | crate::updater::UpdateStatus::Downloaded { .. } => {
                if !matches!(self.overlay, Overlay::Settings(_)) {
                    self.open_settings(window, cx);
                }
                self.select_settings_tab(ui::settings::SettingsTab::Advanced, cx);
            }
            _ => {}
        }
    }

    pub(crate) fn toggle_hide_muted_channels(&mut self, guild_id: Snowflake, cx: &mut Context<Self>) {
        let hide = !self.backend.state().guild_hides_muted_channels(guild_id);
        self.backend.set_guild_hide_muted_channels(guild_id, hide);
        self.refresh(cx);
    }

    /// Leaves a historical `?around=` jump window and returns to the latest messages.
    pub(crate) fn jump_to_present(&mut self, cx: &mut Context<Self>) {
        if self.loading_history {
            return;
        }
        let Some(channel_id) = self.selected_channel else { return };
        self.pending_jump = None;
        self.highlighted_message = None;
        self.loading_history = true;
        self.rows.borrow_mut().clear();
        self.row_groups.borrow_mut().clear();
        self.suppress_jump_scroll = false;
        self.scroller.update(cx, |s, cx| s.reset(0, cx));
        self.backend.load_messages(channel_id, None);
        cx.notify();
    }

    pub(crate) fn set_saved_accounts(
        &mut self,
        enabled: bool,
        accounts: Vec<crate::accounts::SavedAccountItem>,
        cx: &mut Context<Self>,
    ) {
        self.accounts_enabled = enabled;
        self.saved_accounts = accounts;
        cx.notify();
    }

    /// Closes this session's timers and gateway without revoking the token on the server.
    pub(crate) fn close_session(&mut self) {
        self.cancel_ack();
        self.clear_pending_backup_codes();
        self._typing_timer = None;
        self.backend.close();
    }

    /// "Log out": closes the gateway, sends `POST /auth/logout` and tells the
    /// root, which forgets the stored account and shows the login screen.
    pub(crate) fn log_out(&mut self, cx: &mut Context<Self>) {
        self.cancel_ack();
        self.clear_pending_backup_codes();
        self.backend.logout();
        cx.emit(ClientEvent::LoggedOut);
    }
}

impl EventEmitter<ClientEvent> for ClientView {}

impl Render for ClientView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::parity_probe::count_render();
        self.shift_held = window.modifiers().shift;
        self.clear_stale_session_error();
        self.sync_watched_video_frame();
        for img in self.pending_drop_video_images.drain(..) {
            cx.drop_image(img, Some(window));
        }
        if self.pending_drop_video_images.capacity() > 32 {
            self.pending_drop_video_images.shrink_to(16);
        }
        self.sync_voice_focus_state(window, cx);
        self.arm_stream_ended_timer(cx);
        self.sync_vad_meter(cx);
        if self.overlay_parent.is_some()
            && !self.is_stacked_over_modal()
            && !matches!(self.overlay, Overlay::SaveMedia(_))
        {
            self.overlay_parent = None;
        }
        self.sync_local_screen_preview(window, cx);
        self.sync_local_camera_preview(window, cx);
        self.backend.notify_focus().set_modal_open(self.overlay.is_modal());
        let title = self.title_text();
        if title != self.window_title {
            window.set_window_title(&title);
            self.window_title = title;
        }
        ui::composer::sync_placeholder(self, window, cx);
        // An open layer needs focus inside the layout, otherwise key bindings of the
        // `ClientView` context (Escape) are not on the dispatch path.
        if self.layer_open() && window.focused(cx).is_none() {
            let focus = self.focus.clone();
            window.defer(cx, move |window, cx| window.focus(&focus, cx));
        }
        let theme = Theme::current(cx);
        let handle = cx.weak_entity();
        let composer = self.render_composer(&theme, window, cx);
        let show_voice_stage = self.voice_stage_open
            && self.voice.channel_id.is_some()
            && self.voice.state != crate::backend::voice::VoiceConnectionState::Disconnected;
        let show_friends = !show_voice_stage
            && self.place == Place::Home
            && self.selected_channel.is_none()
            && !self.favorites_selected;
        let show_explore = !show_voice_stage && self.place == Place::Explore;
        let mut right_panel = if show_friends || show_explore {
            None
        } else if self.thread_panel.is_some() {
            Some(ui::thread_panel::render(self, &theme, window, cx))
        } else if self.search.is_some() {
            Some(ui::search_panel::render(self, &theme, window, cx))
        } else if self.shows_member_list() {
            Some(ui::member_list::render(self, &theme, cx))
        } else if self.group_dm_panel_open && self.group_dm.is_some() {
            Some(ui::group_dm::render_panel(self, &theme, cx))
        } else {
            None
        };
        let call_fs = self.voice_call_fullscreen && show_voice_stage;
        let sidebar_w = self.effective_sidebar_width();
        let split_height = self.effective_voice_call_height(window);
        let overlay_parent = self.render_parent_overlay(&theme, window, cx);
        let overlay = self.render_overlay(&theme, window, cx);
        let main_pane = self.render_main_pane(
            handle,
            composer,
            &mut right_panel,
            show_voice_stage,
            show_explore,
            show_friends,
            split_height,
            window,
            &theme,
            cx,
        );
        // Every image below without its own cache (avatars, custom emoji,
        // reactions) goes through the budgeted embed cache instead of
        // GPUI's app-wide asset cache, which never drops decoded images.
        let images = ui::embed::image_cache(cx);
        shortcuts::on_actions(div(), cx)
            .image_cache(images)
            .track_focus(&self.focus)
            .on_key_up(cx.listener(|v, ev: &gpui_kit::KeyUpEvent, _, cx| {
                v.note_user_activity();
                v.handle_ptt_key_up(&ev.keystroke, cx);
            }))
            .on_modifiers_changed(cx.listener(|v, ev: &gpui_kit::ModifiersChangedEvent, _, cx| {
                if v.shift_held != ev.modifiers.shift {
                    v.shift_held = ev.modifiers.shift;
                    cx.notify();
                }
            }))
            .relative()
            .size_full()
            .flex()
            .flex_row()
            // Official outline frame leaves 2px at the right edge (painted below as frame colour).
            .pr(px(2.))
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(theme.sizes.text))
            // Mirror `html { line-height: 1.5; }` (globals.css) as a unitless fraction so
            // descendants that only change font-size inherit 1.5x unless an ancestor sets an
            // explicit line-height.
            .line_height(gpui_kit::relative(1.5))
            .capture_action(cx.listener(|v, _: &shortcuts::MarkChannelRead, window, cx| {
                if v.is_recording_keybind() {
                    v.settings_cancel_record_keybind(cx);
                    cx.stop_propagation();
                } else if v.close_floating_popouts(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_any_mouse_down(cx.listener(|v, _, _, _| {
                v.note_user_activity();
                v.dismissed_expression_tab = None;
                v.dismissed_channel_popout = None;
            }))
            .on_mouse_move(cx.listener(|v, ev, window, cx| {
                v.note_user_activity();
                v.handle_resize_move(ev, window, cx);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|v, _, _, cx| v.finish_resize(cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|v, _, _, cx| v.finish_resize(cx)))
            // The inner right gutter px and the frame's right/bottom border read as the outline frame
            // (official: frame colour + translucent border), not as near-black app background.
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .bottom(px(0.))
                    .right(px(1.))
                    .w(px(1.))
                    .bg(theme.background_secondary_lighter)
                    .child(div().size_full().bg(theme.user_area_divider)),
            )
            .child(
                // Rail and sidebar run to the bottom; the user area floats
                // over them (official `user-area-inner`: left 6, bottom 7,
                // 381x58 at default 320px sidebar). Rail 72 + 1px gap + sidebar_w.
                div()
                    .relative()
                    .w(px(theme.sizes.rail_width + 1.))
                    .h_full()
                    .flex_none()
                    .bg(theme.background_secondary)
                    .flex()
                    .flex_row()
                    .when(call_fs, |d| d.hidden())
                    .child(ui::guild_rail::render(self, &theme, cx))
                    .child(div().w(px(1.)).h_full().flex_none().bg(theme.background_secondary)),
            )
            .child(
                // The layout sits inside the 1px frame border at the top and bottom
                // for channel/DM/explore views (voice-stage manages its own).
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    // The 1px padding rows sit under the translucent outline frame border;
                    // paint them like the sidebar so the border reads grey, not black.
                    .when(!show_voice_stage, |d| d.pt(px(1.)).pb(px(1.)).bg(theme.background_secondary))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .when(show_explore, |d| {
                                d.bg(theme.background_secondary)
                                    .flx("app.discovery-layout.guild-layout-container")
                            })
                            .when(self.place == Place::Home, |d| {
                                d.bg(theme.background_secondary)
                                    .flx("channel.direct-message.dm-layout.dm-layout-container")
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .when(show_explore, |d| d.flx("app.discovery-layout.guild-layout-content"))
                                    .child(
                                        div()
                                            .h_full()
                                            .flex_none()
                                            .when(call_fs, |d| d.hidden())
                                            .when(self.place == Place::Home, |d| {
                                                d.bg(theme.background_secondary)
                                                    .flx("channel.direct-message.dm-layout.dm-list-column--2")
                                            })
                                            .child(
                                                div()
                                                    .h_full()
                                                    .flx("app.guild-sidebar.guild-navbar")
                                                    .child(ui::channel_list::render(self, &theme, window, cx)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_1()
                                            .min_w_0()
                                            .h_full()
                                            .when(self.place == Place::Home, |d| {
                                                d.bg(theme.background_tertiary)
                                                    .flx("channel.direct-message.dm-layout.content-column--2")
                                            })
                                            .when(self.place != Place::Home, |d| d.bg(theme.background_secondary_lighter))
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .h_full()
                                                    .when(self.place == Place::Home, |d| {
                                                        d.bg(theme.background_secondary)
                                                            .flx("channel.direct-message.dm-layout.content-inner--2")
                                                    })
                                                    .child(main_pane),
                                            ),
                                    ),
                            ),
                    ),
            )
            .children(right_panel)
            // `OutlineFrame.module.css`: 1px `rgba(255,255,255,0.035)` border with a 14px
            // top-left radius around everything right of the 72px rail.
            // Underlay for the translucent border: official `.frame` paints its
            // `--background-secondary-lighter` background beneath the border.
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(theme.sizes.rail_width))
                    .right(px(0.))
                    .bottom(px(0.))
                    .when(call_fs, |d| d.hidden())
                    .rounded_tl(px(14.))
                    .border_t_1()
                    .border_l_1()
                    .border_r_1()
                    .border_b_1()
                    .border_color(theme.background_secondary_lighter),
            )
            .child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(theme.sizes.rail_width))
                    .right(px(0.))
                    .bottom(px(0.))
                    .when(call_fs, |d| d.hidden())
                    .rounded_tl(px(14.))
                    .border_t_1()
                    .border_l_1()
                    .border_r_1()
                    .border_b_1()
                    .border_color(theme.user_area_divider)
                    .flx("app.outline-frame.frame"),
            )
            // Keep the bottom-left user card and its popout above the outline frame's 1px left border,
            // and occlude the surrounding gap so server/channel rows never bleed through or receive clicks.
            .child(
                div()
                    .id("user-area-floating-dock")
                    .debug_selector(|| "user-area-floating-dock".to_owned())
                    .absolute()
                    .left(px(0.))
                    .bottom(px(0.))
                    .when(call_fs, |d| d.hidden())
                    // Height is content-sized so the popout grows upward.
                    .w(px(theme.sizes.rail_width + 1. + sidebar_w))
                    .px(px(6.))
                    .pb(px(7.))
                    .pt(px(2.))
                    .bg(theme.background_secondary)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                    .child(ui::user_panel::render(self, &theme, cx)),
            )
            .when(self.user_area_popout_open || self.guild_header_popout_open || self.downloads_panel_open, |d| {
                d.child(
                    gpui_kit::deferred(
                        div().id("floating-popout-backdrop").absolute().inset_0().occlude()
                            .on_mouse_down(MouseButton::Left, cx.listener(|v, _, window, cx| {
                                v.close_floating_popouts(window, cx);
                                cx.stop_propagation();
                            })),
                    ).with_priority(1),
                )
            })
            .children(ui::user_panel::render_popout(self, &theme, window.viewport_size(), cx))
            .children(ui::downloads_panel::render_popout(self, &theme, cx))
            .children(ui::voice_modals::render_side_popover(self, window.viewport_size(), &theme, cx))
            .when(!call_fs, |d| d.child(self.render_sidebar_resize_handle(sidebar_w, theme.sizes.rail_width, cx)))
            .children(overlay_parent)
            .children(overlay)
            .children(self.render_voice_message_modal(&theme, cx))
            .children(self.render_incoming_call(&theme, cx))
            .children(self.render_toast(&theme, cx))
            .children(self.render_pip_overlay(show_voice_stage, window, &theme, cx))
            .child(ui::stream_hover::track_root())
            .children(self.render_stream_hover_card(window, cx))
            .children(self.render_reaction_tooltip(window, cx))
            .children(self.render_audio_device_notice(&theme, cx))
            .children(
                ui::connection_notice::notice_for(
                    &self.gateway_status,
                    self.gateway_ever_ready,
                    self.boot_started.elapsed(),
                )
                .map(|notice| ui::connection_notice::render(&theme, notice))
                .or_else(|| self.render_desktop_notification_notice(&theme, cx)),
            )
            .children(ui::voice_panel::render_context_menu(self, window.viewport_size(), &theme, cx))
            .children(ui::sidebar_menus::render_context_menu(self, window.viewport_size(), &theme, cx))
    }
}

mod ack_updates;
mod deep_links;
mod diagnostics;
mod events;
mod keybinds;
mod keyboard;
mod messages;
mod navigation;
mod notify_upload;
mod probe_app;
mod render;
pub(crate) mod resize;
pub(crate) mod unread;
pub(crate) mod voice_message;
pub(crate) mod video_playback;
pub(crate) mod voice;

impl Drop for ClientView {
    fn drop(&mut self) {
        self.backend.close();
    }
}
