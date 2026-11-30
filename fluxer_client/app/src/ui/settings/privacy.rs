use std::rc::Rc;

use super::*;

const PROFILE_PRIVACY_SELECTORS: [&str; 3] = [
    "settings-profile-privacy-0",
    "settings-profile-privacy-1",
    "settings-profile-privacy-2",
];

// Official `FriendSourceFlags`.
const FRIEND_MUTUAL_FRIENDS: u32 = 1 << 0;
const FRIEND_MUTUAL_GUILDS: u32 = 1 << 1;
const FRIEND_NO_RELATION: u32 = 1 << 2;

/// `div.subsection` content column used when a section holds several subsections / alerts (gap 20).
fn section_stack(children: Vec<AnyElement>) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(20.))
        .children(children)
        .into_any_element()
}

/// Official `Modal.Description.warningText` of the data export / deletion tabs (14px / 1.4, muted).
fn data_request_section(
    flx_section: &'static str,
    flx_text: &'static str,
    flx_button: &'static str,
    text: String,
    button: AnyElement,
    theme: &Theme,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(12.))
        .flx(flx_section)
        .child(
            div()
                .w_full()
                .text_size(px(14.))
                .line_height(px(19.6))
                .text_color(theme.muted_foreground)
                .flx(flx_text)
                .child(text),
        )
        .child(div().self_start().flx(flx_button).child(button))
        .into_any_element()
}

pub(super) fn render_privacy_tab(
    view: &ClientView,
    modal: &SettingsModal,
    theme: &Theme,
    cx: &mut Context<ClientView>,
) -> AnyElement {
    const CALL_EVERYONE: u32 = 1 << 2;
    const CALL_FRIENDS_ONLY: u32 = 1 << 3;
    const CALL_NOBODY: u32 = 1 << 4;
    const CALL_SILENT: u32 = 1 << 5;
    const GDM_EVERYONE: u32 = 1 << 2;
    const GDM_FRIENDS_ONLY: u32 = 1 << 3;
    const GDM_NOBODY: u32 = 1 << 4;

    let trusted_count = view.effective_trusted_domains().len();
    let active_friend_req = view.prefs.data.friend_request_access.as_str();

    let (
        profile_privacy,
        default_guilds_restricted,
        bot_default_guilds_restricted,
        incoming_call_flags,
        group_dm_flags,
        default_share_voice_activity,
        friend_dm_filter,
        non_friend_dm_filter,
        guild_filter,
        friend_source_flags,
    ) = {
        let state = view.backend.state();
        let raw = &state.user_settings.raw;
        (
            raw.get("profile_privacy").and_then(|v| v.as_u64()).unwrap_or(0) as u8,
            raw.get("default_guilds_restricted")
                .and_then(|v| v.as_bool())
                .unwrap_or(!view.prefs.data.allow_guild_dms),
            raw.get("bot_default_guilds_restricted")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            raw.get("incoming_call_flags")
                .and_then(|v| v.as_u64())
                .unwrap_or(u64::from(CALL_FRIENDS_ONLY)) as u32,
            raw.get("group_dm_add_permission_flags")
                .and_then(|v| v.as_u64())
                .unwrap_or(u64::from(GDM_FRIENDS_ONLY)) as u32,
            raw.get("default_share_voice_activity")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            raw.get("sensitive_content_friend_dm_filter")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u8,
            raw.get("sensitive_content_non_friend_dm_filter")
                .and_then(|v| v.as_u64())
                .unwrap_or(1) as u8,
            raw.get("sensitive_content_guild_filter")
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u8,
            raw.get("friend_source_flags").and_then(|v| v.as_u64()).map(|v| v as u32),
        )
    };
    // Without a stored value the friend-request switches follow the legacy single-choice preference.
    let friend_source_flags = friend_source_flags.unwrap_or(match active_friend_req {
        "everyone" => FRIEND_NO_RELATION,
        "friends_of_friends" => FRIEND_MUTUAL_FRIENDS,
        _ => 0,
    });
    let friend_everyone = friend_source_flags & FRIEND_NO_RELATION == FRIEND_NO_RELATION;
    let privacy_review_pending = privacy_review_pending(view);

    let profile_privacy_options: &[(u8, &str, &str)] = &[
        (
            0,
            "Friends and all communities",
            "Your full profile is visible to friends and to anyone in your communities",
        ),
        (
            1,
            "Friends and small communities only",
            "Your full profile is visible to friends and members of your communities with 200 or fewer members",
        ),
        (2, "Friends only", "Your full profile is only visible to your friends"),
    ];
    let call_options: &[(u32, &str)] = &[
        (CALL_NOBODY, "Block all incoming calls"),
        (CALL_FRIENDS_ONLY, "Only friends can call you (recommended)"),
        (CALL_EVERYONE, "Anyone can call you, including strangers"),
    ];
    let group_dm_options: &[(u32, &str)] = &[
        (GDM_NOBODY, "No one can add you to group chats without asking"),
        (GDM_FRIENDS_ONLY, "Only friends can add you without asking (recommended)"),
        (GDM_EVERYONE, "Anyone can add you to group chats"),
    ];
    let sensitive_dm_options: &[(u8, &str)] = &[(0, "Show"), (1, "Blur"), (2, "Block")];
    let sensitive_guild_options: &[(u8, &str)] = &[(0, "Show"), (1, "Blur")];

    let active_call_base = if (incoming_call_flags & CALL_NOBODY) != 0 {
        CALL_NOBODY
    } else if (incoming_call_flags & CALL_EVERYONE) != 0 {
        CALL_EVERYONE
    } else {
        CALL_FRIENDS_ONLY
    };
    let silent_calls = (incoming_call_flags & CALL_SILENT) != 0;
    let active_gdm_base = if (group_dm_flags & GDM_NOBODY) != 0 {
        GDM_NOBODY
    } else if (group_dm_flags & GDM_EVERYONE) != 0 {
        GDM_EVERYONE
    } else {
        GDM_FRIENDS_ONLY
    };

    // 1. Profile privacy: one "Who can see your full profile" subsection with a radio group.
    let profile_privacy_section = settings_section(
        l10n::tr("Profile privacy"),
        true,
        settings_tab_section(
            Some(l10n::tr("Who can see your full profile")),
            None,
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.))
                .flx("ui.radio-group.radio-group.group")
                .children(profile_privacy_options.iter().map(|&(level, label, desc)| {
                    settings_radio_option(
                        PROFILE_PRIVACY_SELECTORS[usize::from(level)],
                        Some(PROFILE_PRIVACY_SELECTORS[usize::from(level)]),
                        l10n::tr(label),
                        l10n::tr(desc),
                        profile_privacy == level,
                        theme,
                        move |this, _, _, cx| {
                            this.settings_update_privacy_patch(
                                UserSettingsPatch {
                                    profile_privacy: Some(level),
                                    ..Default::default()
                                },
                                cx,
                            );
                        },
                        cx,
                    )
                }))
                .into_any_element(),
            theme,
        ),
        theme,
    );

    // 2. Friends & direct messages: friend request switches, the privacy review alert, DM switches.
    let friend_request_switch = |id: &'static str,
                                 label: &str,
                                 description: &str,
                                 flag: u32,
                                 cx: &mut Context<ClientView>| {
        let checked = if flag == FRIEND_NO_RELATION {
            friend_everyone
        } else {
            friend_everyone || friend_source_flags & flag == flag
        };
        settings_switch_row(
            id,
            l10n::tr(label),
            Some(l10n::tr(description)),
            checked,
            flag != FRIEND_NO_RELATION && friend_everyone,
            theme,
            move |this, value: &bool, window, cx| {
                let next = if *value {
                    friend_source_flags | flag
                } else {
                    friend_source_flags & !flag
                };
                let access = if next & FRIEND_NO_RELATION == FRIEND_NO_RELATION {
                    "everyone"
                } else if next & FRIEND_MUTUAL_FRIENDS == FRIEND_MUTUAL_FRIENDS {
                    "friends_of_friends"
                } else {
                    "no_one"
                };
                this.apply_settings_effect(SettingsEffect::FriendRequestAccessChanged(access.to_owned()), window, cx);
                this.settings_update_privacy_patch(
                    UserSettingsPatch {
                        friend_source_flags: Some(next),
                        ..Default::default()
                    },
                    cx,
                );
            },
            cx,
        )
    };
    let mut friends_dms_children = vec![settings_tab_section(
        Some(l10n::tr("Friend requests")),
        Some(l10n::tr("Choose who can send you a friend request.")),
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(friend_request_switch(
                "settings-friend-request-everyone",
                "Everyone",
                "Anyone who finds you can send a request. Turn this off to pick groups below.",
                FRIEND_NO_RELATION,
                cx,
            ))
            .child(friend_request_switch(
                "settings-friend-request-friends-of-friends",
                "Friends of friends",
                "People who share at least one friend with you.",
                FRIEND_MUTUAL_FRIENDS,
                cx,
            ))
            .child(friend_request_switch(
                "settings-friend-request-community-members",
                "Community members",
                "People who share a community with you.",
                FRIEND_MUTUAL_GUILDS,
                cx,
            ))
            .into_any_element(),
        theme,
    )];
    if privacy_review_pending {
        friends_dms_children.push(settings_warning_alert(
            "user.privacy-safety-tab.connections-tab.privacy-review-alert",
            l10n::tr("Review who can message you"),
            l10n::tr(
                "Choose whether people who share a community with you can send you direct messages without being friends first.",
            ),
            Some(
                div()
                    .flx("user.privacy-safety-tab.connections-tab.privacy-review-alert.button.review")
                    .child(
                        Button::new("settings-privacy-review")
                            .primary()
                            .small()
                            .h(px(34.))
                            .label(l10n::tr("Review privacy settings"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                // TODO(backlog): open the official PrivacySetupModal (stored `privacy_setup_version`).
                                this.settings_set_privacy_notice(
                                    l10n::tr("The privacy review is available in the web client for now."),
                                    cx,
                                );
                            })),
                    )
                    .into_any_element(),
            ),
            theme,
        ));
    }
    friends_dms_children.push(settings_tab_section(
        Some(l10n::tr("Direct messages")),
        Some(l10n::tr(
            "Friends can always message you. These settings cover people and bots you only share a community with.",
        )),
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(settings_switch_row(
                "settings-allow-guild-dms",
                l10n::tr("Allow direct messages from community members"),
                Some(l10n::tr(
                    "Applies to communities you join from now on. You can also change it for each community.",
                )),
                !default_guilds_restricted,
                false,
                theme,
                |this, checked: &bool, window, cx| {
                    this.apply_settings_effect(SettingsEffect::AllowGuildDmsChanged(*checked), window, cx);
                    this.settings_update_privacy_patch(
                        UserSettingsPatch {
                            default_guilds_restricted: Some(!*checked),
                            ..Default::default()
                        },
                        cx,
                    );
                },
                cx,
            ))
            .child(settings_switch_row(
                "settings-allow-bot-dms",
                l10n::tr("Allow direct messages from community bots"),
                Some(l10n::tr(
                    "Applies to bots in communities you join from now on. You can also change it for each community.",
                )),
                !bot_default_guilds_restricted,
                false,
                theme,
                |this, checked: &bool, _, cx| {
                    this.settings_update_privacy_patch(
                        UserSettingsPatch {
                            bot_default_guilds_restricted: Some(!*checked),
                            ..Default::default()
                        },
                        cx,
                    );
                },
                cx,
            ))
            .into_any_element(),
        theme,
    ));
    let friends_dms_section = settings_section(
        l10n::tr("Friends & direct messages"),
        false,
        section_stack(friends_dms_children),
        theme,
    );

    // 3. Communication: "Incoming calls" and "Group chats" subsections with compact comboboxes.
    // TODO(backlog): the official "custom" option (friends of friends / community members toggles).
    let call_combobox = settings_combobox_row(
        "settings-incoming-call-select",
        row_flx!("user.privacy-safety-tab.communication-tab.communication-tab-content.select.incoming-call-base-change"),
        l10n::tr("Allowed callers"),
        l10n::tr(
            call_options
                .iter()
                .find(|&&(bits, _)| bits == active_call_base)
                .map_or("", |&(_, label)| label),
        ),
        call_options
            .iter()
            .map(|&(bits, label)| {
                let next_flags = if bits == CALL_NOBODY {
                    CALL_NOBODY
                } else if silent_calls {
                    bits | CALL_SILENT
                } else {
                    bits
                };
                PickOption {
                    label: l10n::tr(label),
                    selected: active_call_base == bits,
                    selector: Some(format!("settings-incoming-call-{bits}")),
                    on_pick: Rc::new(move |this, _, cx| {
                        this.settings_update_privacy_patch(
                            UserSettingsPatch {
                                incoming_call_flags: Some(next_flags),
                                ..Default::default()
                            },
                            cx,
                        );
                    }),
                }
            })
            .collect(),
        modal.open_select == Some("settings-incoming-call-select"),
        (288., 448.),
        theme,
        cx,
    );
    let mut incoming_calls_rows = vec![call_combobox];
    if active_call_base != CALL_NOBODY {
        incoming_calls_rows.push(settings_switch_row(
            "settings-silent-calls",
            l10n::tr("Receive calls silently"),
            Some(l10n::tr("Calls you allow still come through, but they don't ring.")),
            silent_calls,
            false,
            theme,
            move |this, checked: &bool, _, cx| {
                let next = if *checked {
                    active_call_base | CALL_SILENT
                } else {
                    active_call_base & !CALL_SILENT
                };
                this.settings_update_privacy_patch(
                    UserSettingsPatch {
                        incoming_call_flags: Some(next),
                        ..Default::default()
                    },
                    cx,
                );
            },
            cx,
        ));
    }
    let group_dm_combobox = settings_combobox_row(
        "settings-group-dm-add-select",
        row_flx!("user.privacy-safety-tab.communication-tab.communication-tab-content.select.group-dm-add-base-change"),
        l10n::tr("Allowed invites"),
        l10n::tr(
            group_dm_options
                .iter()
                .find(|&&(bits, _)| bits == active_gdm_base)
                .map_or("", |&(_, label)| label),
        ),
        group_dm_options
            .iter()
            .map(|&(bits, label)| PickOption {
                label: l10n::tr(label),
                selected: active_gdm_base == bits,
                selector: Some(format!("settings-group-dm-add-{bits}")),
                on_pick: Rc::new(move |this, _, cx| {
                    this.settings_update_privacy_patch(
                        UserSettingsPatch {
                            group_dm_add_permission_flags: Some(bits),
                            ..Default::default()
                        },
                        cx,
                    );
                }),
            })
            .collect(),
        modal.open_select == Some("settings-group-dm-add-select"),
        (288., 448.),
        theme,
        cx,
    );
    let communication_section = settings_section(
        l10n::tr("Communication"),
        false,
        section_stack(vec![
            settings_tab_section(
                Some(l10n::tr("Incoming calls")),
                Some(l10n::tr("Choose who can start a call with you.")),
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .children(incoming_calls_rows)
                    .into_any_element(),
                theme,
            ),
            settings_tab_section(
                Some(l10n::tr("Group chats")),
                Some(l10n::tr("Choose who can add you to a group chat without asking first.")),
                group_dm_combobox,
                theme,
            ),
        ]),
        theme,
    );

    // 4. Activity sharing: a single switch. Changing it needs the official confirmation modal and the
    // 24-hour cooldown API, so the toggle only explains where it is managed.
    let activity_sharing_section = settings_section(
        l10n::tr("Activity sharing"),
        false,
        settings_tab_section(
            None,
            None,
            settings_switch_row(
                "settings-share-voice-activity",
                l10n::tr("Share your voice activity with friends"),
                Some(l10n::tr(
                    "Friends see which voice channel you're in on their Active now list. You can change this once every 24 hours.",
                )),
                default_share_voice_activity,
                false,
                theme,
                |this, _, _, cx| {
                    // TODO(backlog, T3): connect the confirmed `default_share_voice_activity` update (24h cooldown).
                    this.settings_set_privacy_notice(
                        l10n::tr("Voice activity sharing is managed in the web client for now."),
                        cx,
                    );
                },
                cx,
            ),
            theme,
        ),
        theme,
    );

    // 5. Sensitive content: intro text and three segmented choice rows (applied immediately).
    // TODO(backlog): the official "Allow 18+ content on iPhone and iPad" switch needs a new stored field.
    let choice_options = |options: &[(u8, &str)],
                          current: u8,
                          selector_prefix: &'static str,
                          make_patch: fn(u8) -> UserSettingsPatch| {
        options
            .iter()
            .map(|&(lvl, label)| PickOption {
                label: l10n::tr(label),
                selected: current == lvl,
                selector: Some(format!("{selector_prefix}-{lvl}")),
                on_pick: Rc::new(move |this: &mut ClientView, _, cx| {
                    this.settings_update_privacy_patch(make_patch(lvl), cx);
                }),
            })
            .collect::<Vec<_>>()
    };
    let friend_dm_group = settings_choice_group(
        row_flx!("user.privacy-safety-tab.sensitive-content-tab.sensitive-content-tab-content.select.set-friend-dm-filter"),
        choice_options(sensitive_dm_options, friend_dm_filter, "settings-sensitive-friend", |lvl| {
            UserSettingsPatch {
                sensitive_content_friend_dm_filter: Some(lvl),
                ..Default::default()
            }
        }),
        theme,
        cx,
    );
    let other_dm_group = settings_choice_group(
        row_flx!("user.privacy-safety-tab.sensitive-content-tab.sensitive-content-tab-content.select.set-non-friend-dm-filter"),
        choice_options(sensitive_dm_options, non_friend_dm_filter, "settings-sensitive-other", |lvl| {
            UserSettingsPatch {
                sensitive_content_non_friend_dm_filter: Some(lvl),
                ..Default::default()
            }
        }),
        theme,
        cx,
    );
    let guild_group = settings_choice_group(
        row_flx!("user.privacy-safety-tab.sensitive-content-tab.sensitive-content-tab-content.select.set-guild-filter"),
        choice_options(sensitive_guild_options, guild_filter, "settings-sensitive-guild", |lvl| {
            UserSettingsPatch {
                sensitive_content_guild_filter: Some(lvl),
                ..Default::default()
            }
        }),
        theme,
        cx,
    );
    let sensitive_content_section = settings_section(
        l10n::tr("Sensitive content"),
        false,
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .flx("user.privacy-safety-tab.sensitive-content-tab.sensitive-content-tab-content.settings-tab-section")
            .child(
                div()
                    .w_full()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .text_color(theme.muted_foreground)
                    .flx("user.privacy-safety-tab.sensitive-content-tab.sensitive-content-tab-content.intro")
                    .child(l10n::tr(
                        "Choose what happens to images and videos flagged as sensitive. Show displays them as usual, Blur hides them until you click, and Block hides them completely.",
                    )),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .flx("user.privacy-safety-tab.sensitive-content-tab.sensitive-content-tab-content.rows")
                    .child(settings_choice_row(
                        row_flx!("user.privacy-safety-tab.sensitive-content-tab.sensitive-content-tab-content.select.set-friend-dm-filter"),
                        l10n::tr("Direct messages from friends"),
                        l10n::tr("Media your friends send you in direct messages."),
                        friend_dm_group,
                        theme,
                    ))
                    .child(settings_choice_row(
                        row_flx!("user.privacy-safety-tab.sensitive-content-tab.sensitive-content-tab-content.select.set-non-friend-dm-filter"),
                        l10n::tr("Direct messages from others"),
                        l10n::tr("Media in group chats and in direct messages from people who aren't your friends."),
                        other_dm_group,
                        theme,
                    ))
                    .child(settings_choice_row(
                        row_flx!("user.privacy-safety-tab.sensitive-content-tab.sensitive-content-tab-content.select.set-guild-filter"),
                        l10n::tr("Messages in community channels"),
                        l10n::tr("Media in channels that are not marked 18+. Channels marked 18+ always show it."),
                        guild_group,
                        theme,
                    )),
            )
            .into_any_element(),
        theme,
    );

    // 6./7. Data export and data deletion: description plus an opener button (the request modals are
    // not implemented, so both only explain where the request is handled).
    let data_export_section = settings_section(
        l10n::tr("Data export"),
        false,
        data_request_section(
            "user.privacy-safety-tab.data-export-tab.data-export-tab-content.delete-section",
            "user.privacy-safety-tab.data-export-tab.data-export-tab-content.warning-text",
            "user.privacy-safety-tab.data-export-tab.data-export-tab-content.button.open-modal",
            l10n::tr(
                "Build a downloadable archive of your account data, including messages and attachment URLs. Most people want everything, but you can narrow the scope below.",
            ),
            div()
                .debug_selector(|| "settings-privacy-data-export".to_owned())
                .child(
                    Button::new("settings-privacy-data-export")
                        .primary()
                        .h(px(36.))
                        .label(l10n::tr("Export my data"))
                        .flx("app.privacy-tab.data-export.request")
                        .on_click(cx.listener(|this, _, _, cx| {
                            // TODO(backlog, T3): Connect POST /users/@me/harvest data export flow.
                            this.settings_set_privacy_notice(
                                l10n::tr("Data export requests are managed in the web client for now."),
                                cx,
                            );
                        })),
                )
                .into_any_element(),
            theme,
        ),
        theme,
    );
    let data_deletion_section = settings_section(
        l10n::tr("Data deletion"),
        false,
        data_request_section(
            "user.privacy-safety-tab.data-deletion-tab.data-deletion-tab-content.delete-section",
            "user.privacy-safety-tab.data-deletion-tab.data-deletion-tab-content.warning-text",
            "user.privacy-safety-tab.data-deletion-tab.data-deletion-tab-content.button.open-modal",
            l10n::tr(
                "Permanently remove messages you have sent across DMs, group DMs, and communities. The work runs in the background, and you will get a DM when it finishes.",
            ),
            div()
                .debug_selector(|| "settings-privacy-data-deletion".to_owned())
                .child(
                    Button::new("settings-privacy-data-deletion")
                        .danger()
                        .h(px(36.))
                        .label(l10n::tr("Delete my messages"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            // TODO(backlog, T3): Connect verified message/account data deletion flow.
                            this.settings_set_privacy_notice(
                                l10n::tr("Bulk data deletion requires verified confirmation in the web client."),
                                cx,
                            );
                        })),
                )
                .into_any_element(),
            theme,
        ),
        theme,
    );

    // Rust-only: the official Privacy tab has no "Link protection" section; the trusted-domain list
    // stays here, below the seven official sections, until it has an official home.
    let link_protection_section = settings_section(
        l10n::tr("Link protection"),
        false,
        div()
            .w_full()
            .py_2p5()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(format!("{} ({trusted_count})", l10n::tr("Trusted external domains"))),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(l10n::tr("Untrusted external links show a confirmation dialog before opening.")),
                    ),
            )
            .when(trusted_count > 0, |d| {
                d.child(
                    Button::new("settings-privacy-clear-trusted")
                        .ghost()
                        .small()
                        .label(l10n::tr("Clear"))
                        .flx("app.privacy-tab.trusted-domains.clear")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.apply_settings_effect(SettingsEffect::ClearTrustedDomains, window, cx);
                        })),
                )
            })
            .into_any_element(),
        theme,
    );

    div()
        .debug_selector(|| "settings-privacy-dm".to_owned())
        .flex()
        .flex_col()
        .flx("user.privacy-safety-tab.privacy-dashboard-content.container")
        .when_some(modal.privacy_notice.clone(), |d, notice| {
            d.child(
                div()
                    .debug_selector(|| "settings-privacy-notice".to_owned())
                    .mb_5()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(settings_border(theme))
                    .bg(settings_card_bg(theme))
                    .text_xs()
                    .text_color(theme.foreground)
                    .child(notice),
            )
        })
        .child(profile_privacy_section)
        .child(friends_dms_section)
        .child(communication_section)
        .child(activity_sharing_section)
        .child(sensitive_content_section)
        .child(data_export_section)
        .child(data_deletion_section)
        .child(link_protection_section)
        .into_any_element()
}
