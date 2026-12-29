//! Local Extensions management view and native GPUI renderer for
//! `org.anchor.ui@1` declarative UI trees.

use anchor_core::{COMMUNITY_FOLDER, CommunityExtension, CommunityState, ExtensionRecord};
use anchor_sdk::ui::{
    ExtensionStatus, UiEmphasis, UiEvent, UiEventPayload, UiNode, UiNodeKind, UiSize, UiTone,
};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Rgba,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder,
};

use super::{
    AnchorApp, Route, icons,
    text_input::text_input_box,
    theme::{self, spx as px},
    widgets::{
        empty_state, joined_seg, primary_btn, quiet_btn, section_subhead, seg_group,
    },
};

fn tone_color(tone: i32) -> Rgba {
    match UiTone::try_from(tone).unwrap_or(UiTone::Default) {
        UiTone::Primary => theme::sky(),
        UiTone::Success => theme::green(),
        UiTone::Warning => theme::warning(),
        UiTone::Danger => theme::danger(),
        UiTone::Muted => theme::rock_highlight(),
        UiTone::Default => theme::splash(),
    }
}

fn status_label_and_color(status: ExtensionStatus, enabled: bool) -> (&'static str, Rgba) {
    if !enabled {
        return ("Disabled", theme::rock_highlight());
    }
    match status {
        ExtensionStatus::Running => ("Running", theme::green()),
        ExtensionStatus::Stopped => ("Stopped", theme::rock_highlight()),
        ExtensionStatus::Error => ("Error", theme::danger()),
        ExtensionStatus::CrashLoop => ("Crash loop", theme::danger()),
    }
}

impl AnchorApp {
    pub(super) fn render_extensions_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = self.core.extensions.watch().borrow().clone();
        let community = self.core.community.state();

        let updates = state
            .extensions
            .iter()
            .filter(|ext| community.update_for(ext).is_some())
            .map(|ext| ext.id.clone())
            .collect::<Vec<_>>();
        let mut installed_label = format!("Installed ({})", state.extensions.len());
        if !updates.is_empty() {
            installed_label.push_str(&format!(" · {} to update", updates.len()));
        }
        let browse = self.ext_browse;
        let tab = |id: &'static str, label: &str, to_browse: bool, cx: &mut Context<Self>| {
            joined_seg(id, label, browse == to_browse, to_browse).on_click(cx.listener(
                move |this, _, window, cx| {
                    this.ext_browse = to_browse;
                    window.focus(&this.focus_handle, cx);
                    cx.notify();
                },
            ))
        };
        let buttons = div().flex().gap(px(6.0));
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                seg_group()
                    .child(tab("ext-tab-installed", &installed_label, false, cx))
                    .child(tab("ext-tab-browse", "Browse", true, cx)),
            )
            .child(match (browse, community.enabled) {
                (false, _) => buttons.child(
                    primary_btn("ext-install-folder", if community.busy.contains(COMMUNITY_FOLDER) {
                        "Installing…"
                    } else {
                        "Install from folder"
                    })
                    .on_click(cx.listener(|this, _, _, _| {
                        let community = this.core.community.clone();
                        this.rt.spawn_blocking(move || {
                            let picker = rfd::FileDialog::new()
                                .set_title("Choose an extension folder");
                            if let Some(folder) = picker.pick_folder() {
                                community.install_folder(folder);
                            }
                        });
                    })),
                ).child(quiet_btn("ext-rescan", "Rescan").on_click(
                    cx.listener(|this, _, _, _| this.core.extensions.rescan()),
                )),
                (true, false) => buttons,
                (true, true) => buttons
                    .child(quiet_btn("community-refresh", "Refresh").on_click(
                        cx.listener(|this, _, _, _| this.core.community.refresh()),
                    ))
                    .child(quiet_btn("community-off", "Turn off").on_click(
                        cx.listener(|this, _, _, _| this.core.community.set_enabled(false)),
                    )),
            });

        let from_list = state.extensions.iter().any(|ext| ext.installed_version.is_some());
        let update_text = if community.loading {
            "Checking for updates…".to_string()
        } else if let Some(problem) = community.errors.get("") {
            format!("Couldn't check for updates. {problem}")
        } else {
            match updates.len() {
                0 => "Everything from the community list is up to date.".into(),
                1 => "1 update is ready.".into(),
                n => format!("{n} updates are ready."),
            }
        };
        let update_all = updates.len() > 1;
        let update_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme::rock_highlight())
                    .child(update_text),
            )
            .child(
                div()
                    .flex()
                    .gap(px(6.0))
                    .child(quiet_btn("ext-check-updates", "Check for updates").on_click(
                        cx.listener(|this, _, _, _| this.core.community.refresh()),
                    ))
                    .when(update_all, |el| {
                        el.child(primary_btn("ext-update-all", "Update all").on_click(
                            cx.listener(move |this, _, _, _| {
                                for id in &updates {
                                    this.core.community.install(id);
                                }
                            }),
                        ))
                    }),
            );

        let page = div().flex().flex_col().gap(px(14.0)).child(header);
        if browse {
            return page
                .child(self.render_community(&community, &state.extensions, cx))
                .into_any_element();
        }
        page.children(community.errors.get(COMMUNITY_FOLDER).map(|err| {
            div()
                .text_size(px(12.0))
                .text_color(theme::danger())
                .child(err.clone())
        }))
        .when(community.enabled && from_list, |el| el.child(update_bar))
        .when(state.extensions.is_empty(), |el| {
            el.child(empty_state("No extensions installed. Install one from a folder, or look under Browse."))
        })
        .children(
            state
                .extensions
                .iter()
                .enumerate()
                .map(|(idx, ext)| self.render_extension_card(idx, ext, &community, cx)),
        )
        .into_any_element()
    }

    fn render_community(
        &self,
        community: &CommunityState,
        installed: &[ExtensionRecord],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let note = |text: String| {
            div()
                .text_size(px(12.0))
                .text_color(theme::rock_highlight())
                .child(text)
        };
        let section = div().flex().flex_col().gap(px(10.0));
        if !community.enabled {
            return section
                .child(section_subhead("Community extensions"))
                .child(note(
                    "Extensions made by other people. They run as programs with full access to your account, so only install ones you trust. Anchor only contacts GitHub for them while this is on.".into(),
                ))
                .child(
                    div().flex().child(
                        primary_btn("community-on", "Turn on community extensions").on_click(
                            cx.listener(|this, _, window, cx| {
                                window.focus(&this.focus_handle, cx);
                                this.core.community.set_enabled(true);
                            }),
                        ),
                    ),
                )
                .into_any_element();
        }

        let retry = || {
            quiet_btn("community-retry", "Try again")
                .on_click(cx.listener(|this, _, _, _| this.core.community.refresh()))
        };
        if community.list.is_empty() {
            return match community.errors.get("") {
                Some(problem) => section
                    .child(section_subhead("Extensions can't be loaded"))
                    .child(note(problem.clone()))
                    .child(div().flex().child(retry())),
                None if community.loaded => section.child(note("No extensions are listed yet.".into())),
                None => section.child(note("Loading…".into())),
            }
            .into_any_element();
        }

        let found = community.search(self.ext_search.text());
        let searching = !self.ext_search.text().trim().is_empty();
        section
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        text_input_box(
                            "ext-search-box",
                            &self.ext_search,
                            "Search by name, author or what it does",
                            true,
                            false,
                        )
                        .flex_1()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                this.ext_search.handle_mouse_down(event);
                                window.focus(&this.focus_handle, cx);
                                cx.notify();
                            }),
                        )
                        .on_mouse_move(cx.listener(
                            |this, event: &MouseMoveEvent, _, cx| {
                                if this.ext_search.handle_mouse_move(event) {
                                    cx.notify();
                                }
                            },
                        )),
                    )
                    .when(searching, |el| {
                        el.child(quiet_btn("ext-search-clear", "Clear").on_click(cx.listener(
                            |this, _, window, cx| {
                                this.ext_search.clear();
                                window.focus(&this.focus_handle, cx);
                                cx.notify();
                            },
                        )))
                    }),
            )
            .children(community.errors.get("").map(|problem| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(note(format!("Couldn't refresh, so this list may be out of date. {problem}")))
                    .child(retry())
            }))
            .child({
                let total = community.list.len();
                note(match (total, found.len()) {
                    (_, 0) => format!("Nothing matches \"{}\".", self.ext_search.text().trim()),
                    (1, _) => "1 extension".into(),
                    (_, n) if searching => format!("{n} of {total} extensions"),
                    _ => format!("{total} extensions"),
                })
            })
            .children(found.into_iter().map(|item| {
                let current = installed.iter().find(|e| e.id == item.id);
                self.render_community_row(item, current, community, cx)
            }))
            .into_any_element()
    }

    fn render_community_row(
        &self,
        item: &CommunityExtension,
        current: Option<&ExtensionRecord>,
        community: &CommunityState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let status = |text: &str| {
            div()
                .flex_none()
                .text_size(px(12.0))
                .text_color(theme::rock_highlight())
                .child(text.to_string())
                .into_any_element()
        };
        let id = item.id.clone();
        let button_id = SharedString::from(format!("community-action-{id}"));
        let action = match current {
            _ if community.busy.contains(&id) => status("Working…"),
            Some(ext) if community.update_for(ext).is_some() => {
                primary_btn(button_id, "Update")
                    .on_click(cx.listener(move |this, _, _, _| this.core.community.install(&id)))
                    .into_any_element()
            }
            Some(ext) if ext.enabled => quiet_btn(button_id, "Open")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.route = Route::Extension(id.clone());
                    cx.notify();
                }))
                .into_any_element(),
            Some(_) => quiet_btn(button_id, "Enable")
                .on_click(cx.listener(move |this, _, _, _| {
                    this.core.extensions.set_enabled(&id, true);
                }))
                .into_any_element(),
            None => primary_btn(button_id, "Install")
                .on_click(cx.listener(move |this, _, _, _| this.core.community.install(&id)))
                .into_any_element(),
        };
        let url = format!("https://github.com/{}", item.repo);
        let mut details = format!("Version {} · by {}", item.version, item.author);
        if !item.needs.is_empty() {
            details.push_str(&format!(" · needs {}", item.needs.join(", ")));
        }
        div()
            .py(px(10.0))
            .border_t_1()
            .border_color(theme::border())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .text_color(theme::splash())
                            .child(item.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme::rock_highlight())
                            .child(item.description.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme::rock())
                            .flex()
                            .gap(px(8.0))
                            .child(details)
                            .child(
                                div()
                                    .id(SharedString::from(format!("community-source-{}", item.id)))
                                    .text_color(theme::sky())
                                    .cursor_pointer()
                                    .child("View source")
                                    .on_click(move |_, _, cx| cx.open_url(&url)),
                            ),
                    )
                    .children(community.errors.get(&item.id).map(|err| {
                        div()
                            .text_size(px(12.0))
                            .text_color(theme::danger())
                            .child(err.clone())
                    })),
            )
            .child(action)
            .into_any_element()
    }

    pub(super) fn render_single_extension_workspace(
        &self,
        ext_id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.core.extensions.watch().borrow().clone();
        let body = if let Some((idx, ext)) = state
            .extensions
            .iter()
            .enumerate()
            .find(|(_, e)| e.id == ext_id)
        {
            self.render_extension_card(idx, ext, &self.core.community.state(), cx)
        } else {
            empty_state("Extension is no longer installed.".to_string()).into_any_element()
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .px(px(28.0))
            .py(px(18.0))
            .bg(theme::ink())
            .flex()
            .flex_col()
            .children(self.render_pairing_banner(cx))
            .child(
                div()
                    .id("pinned-extension-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
            .into_any_element()
    }

    fn render_extension_card(
        &self,
        idx: usize,
        ext: &ExtensionRecord,
        community: &CommunityState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id_update = ext.id.clone();
        let (status_text, status_color) = status_label_and_color(ext.status, ext.enabled);
        let id_toggle = ext.id.clone();
        let id_pin = ext.id.clone();
        let id_restart = ext.id.clone();
        let id_remove = ext.id.clone();
        let enabled = ext.enabled;
        let pinned = ext.pinned;

        let mut card = div()
            .w_full()
            .p(px(14.0))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(icons::extension_icon_el(
                                &ext.icon_name,
                                &ext.icon_png,
                                20.0,
                                if ext.enabled {
                                    theme::sky()
                                } else {
                                    theme::rock_highlight()
                                },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_size(px(13.5))
                                                    .text_color(theme::splash())
                                                    .child(ext.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(6.0))
                                                    .py(px(1.5))
                                                    .bg(theme::ink())
                                                    .text_size(px(10.5))
                                                    .text_color(status_color)
                                                    .child(status_text),
                                            ),
                                    )
                                    .when(!ext.description.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(theme::rock_highlight())
                                                .child(ext.description.clone()),
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when(ext.enabled, |el| {
                                el.child(
                                    quiet_btn(
                                        SharedString::from(format!("ext-pin-{idx}")),
                                        if pinned { "Unpin" } else { "Pin" },
                                    )
                                    .on_click(cx.listener(move |this, _, _, _| {
                                        this.core.extensions.set_pinned(id_pin.clone(), !pinned);
                                    })),
                                )
                                .child(
                                    quiet_btn(
                                        SharedString::from(format!("ext-restart-{idx}")),
                                        "Restart",
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            this.core.extensions.restart(id_restart.clone());
                                        },
                                    )),
                                )
                            })
                            .when(community.update_for(ext).is_some(), |el| {
                                let busy = community.busy.contains(&ext.id);
                                el.child(
                                    primary_btn(
                                        SharedString::from(format!("ext-update-{idx}")),
                                        if busy { "Updating…" } else { "Update" },
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            this.core.community.install(&id_update);
                                        },
                                    )),
                                )
                            })
                            .when(ext.removable, |el| {
                                el.child(
                                    quiet_btn(
                                        SharedString::from(format!("ext-remove-{idx}")),
                                        "Remove",
                                    )
                                    .on_click(cx.listener(
                                        move |this, _, _, _| {
                                            this.core.community.remove(&id_remove);
                                        },
                                    )),
                                )
                            })
                            .child(if ext.enabled {
                                quiet_btn(
                                    SharedString::from(format!("ext-toggle-{idx}")),
                                    "Disable",
                                )
                                .on_click(cx.listener(move |this, _, _, _| {
                                    this.core.extensions.set_enabled(id_toggle.clone(), !enabled);
                                }))
                                .into_any_element()
                            } else {
                                primary_btn(
                                    SharedString::from(format!("ext-toggle-{idx}")),
                                    "Enable",
                                )
                                .on_click(cx.listener(move |this, _, _, _| {
                                    this.core.extensions.set_enabled(id_toggle.clone(), !enabled);
                                }))
                                .into_any_element()
                            }),
                    ),
            );

        // Error banner + last stderr lines when an extension crashes or errors.
        if !ext.error.is_empty() {
            let mut err_box = div()
                .w_full()
                .p(px(10.0))
                .bg(theme::ink())
                .border_l_2()
                .border_color(theme::danger())
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(theme::danger())
                        .child(ext.error.clone()),
                );
            if !ext.stderr_tail.is_empty() {
                let tail = ext
                    .stderr_tail
                    .iter()
                    .rev()
                    .take(5)
                    .rev()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                err_box = err_box.child(
                    div()
                        .font_family("IBM Plex Mono")
                        .text_size(px(10.5))
                        .text_color(theme::rock_highlight())
                        .child(tail),
                );
            }
            card = card.child(err_box);
        }

        if let Some(problem) = community.errors.get(&ext.id) {
            card = card.child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme::danger())
                    .child(problem.clone()),
            );
        }

        // Latest toast if present.
        if let Some(toast) = ext.last_toast.as_ref()
            && !toast.message.is_empty()
        {
            card = card.child(
                div()
                    .px(px(10.0))
                    .py(px(6.0))
                    .bg(theme::ink())
                    .border_l_2()
                    .border_color(tone_color(toast.tone))
                    .text_size(px(12.0))
                    .text_color(tone_color(toast.tone))
                    .child(toast.message.clone()),
            );
        }

        // Declarative UI tree rendered natively in GPUI.
        if ext.enabled
            && let Some(tree) = ext.ui_tree.as_ref()
            && let Some(root) = tree.root.as_ref()
        {
            let mut seq = 0usize;
            card = card.child(
                div()
                    .w_full()
                    .pt(px(4.0))
                    .border_t_1()
                    .border_color(theme::border())
                    .child(self.render_ui_node(&ext.id, root, &mut seq, cx)),
            );
        }

        card.into_any_element()
    }

    fn render_ui_node(
        &self,
        ext_id: &str,
        node: &UiNode,
        seq: &mut usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        *seq += 1;
        let my_seq = *seq;
        let Some(kind) = node.kind.as_ref() else {
            return div().into_any_element();
        };

        match kind {
            UiNodeKind::Vstack(v) => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px((v.gap.max(2) as f32).min(32.0)))
                .children(
                    v.children
                        .iter()
                        .map(|c| self.render_ui_node(ext_id, c, seq, cx)),
                )
                .into_any_element(),

            UiNodeKind::Hstack(h) => div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px((h.gap.max(2) as f32).min(32.0)))
                .children(
                    h.children
                        .iter()
                        .map(|c| self.render_ui_node(ext_id, c, seq, cx)),
                )
                .into_any_element(),

            UiNodeKind::Grid(g) => div()
                .w_full()
                .flex()
                .flex_wrap()
                .gap(px((g.gap.max(4) as f32).min(24.0)))
                .children(g.children.iter().map(|c| {
                    div()
                        .min_w(px(140.0))
                        .flex_1()
                        .child(self.render_ui_node(ext_id, c, seq, cx))
                }))
                .into_any_element(),

            UiNodeKind::Card(c) => {
                let mut el = div()
                    .w_full()
                    .p(px(12.0))
                    .bg(theme::ink())
                    .border_1()
                    .border_color(theme::border())
                    .flex()
                    .flex_col()
                    .gap(px(8.0));
                if !c.title.is_empty() {
                    el = el.child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(13.0))
                            .text_color(theme::splash())
                            .child(c.title.clone()),
                    );
                }
                if !c.subtitle.is_empty() {
                    el = el.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme::rock_highlight())
                            .child(c.subtitle.clone()),
                    );
                }
                el.children(
                    c.children
                        .iter()
                        .map(|child| self.render_ui_node(ext_id, child, seq, cx)),
                )
                .into_any_element()
            }

            UiNodeKind::Text(t) => {
                let (size, weight, mono) =
                    match UiEmphasis::try_from(t.emphasis).unwrap_or(UiEmphasis::Body) {
                        UiEmphasis::Title => (15.0, FontWeight::SEMIBOLD, false),
                        UiEmphasis::Subtitle => (13.0, FontWeight::MEDIUM, false),
                        UiEmphasis::Caption => (11.0, FontWeight::NORMAL, false),
                        UiEmphasis::Mono => (12.0, FontWeight::NORMAL, true),
                        UiEmphasis::Body => (12.5, FontWeight::NORMAL, false),
                    };
                let mut el = div()
                    .text_size(px(size))
                    .font_weight(weight)
                    .text_color(tone_color(t.tone))
                    .child(t.text.clone());
                if mono {
                    el = el.font_family("IBM Plex Mono");
                }
                el.into_any_element()
            }

            UiNodeKind::Badge(b) => div()
                .px(px(8.0))
                .py(px(2.0))
                .bg(theme::surface())
                .border_1()
                .border_color(tone_color(b.tone))
                .text_size(px(11.0))
                .text_color(tone_color(b.tone))
                .child(b.text.clone())
                .into_any_element(),

            UiNodeKind::Progress(p) => {
                let frac = p.value.clamp(0.0, 1.0);
                let pct = (frac * 100.0).round() as u32;
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(11.5))
                            .text_color(theme::rock_highlight())
                            .child(p.label.clone())
                            .child(format!("{pct}%")),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(6.0))
                            .bg(theme::surface())
                            .child(
                                div()
                                    .w(gpui::relative(frac))
                                    .h(px(6.0))
                                    .bg(tone_color(p.tone)),
                            ),
                    )
                    .into_any_element()
            }

            UiNodeKind::Metric(m) => div()
                .p(px(8.0))
                .bg(theme::surface())
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(theme::rock_highlight())
                        .child(m.label.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(4.0))
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(match m.size() {
                                    UiSize::Default => 16.0,
                                    UiSize::Large => 24.0,
                                    UiSize::ExtraLarge => 40.0,
                                }))
                                .text_color(tone_color(m.tone))
                                .child(m.value.clone()),
                        )
                        .when(!m.unit.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme::rock_highlight())
                                    .child(m.unit.clone()),
                            )
                        }),
                )
                .into_any_element(),

            UiNodeKind::Divider(_) => div()
                .w_full()
                .h(px(1.0))
                .my(px(4.0))
                .bg(theme::border())
                .into_any_element(),

            UiNodeKind::Button(btn) => {
                let ext = ext_id.to_string();
                let act = btn.id.clone();
                let disabled = btn.disabled;
                let label = btn.label.clone();
                let tone = UiTone::try_from(btn.tone).unwrap_or(UiTone::Default);
                let el_id = SharedString::from(format!("ext-btn-{ext_id}-{}-{my_seq}", btn.id));
                let button = if tone == UiTone::Primary {
                    primary_btn(el_id, &label)
                } else {
                    let mut b = quiet_btn(el_id, &label);
                    if tone != UiTone::Default && tone != UiTone::Muted {
                        b = b.border_color(tone_color(btn.tone)).text_color(tone_color(btn.tone));
                    }
                    b
                };
                let (height, text_size) = match btn.size() {
                    UiSize::Default => (30.0, 12.0),
                    UiSize::Large => (44.0, 14.0),
                    UiSize::ExtraLarge => (88.0, 18.0),
                };
                let icon_color = match tone {
                    UiTone::Primary => theme::ink(),
                    UiTone::Default | UiTone::Muted => theme::splash_ring(),
                    _ => tone_color(btn.tone),
                };
                button
                    .h(px(height))
                    .text_size(px(text_size))
                    .when(!btn.icon_name.is_empty(), |el| {
                        // The label is already in the button, so reverse the row to put the icon first.
                        el.flex_row_reverse().gap(px(6.0)).child(icons::icon_el(
                            icons::extension_svg_path(&btn.icon_name),
                            text_size + 2.0,
                            icon_color,
                        ))
                    })
                    .when(!disabled, |el| {
                        el.on_click(cx.listener(move |this, _, _, _| {
                            this.core.extensions.send_event(UiEvent {
                                extension_id: ext.clone(),
                                action_id: act.clone(),
                                payload: Some(UiEventPayload::Click(true)),
                            });
                        }))
                    })
                    .into_any_element()
            }

            UiNodeKind::Toggle(tog) => {
                let ext = ext_id.to_string();
                let act = tog.id.clone();
                let next = !tog.checked;
                let disabled = tog.disabled;
                let pill_label = if tog.checked { "On" } else { "Off" };
                let el_id = SharedString::from(format!("ext-tog-{ext_id}-{}-{my_seq}", tog.id));
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme::splash())
                            .child(tog.label.clone()),
                    )
                    .child(
                        if tog.checked {
                            primary_btn(el_id, pill_label)
                        } else {
                            quiet_btn(el_id, pill_label)
                        }
                        .when(!disabled, |el| {
                            el.on_click(cx.listener(move |this, _, _, _| {
                                this.core.extensions.send_event(UiEvent {
                                    extension_id: ext.clone(),
                                    action_id: act.clone(),
                                    payload: Some(UiEventPayload::ToggleValue(next)),
                                });
                            }))
                        }),
                    )
                    .into_any_element()
            }

            UiNodeKind::Slider(sl) => {
                let min = if sl.min.is_finite() { sl.min } else { 0.0 };
                let max = if sl.max.is_finite() && sl.max > min {
                    sl.max
                } else {
                    min + 1.0
                };
                let cur = if sl.value.is_finite() {
                    sl.value.clamp(min, max)
                } else {
                    min
                };
                let step = if sl.step.is_finite() && sl.step > 0.0 {
                    sl.step
                } else {
                    ((max - min) / 10.0).max(1.0)
                };
                let dec_val = (cur - step).clamp(min, max);
                let inc_val = (cur + step).clamp(min, max);
                let frac = ((cur - min) / (max - min)).clamp(0.0, 1.0);
                let ext_dec = ext_id.to_string();
                let act_dec = sl.id.clone();
                let ext_inc = ext_id.to_string();
                let act_inc = sl.id.clone();
                let disabled = sl.disabled;
                let val_text = if sl.unit.is_empty() {
                    format!("{:.0}", sl.value)
                } else {
                    format!("{:.0}{}", sl.value, sl.unit)
                };

                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(12.0))
                            .child(div().text_color(theme::splash()).child(sl.label.clone()))
                            .child(
                                div()
                                    .font_family("IBM Plex Mono")
                                    .text_color(theme::sky())
                                    .child(val_text),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                quiet_btn(
                                    SharedString::from(format!(
                                        "ext-sl-dec-{ext_id}-{}-{my_seq}",
                                        sl.id
                                    )),
                                    "-",
                                )
                                .when(!disabled, |el| {
                                    el.on_click(cx.listener(move |this, _, _, _| {
                                        this.core.extensions.send_event(UiEvent {
                                            extension_id: ext_dec.clone(),
                                            action_id: act_dec.clone(),
                                            payload: Some(UiEventPayload::SliderValue(dec_val)),
                                        });
                                    }))
                                }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(6.0))
                                    .bg(theme::surface())
                                    .child(
                                        div()
                                            .w(gpui::relative(frac))
                                            .h(px(6.0))
                                            .bg(theme::sky()),
                                    ),
                            )
                            .child(
                                quiet_btn(
                                    SharedString::from(format!(
                                        "ext-sl-inc-{ext_id}-{}-{my_seq}",
                                        sl.id
                                    )),
                                    "+",
                                )
                                .when(!disabled, |el| {
                                    el.on_click(cx.listener(move |this, _, _, _| {
                                        this.core.extensions.send_event(UiEvent {
                                            extension_id: ext_inc.clone(),
                                            action_id: act_inc.clone(),
                                            payload: Some(UiEventPayload::SliderValue(inc_val)),
                                        });
                                    }))
                                }),
                            ),
                    )
                    .into_any_element()
            }

            UiNodeKind::Select(sel) => {
                let disabled = sel.disabled;
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .when(!sel.label.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme::rock_highlight())
                                .child(sel.label.clone()),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(6.0))
                            .children(sel.options.iter().enumerate().map(|(oi, opt)| {
                                let is_sel = opt.value == sel.selected;
                                let ext = ext_id.to_string();
                                let act = sel.id.clone();
                                let val = opt.value.clone();
                                let el_id = SharedString::from(format!(
                                    "ext-sel-{ext_id}-{}-{my_seq}-{oi}",
                                    sel.id
                                ));
                                let btn = if is_sel {
                                    primary_btn(el_id, &opt.label)
                                } else {
                                    quiet_btn(el_id, &opt.label)
                                };
                                btn.when(!disabled, |el| {
                                    el.on_click(cx.listener(move |this, _, _, _| {
                                        this.core.extensions.send_event(UiEvent {
                                            extension_id: ext.clone(),
                                            action_id: act.clone(),
                                            payload: Some(UiEventPayload::SelectValue(val.clone())),
                                        });
                                    }))
                                })
                            })),
                    )
                    .into_any_element()
            }

            UiNodeKind::TextInput(inp) => {
                let ext = ext_id.to_string();
                let act = inp.id.clone();
                let val = inp.value.clone();
                let disabled = inp.disabled;
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .px(px(8.0))
                            .py(px(6.0))
                            .bg(theme::surface())
                            .border_1()
                            .border_color(theme::border())
                            .text_size(px(12.0))
                            .text_color(if inp.value.is_empty() {
                                theme::rock_highlight()
                            } else {
                                theme::splash()
                            })
                            .child(if inp.value.is_empty() {
                                inp.placeholder.clone()
                            } else {
                                inp.value.clone()
                            }),
                    )
                    .child(
                        quiet_btn(
                            SharedString::from(format!("ext-inp-{ext_id}-{}-{my_seq}", inp.id)),
                            &inp.submit_label,
                        )
                        .when(!disabled, |el| {
                            el.on_click(cx.listener(move |this, _, _, _| {
                                this.core.extensions.send_event(UiEvent {
                                    extension_id: ext.clone(),
                                    action_id: act.clone(),
                                    payload: Some(UiEventPayload::TextValue(val.clone())),
                                });
                            }))
                        }),
                    )
                    .into_any_element()
            }
        }
    }
}
