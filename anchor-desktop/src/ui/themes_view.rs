//! GPUI Themes page: installed theme browser, JSON import/export,
//! Desktop ↔ Mobile theme sync, and live Custom Theme Maker.

use std::fs;

use anchor_core::AnchorCore;
use gpui::{
    Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, rgb,
};
use tokio::runtime::Handle as TokioHandle;

use super::text_input::{TextFieldKeyOutcome, TextFieldOpts, TextFieldState, text_input_box};
use super::theme::{self, SCHEMA_VERSION, ThemeColors, ThemeConfig, spx as px};
use super::widgets::{panel_card, primary_btn, quiet_btn, status_badge};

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

struct DraftColors {
    bg: TextFieldState,
    surface: TextFieldState,
    border: TextFieldState,
    accent: TextFieldState,
    accent_hover: TextFieldState,
    connected: TextFieldState,
    danger: TextFieldState,
    warning: TextFieldState,
    text_primary: TextFieldState,
    text_secondary: TextFieldState,
    text_muted: TextFieldState,
    icon: TextFieldState,
}

impl DraftColors {
    fn from_theme_colors(c: &ThemeColors) -> Self {
        Self {
            bg: TextFieldState::new(&c.bg),
            surface: TextFieldState::new(&c.surface),
            border: TextFieldState::new(&c.border),
            accent: TextFieldState::new(&c.accent),
            accent_hover: TextFieldState::new(&c.accent_hover),
            connected: TextFieldState::new(&c.connected),
            danger: TextFieldState::new(&c.danger),
            warning: TextFieldState::new(&c.warning),
            text_primary: TextFieldState::new(&c.text_primary),
            text_secondary: TextFieldState::new(&c.text_secondary),
            text_muted: TextFieldState::new(&c.text_muted),
            icon: TextFieldState::new(&c.icon),
        }
    }

    fn to_theme_colors(&self) -> ThemeColors {
        ThemeColors {
            bg: self.bg.text().to_string(),
            surface: self.surface.text().to_string(),
            border: self.border.text().to_string(),
            accent: self.accent.text().to_string(),
            accent_hover: self.accent_hover.text().to_string(),
            connected: self.connected.text().to_string(),
            danger: self.danger.text().to_string(),
            warning: self.warning.text().to_string(),
            text_primary: self.text_primary.text().to_string(),
            text_secondary: self.text_secondary.text().to_string(),
            text_muted: self.text_muted.text().to_string(),
            icon: self.icon.text().to_string(),
        }
    }
}

fn filter_theme_id_char(c: char) -> Option<char> {
    let lc = c.to_ascii_lowercase();
    if lc.is_ascii_lowercase() || lc.is_ascii_digit() || lc == '-' || lc == '_' {
        Some(lc)
    } else {
        None
    }
}

fn filter_hex_char(c: char) -> Option<char> {
    if c == '#' || c.is_ascii_hexdigit() {
        Some(c.to_ascii_uppercase())
    } else {
        None
    }
}

pub struct ThemesPanel {
    core: AnchorCore,
    rt: TokioHandle,
    focus_handle: FocusHandle,
    active_field: DraftField,
    draft_name: TextFieldState,
    draft_id: TextFieldState,
    draft_colors: DraftColors,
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
            draft_name: TextFieldState::new(format!("{} Custom", current.name)),
            draft_id: TextFieldState::new(format!("{}-custom", current.id)),
            draft_colors: DraftColors::from_theme_colors(&current.colors),
            status_message: None,
        }
    }

    fn load_into_maker(&mut self, cfg: &ThemeConfig, fork_if_builtin: bool) {
        if fork_if_builtin && theme::is_builtin_id(&cfg.id) {
            self.draft_name.set(format!("{} Custom", cfg.name));
            self.draft_id.set(format!("{}-custom", cfg.id));
        } else {
            self.draft_name.set(cfg.name.clone());
            self.draft_id.set(cfg.id.clone());
        }
        self.draft_colors = DraftColors::from_theme_colors(&cfg.colors);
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

    fn draft_field_mut(&mut self, field: DraftField) -> Option<(&mut TextFieldState, TextFieldOpts)> {
        let name_opts = TextFieldOpts {
            max_chars: Some(64),
            ..Default::default()
        };
        let id_opts = TextFieldOpts {
            max_chars: Some(64),
            char_filter: Some(filter_theme_id_char),
            ..Default::default()
        };
        let hex_opts = TextFieldOpts {
            max_chars: Some(7),
            char_filter: Some(filter_hex_char),
            ..Default::default()
        };
        match field {
            DraftField::None => None,
            DraftField::Name => Some((&mut self.draft_name, name_opts)),
            DraftField::Id => Some((&mut self.draft_id, id_opts)),
            DraftField::Bg => Some((&mut self.draft_colors.bg, hex_opts)),
            DraftField::Surface => Some((&mut self.draft_colors.surface, hex_opts)),
            DraftField::Border => Some((&mut self.draft_colors.border, hex_opts)),
            DraftField::Accent => Some((&mut self.draft_colors.accent, hex_opts)),
            DraftField::AccentHover => Some((&mut self.draft_colors.accent_hover, hex_opts)),
            DraftField::Connected => Some((&mut self.draft_colors.connected, hex_opts)),
            DraftField::Danger => Some((&mut self.draft_colors.danger, hex_opts)),
            DraftField::Warning => Some((&mut self.draft_colors.warning, hex_opts)),
            DraftField::TextPrimary => Some((&mut self.draft_colors.text_primary, hex_opts)),
            DraftField::TextSecondary => Some((&mut self.draft_colors.text_secondary, hex_opts)),
            DraftField::TextMuted => Some((&mut self.draft_colors.text_muted, hex_opts)),
            DraftField::Icon => Some((&mut self.draft_colors.icon, hex_opts)),
        }
    }

    fn save_and_apply_draft(&mut self, cx: &mut Context<Self>) {
        let cfg = ThemeConfig {
            schema_version: SCHEMA_VERSION,
            id: self.draft_id.text().trim().to_string(),
            name: self.draft_name.text().trim().to_string(),
            colors: self.draft_colors.to_theme_colors(),
        };
        match theme::upsert_theme(cfg) {
            Ok(saved) => match theme::apply_theme(&saved.id) {
                Ok(applied) => {
                    self.draft_id.set(applied.id.clone());
                    self.draft_name.set(applied.name.clone());
                    self.draft_colors = DraftColors::from_theme_colors(&applied.colors);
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
        let active = self.active_field;
        let Some((state, opts)) = self.draft_field_mut(active) else {
            return;
        };
        match state.handle_key_down(event, cx, opts) {
            TextFieldKeyOutcome::Changed => cx.notify(),
            TextFieldKeyOutcome::Escape => {
                self.active_field = DraftField::None;
                cx.notify();
            }
            TextFieldKeyOutcome::Tab { reverse } => {
                self.active_field = if reverse {
                    self.active_field.prev()
                } else {
                    self.active_field.next()
                };
                cx.notify();
            }
            TextFieldKeyOutcome::Submit => {
                self.save_and_apply_draft(cx);
            }
            TextFieldKeyOutcome::Ignored => {}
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
        state: &TextFieldState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let focused = self.active_field == field;
        let parsed = theme::parse_hex_u32(state.text());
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
                text_input_box(id, state, "#000000", focused, true)
                    .w(px(108.0))
                    .h(px(26.0))
                    .bg(theme::ink())
                    .border_color(if focused {
                        theme::sky()
                    } else if parsed.is_none() {
                        theme::danger()
                    } else {
                        theme::border()
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            this.active_field = field;
                            if let Some((f, _)) = this.draft_field_mut(field) {
                                f.handle_mouse_down(event);
                            }
                            window.focus(&this.focus_handle, cx);
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(
                        move |this, event: &MouseMoveEvent, _window, cx| {
                            if this.active_field == field
                                && let Some((f, _)) = this.draft_field_mut(field)
                                && f.handle_mouse_move(event)
                            {
                                cx.notify();
                            }
                        },
                    )),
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
                                                        el.child(status_badge("active", theme::green()))
                                                    })
                                                    .when(is_builtin && !is_active, |el| {
                                                        el.child(status_badge("built-in", theme::rock()))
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
                panel_card("Custom theme maker").child(
                    div()
                        .p(px(14.0))
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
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
                                        text_input_box(
                                            "theme-maker-name",
                                            &self.draft_name,
                                            "Theme name…",
                                            name_focused,
                                            false,
                                        )
                                        .h(px(28.0))
                                        .bg(theme::ink())
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                |this, event: &MouseDownEvent, window, cx| {
                                                    this.active_field = DraftField::Name;
                                                    this.draft_name.handle_mouse_down(event);
                                                    window.focus(&this.focus_handle, cx);
                                                    cx.notify();
                                                },
                                            ),
                                        )
                                        .on_mouse_move(cx.listener(
                                            |this, event: &MouseMoveEvent, _window, cx| {
                                                if this.active_field == DraftField::Name
                                                    && this.draft_name.handle_mouse_move(event)
                                                {
                                                    cx.notify();
                                                }
                                            },
                                        )),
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
                                        text_input_box(
                                            "theme-maker-id",
                                            &self.draft_id,
                                            "my-theme",
                                            id_focused,
                                            true,
                                        )
                                        .h(px(28.0))
                                        .bg(theme::ink())
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                |this, event: &MouseDownEvent, window, cx| {
                                                    this.active_field = DraftField::Id;
                                                    this.draft_id.handle_mouse_down(event);
                                                    window.focus(&this.focus_handle, cx);
                                                    cx.notify();
                                                },
                                            ),
                                        )
                                        .on_mouse_move(cx.listener(
                                            |this, event: &MouseMoveEvent, _window, cx| {
                                                if this.active_field == DraftField::Id
                                                    && this.draft_id.handle_mouse_move(event)
                                                {
                                                    cx.notify();
                                                }
                                            },
                                        )),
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
                ),
            )
    }
}
