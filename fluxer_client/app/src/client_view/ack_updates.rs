//! Member list, status, read-ack timers, update checks and row syncing.

use super::*;

/// Average height of one continuation row, used to keep the reading position when rows join the group
/// at the viewport top (the merged rows are not measured yet).
const ESTIMATED_ROW_HEIGHT: f32 = 28.0;

impl ClientView {
    /// Whether the member panel is shown (guild channel and toggled on).
    pub(crate) fn shows_member_list(&self) -> bool {
        self.member_list_open && self.member_target.is_some()
    }

    pub(crate) fn toggle_member_list(&mut self, cx: &mut Context<Self>) {
        if self.group_dm.is_some() {
            self.group_dm_panel_open = !self.group_dm_panel_open;
            if !self.group_dm_panel_open {
                self.group_dm_adding = false;
            }
            cx.notify();
            return;
        }
        self.member_list_open = !self.member_list_open;
        self.member_visible.set(None);
        self.subscribe_member_list();
        cx.notify();
    }

    /// Subscribes the shown channel's member list around the visible rows
    /// (the first page before the list reported any). The tracker skips
    /// unchanged requests, so this runs on every refresh.
    pub(super) fn subscribe_member_list(&mut self) {
        let Some((guild_id, channel_id)) = self.member_target.filter(|_| self.member_list_open) else { return };
        let (first, last) = self.member_visible.get().unwrap_or((0, 0));
        let ranges = member_list::page_ranges(first, last, &self.member_panel.borrow());
        self.member_subscriptions.subscribe(guild_id, channel_id, &ranges);
    }

    /// The member list showed rows `first..=last`.
    pub(crate) fn member_list_scrolled(&mut self, first: usize, last: usize, cx: &mut Context<Self>) {
        self.member_visible.set(Some((first, last)));
        self.subscribe_member_list();
        cx.notify();
    }

    /// User panel status dot: online -> idle -> dnd -> invisible.
    pub(crate) fn cycle_status(&mut self, cx: &mut Context<Self>) {
        let next = member_list::next_status(self.own_status);
        self.backend.set_presence(next);
        self.own_status = next;
        cx.notify();
    }

    /// Window title (`DocumentTitle.ts` + `AppNotificationBadge.ts` + `GuildChannelView.tsx` / `DMChannelView.tsx`):
    /// `"Fluxer"`, `"Fluxer | #channel | Server"`, or `"Fluxer | @User"`;
    /// prefixed with `"(N) "` when mentions + pending friend requests > 0, else `"• "` when unread
    /// and `unread_badge_enabled` is on.
    pub(crate) fn title_text(&self) -> String {
        let mut parts: Vec<String> = vec!["Fluxer".to_owned()];
        if self.selected_channel.is_some() && !self.channel_title.is_empty() {
            match self.place {
                crate::view_model::Place::Guild(guild_id) => {
                    // Voice channels omit the `#` / emoji prefix in the document title.
                    let chan = if self.channel_glyph == "🔊" {
                        self.channel_title.to_string()
                    } else {
                        format!("{}{}", self.channel_glyph, self.channel_title)
                    };
                    parts.push(chan);
                    if let Some(guild) = self.guilds.iter().find(|g| g.id == guild_id)
                        && !guild.name.is_empty()
                    {
                        parts.push(guild.name.to_string());
                    }
                }
                crate::view_model::Place::Home => {
                    let dm = if self.channel_glyph == "@" || self.channel_title.starts_with('@') {
                        format!("{}{}", self.channel_glyph, self.channel_title)
                    } else {
                        format!("@{}", self.channel_title)
                    };
                    parts.push(dm);
                }
                crate::view_model::Place::Explore => {}
            }
        }
        let base = parts.join(" | ");
        let badge_count = self.mention_total.saturating_add(self.pending_incoming);
        let has_unread = self.home_unread.unread || self.guilds.iter().any(|g| g.unread.unread);
        if badge_count > 0 {
            format!("({badge_count}) {base}")
        } else if has_unread && self.prefs.data.unread_badge_enabled {
            format!("• {base}")
        } else {
            base
        }
    }

    /// The app badge (mentions plus friend requests, else an unread dot) for the taskbar and tray.
    pub(crate) fn app_badge(&self) -> i32 {
        let has_unread = self.home_unread.unread || self.guilds.iter().any(|g| g.unread.unread);
        crate::badge::compute(self.mention_total, self.pending_incoming, has_unread, self.prefs.data.unread_badge_enabled)
    }

    /// Pushes the app badge to the taskbar overlay and tray icon (they skip unchanged values).
    pub(crate) fn sync_app_badge(&mut self, cx: &mut Context<Self>) {
        let badge = self.app_badge();
        self.applied_badge = badge;
        crate::tray::set_unread_badge(badge, &self.prefs.data, cx);
    }

    /// Schedules a read ack when the open channel is unread and the list is
    /// at the bottom; it is sent after `ACK_DELAY` if that still holds.
    pub(crate) fn maybe_ack(&mut self, cx: &mut Context<Self>) {
        let Some(channel_id) = self.selected_channel else {
            self.cancel_ack();
            return;
        };
        if self.manual_unread_channel == Some(channel_id)
            || self.loading_history
            || self.pending_jump.is_some()
            || self.has_more_after
            || self.scroller.read(cx).is_scrolled_up()
        {
            self.cancel_ack();
            return;
        }
        let newest = self.rows.borrow().iter().rev().find(|r| r.state == MessageState::Sent).map(|r| r.id);
        let Some(newest) = newest else { return };
        let unread = self.backend.state().channel_unread(channel_id);
        if !unread.unread && unread.mention_count == 0 {
            return;
        }
        let now = cx.background_executor().now();
        if let Some(delay) = self.acks.offer(channel_id, newest, now) {
            self.start_ack_timer(delay, cx);
        }
    }

    fn start_ack_timer(&mut self, delay: std::time::Duration, cx: &mut Context<Self>) {
        self._ack_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |view, cx| view.flush_ack(cx));
        }));
    }

    pub(crate) fn check_for_updates(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.update_status,
            crate::updater::UpdateStatus::Checking | crate::updater::UpdateStatus::Downloading { .. }
        ) {
            return;
        }
        self.update_status = crate::updater::UpdateStatus::Checking;
        cx.notify();
        let feed_url = self.update_feed_url();
        let bg = cx.background_executor().clone();
        self._update_task = Some(cx.spawn(async move |this, cx| {
            let status = bg.spawn(run_update_check(feed_url)).await;
            let _ = this.update(cx, |view, cx| {
                view.update_status = status;
                view._update_task = None;
                cx.notify();
            });
        }));
    }

    fn update_feed_url(&self) -> String {
        crate::updater::resolve_feed_url(self.prefs.data.update_feed_url.as_deref())
    }

    /// Checks once shortly after start and then every few hours; only a found
    /// update changes the status (a failed or "up to date" check stays silent).
    #[cfg(not(test))]
    /// Polls for a running capture app (OBS, XSplit) every `streamer_detect::POLL_INTERVAL` while
    /// streamer mode's auto-enable is on. The process scan runs on the background executor; a change of
    /// the result re-syncs the notifier's streamer gates and repaints.
    pub(crate) fn start_streamer_detection(&mut self, cx: &mut Context<Self>) {
        if self._streamer_detect_task.is_some() {
            return;
        }
        let bg = cx.background_executor().clone();
        self._streamer_detect_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(auto_enable) = this.update(cx, |view, _| view.prefs.data.streamer_mode.auto_enable) else {
                    return;
                };
                let detected = if auto_enable {
                    bg.spawn(async { crate::streamer_detect::scan_running_processes() }).await
                } else {
                    false
                };
                let alive = this.update(cx, |view, cx| {
                    if crate::streamer_detect::set_detected(detected) {
                        view.notifier.sync_streamer_mode(&view.prefs.data.streamer_mode);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
                bg.timer(crate::streamer_detect::POLL_INTERVAL).await;
            }
        }));
    }

    pub(crate) fn start_auto_update_checks(&mut self, cx: &mut Context<Self>) {
        const FIRST_DELAY: std::time::Duration = std::time::Duration::from_secs(20);
        const INTERVAL: std::time::Duration = std::time::Duration::from_secs(6 * 60 * 60);
        // Isolated runs (`--no-os-integration`) stay offline unless a feed is set explicitly.
        let isolated =
            !crate::platform::os_integration_enabled() && std::env::var_os("FLUXER_UPDATE_FEED_URL").is_none();
        if self._auto_update_task.is_some() || isolated || self.prefs.data.disable_automatic_updates {
            return;
        }
        let bg = cx.background_executor().clone();
        self._auto_update_task = Some(cx.spawn(async move |this, cx| {
            let mut delay = FIRST_DELAY;
            loop {
                bg.timer(delay).await;
                delay = INTERVAL;
                let Ok(feed_url) = this.update(cx, |view, _| view.update_feed_url()) else { return };
                let status = bg.spawn(run_update_check(feed_url)).await;
                let alive = this.update(cx, |view, cx| {
                    let replaceable = matches!(
                        view.update_status,
                        crate::updater::UpdateStatus::Idle
                            | crate::updater::UpdateStatus::UpToDate { .. }
                            | crate::updater::UpdateStatus::Error(_)
                            | crate::updater::UpdateStatus::Available { .. }
                    );
                    if replaceable && matches!(status, crate::updater::UpdateStatus::Available { .. }) {
                        view.update_status = status;
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        }));
    }

    /// Persists `disable_automatic_updates`, stopping or restarting the background check loop.
    pub(crate) fn set_disable_automatic_updates(&mut self, disabled: bool, cx: &mut Context<Self>) {
        self.prefs.set_disable_automatic_updates(disabled);
        if disabled {
            self._auto_update_task = None;
        } else {
            self.start_auto_update_checks(cx);
        }
        cx.notify();
    }

    /// Official `AutomaticUpdatesControl`: confirms before disabling or re-enabling automatic update checks.
    pub(crate) fn confirm_toggle_automatic_updates(
        &mut self,
        disable: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use gpui_kit::component::{WindowExt as _, button::ButtonVariant};
        let handle = cx.weak_entity();
        let (title, desc) = if disable {
            (
                l10n::tr("Disable automatic updates?"),
                l10n::tr("Fluxer will stop checking for updates automatically. You can still check for updates manually."),
            )
        } else {
            (
                l10n::tr("Enable automatic updates?"),
                l10n::tr("Fluxer will check for updates automatically in the background again."),
            )
        };
        window.open_alert_dialog(cx, move |alert, window, _| {
            let handle = handle.clone();
            alert
                .confirm()
                .margin_top(crate::ui::alert_center::alert_margin_top(window, &desc, 0.0))
                .title(title.clone())
                .description(desc.clone())
                .ok_text(l10n::tr("Confirm"))
                .cancel_text(l10n::tr("Cancel"))
                .ok_variant(ButtonVariant::Primary)
                .on_ok(move |_, _, cx| {
                    let _ = handle.update(cx, |view, cx| view.set_disable_automatic_updates(disable, cx));
                    true
                })
        });
    }

    pub(crate) fn download_available_update(&mut self, cx: &mut Context<Self>) {
        let crate::updater::UpdateStatus::Available {
            latest,
            asset_name: Some(asset_name),
            asset_url: Some(asset_url),
            checksum_url,
            manifest,
            ..
        } = &self.update_status
        else {
            return;
        };
        let latest = latest.clone();
        let asset_name = asset_name.clone();
        let asset_url = asset_url.clone();
        let checksum_url = checksum_url.clone();
        let manifest = manifest.clone();
        let allow_loopback = crate::updater::feed_allows_loopback(&self.update_feed_url());
        let dest_dir = crate::updater::updates_dir();

        self.update_status = crate::updater::UpdateStatus::Downloading {
            latest: latest.clone(),
        };
        cx.notify();
        let bg = cx.background_executor().clone();
        self._update_task = Some(cx.spawn(async move |this, cx| {
            let status = bg
                .spawn(async move {
                    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
                        return crate::updater::UpdateStatus::Error(
                            "Could not start update download runtime".to_owned(),
                        );
                    };
                    match manifest {
                        Some(manifest) => rt.block_on(crate::updater::download_feed_update(
                            &latest,
                            &asset_name,
                            &asset_url,
                            manifest,
                            allow_loopback,
                        )),
                        None => rt.block_on(crate::updater::download_update(
                            &latest,
                            &asset_name,
                            &asset_url,
                            checksum_url.as_deref(),
                            &dest_dir,
                        )),
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.update_status = status;
                view._update_task = None;
                cx.notify();
            });
        }));
    }

    /// Official `offerDesktopUpdate`: asks before the app restarts to install the verified download.
    #[cfg(windows)]
    #[inline(never)]
    pub(crate) fn confirm_apply_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_kit::component::{WindowExt as _, button::ButtonVariant};
        if !matches!(self.update_status, crate::updater::UpdateStatus::Downloaded { manifest: Some(_), .. }) {
            return;
        }
        let handle = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            window.open_alert_dialog(cx, move |alert, window, _| {
                let handle = handle.clone();
                let desc = l10n::tr("Fluxer will restart to finish updating.");
                alert
                    .confirm()
                    .margin_top(crate::ui::alert_center::alert_margin_top(window, &desc, 0.0))
                    .title(l10n::tr("An update for Fluxer is ready to install."))
                    .description(desc)
                    .ok_text(l10n::tr("Update now"))
                    .cancel_text(l10n::tr("Later"))
                    .ok_variant(ButtonVariant::Primary)
                    .on_ok(move |_, _, cx| {
                        let _ = handle.update(cx, |view, cx| view.apply_downloaded_update(cx));
                        true
                    })
            });
        });
    }

    /// Before the app quits for an update: saves the composer draft now (the 400 ms debounce
    /// would be cut off) and leaves a voice channel so the call ends cleanly.
    pub(crate) fn prepare_update_exit(&mut self, cx: &mut Context<Self>) {
        self.flush_draft_now(cx);
        if self.voice.channel_id.is_some() {
            self.leave_voice_channel(cx);
        }
    }

    /// Installs a verified downloaded archive: starts the apply helper and quits
    /// so it can swap the install folder and restart the app. Only a signed
    /// (`manifest`) archive is accepted; the helper re-verifies everything.
    #[cfg(windows)]
    pub(crate) fn apply_downloaded_update(&mut self, cx: &mut Context<Self>) {
        let crate::updater::UpdateStatus::Downloaded { path, manifest: Some(manifest), .. } = &self.update_status else {
            return;
        };
        let (path, manifest) = (path.clone(), manifest.clone());
        if !path.to_ascii_lowercase().ends_with(".zip") {
            self.update_status = crate::updater::UpdateStatus::Error("The update is not a zip archive".to_owned());
            cx.notify();
            return;
        }
        // The draft is saved first (harmless if the helper fails); a voice call is left only once the
        // helper is running, so a refused update does not drop the call.
        self.flush_draft_now(cx);
        // The update crate's own test guard does not see this crate's `cfg(test)`.
        let spawned = if cfg!(test) {
            Err(anyhow::anyhow!("The update helper is disabled in tests"))
        } else {
            crate::update_apply::spawn_helper(
                std::path::Path::new(&path),
                manifest,
                !crate::platform::os_integration_enabled(),
            )
        };
        match spawned {
            Ok(()) => {
                self.prepare_update_exit(cx);
                cx.quit();
            }
            Err(err) => {
                self.update_status = crate::updater::UpdateStatus::Error(format!("Could not start the update: {err:#}"));
                cx.notify();
            }
        }
    }

    pub(super) fn cancel_ack(&mut self) {
        self.acks.cancel();
        self._ack_timer = None;
    }

    fn flush_ack(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        match self.acks.take_due(now) {
            Some((channel_id, message_id)) if Some(channel_id) == self.selected_channel => {
                self.backend.ack(channel_id, message_id);
                self.refresh(cx);
            }
            Some(_) => {}
            None => {
                if let Some(left) = self.acks.remaining(now) {
                    self.start_ack_timer(left, cx);
                }
            }
        }
    }

    /// Splices only the changed middle of the grouped row list so the scroll anchor
    /// survives prepends (older pages) and appends (new messages).
    pub(super) fn sync_rows(&mut self, new_rows: Vec<MessageRow>, was_historical: bool, cx: &mut Context<Self>) {
        let new_groups = ui::message_list::compute_row_groups(&new_rows);
        let (start, old_end, new_count) = {
            let old = self.rows.borrow();
            let old_groups = self.row_groups.borrow();
            let group_eq = |a: &std::ops::Range<usize>, b: &std::ops::Range<usize>| {
                old.get(a.clone()) == new_rows.get(b.clone())
            };
            let prefix = old_groups.iter().zip(&new_groups).take_while(|(a, b)| group_eq(a, b)).count();
            let max_suffix = old_groups.len().min(new_groups.len()) - prefix;
            let suffix = old_groups
                .iter()
                .rev()
                .zip(new_groups.iter().rev())
                .take(max_suffix)
                .take_while(|(a, b)| group_eq(a, b))
                .count();
            (prefix, old_groups.len() - suffix, new_groups.len() - prefix - suffix)
        };
        // gpui moves an anchor that sits inside the replaced range to the start of the range, so a page
        // that merges into the group at the viewport top (same author as the page boundary, or one
        // group holding the whole window) would throw the reading position to the new content. Remember
        // the anchor group's first row and restore the position after the splice.
        // In a historical window (newer pages still unloaded) the list also re-engages tail following
        // when the viewport reached the bottom, which would carry it to the end of the page appended
        // below: pin the reading position there too.
        let top = self.scroller.read(cx).logical_scroll_top();
        let restore = if top.item_ix >= start && top.item_ix < old_end {
            let anchor = {
                let groups = self.row_groups.borrow();
                let rows = self.rows.borrow();
                groups.get(top.item_ix).and_then(|g| rows.get(g.start)).map(|r| r.id)
            };
            anchor.and_then(|id| {
                let ix = new_rows.iter().position(|r| r.id == id)?;
                let group = new_groups.iter().position(|g| g.contains(&ix))?;
                let rows_before = ix - new_groups[group].start;
                Some(gpui_kit::ListOffset {
                    item_ix: group,
                    offset_in_item: top.offset_in_item + gpui_kit::px(rows_before as f32 * ESTIMATED_ROW_HEIGHT),
                })
            })
        } else if was_historical {
            let item_ix = if top.item_ix >= old_end { top.item_ix + new_count - (old_end - start) } else { top.item_ix };
            Some(gpui_kit::ListOffset { item_ix, offset_in_item: top.offset_in_item })
        } else {
            None
        };
        self.unread_count = self.unread_anchor.map_or(0, |anchor| {
            new_rows
                .iter()
                .filter(|r| r.state == MessageState::Sent && r.id > anchor)
                .count()
        });
        *self.rows.borrow_mut() = new_rows;
        *self.row_groups.borrow_mut() = new_groups;
        if start == old_end && new_count == 0 {
            return;
        }
        self.scroller.update(cx, |s, cx| {
            s.splice(start..old_end, new_count, cx);
            if let Some(offset) = restore {
                s.scroll_to_offset(offset, cx);
            }
        });
    }

    pub(super) fn set_can_send(&mut self, can_send: bool, cx: &mut Context<Self>) {
        self.can_send = can_send;
        self.composer.update(cx, |s, cx| s.set_disabled(!can_send, cx));
    }
}

async fn run_update_check(feed_url: String) -> crate::updater::UpdateStatus {
    // reqwest needs a tokio reactor; the check runs on a short-lived runtime of its own.
    let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else {
        return crate::updater::UpdateStatus::Error("Could not start update runtime".to_owned());
    };
    rt.block_on(crate::updater::check_for_updates(&feed_url, crate::updater::CURRENT_VERSION))
}
