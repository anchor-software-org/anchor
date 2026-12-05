//! GPUI Themes page: installed theme browser, JSON import/export,
//! Desktop ↔ Mobile theme sync, and live Custom Theme Maker.

use std::fs;

use anchor_core::AnchorCore;
use gpui::{
    Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, rgb,
};
use tokio::runtime::Handle as TokioHandle;

use super::theme::{self, SCHEMA_VERSION, ThemeColors, ThemeConfig, spx as px};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DraftField {
    None,
    Name,
    Id,
    Bg,
    Surface,
    Border,
    Accent,
    AccentHover,
    Connected,
    Danger,
    Warning,
    TextPrimary,
    TextSecondary,
    TextMuted,
    Icon,
}

impl DraftField {
    const ORDER: &'static [DraftField] = &[
        DraftField::Name,
        DraftField::Id,
        DraftField::Bg,
        DraftField::Surface,
        DraftField::Border,
        DraftField::Accent,
        DraftField::AccentHover,
        DraftField::Connected,
        DraftField::Danger,
        DraftField::Warning,
        DraftField::TextPrimary,
        DraftField::TextSecondary,
        DraftField::TextMuted,
        DraftField::Icon,
    ];

    fn next(self) -> Self {
        let Some(idx) = Self::ORDER.iter().position(|f| *f == self) else {
            return DraftField::Name;
        };
        Self::ORDER[(idx + 1) % Self::ORDER.len()]
    }

    fn prev(self) -> Self {
        let Some(idx) = Self::ORDER.iter().position(|f| *f == self) else {
            return DraftField::Icon;
        };
        Self::ORDER[(idx + Self::ORDER.len() - 1) % Self::ORDER.len()]
    }
}

pub struct ThemesPanel {
    core: AnchorCore,
    rt: TokioHandle,
    focus_handle: FocusHandle,
    active_field: DraftField,
    draft_name: String,
    draft_id: String,
    draft_colors: ThemeColors,
    status_message: Option<(String, bool)>, // (text, is_error)
}

impl ThemesPanel {
    pub fn new(core: AnchorCore, rt: TokioHandle, cx: &mut Context<Self>) -> Self {
        let current = theme::list_themes()
            .into_iter()
            .find(|t| t.id == theme::active_theme_id())
            .unwrap_or_else(|| theme::builtin_themes().remove(0));

        Self {
            core,
            rt,
            focus_handle: cx.focus_handle(),
            active_field: DraftField::None,
            draft_name: format!("{} Custom", current.name),
            draft_id: format!("{}-custom", current.id),
            draft_colors: current.colors,
            status_message: None,
        }
    }

    fn load_into_maker(&mut self, cfg: &ThemeConfig, fork_if_builtin: bool) {
        if fork_if_builtin && theme::is_builtin_id(&cfg.id) {
            self.draft_name = format!("{} Custom", cfg.name);
            self.draft_id = format!("{}-custom", cfg.id);
        } else {
            self.draft_name = cfg.name.clone();
            self.draft_id = cfg.id.clone();
        }
        self.draft_colors = cfg.colors.clone();
        self.status_message = Some((format!("Loaded '{}' into theme maker", cfg.name), false));
    }

    fn push_catalog_update(&self, push_to_peers: bool) {
        let (entries, active_id) = theme::synced_catalog_snapshot();
        self.core.themes.set_local_catalog(entries, active_id);
        if push_to_peers {
            let themes = self.core.themes.clone();
            self.rt.spawn(async move {
                let _ = themes.push_catalog_to_all().await;
            });
        }
    }

    fn draft_value_mut(&mut self, field: DraftField) -> Option<&mut String> {
        match field {
            DraftField::None => None,
            DraftField::Name => Some(&mut self.draft_name),
            DraftField::Id => Some(&mut self.draft_id),
            DraftField::Bg => Some(&mut self.draft_colors.bg),
            DraftField::Surface => Some(&mut self.draft_colors.surface),
            DraftField::Border => Some(&mut self.draft_colors.border),
            DraftField::Accent => Some(&mut self.draft_colors.accent),
            DraftField::AccentHover => Some(&mut self.draft_colors.accent_hover),
            DraftField::Connected => Some(&mut self.draft_colors.connected),
            DraftField::Danger => Some(&mut self.draft_colors.danger),
            DraftField::Warning => Some(&mut self.draft_colors.warning),
            DraftField::TextPrimary => Some(&mut self.draft_colors.text_primary),
            DraftField::TextSecondary => Some(&mut self.draft_colors.text_secondary),
            DraftField::TextMuted => Some(&mut self.draft_colors.text_muted),
            DraftField::Icon => Some(&mut self.draft_colors.icon),
        }
    }

    fn save_and_apply_draft(&mut self, cx: &mut Context<Self>) {
        let cfg = ThemeConfig {
            schema_version: SCHEMA_VERSION,
            id: self.draft_id.trim().to_string(),
            name: self.draft_name.trim().to_string(),
            colors: self.draft_colors.clone(),
        };
        match theme::upsert_theme(cfg) {
            Ok(saved) => match theme::apply_theme(&saved.id) {
                Ok(applied) => {
                    self.draft_id = applied.id.clone();
                    self.draft_name = applied.name.clone();
                    self.draft_colors = applied.colors.clone();
                    self.status_message = Some((
                        format!("Saved and applied '{}' ({})", applied.name, applied.id),
                        false,
                    ));
                    self.core
                        .system
                        .push_log(format!("saved and applied theme '{}'", applied.id));
                    self.push_catalog_update(true);
                }
                Err(err) => {
                    self.status_message = Some((err.to_string(), true));
                }
            },
            Err(err) => {
                self.status_message = Some((err.to_string(), true));
            }
        }
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.active_field == DraftField::None {
            return;
        }
        let key = event.keystroke.key.as_str();
        if event.keystroke.modifiers.control
            || event.keystroke.modifiers.alt
            || event.keystroke.modifiers.platform
        {
            return;
        }
        match key {
            "escape" => {
                self.active_field = DraftField::None;
                cx.notify();
            }
            "tab" => {
                self.active_field = if event.keystroke.modifiers.shift {
                    self.active_field.prev()
                } else {
                    self.active_field.next()
                };
                cx.notify();
            }
            "enter" => {
                self.save_and_apply_draft(cx);
            }
            "backspace" => {
                if let Some(buf) = self.draft_value_mut(self.active_field) {
                    buf.pop();
                }
                cx.notify();
            }
            _ => {
                if let Some(ch) = &event.keystroke.key_char
                    && !ch.is_empty()
                {
                    let field = self.active_field;
                    if let Some(buf) = self.draft_value_mut(field) {
                        let max_len = match field {
                            DraftField::Name | DraftField::Id => 64,
                            _ => 7,
                        };
                        for c in ch.chars() {
                            if buf.chars().count() >= max_len {
                                break;
                            }
                            if c.is_control() {
                                continue;
                            }
                            match field {
                                DraftField::Id => {
                                    let lc = c.to_ascii_lowercase();
                                    if lc.is_ascii_lowercase()
                                        || lc.is_ascii_digit()
                                        || lc == '-'
                                        || lc == '_'
                                    {
                                        buf.push(lc);
                                    }
                                }
                                DraftField::Name => {
                                    buf.push(c);
                                }
                                _ => {
                                    if c == '#' || c.is_ascii_hexdigit() {
                                        buf.push(c.to_ascii_uppercase());
                                    }
                                }
                            }
                        }
                    }
                    cx.notify();
                }
            }
        }
    }

    fn trigger_import(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let picked = rfd::FileDialog::new()
                    .add_filter("Anchor Theme JSON", &["json"])
                    .pick_file();
                let _ = tx.send(picked);
            });
            let Ok(Some(path)) = rx.await else {
                return;
            };
            let result = match fs::metadata(&path) {
                Ok(meta) if meta.len() as usize > theme::MAX_THEME_JSON_BYTES => {
                    Err(format!(
                        "File too large ({} bytes; max {} bytes)",
                        meta.len(),
                        theme::MAX_THEME_JSON_BYTES
                    ))
                }
                Ok(_) => match fs::read_to_string(&path) {
                    Ok(raw) => theme::import_theme_json(&raw).map_err(|e| e.to_string()),
                    Err(e) => Err(format!("Failed to read file: {e}")),
                },
                Err(e) => Err(format!("Failed to stat file: {e}")),
            };
            let _ = this.update(cx, |panel, cx| {
                match result {
                    Ok(imported) => {
                        let _ = theme::apply_theme(&imported.id);
                        panel.status_message = Some((
                            format!("Imported and applied '{}' ({})", imported.name, imported.id),
                            false,
                        ));
                        panel
                            .core
                            .system
                            .push_log(format!("imported theme '{}'", imported.id));
                        panel.push_catalog_update(true);
                    }
                    Err(msg) => {
                        panel.status_message = Some((msg, true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_export(&mut self, cfg: ThemeConfig, cx: &mut Context<Self>) {
        let json = match cfg.to_json_pretty() {
            Ok(j) => j,
            Err(e) => {
                self.status_message = Some((e.to_string(), true));
                cx.notify();
                return;
            }
        };
        let filename = format!("{}.json", cfg.id);
        let name = cfg.name.clone();
        cx.spawn(async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            std::thread::spawn(move || {
                let dest = rfd::FileDialog::new()
                    .set_file_name(&filename)
                    .add_filter("Anchor Theme JSON", &["json"])
                    .save_file();
                let _ = tx.send(dest);
            });
            let Ok(Some(path)) = rx.await else {
                return;
            };
            let res = fs::write(&path, json).map(|_| path.display().to_string());
            let _ = this.update(cx, |panel, cx| {
                match res {
                    Ok(dest) => {
                        panel.status_message = Some((format!("Exported '{name}' to {dest}"), false));
                    }
                    Err(e) => {
                        panel.status_message = Some((format!("Export failed: {e}"), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn trigger_sync_to_devices(&mut self, apply_on_remote: bool, cx: &mut Context<Self>) {
        let (entries, active_id) = theme::synced_catalog_snapshot();
        let count = entries.len();
        let wire_active = if apply_on_remote {
            active_id
        } else {
            String::new()
        };
        self.core.themes.set_local_catalog(entries, wire_active);
        let themes = self.core.themes.clone();
        let sys = self.core.system.clone();
        let rt = self.rt.clone();
        cx.spawn(async move |this, cx| {
            let sent = rt.spawn(async move { themes.push_catalog_to_all().await }).await.unwrap_or(0);
            let msg = if sent > 0 {
                if apply_on_remote {
                    sys.push_log(format!("synced & applied theme to {sent} device(s)"));
                    format!("Synced & applied active theme to {sent} connected device(s)")
                } else {
                    sys.push_log(format!("synced {count} themes to {sent} device(s)"));
                    format!("Synced {count} themes to {sent} connected device(s)")
                }
            } else {
                "No connected devices — themes will auto-sync when a device connects".to_string()
            };
            let _ = this.update(cx, |panel, cx| {
                panel.status_message = Some((msg, false));
                cx.notify();
            });
        })
        .detach();
    }

    fn render_color_input(
        &self,
        id: &'static str,
        label: &'static str,
        field: DraftField,
        value: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused = self.active_field == field;
        let parsed = theme::parse_hex_u32(value);
        let swatch_color = parsed.map(rgb).unwrap_or_else(theme::danger);

        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .py(px(4.0))
            .px(px(6.0))
            .border_b_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .w(px(16.0))
                            .h(px(16.0))
                            .bg(swatch_color)
                            .border_1()
                            .border_color(if parsed.is_some() {
                                theme::border()
                            } else {
                                theme::danger()
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme::rock_highlight())
                            .child(label),
                    ),
            )
            .child(
                div()
                    .id(id)
                    .w(px(108.0))
                    .h(px(26.0))
                    .px(px(8.0))
                    .bg(theme::ink())
                    .border_1()
                    .border_color(if focused {
                        theme::sky()
                    } else if parsed.is_none() {
                        theme::danger()
                    } else {
                        theme::border()
                    })
                    .flex()
                    .items_center()
                    .cursor_text()
                    .font_family("IBM Plex Mono")
                    .text_size(px(12.0))
                    .text_color(theme::splash())
                    .child(value.to_string())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.active_field = field;
                        window.focus(&this.focus_handle);
                        cx.notify();
                    })),
            )
    }
}

impl Render for ThemesPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let themes = theme::list_themes();
        let active_id = theme::active_theme_id();
        let name_focused = self.active_field == DraftField::Name;
        let id_focused = self.active_field == DraftField::Id;

        div()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .flex()
            .flex_col()
            .gap(px(14.0))
            // Header + Top Actions
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .text_color(theme::splash())
                                    .child("Themes"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(theme::rock())
                                    .child("Customize palette, import/export JSON, and sync with mobile"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                quiet_btn("themes-import-btn", "Import JSON").on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.trigger_import(cx);
                                    },
                                )),
                            )
                            .child(
                                quiet_btn("themes-sync-btn", "Sync themes").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.trigger_sync_to_devices(false, cx);
                                    }),
                                ),
                            )
                            .child(
                                primary_btn("themes-sync-apply-btn", "Sync & apply on phone")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_sync_to_devices(true, cx);
                                    })),
                            ),
                    ),
            )
            // Status Banner
            .when_some(self.status_message.clone(), |el, (msg, is_err)| {
                el.child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .bg(theme::surface())
                        .border_l_2()
                        .border_color(if is_err { theme::danger() } else { theme::green() })
                        .text_size(px(12.0))
                        .text_color(if is_err {
                            theme::danger()
                        } else {
                            theme::splash()
                        })
                        .child(msg),
                )
            })
            // Installed Themes list
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .pb(px(6.0))
                            .text_size(px(11.5))
                            .text_color(theme::rock())
                            .child(format!("Installed themes ({})", themes.len())),
                    )
                    .child(
                        div()
                            .border_t_1()
                            .border_color(theme::border())
                            .flex()
                            .flex_col()
                            .children(themes.into_iter().map(|t| {
                                let is_active = t.id == active_id;
                                let is_builtin = theme::is_builtin_id(&t.id);
                                let tid_apply = t.id.clone();
                                let tid_del = t.id.clone();
                                let t_edit = t.clone();
                                let t_export = t.clone();

                                let swatches = [
                                    &t.colors.bg,
                                    &t.colors.surface,
                                    &t.colors.accent,
                                    &t.colors.connected,
                                    &t.colors.text_primary,
                                ];

                                div()
                                    .min_h(px(42.0))
                                    .px(px(8.0))
                                    .py(px(6.0))
                                    .border_b_1()
                                    .border_color(theme::border())
                                    .bg(if is_active {
                                        theme::surface()
                                    } else {
                                        theme::ink()
                                    })
                                    .hover(|s| s.bg(theme::surface()))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(10.0))
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(2.0))
                                                    .children(swatches.into_iter().map(|hex| {
                                                        let c = theme::parse_hex_u32(hex)
                                                            .map(rgb)
                                                            .unwrap_or_else(theme::border);
                                                        div()
                                                            .w(px(12.0))
                                                            .h(px(12.0))
                                                            .bg(c)
                                                            .border_1()
                                                            .border_color(theme::border())
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_baseline()
                                                    .gap(px(8.0))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.0))
                                                            .text_color(theme::splash())
                                                            .child(t.name.clone()),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family("IBM Plex Mono")
                                                            .text_size(px(11.0))
                                                            .text_color(theme::rock())
                                                            .child(t.id.clone()),
                                                    )
                                                    .when(is_active, |el| {
                                                        el.child(
                                                            div()
                                                                .text_size(px(11.0))
                                                                .text_color(theme::green())
                                                                .child("active"),
                                                        )
                                                    })
                                                    .when(is_builtin && !is_active, |el| {
                                                        el.child(
                                                            div()
                                                                .text_size(px(11.0))
                                                                .text_color(theme::rock())
                                                                .child("built-in"),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .when(!is_active, |el| {
                                                el.child(
                                                    primary_btn(
                                                        SharedString::from(format!(
                                                            "theme-apply-{}",
                                                            t.id
                                                        )),
                                                        "Apply",
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        match theme::apply_theme(&tid_apply) {
                                                            Ok(applied) => {
                                                                this.status_message = Some((
                                                                    format!(
                                                                        "Applied '{}'",
                                                                        applied.name
                                                                    ),
                                                                    false,
                                                                ));
                                                                this.push_catalog_update(true);
                                                            }
                                                            Err(e) => {
                                                                this.status_message =
                                                                    Some((e.to_string(), true));
                                                            }
                                                        }
                                                        cx.notify();
                                                    })),
                                                )
                                            })
                                            .child(
                                                quiet_btn(
                                                    SharedString::from(format!(
                                                        "theme-edit-{}",
                                                        t.id
                                                    )),
                                                    "Edit",
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.load_into_maker(&t_edit, true);
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                quiet_btn(
                                                    SharedString::from(format!(
                                                        "theme-export-{}",
                                                        t.id
                                                    )),
                                                    "Export JSON",
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.trigger_export(t_export.clone(), cx);
                                                })),
                                            )
                                            .when(!is_builtin, |el| {
                                                el.child(
                                                    quiet_btn(
                                                        SharedString::from(format!(
                                                            "theme-del-{}",
                                                            t.id
                                                        )),
                                                        "Delete",
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        match theme::delete_theme(&tid_del) {
                                                            Ok(()) => {
                                                                this.status_message = Some((
                                                                    format!(
                                                                        "Deleted theme '{tid_del}'"
                                                                    ),
                                                                    false,
                                                                ));
                                                                this.push_catalog_update(true);
                                                            }
                                                            Err(e) => {
                                                                this.status_message =
                                                                    Some((e.to_string(), true));
                                                            }
                                                        }
                                                        cx.notify();
                                                    })),
                                                )
                                            }),
                                    )
                            })),
                    ),
            )
            // Custom Theme Maker
            .child(
                div()
                    .p(px(14.0))
                    .bg(theme::surface())
                    .border_1()
                    .border_color(theme::border())
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme::splash())
                                    .child("Custom theme maker"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(theme::rock())
                                    .child("Click any field to type · Tab for next · Enter to save"),
                            ),
                    )
                    // Name & ID row
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme::rock())
                                            .child("Theme name"),
                                    )
                                    .child(
                                        div()
                                            .id("theme-maker-name")
                                            .h(px(28.0))
                                            .px(px(8.0))
                                            .bg(theme::ink())
                                            .border_1()
                                            .border_color(if name_focused {
                                                theme::sky()
                                            } else {
                                                theme::border()
                                            })
                                            .flex()
                                            .items_center()
                                            .cursor_text()
                                            .text_size(px(12.5))
                                            .text_color(theme::splash())
                                            .child(self.draft_name.clone())
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.active_field = DraftField::Name;
                                                window.focus(&this.focus_handle);
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(theme::rock())
                                            .child("Unique ID (a-z, 0-9, -, _)"),
                                    )
                                    .child(
                                        div()
                                            .id("theme-maker-id")
                                            .h(px(28.0))
                                            .px(px(8.0))
                                            .bg(theme::ink())
                                            .border_1()
                                            .border_color(if id_focused {
                                                theme::sky()
                                            } else {
                                                theme::border()
                                            })
                                            .flex()
                                            .items_center()
                                            .cursor_text()
                                            .font_family("IBM Plex Mono")
                                            .text_size(px(12.0))
                                            .text_color(theme::splash())
                                            .child(self.draft_id.clone())
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.active_field = DraftField::Id;
                                                window.focus(&this.focus_handle);
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    // Color inputs in 2 balanced columns
                    .child(
                        div()
                            .flex()
                            .gap(px(16.0))
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(self.render_color_input(
                                        "tm-bg",
                                        "Background (bg)",
                                        DraftField::Bg,
                                        &self.draft_colors.bg,
                                        cx,
                                    ))
                                    .child(self.render_color_input(
                                        "tm-surface",
                                        "Surface",
                                        DraftField::Surface,
                                        &self.draft_colors.surface,
                                        cx,
                                    ))
                                    .child(self.render_color_input(
                                        "tm-border",
                                        "Border",
                                        DraftField::Border,
                                        &self.draft_colors.border,
                                        cx,
                                    ))
                                    .child(self.render_color_input(
                                        "tm-accent",
                                        "Accent",
                                        DraftField::Accent,
                                        &self.draft_colors.accent,
                                        cx,
                                    ))
                                    .child(self.render_color_input(
                                        "tm-accent-hover",
                                        "Accent hover",
                                        DraftField::AccentHover,
                                        &self.draft_colors.accent_hover,
                                        cx,
                                    ))
                                    .child(self.render_color_input(
                                        "tm-connected",
                                        "Connected",
                                        DraftField::Connected,
                                        &self.draft_colors.connected,
                                        cx,
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(self.render_color_input(
                                        "tm-danger",
                                        "Danger",
                                        DraftField::Danger,
                                        &self.draft_colors.danger,
                                        cx,
                                    ))
                                    .child(self.render_color_input(
                                        "tm-warning",
                                        "Warning",
                                        DraftField::Warning,
                                        &self.draft_colors.warning,
                                        cx,
                                    ))
                                    .child(self.render_color_input(
                                        "tm-text-primary",
                                        "Text primary",
                                        DraftField::TextPrimary,
                                        &self.draft_colors.text_primary,
                                        cx,
                                    ))
                                    .child(self.render_color_input(
                                        "tm-text-secondary",
                                        "Text secondary",
                                        DraftField::TextSecondary,
                                        &self.draft_colors.text_secondary,
                                        cx,
                                    ))
                                    .child(self.render_color_input(
                                        "tm-text-muted",
                                        "Text muted",
                                        DraftField::TextMuted,
                                        &self.draft_colors.text_muted,
                                        cx,
                                    ))
                                    .child(self.render_color_input(
                                        "tm-icon",
                                        "App Icon",
                                        DraftField::Icon,
                                        &self.draft_colors.icon,
                                        cx,
                                    )),
                            ),
                    )
                    // Save & Apply / Reset buttons
                    .child(
                        div()
                            .pt(px(4.0))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                quiet_btn("tm-reset-btn", "Reset from active").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        if let Some(active) = theme::list_themes()
                                            .into_iter()
                                            .find(|t| t.id == theme::active_theme_id())
                                        {
                                            this.load_into_maker(&active, true);
                                            cx.notify();
                                        }
                                    }),
                                ),
                            )
                            .child(
                                primary_btn("tm-save-apply-btn", "Save & Apply").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.save_and_apply_draft(cx);
                                    }),
                                ),
                            ),
                    ),
            )
    }
}

fn primary_btn(id: impl Into<gpui::ElementId>, label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(10.0))
        .py(px(5.0))
        .bg(theme::sky())
        .text_size(px(12.5))
        .text_color(theme::ink())
        .cursor_pointer()
        .hover(|s| s.bg(theme::sky_hover()))
        .child(label.to_string())
}

fn quiet_btn(id: impl Into<gpui::ElementId>, label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(8.0))
        .py(px(5.0))
        .text_size(px(12.5))
        .text_color(theme::splash_ring())
        .cursor_pointer()
        .hover(|s| s.bg(theme::water_deep()).text_color(theme::splash()))
        .child(label.to_string())
}
