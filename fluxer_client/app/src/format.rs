//! Pure message formatting helpers: message grouping, local timestamps,
//! image preview sizes and system message text. Message bodies are parsed
//! by `fluxer_client_markdown`.

use std::ops::Range;

use chrono::{DateTime, Datelike, TimeZone, Timelike, Weekday};
use fluxer_client_core::state::{MESSAGE_TYPE_REPLY, Message, Snowflake};

use crate::ui::l10n;

/// `MessageFlags.SUPPRESS_NOTIFICATIONS`.
const FLAG_SUPPRESS_NOTIFICATIONS: u64 = 1 << 12;
/// `MessageGroupingUtils.ts` `MESSAGE_GROUP_TIMEOUT`.
const GROUP_TIMEOUT_MS: i64 = 7 * 60 * 1000;

/// TS `isNewMessageGroup` (webhook and crosspost rules omitted: the state
/// model does not carry them). `prev_at`/`cur_at` are the local times.
pub fn starts_group<Tz: TimeZone>(
    prev: Option<(&Message, Option<&DateTime<Tz>>)>,
    cur: &Message,
    cur_at: Option<&DateTime<Tz>>,
) -> bool {
    let Some((prev, prev_at)) = prev else { return true };
    if cur.kind == MESSAGE_TYPE_REPLY {
        return true;
    }
    let is_system = |m: &Message| m.kind != 0 && m.kind != MESSAGE_TYPE_REPLY;
    if is_system(cur) != is_system(prev) {
        return true;
    }
    if prev.kind <= MESSAGE_TYPE_REPLY && prev.author.id != cur.author.id {
        return true;
    }
    let (Some(prev_at), Some(cur_at)) = (prev_at, cur_at) else { return true };
    if prev_at.date_naive() != cur_at.date_naive() {
        return true;
    }
    if cur_at.timestamp_millis() - prev_at.timestamp_millis() > GROUP_TIMEOUT_MS {
        return true;
    }
    let prev_suppressed = prev.flags & FLAG_SUPPRESS_NOTIFICATIONS != 0;
    let cur_suppressed = cur.flags & FLAG_SUPPRESS_NOTIFICATIONS != 0;
    if !prev_suppressed && cur_suppressed {
        return true;
    }
    if prev_suppressed && !cur_suppressed {
        return !cur.mentions.is_empty() || !cur.mention_roles.is_empty() || cur.mention_everyone;
    }
    false
}

/// Message time in `tz`: the server timestamp, else the id's (pending rows
/// have no timestamp but a time-based nonce id).
pub fn message_time<Tz: TimeZone>(m: &Message, tz: &Tz) -> Option<DateTime<Tz>> {
    if let Ok(parsed) = DateTime::parse_from_rfc3339(&m.timestamp) {
        return Some(parsed.with_timezone(tz));
    }
    let ms = i64::try_from(m.id.timestamp_ms()).ok()?;
    tz.timestamp_millis_opt(ms).single()
}

/// Process-wide timestamp settings: `TimeFormatTypes` (0 auto, 1 12-hour, 2 24-hour), `TimestampFormatTypes`
/// (0 auto, 1 ISO 8601, 2 D/M/Y, 3 M/D/Y) and the `regional_format` (empty = same as language, `system`, or
/// a locale code). Tests keep them per thread so parallel tests never see each other's settings.
#[cfg(not(test))]
mod settings_store {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU8, Ordering};

    static TIME_FORMAT: AtomicU8 = AtomicU8::new(0);
    static TIMESTAMP_FORMAT: AtomicU8 = AtomicU8::new(0);
    static REGIONAL_FORMAT: Mutex<String> = Mutex::new(String::new());

    pub(super) fn time_format() -> u8 {
        TIME_FORMAT.load(Ordering::Relaxed)
    }
    pub(super) fn timestamp_format() -> u8 {
        TIMESTAMP_FORMAT.load(Ordering::Relaxed)
    }
    pub(super) fn regional() -> String {
        REGIONAL_FORMAT.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub(super) fn store(time_format: u8, timestamp_format: u8, regional: &str) {
        TIME_FORMAT.store(time_format, Ordering::Relaxed);
        TIMESTAMP_FORMAT.store(timestamp_format, Ordering::Relaxed);
        let mut slot = REGIONAL_FORMAT.lock().unwrap_or_else(|e| e.into_inner());
        slot.clear();
        slot.push_str(regional);
    }
}

#[cfg(test)]
mod settings_store {
    use std::cell::RefCell;

    thread_local! {
        static SETTINGS: RefCell<(u8, u8, String)> = const { RefCell::new((0, 0, String::new())) };
    }

    pub(super) fn time_format() -> u8 {
        SETTINGS.with(|s| s.borrow().0)
    }
    pub(super) fn timestamp_format() -> u8 {
        SETTINGS.with(|s| s.borrow().1)
    }
    pub(super) fn regional() -> String {
        SETTINGS.with(|s| s.borrow().2.clone())
    }
    pub(super) fn store(time_format: u8, timestamp_format: u8, regional: &str) {
        SETTINGS.with(|s| *s.borrow_mut() = (time_format, timestamp_format, regional.to_owned()));
    }
}

/// Forces the 12/24-hour clock (tests).
#[cfg(test)]
pub fn set_time_24h(enabled: bool) {
    set_format_settings(if enabled { 2 } else { 1 }, settings_store::timestamp_format(), Some(&settings_store::regional()));
}

/// Applies the server user settings `time_format`, `timestamp_format` and `regional_format`
/// that drive every timestamp rendering (`UserSettings.timeFormat` etc.).
pub fn set_format_settings(time_format: u8, timestamp_format: u8, regional: Option<&str>) {
    settings_store::store(time_format.min(2), timestamp_format.min(3), regional.unwrap_or_default());
}

/// Resets to defaults (tests).
#[cfg(test)]
pub fn reset_format_settings() {
    set_format_settings(0, 0, None);
}

#[cfg(windows)]
#[inline(never)]
fn system_locale() -> Option<&'static str> {
    use std::sync::OnceLock;

    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    static LOCALE: OnceLock<Option<String>> = OnceLock::new();
    LOCALE
        .get_or_init(|| {
            let mut buf = [0u16; 85];
            // SAFETY: `buf` is a valid writable buffer; the call writes at most `buf.len()` code units.
            let len = unsafe { GetUserDefaultLocaleName(&mut buf) };
            (len > 1).then(|| String::from_utf16_lossy(&buf[..len as usize - 1]))
        })
        .as_deref()
}

#[cfg(not(windows))]
fn system_locale() -> Option<&'static str> {
    None
}

/// `getFormattingLocale`: the regional format locale, `system` (OS locale) or the interface language.
pub fn formatting_locale() -> String {
    let regional = settings_store::regional();
    match regional.as_str() {
        "" => l10n::current().locale().to_owned(),
        "system" => system_locale().map_or_else(|| l10n::current().locale().to_owned(), str::to_owned),
        other => other.to_owned(),
    }
}

/// `localeUses12Hour` (Intl `hour12` of the locale's default hour cycle).
fn locale_uses_12h(locale: &str) -> bool {
    let mut parts = locale.split(['-', '_']);
    let lang = parts.next().unwrap_or_default().to_ascii_lowercase();
    let region = parts.next().unwrap_or_default().to_ascii_uppercase();
    match lang.as_str() {
        "en" => !matches!(region.as_str(), "GB" | "IE"),
        "ko" | "ar" | "hi" => true,
        _ => false,
    }
}

/// `resolveHour12`: explicit 12/24-hour setting, otherwise ISO 8601 means 24-hour and auto follows the locale.
pub fn resolve_hour12() -> bool {
    match settings_store::time_format() {
        1 => true,
        2 => false,
        _ => settings_store::timestamp_format() != 1 && locale_uses_12h(&formatting_locale()),
    }
}

fn timestamp_preset() -> u8 {
    settings_store::timestamp_format()
}

/// Clock part. `two_digit_hour` is the ISO preset (`hour: '2-digit'`).
fn clock<Tz: TimeZone>(at: &DateTime<Tz>, hour12: bool, seconds: bool, locale: &str, two_digit_hour: bool) -> String
where
    Tz::Offset: std::fmt::Display,
{
    if !hour12 {
        return at.format(if seconds { "%H:%M:%S" } else { "%H:%M" }).to_string();
    }
    let hour_pattern = if two_digit_hour { "%I" } else { "%-I" };
    let rest = if seconds { ":%M:%S" } else { ":%M" };
    if base_lang(locale) == "ko" {
        let marker = if at.hour() < 12 { "오전" } else { "오후" };
        return format!("{marker} {}", at.format(&format!("{hour_pattern}{rest}")));
    }
    at.format(&format!("{hour_pattern}{rest} %p")).to_string()
}

/// Locale numeric date ("11/18/2026", "18/11/2026", "2026. 11. 18.") plus the date/time joiner.
fn numeric_date_and_joiner<Tz: TimeZone>(at: &DateTime<Tz>, locale: &str) -> (String, &'static str)
where
    Tz::Offset: std::fmt::Display,
{
    let (y, m, d) = (at.year(), at.month(), at.day());
    let region = locale.split(['-', '_']).nth(1).unwrap_or_default().to_ascii_uppercase();
    match base_lang(locale).as_str() {
        "ko" => (format!("{y}. {m}. {d}."), " "),
        "ja" | "zh" => (format!("{y}/{m}/{d}"), " "),
        "de" | "ru" => (format!("{d}.{m}.{y}"), ", "),
        "fr" => (format!("{d:02}/{m:02}/{y}"), " "),
        "es" | "pt" => (format!("{d:02}/{m:02}/{y}"), ", "),
        "en" if matches!(region.as_str(), "GB" | "IE" | "AU" | "NZ" | "IN") => (format!("{d:02}/{m:02}/{y}"), ", "),
        _ => (format!("{m}/{d}/{y}"), ", "),
    }
}

/// `formatPresetDate`: ISO `YYYY-MM-DD`, D/M/Y or M/D/Y with two-digit day and month.
fn preset_date<Tz: TimeZone>(at: &DateTime<Tz>, preset: u8) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let (y, m, d) = (at.year(), at.month(), at.day());
    match preset {
        1 => format!("{y}-{m:02}-{d:02}"),
        2 => format!("{d:02}/{m:02}/{y}"),
        _ => format!("{m:02}/{d:02}/{y}"),
    }
}

/// Absolute date and time of the user's date/time settings (preset or regional base format).
fn format_date_time_with<Tz: TimeZone>(at: &DateTime<Tz>, seconds: bool) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let (locale, hour12, preset) = (formatting_locale(), resolve_hour12(), timestamp_preset());
    if preset != 0 {
        return format!("{} {}", preset_date(at, preset), clock(at, hour12, seconds, &locale, preset == 1));
    }
    let (date, joiner) = numeric_date_and_joiner(at, &locale);
    format!("{date}{joiner}{}", clock(at, hour12, seconds, &locale, false))
}

/// Official message header timestamp (`getRelativeDateString`): "Today at 1:17 AM", "Yesterday at 1:17 AM",
/// otherwise the absolute date and time. The clock follows the 12/24-hour, date format and regional settings.
pub fn format_message_time<Tz: TimeZone>(at: &DateTime<Tz>, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let (locale, hour12, preset) = (formatting_locale(), resolve_hour12(), timestamp_preset());
    let day = at.date_naive();
    let today = now.date_naive();
    let label = if day == today {
        Some("Today at")
    } else if today.pred_opt() == Some(day) {
        Some("Yesterday at")
    } else {
        None
    };
    match label {
        Some(label) => format!("{} {}", l10n::tr(label), clock(at, hour12, false, &locale, preset == 1)),
        None => format_date_time_with(at, false),
    }
}

/// `getFormattedDateTimeWithSeconds` (en-US): "Wednesday, December 2, 2026 3:41:07 PM" (24-hour
/// setting: "... 15:41:07"; date format presets: "12/02/2026 3:41:07 PM"). Shown by the message timestamp tooltip.
pub fn format_full_date_time_with_seconds<Tz: TimeZone>(at: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    if timestamp_preset() != 0 {
        return format_date_time_with(at, true);
    }
    let time = clock(at, resolve_hour12(), true, &formatting_locale(), false);
    format!("{} {time}", format_full_date(at))
}

/// Short time-of-day for grouped message gutter hover timestamps (`7:20 PM` or `19:20`).
pub fn format_short_time<Tz: TimeZone>(at: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    clock(at, resolve_hour12(), false, &formatting_locale(), timestamp_preset() == 1)
}

pub const IMAGE_MAX_WIDTH: f32 = 400.;
pub const IMAGE_MAX_HEIGHT: f32 = 300.;

/// Fits `width`x`height` inside 400x300 keeping the aspect ratio (never
/// upscaled). Unknown dimensions get the full box.
pub fn fit_image(width: Option<u32>, height: Option<u32>) -> (f32, f32) {
    let (Some(w), Some(h)) = (width.filter(|w| *w > 0), height.filter(|h| *h > 0)) else {
        return (IMAGE_MAX_WIDTH, IMAGE_MAX_HEIGHT);
    };
    let (w, h) = (w as f32, h as f32);
    let scale = (IMAGE_MAX_WIDTH / w).min(IMAGE_MAX_HEIGHT / h).min(1.);
    ((w * scale).round().max(1.), (h * scale).round().max(1.))
}

/// `getFormattedShortDate`: "Nov 21, 2029" (en-US), "2029년 11월 21일" (ko); the date format presets
/// replace it with `YYYY-MM-DD`, `DD/MM/YYYY` or `MM/DD/YYYY`.
pub fn format_short_date<Tz: TimeZone>(at: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let preset = timestamp_preset();
    if preset != 0 {
        return preset_date(at, preset);
    }
    let (y, m, d) = (at.year(), at.month(), at.day());
    if base_lang(&formatting_locale()) == "ko" {
        return format!("{y}년 {m}월 {d}일");
    }
    format!("{} {d}, {y}", MONTHS[(m as usize).saturating_sub(1).min(11)])
}

/// `getFormattedFullDate` (en-US): "Wednesday, November 18, 2026". The date format presets do not apply
/// (the official day divider ignores them); the regional format decides the locale.
pub fn format_full_date<Tz: TimeZone>(at: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    format_date_divider_for_locale(at, &formatting_locale())
}

fn base_lang(locale: &str) -> String {
    locale.split(['-', '_']).next().unwrap_or(locale).to_ascii_lowercase()
}

/// Formats a chat day-divider date for the given BCP-47 `locale`.
pub(crate) fn format_date_divider_for_locale<Tz: TimeZone>(at: &DateTime<Tz>, locale: &str) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let lang = base_lang(locale);
    let y = at.year();
    let m = at.month();
    let d = at.day();
    let wd = at.weekday();
    match lang.as_str() {
        "ko" => {
            let day_name = match wd {
                Weekday::Mon => "월요일",
                Weekday::Tue => "화요일",
                Weekday::Wed => "수요일",
                Weekday::Thu => "목요일",
                Weekday::Fri => "금요일",
                Weekday::Sat => "토요일",
                Weekday::Sun => "일요일",
            };
            format!("{y}년 {m}월 {d}일 {day_name}")
        }
        "ja" => {
            let day_name = match wd {
                Weekday::Mon => "月",
                Weekday::Tue => "火",
                Weekday::Wed => "水",
                Weekday::Thu => "木",
                Weekday::Fri => "金",
                Weekday::Sat => "土",
                Weekday::Sun => "日",
            };
            format!("{y}年{m}月{d}日 ({day_name})")
        }
        "zh" => format!("{y}年{m}月{d}日"),
        "de" => {
            let day_name = match wd {
                Weekday::Mon => "Montag",
                Weekday::Tue => "Dienstag",
                Weekday::Wed => "Mittwoch",
                Weekday::Thu => "Donnerstag",
                Weekday::Fri => "Freitag",
                Weekday::Sat => "Samstag",
                Weekday::Sun => "Sonntag",
            };
            let month_name = match m {
                1 => "Januar",
                2 => "Februar",
                3 => "März",
                4 => "April",
                5 => "Mai",
                6 => "Juni",
                7 => "Juli",
                8 => "August",
                9 => "September",
                10 => "Oktober",
                11 => "November",
                _ => "Dezember",
            };
            format!("{day_name}, {d}. {month_name} {y}")
        }
        "fr" => {
            let day_name = match wd {
                Weekday::Mon => "lundi",
                Weekday::Tue => "mardi",
                Weekday::Wed => "mercredi",
                Weekday::Thu => "jeudi",
                Weekday::Fri => "vendredi",
                Weekday::Sat => "samedi",
                Weekday::Sun => "dimanche",
            };
            let month_name = match m {
                1 => "janvier",
                2 => "février",
                3 => "mars",
                4 => "avril",
                5 => "mai",
                6 => "juin",
                7 => "juillet",
                8 => "août",
                9 => "septembre",
                10 => "octobre",
                11 => "novembre",
                _ => "décembre",
            };
            format!("{day_name} {d} {month_name} {y}")
        }
        "es" => {
            let day_name = match wd {
                Weekday::Mon => "lunes",
                Weekday::Tue => "martes",
                Weekday::Wed => "miércoles",
                Weekday::Thu => "jueves",
                Weekday::Fri => "viernes",
                Weekday::Sat => "sábado",
                Weekday::Sun => "domingo",
            };
            let month_name = match m {
                1 => "enero",
                2 => "febrero",
                3 => "marzo",
                4 => "abril",
                5 => "mayo",
                6 => "junio",
                7 => "julio",
                8 => "agosto",
                9 => "septiembre",
                10 => "octubre",
                11 => "noviembre",
                _ => "diciembre",
            };
            format!("{day_name}, {d} de {month_name} de {y}")
        }
        _ => at.format("%A, %B %-d, %Y").to_string(),
    }
}

/// `formatNumber(value, getFormattingLocale())`: a count grouped by the account's regional format.
#[inline(never)]
pub(crate) fn localized_count(n: u64) -> String {
    format_number_for_locale(n, &formatting_locale())
}

/// Formats a non-negative integer with locale-appropriate thousands grouping (CLDR separators; `es` and
/// `pl` only group from five digits like `minimumGroupingDigits: 2`).
pub(crate) fn format_number_for_locale(n: u64, locale: &str) -> String {
    let s = n.to_string();
    if s.len() <= 3 {
        return s;
    }
    let lang = base_lang(locale);
    if matches!(lang.as_str(), "es" | "pl") && s.len() == 4 {
        return s;
    }
    let sep = match lang.as_str() {
        "de" | "es" | "it" | "pt" | "nl" | "tr" | "vi" | "id" => ".",
        "fr" => "\u{202F}",
        "ru" | "pl" | "cs" | "sv" | "fi" => "\u{A0}",
        _ => ",",
    };
    let mut out = String::with_capacity(s.len() + (s.len() / 3) * sep.len());
    let rem = s.len() % 3;
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && i >= rem && (i - rem) % 3 == 0 {
            out.push_str(sep);
        }
        out.push(ch);
    }
    out
}

/// `AvatarUtils.DEFAULT_AVATAR_PRIMARY_COLORS`; the default avatar images
/// are indexed the same way.
pub const DEFAULT_AVATAR_COLORS: [u32; 6] = [0x4641d9, 0xf0b100, 0x00bba7, 0x2b7fff, 0xad46ff, 0x6a7282];

/// `getDefaultAvatarIndex`: user id modulo the number of default avatars.
pub fn default_avatar_index(user_id: Snowflake) -> usize {
    (user_id.0 % DEFAULT_AVATAR_COLORS.len() as u64) as usize
}

/// `MessageTypes` handled as system messages.
pub mod message_type {
    pub const RECIPIENT_ADD: u8 = 1;
    pub const RECIPIENT_REMOVE: u8 = 2;
    pub const CALL: u8 = 3;
    pub const CHANNEL_NAME_CHANGE: u8 = 4;
    pub const CHANNEL_ICON_CHANGE: u8 = 5;
    pub const CHANNEL_PINNED_MESSAGE: u8 = 6;
    pub const USER_JOIN: u8 = 7;
    pub const CHANNEL_FOLLOW_ADD: u8 = 12;
    pub const THREAD_CREATED: u8 = 18;
}

/// Icon of a system message row (the TS components' phosphor icons).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemIcon {
    /// Green arrow right: member joined / was added.
    Join,
    /// Red arrow left: member left / was removed.
    Leave,
    Pin,
    Call,
    Edit,
    Thread,
    Follow,
}

impl SystemIcon {
    pub fn glyph(self) -> &'static str {
        match self {
            Self::Join => "→",
            Self::Leave => "←",
            Self::Pin => "📌",
            Self::Call => "📞",
            Self::Edit => "✎",
            Self::Thread => "🧵",
            Self::Follow => "📢",
        }
    }
}

/// `SystemMessageUtils.getGuildJoinMessagesPlaintext` (en-US catalogs), in
/// order; `{username}` is the join actor.
const GUILD_JOIN_MESSAGES: [&str; 17] = [
    "Glad you're here, {username}!",
    "Welcome, {username}! Make yourself at home.",
    "Hello, {username}! Nice to have you here.",
    "Hello, {username}! Jump in whenever you're ready.",
    "Hey {username}, great to see you here!",
    "Hey there, {username}! Hope you enjoy your stay.",
    "Hey, {username}, welcome aboard!",
    "Glad you made it, {username}!",
    "Welcome in, {username}!",
    "Welcome, {username}!",
    "Welcome, {username}! We're glad you're here.",
    "Welcome, {username}! Hope you enjoy your time here.",
    "Welcome, {username}! Your next conversation starts here.",
    "Welcome, {username}. We're happy to have you here.",
    "Great to see you, {username}! Welcome in.",
    "You're here, {username}! Good to have you with us.",
    "You've arrived, {username}! Let's get started.",
];

/// The guild-join template for a message id: `extractTimestamp(id) % 17`.
pub fn guild_join_template(message_id: Snowflake) -> &'static str {
    let ix = (message_id.timestamp_ms() % GUILD_JOIN_MESSAGES.len() as u64) as usize;
    GUILD_JOIN_MESSAGES[ix]
}

/// A system message: icon, plain text and the byte ranges shown in bold
/// (user names, like `SystemMessageUsername`).
#[derive(Debug, Clone, PartialEq)]
pub struct SystemText {
    pub icon: SystemIcon,
    pub text: String,
    pub bold: Vec<Range<usize>>,
}

/// Translates `id` and fills its `{name}` placeholders with `args`,
/// recording each argument's range.
fn fill(icon: SystemIcon, id: &str, args: &[(&str, &str)]) -> SystemText {
    let template = l10n::current().t(id);
    let mut text = String::with_capacity(template.len());
    let mut bold = Vec::new();
    let mut rest = template.as_ref();
    while let Some(open) = rest.find('{') {
        let Some(len) = rest[open..].find('}') else { break };
        let close = open + len;
        text.push_str(&rest[..open]);
        let name = rest[open + 1..close].trim();
        match args.iter().find(|(key, _)| *key == name).map(|(_, value)| *value) {
            Some(arg) => {
                let start = text.len();
                text.push_str(arg);
                bold.push(start..text.len());
            }
            None => text.push_str(&rest[open..=close]),
        }
        rest = &rest[close + 1..];
    }
    text.push_str(rest);
    SystemText { icon, text, bold }
}

/// `SystemMessageUtils.stringify` with the actor and the first mentioned
/// user in bold. `author` is the actor's display name; `mentioned` the
/// first mentioned user's name if known. `None` for message types that
/// render as normal messages.
pub fn system_text(m: &Message, author: &str, mentioned: Option<&str>) -> Option<SystemText> {
    use message_type::*;
    let content = m.content.as_str();
    let text = match (m.kind, mentioned) {
        (USER_JOIN, _) => fill(SystemIcon::Join, guild_join_template(m.id), &[("username", author)]),
        (CHANNEL_PINNED_MESSAGE, _) => fill(
            SystemIcon::Pin,
            "{username} pinned a message to this channel.",
            &[("username", author)],
        ),
        (RECIPIENT_ADD, Some(other)) => fill(
            SystemIcon::Join,
            "{username} added {userName} to the group.",
            &[("username", author), ("userName", other)],
        ),
        (RECIPIENT_ADD, None) => fill(
            SystemIcon::Join,
            "{username} added someone to the group.",
            &[("username", author)],
        ),
        (RECIPIENT_REMOVE, _) if m.mentions.first().is_some_and(|u| u.id == m.author.id) => {
            fill(SystemIcon::Leave, "{username} has left the group.", &[("username", author)])
        }
        (RECIPIENT_REMOVE, Some(other)) => fill(
            SystemIcon::Leave,
            "{username} removed {userName} from the group.",
            &[("username", author), ("userName", other)],
        ),
        (RECIPIENT_REMOVE, None) => fill(
            SystemIcon::Leave,
            "{username} removed someone from the group.",
            &[("username", author)],
        ),
        (CHANNEL_NAME_CHANGE, _) if !content.is_empty() => fill(
            SystemIcon::Edit,
            "{username} changed the channel name to {newName}.",
            &[("username", author), ("newName", content)],
        ),
        (CHANNEL_NAME_CHANGE, _) => {
            fill(SystemIcon::Edit, "{username} changed the channel name.", &[("username", author)])
        }
        (CHANNEL_ICON_CHANGE, _) => {
            fill(SystemIcon::Edit, "{username} changed the channel icon.", &[("username", author)])
        }
        (CALL, _) => fill(SystemIcon::Call, "{username} started a call.", &[("username", author)]),
        (CHANNEL_FOLLOW_ADD, _) => fill(
            SystemIcon::Follow,
            "{username} followed {name} into this channel. Messages published there will appear here.",
            &[("username", author), ("name", content)],
        ),
        (THREAD_CREATED, _) => fill(
            SystemIcon::Thread,
            "{username} started a thread: {threadName}",
            &[("username", author), ("threadName", content)],
        ),
        _ => return None,
    };
    Some(text)
}

/// Up to two leading characters of the first two words.
pub fn initials(name: &str) -> String {
    let out: String = name.split_whitespace().filter_map(|w| w.chars().next()).take(2).collect();
    if out.is_empty() { "?".to_owned() } else { out }
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;
    use serde_json::json;

    use super::*;

    fn message(id: u64, author: u64, ts: &str, kind: u8, flags: u64) -> Message {
        serde_json::from_value(json!({
            "id": id.to_string(),
            "channel_id": "5",
            "author": { "id": author.to_string(), "username": "u" },
            "content": "x",
            "timestamp": ts,
            "type": kind,
            "flags": flags,
        }))
        .expect("message fixture")
    }

    fn utc() -> FixedOffset {
        FixedOffset::east_opt(0).expect("offset")
    }

    fn group(prev: &Message, cur: &Message) -> bool {
        let tz = utc();
        let (pa, ca) = (message_time(prev, &tz), message_time(cur, &tz));
        starts_group(Some((prev, pa.as_ref())), cur, ca.as_ref())
    }

    #[test]
    fn grouping_follows_ts_rules() {
        let a = message(1, 7, "2026-11-18T10:00:00+00:00", 0, 0);
        assert!(starts_group::<FixedOffset>(None, &a, None));
        // Same author within 7 minutes: grouped.
        assert!(!group(&a, &message(2, 7, "2026-11-18T10:07:00+00:00", 0, 0)));
        // Over 7 minutes, other author, reply, system: new group.
        assert!(group(&a, &message(2, 7, "2026-11-18T10:07:01+00:00", 0, 0)));
        assert!(group(&a, &message(2, 8, "2026-11-18T10:01:00+00:00", 0, 0)));
        assert!(group(&a, &message(2, 7, "2026-11-18T10:01:00+00:00", 19, 0)));
        assert!(group(&a, &message(2, 7, "2026-11-18T10:01:00+00:00", 7, 0)));
        // Day boundary.
        let late = message(1, 7, "2026-11-18T23:59:00+00:00", 0, 0);
        assert!(group(&late, &message(2, 7, "2026-11-19T00:01:00+00:00", 0, 0)));
        // Suppressed notifications start a group.
        assert!(group(&a, &message(2, 7, "2026-11-18T10:01:00+00:00", 0, FLAG_SUPPRESS_NOTIFICATIONS)));
    }

    #[test]
    fn pending_rows_use_the_id_time() {
        let mut m = message(Snowflake::from_unix_ms(1_763_000_000_000).0, 7, "", 0, 0);
        m.timestamp.clear();
        let at = message_time(&m, &utc()).expect("time from id");
        assert_eq!(at.timestamp_millis(), 1_763_000_000_000);
    }

    /// Serializes tests that touch the process-wide format settings and the interface locale.
    static FORMAT_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn format_guard() -> std::sync::MutexGuard<'static, ()> {
        let guard = FORMAT_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset_format_settings();
        l10n::set_locale("en-US");
        guard
    }

    #[test]
    fn times_use_official_en_us_format() {
        let _guard = format_guard();
        let kst = FixedOffset::east_opt(9 * 3600).expect("offset");
        let now = kst.with_ymd_and_hms(2026, 11, 20, 20, 0, 0).single().expect("now");
        let parse = |s: &str| DateTime::parse_from_rfc3339(s).expect("ts").with_timezone(&kst);
        // 10:20 UTC is 19:20 in UTC+9.
        assert_eq!(format_message_time(&parse("2026-11-18T10:20:30+00:00"), &now), "11/18/2026, 7:20 PM");
        assert_eq!(format_message_time(&parse("2026-11-17T16:00:00+00:00"), &now), "11/18/2026, 1:00 AM");
        assert_eq!(format_short_time(&parse("2026-11-18T10:20:30+00:00")), "7:20 PM");
        assert_eq!(
            format_full_date_time_with_seconds(&parse("2026-11-18T10:20:30+00:00")),
            "Wednesday, November 18, 2026 7:20:30 PM"
        );
        assert_eq!(format_short_time(&parse("2026-11-17T16:00:00+00:00")), "1:00 AM");
    }

    #[test]
    fn message_time_is_relative_for_today_and_yesterday() {
        let _guard = format_guard();
        let now = utc().with_ymd_and_hms(2026, 11, 18, 20, 0, 0).single().expect("now");
        let today = utc().with_ymd_and_hms(2026, 11, 18, 9, 5, 0).single().expect("today");
        let yesterday = utc().with_ymd_and_hms(2026, 11, 17, 23, 59, 0).single().expect("yesterday");
        assert_eq!(format_message_time(&today, &now), "Today at 9:05 AM");
        assert_eq!(format_message_time(&yesterday, &now), "Yesterday at 11:59 PM");
        set_format_settings(2, 0, None);
        assert_eq!(format_message_time(&today, &now), "Today at 09:05");
        reset_format_settings();
    }

    #[test]
    fn time_format_setting_switches_the_clock_and_auto_follows_the_locale() {
        let _guard = format_guard();
        let at = utc().with_ymd_and_hms(2026, 11, 24, 14, 30, 7).single().expect("at");
        let now = utc().with_ymd_and_hms(2026, 12, 24, 0, 0, 0).single().expect("now");
        set_format_settings(1, 0, None);
        assert_eq!(format_short_time(&at), "2:30 PM");
        assert_eq!(format_message_time(&at, &now), "11/24/2026, 2:30 PM");
        set_format_settings(2, 0, None);
        assert_eq!(format_short_time(&at), "14:30");
        assert_eq!(format_message_time(&at, &now), "11/24/2026, 14:30");
        assert_eq!(format_full_date_time_with_seconds(&at), "Tuesday, November 24, 2026 14:30:07");
        // Auto: en-US 12-hour, en-GB and ja 24-hour, ko 12-hour.
        set_format_settings(0, 0, None);
        assert_eq!(format_short_time(&at), "2:30 PM");
        set_format_settings(0, 0, Some("en-GB"));
        assert_eq!(format_message_time(&at, &now), "24/11/2026, 14:30");
        set_format_settings(0, 0, Some("ja"));
        assert_eq!(format_message_time(&at, &now), "2026/11/24 14:30");
        set_format_settings(0, 0, Some("ko"));
        assert_eq!(format_message_time(&at, &now), "2026. 11. 24. 오후 2:30");
        reset_format_settings();
    }

    #[test]
    fn timestamp_presets_change_times_and_short_dates_but_not_day_dividers() {
        let _guard = format_guard();
        let at = utc().with_ymd_and_hms(2026, 11, 4, 14, 30, 7).single().expect("at");
        let now = utc().with_ymd_and_hms(2026, 12, 24, 0, 0, 0).single().expect("now");
        // ISO 8601 forces the 24-hour clock under the auto time format.
        set_format_settings(0, 1, None);
        assert_eq!(format_message_time(&at, &now), "2026-11-04 14:30");
        assert_eq!(format_short_date(&at), "2026-11-04");
        assert_eq!(format_full_date_time_with_seconds(&at), "2026-11-04 14:30:07");
        // ISO with an explicit 12-hour clock uses a two-digit hour.
        let morning = utc().with_ymd_and_hms(2026, 11, 4, 9, 5, 0).single().expect("morning");
        set_format_settings(1, 1, None);
        assert_eq!(format_message_time(&morning, &now), "2026-11-04 09:05 AM");
        set_format_settings(0, 2, None);
        assert_eq!(format_message_time(&at, &now), "04/11/2026 2:30 PM");
        assert_eq!(format_short_date(&at), "04/11/2026");
        set_format_settings(0, 3, None);
        assert_eq!(format_message_time(&at, &now), "11/04/2026 2:30 PM");
        assert_eq!(format_short_date(&at), "11/04/2026");
        assert_eq!(format_full_date(&at), "Wednesday, November 4, 2026");
        reset_format_settings();
    }

    #[test]
    fn regional_format_decides_the_divider_locale() {
        let _guard = format_guard();
        let sun = utc().with_ymd_and_hms(2026, 11, 22, 12, 0, 0).single().expect("date");
        set_format_settings(0, 0, Some("ko"));
        assert_eq!(format_full_date(&sun), "2026년 11월 22일 일요일");
        assert_eq!(format_short_date(&sun), "2026년 11월 22일");
        set_format_settings(0, 0, Some("system"));
        assert!(!formatting_locale().is_empty());
        reset_format_settings();
        assert_eq!(format_full_date(&sun), "Sunday, November 22, 2026");
    }

    #[test]
    fn images_fit_the_preview_box() {
        assert_eq!(fit_image(Some(800), Some(600)), (400., 300.));
        assert_eq!(fit_image(Some(1000), Some(200)), (400., 80.));
        assert_eq!(fit_image(Some(100), Some(900)), (33., 300.));
        assert_eq!(fit_image(Some(50), Some(40)), (50., 40.));
        assert_eq!(fit_image(None, Some(40)), (400., 300.));
        assert_eq!(fit_image(Some(0), Some(0)), (400., 300.));
    }

    #[test]
    fn full_dates_are_long_en_us() {
        let _guard = format_guard();
        let at = utc().with_ymd_and_hms(2026, 11, 18, 1, 17, 0).single().expect("date");
        assert_eq!(format_full_date(&at), "Wednesday, November 18, 2026");
        let at = utc().with_ymd_and_hms(2026, 1, 4, 0, 0, 0).single().expect("date");
        assert_eq!(format_full_date(&at), "Sunday, January 4, 2026");
    }

    #[test]
    fn date_dividers_localize_by_locale() {
        let _guard = format_guard();
        let sun = utc().with_ymd_and_hms(2026, 11, 22, 12, 0, 0).single().expect("date");
        assert_eq!(format_date_divider_for_locale(&sun, "ko"), "2026년 11월 22일 일요일");
        assert_eq!(format_date_divider_for_locale(&sun, "ko-KR"), "2026년 11월 22일 일요일");
        assert_eq!(format_date_divider_for_locale(&sun, "ja"), "2026年11月22日 (日)");
        assert_eq!(format_date_divider_for_locale(&sun, "ja-JP"), "2026年11月22日 (日)");
        assert_eq!(format_date_divider_for_locale(&sun, "zh-CN"), "2026年11月22日");
        assert_eq!(format_date_divider_for_locale(&sun, "zh-TW"), "2026年11月22日");
        assert_eq!(format_date_divider_for_locale(&sun, "de"), "Sonntag, 22. November 2026");
        assert_eq!(format_date_divider_for_locale(&sun, "fr"), "dimanche 22 novembre 2026");
        assert_eq!(format_date_divider_for_locale(&sun, "en-US"), "Sunday, November 22, 2026");

        // Switching l10n locale updates format_full_date too.
        l10n::set_locale("ko");
        assert_eq!(format_full_date(&sun), "2026년 11월 22일 일요일");
        l10n::set_locale("en-US");
        assert_eq!(format_full_date(&sun), "Sunday, November 22, 2026");
    }

    #[test]
    fn numbers_group_thousands_by_locale() {
        for locale in ["en-US", "ko", "ja", "zh-CN", "de", "fr"] {
            assert_eq!(format_number_for_locale(0, locale), "0");
            assert_eq!(format_number_for_locale(999, locale), "999");
        }
        assert_eq!(format_number_for_locale(1000, "en-US"), "1,000");
        assert_eq!(format_number_for_locale(1_234_567, "en-US"), "1,234,567");
        assert_eq!(format_number_for_locale(1000, "ko"), "1,000");
        assert_eq!(format_number_for_locale(1_234_567, "ja"), "1,234,567");
        assert_eq!(format_number_for_locale(1000, "de"), "1.000");
        assert_eq!(format_number_for_locale(1_234_567, "de"), "1.234.567");
        assert_eq!(format_number_for_locale(1000, "fr"), "1\u{202F}000");
        assert_eq!(format_number_for_locale(1_234_567, "fr"), "1\u{202F}234\u{202F}567");
        assert_eq!(format_number_for_locale(12_345, "ru"), "12\u{A0}345");
        assert_eq!(format_number_for_locale(1000, "es"), "1000");
        assert_eq!(format_number_for_locale(12_345, "es"), "12.345");
    }

    #[test]
    fn counts_follow_the_regional_format_setting() {
        let _guard = format_guard();
        set_format_settings(0, 0, Some("de"));
        assert_eq!(localized_count(1234), "1.234");
        set_format_settings(0, 0, Some("en-US"));
        assert_eq!(localized_count(1234), "1,234");
        set_format_settings(0, 0, Some("fr"));
        assert_eq!(localized_count(1234), "1\u{202F}234");
        reset_format_settings();
    }

    #[test]
    fn default_avatars_follow_the_user_id() {
        assert_eq!(default_avatar_index(Snowflake(6)), 0);
        assert_eq!(default_avatar_index(Snowflake(1_400_000_000_000_000_004)), 1_400_000_000_000_000_004 % 6);
    }

    fn system(kind: u8, ms: u64, content: &str, mentions: serde_json::Value) -> Message {
        serde_json::from_value(json!({
            "id": Snowflake::from_unix_ms(ms).0.to_string(),
            "channel_id": "5",
            "author": { "id": "7", "username": "u" },
            "content": content,
            "timestamp": "2026-11-18T01:17:00+00:00",
            "type": kind,
            "mentions": mentions,
        }))
        .expect("system fixture")
    }

    /// Bold ranges as `**...**`, for readable assertions.
    fn marked(t: &SystemText) -> String {
        let mut out = String::new();
        let mut at = 0;
        for r in &t.bold {
            out.push_str(&t.text[at..r.start]);
            out.push_str(&format!("**{}**", &t.text[r.clone()]));
            at = r.end;
        }
        out.push_str(&t.text[at..]);
        out
    }

    /// The join template is picked by `timestamp_ms % 17`, like
    /// `SystemMessageUtils.getGuildJoinMessage`.
    #[test]
    fn guild_join_text_is_picked_by_timestamp() {
        let base = 1_763_428_620_000 - 1_763_428_620_000 % 17;
        let join = |offset: u64| system(message_type::USER_JOIN, base + offset, "", json!([]));
        let text = system_text(&join(0), "tester2", None).expect("join");
        assert_eq!(text.icon, SystemIcon::Join);
        assert_eq!(marked(&text), "Glad you're here, **tester2**!");
        assert_eq!(
            marked(&system_text(&join(15), "tester2", None).expect("join")),
            "You're here, **tester2**! Good to have you with us."
        );
        // Names are not templates.
        assert_eq!(marked(&system_text(&join(17), "{1}_b", None).expect("join")), "Glad you're here, **{1}_b**!");
    }

    #[test]
    fn other_system_types_follow_stringify() {
        let s = |kind, content, mentions| {
            system_text(&system(kind, 1_763_428_620_000, content, mentions), "Ann", Some("Bob"))
        };
        let text = |kind, content| s(kind, content, json!([{ "id": "8", "username": "bob" }])).map(|t| marked(&t));
        assert_eq!(
            text(message_type::CHANNEL_PINNED_MESSAGE, "").as_deref(),
            Some("**Ann** pinned a message to this channel.")
        );
        assert_eq!(text(message_type::RECIPIENT_ADD, "").as_deref(), Some("**Ann** added **Bob** to the group."));
        assert_eq!(
            text(message_type::RECIPIENT_REMOVE, "").as_deref(),
            Some("**Ann** removed **Bob** from the group.")
        );
        let left = s(message_type::RECIPIENT_REMOVE, "", json!([{ "id": "7", "username": "u" }])).expect("left");
        assert_eq!((left.icon, marked(&left).as_str()), (SystemIcon::Leave, "**Ann** has left the group."));
        assert_eq!(
            text(message_type::CHANNEL_NAME_CHANGE, "new").as_deref(),
            Some("**Ann** changed the channel name to **new**.")
        );
        assert_eq!(text(message_type::CALL, "").as_deref(), Some("**Ann** started a call."));
        assert_eq!(text(message_type::THREAD_CREATED, "t").as_deref(), Some("**Ann** started a thread: **t**"));
        assert_eq!(text(0, "hi"), None);
        assert_eq!(text(19, "reply"), None);
    }

    #[test]
    fn initials_take_two_words() {
        assert_eq!(initials("Fluxer Rust Port"), "FR");
        assert_eq!(initials("  "), "?");
        assert_eq!(initials("한글 서버"), "한서");
    }
}
