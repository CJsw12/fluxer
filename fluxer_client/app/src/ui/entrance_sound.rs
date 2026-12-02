//! Settings -> Voice & video -> Entrance sound library: upload (file pick, trim, WAV slice),
//! rename, delete and preview (`EntranceSoundSection.tsx`, `useEntranceSound.ts`,
//! `EntranceSoundTrimmerModal.tsx`). The `Applies to` scope section and the combobox stay in
//! `settings/voice_video.rs`, which calls [`render_library_card`].
//!
//! Difference from the official app: the trimmer is an inline card with start/end sliders instead
//! of a waveform modal, and m4a/AAC files cannot be trimmed (rodio is built without AAC).

use std::io::Cursor;
use std::sync::Arc;

use base64::Engine as _;
use fluxer_client_core::rest::{EntranceSound, EntranceSoundScope};
use gpui_kit::base::{
    Slider, SliderIndicator, SliderThumb, SliderTrack,
    slider::{SliderEvent, SliderState},
};
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Icon, Sizable as _};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FontWeight, IntoElement, RenderOnce, SharedString, Subscription,
    WeakEntity, Window, div, prelude::*, px,
};
use rodio::Source as _;

use crate::backend::ErrorModalKind;
use crate::client_view::ClientView;
use crate::css_generated::slider as slider_css;
use crate::icons::AppIcon;
use crate::parity_probe::FlxExt as _;
use crate::theme::Theme;
use crate::ui::l10n;

/// `EntranceSoundConstants.ts`: clips per user, source file size, clip length and name length.
pub const MAX_PER_USER: usize = 8;
pub const MAX_BYTES: usize = 1024 * 1024;
pub const MAX_DURATION_MS: u32 = 5_200;
pub const MIN_DURATION_MS: u32 = 100;
pub const NAME_MAX_CHARS: usize = 32;
/// Trim sliders move in 0.1 s steps (the minimum clip length).
const TRIM_STEP_MS: u32 = 100;
/// Decoded sample cap (a 1 MiB source never gets near it).
const MAX_DECODED_SAMPLES: usize = 24_000_000;
const EXTENSIONS: [&str; 4] = ["mp3", "ogg", "m4a", "wav"];

/// Decoded source audio (interleaved f32 samples).
pub struct Clip {
    channels: u16,
    sample_rate: u32,
    samples: Vec<f32>,
}

impl Clip {
    pub fn duration_ms(&self) -> u32 {
        let frames = self.samples.len() / usize::from(self.channels.max(1));
        u32::try_from(frames as u64 * 1000 / u64::from(self.sample_rate.max(1))).unwrap_or(u32::MAX)
    }

    /// The `[start_ms, end_ms)` slice as a 16-bit PCM WAV at the source sample rate. A slice
    /// over 1 MiB is mixed down to mono once before giving up (`EntranceSoundTrimmerModal`).
    pub fn slice_wav(&self, start_ms: u32, end_ms: u32) -> Result<Vec<u8>, String> {
        let channels = usize::from(self.channels.max(1));
        let frame_at = |ms: u32| (u64::from(ms) * u64::from(self.sample_rate) / 1000) as usize;
        let total_frames = self.samples.len() / channels;
        let start = frame_at(start_ms).min(total_frames);
        let end = frame_at(end_ms).min(total_frames);
        if end <= start {
            return Err("The selection is empty".to_owned());
        }
        let slice = &self.samples[start * channels..end * channels];
        let wav = encode_wav(self.channels, self.sample_rate, slice);
        if wav.len() <= MAX_BYTES || channels == 1 {
            return if wav.len() <= MAX_BYTES { Ok(wav) } else { Err(too_large_message()) };
        }
        let mono: Vec<f32> = slice.chunks_exact(channels).map(|frame| frame.iter().sum::<f32>() / channels as f32).collect();
        let wav = encode_wav(1, self.sample_rate, &mono);
        if wav.len() <= MAX_BYTES { Ok(wav) } else { Err(too_large_message()) }
    }
}

fn too_large_message() -> String {
    l10n::tr("The trimmed clip is too large. Shorten the selection.")
}

/// 16-bit PCM RIFF/WAVE.
pub fn encode_wav(channels: u16, sample_rate: u32, samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&(sample_rate * u32::from(channels) * 2).to_le_bytes());
    out.extend_from_slice(&(channels * 2).to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        out.extend_from_slice(&((sample.clamp(-1.0, 1.0) * 32767.0).round() as i16).to_le_bytes());
    }
    out
}

/// Decodes a picked file (PCM WAV directly, mp3/ogg through rodio). m4a/AAC fails here.
pub fn decode_clip(bytes: Vec<u8>) -> Result<Clip, String> {
    if let Ok((channels, sample_rate, samples)) = crate::tts::parse_pcm_wav(&bytes)
        && channels > 0
        && sample_rate > 0
        && !samples.is_empty()
    {
        return Ok(Clip { channels, sample_rate, samples });
    }
    let decoder = rodio::Decoder::try_from(Cursor::new(bytes)).map_err(|err| format!("{err}"))?;
    let channels = decoder.channels().get();
    let sample_rate = decoder.sample_rate().get();
    let samples: Vec<f32> = decoder.take(MAX_DECODED_SAMPLES).collect();
    if samples.is_empty() {
        return Err("The audio file has no samples".to_owned());
    }
    Ok(Clip { channels, sample_rate, samples })
}

/// `EntranceSoundClientValidators.ts`: size and extension.
pub fn validate_file(file_name: &str, size: usize) -> Result<(), ErrorModalKind> {
    if size > MAX_BYTES {
        return Err(ErrorModalKind::EntranceSoundRejected { too_large: true });
    }
    let extension = file_name.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default();
    if !EXTENSIONS.contains(&extension.as_str()) {
        return Err(ErrorModalKind::EntranceSoundRejected { too_large: false });
    }
    Ok(())
}

/// Library name proposed for an upload: the file name without extension, at most 32 characters.
pub fn derive_name(file_name: &str) -> String {
    let stem = file_name.rsplit_once('.').map_or(file_name, |(stem, _)| stem).trim();
    let name: String = stem.chars().take(NAME_MAX_CHARS).collect();
    if name.is_empty() { "Entrance sound".to_owned() } else { name }
}

pub fn format_duration(ms: u64) -> String {
    format!("{:.1}s", ms as f64 / 1000.0)
}

/// The inline trimmer state (a picked file, its decoded audio and the chosen range).
pub struct TrimDraft {
    serial: u32,
    name: String,
    clip: Arc<Clip>,
    start_ms: u32,
    end_ms: u32,
}

impl TrimDraft {
    fn total_ms(&self) -> u32 {
        self.clip.duration_ms().max(MIN_DURATION_MS)
    }

    /// Moves the start; the end follows to keep 0.1 s..5.2 s.
    fn set_start(&mut self, value: u32) {
        let total = self.total_ms();
        self.start_ms = value.min(total.saturating_sub(MIN_DURATION_MS));
        if self.end_ms < self.start_ms + MIN_DURATION_MS {
            self.end_ms = self.start_ms + MIN_DURATION_MS;
        }
        if self.end_ms - self.start_ms > MAX_DURATION_MS {
            self.end_ms = self.start_ms + MAX_DURATION_MS;
        }
        self.end_ms = self.end_ms.min(total);
    }

    /// Moves the end; the start follows to keep 0.1 s..5.2 s.
    fn set_end(&mut self, value: u32) {
        let total = self.total_ms();
        self.end_ms = value.clamp(MIN_DURATION_MS, total);
        if self.end_ms < self.start_ms + MIN_DURATION_MS {
            self.start_ms = self.end_ms.saturating_sub(MIN_DURATION_MS);
        }
        if self.end_ms - self.start_ms > MAX_DURATION_MS {
            self.start_ms = self.end_ms - MAX_DURATION_MS;
        }
    }
}

pub struct RenameState {
    id: String,
    input: Entity<InputState>,
    _subscription: Subscription,
}

/// UI state of the library card (lives on `ClientView`, not in the settings modal).
#[derive(Default)]
pub struct EntranceSoundUi {
    draft: Option<TrimDraft>,
    rename: Option<RenameState>,
    busy: bool,
    serial: u32,
}

impl ClientView {
    /// "Upload new": library-full check, file picker, validation, decode, then the trimmer.
    pub(crate) fn pick_entrance_sound_file(&mut self, cx: &mut Context<Self>) {
        if self.entrance_sound_library.sounds.len() >= MAX_PER_USER {
            self.open_error_modal(ErrorModalKind::EntranceSoundLibraryFull { max: MAX_PER_USER }, cx);
            return;
        }
        let picked = cx.prompt_for_paths(gpui_kit::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(l10n::tr("Upload new").into()),
        });
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(Some(mut paths))) => paths.pop(),
                Ok(Ok(None)) | Err(_) => None,
                Ok(Err(err)) => {
                    tracing::warn!(%err, "entrance sound file picker failed");
                    None
                }
            };
            let Some(path) = path else { return };
            let _ = this.update(cx, |view, cx| view.open_entrance_trimmer(&path, cx));
        })
        .detach();
    }

    pub(crate) fn open_entrance_trimmer(&mut self, path: &std::path::Path, cx: &mut Context<Self>) {
        let file_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let size = std::fs::metadata(path).map(|m| m.len() as usize).unwrap_or(usize::MAX);
        if let Err(kind) = validate_file(&file_name, size) {
            tracing::warn!(file = %file_name, ?kind, "entrance sound file rejected");
            self.open_error_modal(kind, cx);
            return;
        }
        let loaded = std::fs::read(path).map_err(|err| err.to_string()).and_then(decode_clip);
        let clip = match loaded {
            Ok(clip) => clip,
            Err(err) => {
                tracing::warn!(%err, file = %file_name, "entrance sound file rejected");
                let message = if file_name.to_ascii_lowercase().ends_with(".m4a") {
                    l10n::tr("M4A files cannot be trimmed in this app. Use an MP3, OGG or WAV file.")
                } else {
                    l10n::tr("This audio file could not be read.")
                };
                self.show_error_toast(message, cx);
                return;
            }
        };
        let total = clip.duration_ms().max(MIN_DURATION_MS);
        self.entrance_sound_ui.serial = self.entrance_sound_ui.serial.wrapping_add(1);
        self.entrance_sound_ui.draft = Some(TrimDraft {
            serial: self.entrance_sound_ui.serial,
            name: derive_name(&file_name),
            clip: Arc::new(clip),
            start_ms: 0,
            end_ms: total.min(MAX_DURATION_MS),
        });
        cx.notify();
    }

    /// Measurement mode (`probe_app`): moves the trimmer range of the open draft.
    pub(crate) fn probe_entrance_trim_set(&mut self, start_ms: Option<u32>, end_ms: Option<u32>, cx: &mut Context<Self>) {
        if let Some(draft) = self.entrance_sound_ui.draft.as_mut() {
            if let Some(end) = end_ms {
                draft.set_end(end);
            }
            if let Some(start) = start_ms {
                draft.set_start(start);
            }
            cx.notify();
        }
    }

    /// Measurement mode (`probe_app`): library, trimmer and playback counters.
    pub(crate) fn probe_entrance_state(&self) -> serde_json::Value {
        let draft = self.entrance_sound_ui.draft.as_ref().map(|d| {
            serde_json::json!({"name": d.name, "total_ms": d.total_ms(), "start_ms": d.start_ms, "end_ms": d.end_ms})
        });
        let sounds: Vec<_> = self
            .entrance_sound_library
            .sounds
            .iter()
            .map(|s| serde_json::json!({"id": s.id, "name": s.name, "duration_ms": s.duration_ms, "size_bytes": s.size_bytes, "url": s.url}))
            .collect();
        serde_json::json!({
            "ok": true,
            "sounds": sounds,
            "draft": draft,
            "own_requests_ok": crate::notify::entrance::REQUESTS_OK.load(std::sync::atomic::Ordering::Relaxed),
            "own_request_error": crate::notify::entrance::REQUEST_ERROR.lock().map(|e| e.clone()).unwrap_or_default(),
            "own_requests_failed": crate::notify::entrance::REQUESTS_FAILED.load(std::sync::atomic::Ordering::Relaxed),
            "remote_events": crate::notify::entrance::EVENTS.load(std::sync::atomic::Ordering::Relaxed),
            "remote_played": crate::notify::entrance::STARTED.load(std::sync::atomic::Ordering::Relaxed),
            "remote_failed": crate::notify::entrance::FAILED.load(std::sync::atomic::Ordering::Relaxed),
            "last_event": crate::notify::entrance::last_event(),
            "event_log": crate::notify::entrance::event_log(),
        })
    }

    fn preview_entrance_trim(&mut self) {
        let Some(draft) = &self.entrance_sound_ui.draft else { return };
        match draft.clip.slice_wav(draft.start_ms, draft.end_ms) {
            Ok(wav) => crate::notify::entrance::play_in_background(Arc::new(wav), self.prefs.data.voice_output_volume),
            Err(err) => tracing::debug!(%err, "entrance sound trim preview failed"),
        }
    }

    /// Plays a library clip at the output volume (`previewSound`).
    fn preview_library_sound(&self, sound: &EntranceSound) {
        self.backend.play_entrance_sound_clip(sound.url.clone(), sound.hash.clone(), self.prefs.data.voice_output_volume);
    }

    fn upload_entrance_trim(&mut self, scope: EntranceSoundScope, cx: &mut Context<Self>) {
        if self.entrance_sound_ui.busy {
            return;
        }
        let Some(draft) = &self.entrance_sound_ui.draft else { return };
        let wav = match draft.clip.slice_wav(draft.start_ms, draft.end_ms) {
            Ok(wav) => wav,
            Err(err) => {
                self.show_error_toast(err, cx);
                return;
            }
        };
        let name = draft.name.clone();
        self.entrance_sound_ui.busy = true;
        let task = self.backend.upload_entrance_sound(name, base64::engine::general_purpose::STANDARD.encode(wav));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|err| Err(err.to_string()));
            let _ = this.update(cx, |view, cx| {
                view.entrance_sound_ui.busy = false;
                match result {
                    Ok(sound) => {
                        view.entrance_sound_ui.draft = None;
                        view.select_entrance_sound(scope, Some(sound.id), cx);
                        view.show_toast(l10n::tr("Entrance sound saved"), cx);
                    }
                    Err(err) => view.show_error_toast(err, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_entrance_rename(&mut self, sound: &EntranceSound, window: &mut Window, cx: &mut Context<Self>) {
        let initial = sound.name.clone();
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(&initial, window, cx);
            state
        });
        let id = sound.id.clone();
        let subscription = cx.subscribe_in(&input, window, |this: &mut Self, _, ev: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = ev {
                this.submit_entrance_rename(cx);
            }
        });
        self.entrance_sound_ui.rename = Some(RenameState { id, input, _subscription: subscription });
        cx.notify();
    }

    fn submit_entrance_rename(&mut self, cx: &mut Context<Self>) {
        let Some(rename) = &self.entrance_sound_ui.rename else { return };
        let name: String = rename.input.read(cx).value().trim().chars().take(NAME_MAX_CHARS).collect();
        let id = rename.id.clone();
        self.entrance_sound_ui.rename = None;
        if name.is_empty() {
            cx.notify();
            return;
        }
        let task = self.backend.rename_entrance_sound(id, name);
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|err| Err(err.to_string()));
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => view.refresh_entrance_sounds(cx),
                Err(err) => view.show_error_toast(err, cx),
            });
        })
        .detach();
        cx.notify();
    }

    /// Delete with a confirm dialog (removes the clip and every scope selection pointing at it).
    fn request_delete_entrance_sound(&mut self, sound: &EntranceSound, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        let id = sound.id.clone();
        let description = l10n::tr_args(
            "Delete \"{name}\" from your entrance sound library? This cannot be undone.",
            &[("name", &sound.name)],
        );
        window.open_alert_dialog(cx, move |alert, window, _| {
            let margin_top = crate::ui::alert_center::alert_margin_top_min(window, &description, 0.0, 200.0);
            let view = view.clone();
            let id = id.clone();
            alert
                .confirm()
                .margin_top(margin_top)
                .width(px(440.))
                .min_h(px(200.))
                .title(l10n::tr("Delete entrance sound"))
                .description(description.clone())
                .ok_text(l10n::tr("Delete"))
                .ok_variant(ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    let id = id.clone();
                    let _ = view.update(cx, |v, cx| v.delete_entrance_sound(id, cx));
                    true
                })
        });
    }

    fn delete_entrance_sound(&mut self, id: String, cx: &mut Context<Self>) {
        let task = self.backend.delete_entrance_sound(id);
        cx.spawn(async move |this, cx| {
            let result = task.await.unwrap_or_else(|err| Err(err.to_string()));
            let _ = this.update(cx, |view, cx| match result {
                Ok(()) => {
                    view.refresh_entrance_sounds(cx);
                    view.show_toast(l10n::tr("Entrance sound removed"), cx);
                }
                Err(err) => view.show_error_toast(err, cx),
            });
        })
        .detach();
    }
}

/// One start/end trim slider in 0.1 s steps.
#[derive(IntoElement)]
struct TrimSlider {
    id: &'static str,
    serial: u32,
    label: String,
    value: u32,
    total: u32,
    theme: Theme,
    view: WeakEntity<ClientView>,
    is_start: bool,
}

impl RenderOnce for TrimSlider {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let total = self.total.max(TRIM_STEP_MS * 2);
        let is_start = self.is_start;
        let view = self.view.clone();
        let state = window.use_keyed_state((self.id, self.serial), cx, |window, cx| {
            cx.subscribe_in(&cx.entity(), window, move |_, _, event: &SliderEvent, _, cx| {
                let (SliderEvent::Change(value) | SliderEvent::Release(value)) = event;
                let next = (value.end() as u32 / TRIM_STEP_MS) * TRIM_STEP_MS;
                let _ = view.update(cx, |view, cx| {
                    if let Some(draft) = view.entrance_sound_ui.draft.as_mut() {
                        if is_start { draft.set_start(next) } else { draft.set_end(next) }
                        cx.notify();
                    }
                });
            })
            .detach();
            SliderState::new().min(0.).max(total as f32).step(TRIM_STEP_MS as f32).default_value(self.value as f32)
        });
        if state.read(cx).value().end() != self.value as f32 {
            state.update(cx, |state, cx| state.set_value(self.value as f32, window, cx));
        }
        let track_color = self.theme.background_modifier_accent.blend(self.theme.muted_foreground.opacity(0.45));
        let thumb = gpui_kit::relative(state.read(cx).percentage().end);
        div()
            .w_full()
            .h(px(slider_css::SLIDER_CONTROL_HEIGHT + 8.))
            .child(
                Slider::new(&state)
                    .accessibility_label(self.label)
                    .relative()
                    .h(px(slider_css::SLIDER_CONTROL_HEIGHT))
                    .w_full()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .absolute()
                            .w_full()
                            .h(px(slider_css::TRACK_HEIGHT))
                            .rounded(px(slider_css::TRACK_BORDER_RADIUS))
                            .bg(track_color),
                    )
                    .child(
                        div()
                            .absolute()
                            .w(thumb)
                            .h(px(slider_css::TRACK_HEIGHT))
                            .rounded(px(slider_css::TRACK_BORDER_RADIUS))
                            .bg(self.theme.brand),
                    )
                    .child(
                        SliderTrack::new(&state).absolute().left(gpui_kit::relative(0.)).right(gpui_kit::relative(0.)).h_full().flex().items_center().child(
                            SliderIndicator::new(&state).relative().w_full().h(px(slider_css::TRACK_HEIGHT)).child(
                                SliderThumb::new(&state)
                                    .absolute()
                                    .top(px(-5.))
                                    .left(thumb)
                                    .ml(px(-8.))
                                    .w(px(slider_css::GRABBER_WIDTH))
                                    .h(px(slider_css::GRABBER_HEIGHT))
                                    .rounded(px(slider_css::GRABBER_BORDER_RADIUS))
                                    .bg(self.theme.foreground)
                                    .border(px(slider_css::GRABBER_BORDER_WIDTH))
                                    .border_color(self.theme.background_tertiary),
                            ),
                        ),
                    ),
            )
    }
}

#[inline(never)]
fn render_trimmer(
    view: &ClientView,
    draft: &TrimDraft,
    scope: EntranceSoundScope,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let weak = cx.weak_entity();
    let total = draft.total_ms();
    let selected = draft.end_ms - draft.start_ms;
    let busy = view.entrance_sound_ui.busy;
    let label = |text: String| div().text_xs().text_color(theme.muted_foreground).child(text);
    div()
        .id("settings-entrance-trimmer")
        .w_full()
        .p(px(12.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.background_modifier_accent)
        .bg(theme.background)
        .flex()
        .flex_col()
        .gap(px(6.))
        .child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(theme.foreground).child(draft.name.clone()))
                .child(label(format!(
                    "{} / {}",
                    format_duration(u64::from(selected)),
                    format_duration(u64::from(MAX_DURATION_MS))
                ))),
        )
        .child(label(format!("{} {}", l10n::tr("Start"), format_duration(u64::from(draft.start_ms)))))
        .child(TrimSlider {
            id: "entrance-trim-start",
            serial: draft.serial,
            label: l10n::tr("Start"),
            value: draft.start_ms,
            total,
            theme: theme.clone(),
            view: weak.clone(),
            is_start: true,
        })
        .child(label(format!("{} {}", l10n::tr("End"), format_duration(u64::from(draft.end_ms)))))
        .child(TrimSlider {
            id: "entrance-trim-end",
            serial: draft.serial,
            label: l10n::tr("End"),
            value: draft.end_ms,
            total,
            theme: theme.clone(),
            view: weak,
            is_start: false,
        })
        .child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("settings-entrance-trim-preview")
                        .flx("user.entrance-sound-section.trim-preview")
                        .ghost()
                        .small()
                        .icon(AppIcon::SpeakerHigh)
                        .label(l10n::tr("Preview"))
                        .on_click(cx.listener(|view, _, _, _| view.preview_entrance_trim())),
                )
                .child(
                    Button::new("settings-entrance-trim-cancel")
                        .flx("user.entrance-sound-section.trim-cancel")
                        .ghost()
                        .small()
                        .label(l10n::tr("Cancel"))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.entrance_sound_ui.draft = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("settings-entrance-trim-save")
                        .flx("user.entrance-sound-section.trim-save")
                        .small()
                        .disabled(busy)
                        .label(l10n::tr("Save"))
                        .on_click(cx.listener(move |view, _, _, cx| view.upload_entrance_trim(scope, cx))),
                ),
        )
        .into_any_element()
}

/// Scope a sound is inherited from when `scope` has no sound of its own (`resolve` order).
pub(crate) fn inherited_from(
    library: &fluxer_client_core::rest::EntranceSoundLibrary,
    scope: EntranceSoundScope,
) -> Option<EntranceSoundScope> {
    if library.direct(scope).is_some() {
        return None;
    }
    match scope {
        EntranceSoundScope::Community(_) => [EntranceSoundScope::Communities, EntranceSoundScope::Global]
            .into_iter()
            .find(|candidate| library.direct(*candidate).is_some()),
        EntranceSoundScope::Communities | EntranceSoundScope::DirectMessages => {
            library.direct(EntranceSoundScope::Global).map(|_| EntranceSoundScope::Global)
        }
        EntranceSoundScope::Global => None,
    }
}

/// Official `previewButton`: 32px bordered square with a speaker icon.
#[inline(never)]
fn preview_button(
    id: impl Into<gpui_kit::ElementId>,
    flx: &'static str,
    icon_px: f32,
    sound: EntranceSound,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> impl IntoElement {
    let hover = theme.hover_bg;
    div()
        .id(id)
        .size(px(32.))
        .flex_none()
        .rounded(px(6.))
        .border_1()
        .border_color(theme.background_modifier_accent)
        .bg(theme.form_surface_background)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .flx(flx)
        .on_click(cx.listener(move |view, _, _, _| view.preview_library_sound(&sound)))
        .child(Icon::new(AppIcon::SpeakerHigh).with_size(px(icon_px)).text_color(theme.text_secondary))
}

/// Name and duration column of a sound card (`soundInfo`).
fn sound_info(name: SharedString, detail: String, theme: &Theme) -> gpui_kit::Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(1.))
        .flx("user.entrance-sound-section.sound-info")
        .child(
            div()
                .text_size(px(13.))
                .line_height(px(18.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.foreground)
                .flx("user.entrance-sound-section.sound-file-name")
                .child(name),
        )
        .child(
            div()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(theme.muted_foreground)
                .flx("user.entrance-sound-section.sound-duration")
                .child(detail),
        )
}

/// The sound a scope plays: preview button, name, duration and the `Set here` / `Inherited` status.
#[inline(never)]
fn render_current_sound(
    sound: &EntranceSound,
    inherited: Option<EntranceSoundScope>,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let direct = inherited.is_none();
    let online = crate::ui::member_list::status_color(fluxer_client_core::state::Status::Online, theme);
    let mut badge = div()
        .flex()
        .items_center()
        .rounded_full()
        .border_1()
        .px(px(8.))
        .py(px(3.))
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .flx("user.entrance-sound-section.scope-badge");
    badge = if direct {
        badge
            .border_color(gpui_kit::hsla(0., 0., 0., 0.))
            .bg(online.opacity(0.15))
            .text_color(online)
            .child(l10n::tr("Set here"))
    } else {
        badge
            .border_color(theme.background_modifier_accent)
            .text_color(theme.muted_foreground)
            .child(l10n::tr("Inherited"))
    };
    let mut status = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .justify_end()
        .self_center()
        .gap(px(6.))
        .max_w(gpui_kit::relative(0.45))
        .flx("user.entrance-sound-section.sound-status")
        .child(badge);
    if let Some(scope) = inherited {
        let label = crate::ui::settings::voice_video::entrance_scope_texts(scope, None).0;
        status = status.child(
            div()
                .text_size(px(13.))
                .line_height(px(19.2))
                .text_color(theme.muted_foreground)
                .flx("user.entrance-sound-section.inherited-text")
                .child(l10n::tr_args("Inherited from {label}", &[("label", &label)])),
        );
    }
    div()
        .w_full()
        .p(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme.background_modifier_accent)
        .bg(theme.entrance_sound_panel)
        .flx("user.entrance-sound-section.sound-card")
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .justify_between()
                .gap(px(10.))
                .flx("user.entrance-sound-section.sound-card-content")
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .flx("user.entrance-sound-section.sound-card-main")
                        .child(preview_button(
                            "settings-entrance-current-preview",
                            "user.entrance-sound-section.preview-button",
                            20.,
                            sound.clone(),
                            theme,
                            cx,
                        ))
                        .child(sound_info(sound.name.clone().into(), format_duration(sound.duration_ms), theme)),
                )
                .child(status),
        )
        .into_any_element()
}

/// One library row: preview, name with duration (and `Active`), rename and delete.
#[inline(never)]
fn render_library_row(
    view: &ClientView,
    sound: &EntranceSound,
    active: bool,
    first: bool,
    ix: usize,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let renaming = view.entrance_sound_ui.rename.as_ref().filter(|r| r.id == sound.id);
    let duration = format_duration(sound.duration_ms);
    let sub = if active { format!("{duration} · {}", l10n::tr("Active")) } else { duration };
    let rename_sound = sound.clone();
    let delete_sound = sound.clone();
    let hover = theme.hover_bg;
    let info = match renaming {
        Some(rename) => div().flex_1().child(Input::new(&rename.input)).into_any_element(),
        None => sound_info(sound.name.clone().into(), sub, theme).into_any_element(),
    };
    let actions = if renaming.is_some() {
        div()
            .flex()
            .flex_row()
            .gap(px(4.))
            .child(
                Button::new(("settings-entrance-rename-save", ix))
                    .flx("user.entrance-sound-section.rename-save")
                    .small()
                    .label(l10n::tr("Save"))
                    .on_click(cx.listener(|view, _, _, cx| view.submit_entrance_rename(cx))),
            )
            .child(
                Button::new(("settings-entrance-rename-cancel", ix))
                    .flx("user.entrance-sound-section.rename-cancel")
                    .ghost()
                    .small()
                    .label(l10n::tr("Cancel"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.entrance_sound_ui.rename = None;
                        cx.notify();
                    })),
            )
            .into_any_element()
    } else {
        let icon_button = |id: &'static str, flx: &'static str, icon: AppIcon, color: gpui_kit::Hsla| {
            div()
                .id((id, ix))
                .size(px(32.))
                .flex_none()
                .rounded(px(6.))
                .border_1()
                .border_color(gpui_kit::hsla(0., 0., 0., 0.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover))
                .flx(flx)
                .child(Icon::new(icon).with_size(px(16.)).text_color(color))
        };
        div()
            .flex()
            .flex_row()
            .gap(px(4.))
            .child(
                icon_button(
                    "settings-entrance-rename",
                    "user.entrance-sound-section.library-rename",
                    AppIcon::PencilSimple,
                    theme.text_secondary,
                )
                .on_click(cx.listener(move |view, _, window, cx| view.begin_entrance_rename(&rename_sound, window, cx))),
            )
            .child(
                icon_button(
                    "settings-entrance-delete",
                    "user.entrance-sound-section.library-delete",
                    AppIcon::Trash,
                    theme.danger,
                )
                .on_click(cx.listener(move |view, _, window, cx| {
                    view.request_delete_entrance_sound(&delete_sound, window, cx);
                })),
            )
            .into_any_element()
    };
    div()
        .w_full()
        .px(px(10.))
        .py(px(8.))
        .when(!first, |d| d.border_t_1().border_color(theme.background_modifier_accent))
        .flx("user.entrance-sound-section.library-row")
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .flx("user.entrance-sound-section.sound-card-content")
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .flx("user.entrance-sound-section.sound-card-main")
                        .child(preview_button(
                            ("settings-entrance-library-preview", ix),
                            "user.entrance-sound-section.library-preview",
                            18.,
                            sound.clone(),
                            theme,
                            cx,
                        ))
                        .child(info),
                )
                .child(actions),
        )
        .into_any_element()
}

/// The library part of the entrance sound section (`EntranceSoundSection.tsx`): the sound the scope
/// plays (or the empty state), "Upload new" with the `n of 8` count, the inline trimmer and the
/// bordered library list.
#[inline(never)]
pub(crate) fn render_library_card(
    view: &ClientView,
    scope: EntranceSoundScope,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    let library = &view.entrance_sound_library;
    let direct = library.direct(scope);
    let resolved = library.resolve(scope);
    let count = library.sounds.len();
    let busy = view.entrance_sound_ui.busy;
    let mut card = div().w_full().flex().flex_col().gap(px(10.));
    card = match resolved {
        Some(sound) => card.child(render_current_sound(sound, inherited_from(library, scope), theme, cx)),
        None => card.child(
            div().w_full().py(px(8.)).flx("user.entrance-sound-section.empty-state").child(
                div()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .flx("user.entrance-sound-section.empty-state-title")
                    .child(l10n::tr("No entrance sound set here")),
            ),
        ),
    };
    card = card.child(
        div()
            .w_full()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .flx("user.entrance-sound-section.actions")
            .child(
                Button::new("settings-entrance-upload")
                    .flx("user.entrance-sound-section.action-button.open-upload-dialog")
                    .primary()
                    .h(px(36.))
                    .icon(AppIcon::UploadSimpleFill)
                    .disabled(busy)
                    .label(l10n::tr("Upload new"))
                    .on_click(cx.listener(|view, _, _, cx| view.pick_entrance_sound_file(cx))),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(20.))
                    .text_color(theme.muted_foreground)
                    .flx("user.entrance-sound-section.library-count")
                    .child(l10n::tr_args(
                        "Library: {count} of {max}",
                        &[("count", &count.to_string()), ("max", &MAX_PER_USER.to_string())],
                    )),
            ),
    );
    if let Some(draft) = &view.entrance_sound_ui.draft {
        card = card.child(render_trimmer(view, draft, scope, theme, cx));
    }
    if !library.sounds.is_empty() {
        card = card.child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(8.))
                .border_1()
                .border_color(theme.background_modifier_accent)
                .bg(theme.form_surface_background)
                .flx("user.entrance-sound-section.library")
                .children(library.sounds.iter().enumerate().map(|(ix, sound)| {
                    let active = direct.is_some_and(|d| d.id == sound.id);
                    render_library_row(view, sound, active, ix == 0, ix, theme, cx)
                })),
        );
    }
    card.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: u32, channels: u16, seconds: u32) -> Clip {
        let frames = (rate * seconds) as usize;
        let samples = (0..frames * usize::from(channels)).map(|i| ((i as f32) * 0.01).sin() * 0.5).collect();
        Clip { channels, sample_rate: rate, samples }
    }

    #[test]
    fn wav_slice_round_trips_through_the_pcm_parser() {
        let clip = tone(8_000, 2, 3);
        assert_eq!(clip.duration_ms(), 3_000);
        let wav = clip.slice_wav(500, 1_500).unwrap();
        let (channels, rate, samples) = crate::tts::parse_pcm_wav(&wav).unwrap();
        assert_eq!((channels, rate, samples.len()), (2, 8_000, 16_000));
    }

    #[test]
    fn oversized_slice_is_mixed_down_then_rejected() {
        // 5.2 s of 192 kHz stereo is ~3.9 MB, mono ~2 MB: both over 1 MiB.
        let clip = tone(192_000, 2, 6);
        assert!(clip.slice_wav(0, 5_200).is_err());
        // 48 kHz stereo 5.2 s is ~998 KB and fits.
        let clip = tone(48_000, 2, 6);
        assert!(clip.slice_wav(0, 5_200).unwrap().len() <= MAX_BYTES);
    }

    #[test]
    fn trim_range_keeps_official_limits() {
        let mut draft = TrimDraft { serial: 1, name: String::new(), clip: Arc::new(tone(1_000, 1, 20)), start_ms: 0, end_ms: 5_200 };
        draft.set_start(10_000);
        assert_eq!((draft.start_ms, draft.end_ms), (10_000, 10_100));
        draft.set_end(10_050);
        assert_eq!((draft.start_ms, draft.end_ms), (9_950, 10_050));
        draft.set_end(20_000);
        assert_eq!((draft.start_ms, draft.end_ms), (14_800, 20_000));
        draft.set_start(19_990);
        assert_eq!((draft.start_ms, draft.end_ms), (19_900, 20_000));
    }

    #[test]
    fn file_validation_and_names_follow_the_official_rules() {
        assert!(validate_file("a.MP3", 10).is_ok());
        assert!(validate_file("a.flac", 10).is_err());
        assert!(validate_file("a.wav", MAX_BYTES + 1).is_err());
        assert_eq!(derive_name("my cool entrance sound that is very long.wav").chars().count(), NAME_MAX_CHARS);
        assert_eq!(derive_name(".wav"), "Entrance sound");
    }
}
