//! OS audio input/output device enumeration via `cpal`.

use std::time::Duration;

use cpal::traits::{DeviceTrait as _, HostTrait as _};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::{AnyElement, Context, Task, div, prelude::*, px};

use crate::client_view::ClientView;
use crate::theme::Theme;
use crate::ui::l10n;

/// Enumerated OS audio input and output device names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AudioDeviceLists {
    pub input_devices: Vec<String>,
    pub output_devices: Vec<String>,
    /// Windows default endpoint names, shown as `System default (name)`.
    pub(crate) default_input: Option<String>,
    pub(crate) default_output: Option<String>,
    pub(crate) scanned: bool,
    pub(crate) suggestions: Vec<DeviceSuggestion>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeviceSuggestion {
    pub(crate) input: bool,
    pub(crate) name: String,
}

/// Trims, drops empty names, deduplicates, and sorts device names lexicographically.
pub(crate) fn normalize_device_names<I: IntoIterator<Item = String>>(names: I) -> Vec<String> {
    let mut normalized: Vec<String> = names
        .into_iter()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .collect();
    normalized.sort();
    normalized.dedup();
    normalized
}

/// Enumerates available OS audio input and output devices.
///
/// Returns empty lists gracefully if the audio host or enumeration fails
/// (for example in headless CI or systems without audio hardware).
pub(crate) fn enumerate_audio_devices() -> AudioDeviceLists {
    try_enumerate_audio_devices().unwrap_or_default()
}

fn try_enumerate_audio_devices() -> Option<AudioDeviceLists> {
    let host = cpal::default_host();
    let names = |devices: &mut dyn Iterator<Item = cpal::Device>| {
        let names = devices
            .map(|device| device.description().map(|desc| desc.name().to_owned()))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        Some(normalize_device_names(names))
    };
    let input_devices = names(&mut host.input_devices().ok()?)?;
    let output_devices = names(&mut host.output_devices().ok()?)?;
    let default_name = |device: Option<cpal::Device>| {
        let name = device?.description().ok()?.name().trim().to_owned();
        (!name.is_empty()).then_some(name)
    };
    Some(AudioDeviceLists {
        input_devices,
        output_devices,
        default_input: default_name(host.default_input_device()),
        default_output: default_name(host.default_output_device()),
        scanned: true,
        suggestions: Vec::new(),
    })
}

fn selected_device_missing(selected: Option<&str>, names: &[String]) -> bool {
    let Some(query) = selected.map(str::trim).filter(|query| !query.is_empty()) else {
        return false;
    };
    let query = query.to_lowercase();
    if names.iter().any(|name| name.to_lowercase() == query) {
        return false;
    }
    // Match the voice worker's legacy support for unambiguous partial names.
    names.iter().filter(|name| name.to_lowercase().contains(&query)).take(2).count() != 1
}

impl AudioDeviceLists {
    fn replace_snapshot(&mut self, mut next: Self) {
        let mut suggestions = std::mem::take(&mut self.suggestions);
        suggestions.retain(|device| {
            let available = if device.input { &next.input_devices } else { &next.output_devices };
            available.contains(&device.name)
        });
        if self.scanned {
            for (input, old, new) in [
                (true, &self.input_devices, &next.input_devices),
                (false, &self.output_devices, &next.output_devices),
            ] {
                suggestions.extend(new.iter().filter(|name| !old.contains(name)).map(|name| DeviceSuggestion {
                    input,
                    name: name.clone(),
                }));
            }
        }
        next.suggestions = suggestions;
        *self = next;
    }
}

impl ClientView {
    pub(crate) fn monitor_desktop_status(cx: &mut Context<Self>) -> Task<()> {
        if cfg!(test) {
            return Task::ready(());
        }
        cx.spawn(async move |this, cx| {
            loop {
                let executor = cx.background_executor().clone();
                let (devices, notifications) = executor
                    .spawn(async { (try_enumerate_audio_devices(), crate::notify::desktop_notification_status()) })
                    .await;
                if this.update(cx, |view, cx| {
                    if let Some(devices) = devices {
                        view.update_audio_devices(devices, cx);
                    }
                    if view.notifier.desktop_status != notifications {
                        view.notifier.desktop_status = notifications;
                        cx.notify();
                    }
                }).is_err() {
                    break;
                }
                cx.background_executor().timer(Duration::from_secs(3)).await;
            }
        })
    }

    fn update_audio_devices(&mut self, devices: AudioDeviceLists, cx: &mut Context<Self>) {
        let missing_input = selected_device_missing(self.prefs.data.voice_input_device.as_deref(), &devices.input_devices);
        let missing_output = selected_device_missing(self.prefs.data.voice_output_device.as_deref(), &devices.output_devices);
        if !self.audio_devices.scanned
            || self.audio_devices.input_devices != devices.input_devices
            || self.audio_devices.output_devices != devices.output_devices
            || self.audio_devices.default_input != devices.default_input
            || self.audio_devices.default_output != devices.default_output
        {
            self.audio_devices.replace_snapshot(devices);
            if !self.prefs.data.show_new_device_alerts {
                self.audio_devices.suggestions.clear();
            }
            cx.notify();
        }
        if missing_input {
            self.settings_set_voice_input_device(None, cx);
        }
        if missing_output {
            self.settings_set_voice_output_device(None, cx);
        }
        if missing_input || missing_output {
            self.show_toast(l10n::tr("Audio device disconnected. Switched to the system default."), cx);
        }
    }

    pub(crate) fn render_audio_device_notice(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.prefs.data.show_new_device_alerts {
            return None;
        }
        let device = self.audio_devices.suggestions.first()?.clone();
        let title = l10n::tr(if device.input { "New input device detected" } else { "New output device detected" });
        let keep_device = device.clone();
        Some(
            div()
                .absolute()
                .bottom(px(24.))
                .right(px(24.))
                .max_w(px(360.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(12.))
                .rounded(px(8.))
                .border_1()
                .border_color(theme.background_modifier_accent)
                .bg(theme.background_secondary)
                .text_color(theme.foreground)
                .debug_selector(|| "audio-device-notice".to_owned())
                .child(title)
                .child(device.name.clone())
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(Button::new("audio-device-keep").ghost().small().label(l10n::tr("Keep current device"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.audio_devices.suggestions.retain(|item| item != &keep_device);
                                cx.notify();
                            })))
                        .child(Button::new("audio-device-switch").small().label(l10n::tr("Switch device"))
                            .on_click(cx.listener(move |view, _, _, cx| {
                                if !view.audio_devices.suggestions.contains(&device) {
                                    return;
                                }
                                view.audio_devices.suggestions.retain(|item| item != &device);
                                if device.input {
                                    view.settings_set_voice_input_device(Some(device.name.clone()), cx);
                                } else {
                                    view.settings_set_voice_output_device(Some(device.name.clone()), cx);
                                }
                            }))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_device_names_trims_drops_empty_dedups_and_sorts() {
        let input = vec![
            "  USB Mic  ".to_owned(),
            "".to_owned(),
            "   ".to_owned(),
            "Built-in Mic".to_owned(),
            "USB Mic".to_owned(),
            "Alpha Mic".to_owned(),
            "\tBuilt-in Mic\n".to_owned(),
        ];
        assert_eq!(
            normalize_device_names(input),
            vec!["Alpha Mic", "Built-in Mic", "USB Mic"]
        );
    }

    #[test]
    fn enumerate_audio_devices_does_not_panic() {
        let lists = enumerate_audio_devices();
        assert_eq!(lists.input_devices, normalize_device_names(lists.input_devices.clone()));
        assert_eq!(lists.output_devices, normalize_device_names(lists.output_devices.clone()));
    }

    #[test]
    fn audio_device_hotplug_notices_skip_initial_snapshot_and_clear_on_removal() {
        let mut devices = AudioDeviceLists::default();
        devices.replace_snapshot(AudioDeviceLists {
            input_devices: vec!["Desk Mic".to_owned()],
            scanned: true,
            ..Default::default()
        });
        assert!(devices.suggestions.is_empty());
        devices.replace_snapshot(AudioDeviceLists {
            input_devices: vec!["Desk Mic".to_owned()],
            output_devices: vec!["USB Headset".to_owned()],
            scanned: true,
            ..Default::default()
        });
        assert_eq!(devices.suggestions[0].name, "USB Headset");
        assert!(!selected_device_missing(Some("usb"), &devices.output_devices));
        devices.replace_snapshot(AudioDeviceLists {
            scanned: true,
            ..Default::default()
        });
        assert!(devices.suggestions.is_empty());
        assert!(selected_device_missing(Some("USB Headset"), &devices.output_devices));
    }

    #[test]
    fn system_default_label_includes_endpoint_name_when_known() {
        use crate::ui::settings::voice_video::system_default_label;
        assert_eq!(system_default_label(None), "System default");
        assert_eq!(system_default_label(Some("  ")), "System default");
        assert_eq!(system_default_label(Some(" Realtek Speakers ")), "System default (Realtek Speakers)");
    }
}
