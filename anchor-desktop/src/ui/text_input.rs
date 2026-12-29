//! Reusable single-line GPUI text input state and Zed-style `ShapedLine`
//! renderer with full UTF-8 cursor navigation, text selection, click-to-cursor,
//! drag selection, word movement/deletion, and clipboard support.

use std::{cell::RefCell, ops::Range, rc::Rc};

use gpui::{
    Bounds, ContentMask, Hsla, InteractiveElement, KeyDownEvent, MouseDownEvent, MouseMoveEvent,
    ParentElement, Pixels, ShapedLine, SharedString, Styled, TextRun, canvas, div, fill, font,
    point, size,
};

use super::theme::{self, spx as px};

/// Configuration for [`TextFieldState::handle_key_down`].
#[derive(Clone, Copy, Debug, Default)]
pub struct TextFieldOpts {
    pub max_chars: Option<usize>,
    pub digits_only: bool,
    /// Optional per-character transform/filter applied to typed or pasted text.
    /// Returning `None` drops the character. When `Some`, overrides `digits_only`.
    pub char_filter: Option<fn(char) -> Option<char>>,
}

/// Outcome returned by [`TextFieldState::handle_key_down`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextFieldKeyOutcome {
    /// Text or cursor/selection state changed (or clipboard action handled); caller should notify.
    Changed,
    /// User pressed Enter.
    Submit,
    /// User pressed Tab (with Shift when `reverse` is true).
    Tab { reverse: bool },
    /// User pressed Escape.
    Escape,
    /// Keystroke was not consumed by this text field.
    Ignored,
}

#[derive(Clone, Debug)]
struct LastTextLayout {
    line: ShapedLine,
    origin_x: Pixels,
    is_placeholder: bool,
}

/// Single-line text input state with a byte cursor and optional selection anchor
/// guaranteed to stay on valid UTF-8 character boundaries.
#[derive(Debug)]
pub struct TextFieldState {
    text: String,
    cursor: usize,
    /// When `Some(anchor)` and `anchor != cursor`, `[min(anchor, cursor)..max(anchor, cursor)]`
    /// is the active selection byte range.
    selection_anchor: Option<usize>,
    /// Last shaped line + origin X captured during prepaint so mouse clicks/drags
    /// map screen X coordinates to exact UTF-8 byte indices.
    last_layout: Rc<RefCell<Option<LastTextLayout>>>,
}

impl Default for TextFieldState {
    fn default() -> Self {
        Self {
            text: String::new(),
            cursor: 0,
            selection_anchor: None,
            last_layout: Rc::new(RefCell::new(None)),
        }
    }
}

impl Clone for TextFieldState {
    fn clone(&self) -> Self {
        Self {
            text: self.text.clone(),
            cursor: self.cursor,
            selection_anchor: self.selection_anchor,
            last_layout: Rc::new(RefCell::new(None)),
        }
    }
}

impl PartialEq for TextFieldState {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
            && self.cursor == other.cursor
            && self.selection_anchor == other.selection_anchor
    }
}

impl Eq for TextFieldState {}

impl TextFieldState {
    /// Create a new text field with `initial` content and cursor positioned at the end.
    pub fn new(initial: impl Into<String>) -> Self {
        let text = initial.into();
        let cursor = text.len();
        Self {
            text,
            cursor,
            selection_anchor: None,
            last_layout: Rc::new(RefCell::new(None)),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Current cursor byte offset, clamped to a valid UTF-8 boundary.
    pub fn cursor(&self) -> usize {
        clamp_char_boundary(&self.text, self.cursor)
    }

    pub fn set(&mut self, s: impl Into<String>) {
        self.text = s.into();
        self.cursor = self.text.len();
        self.selection_anchor = None;
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.selection_anchor = None;
    }

    /// Return the currently selected UTF-8 byte range, or `None` when there is no
    /// active selection.
    pub fn selected_range(&self) -> Option<Range<usize>> {
        let anchor = clamp_char_boundary(&self.text, self.selection_anchor?);
        let cursor = clamp_char_boundary(&self.text, self.cursor);
        if anchor == cursor {
            None
        } else if anchor < cursor {
            Some(anchor..cursor)
        } else {
            Some(cursor..anchor)
        }
    }

    /// Return the currently selected slice, or `""` if no selection is active.
    pub fn selected_text(&self) -> &str {
        match self.selected_range() {
            Some(range) => &self.text[range],
            None => "",
        }
    }

    /// Select the entire text contents.
    pub fn select_all(&mut self) {
        if self.text.is_empty() {
            self.cursor = 0;
            self.selection_anchor = None;
        } else {
            self.selection_anchor = Some(0);
            self.cursor = self.text.len();
        }
    }

    /// Move the cursor to `byte_idx` (safely clamped to a valid UTF-8 boundary).
    /// When `extend_selection` is true, keeps or establishes the selection anchor.
    pub fn set_cursor(&mut self, byte_idx: usize, extend_selection: bool) {
        let prev_cursor = clamp_char_boundary(&self.text, self.cursor);
        let next_cursor = clamp_char_boundary(&self.text, byte_idx);
        if extend_selection {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(prev_cursor);
            }
        } else {
            self.selection_anchor = None;
        }
        self.cursor = next_cursor;
        if self.selection_anchor == Some(self.cursor) {
            self.selection_anchor = None;
        }
    }

    /// Delete the active selection (if any) and position the cursor at its start.
    /// Returns `true` if a non-empty selection was deleted.
    pub fn delete_selection(&mut self) -> bool {
        let Some(range) = self.selected_range() else {
            self.selection_anchor = None;
            return false;
        };
        self.text.drain(range.clone());
        self.cursor = range.start;
        self.selection_anchor = None;
        true
    }

    /// Return `(before_cursor, after_cursor)`, safely clamped to a valid UTF-8 boundary.
    pub fn split_at_cursor(&self) -> (&str, &str) {
        let idx = clamp_char_boundary(&self.text, self.cursor);
        self.text.split_at(idx)
    }

    /// Map a window X coordinate to the closest UTF-8 byte boundary using the last
    /// shaped line layout captured during rendering.
    pub fn closest_index_for_x(&self, x: Pixels) -> Option<usize> {
        let guard = self.last_layout.borrow();
        let layout = guard.as_ref()?;
        if layout.is_placeholder || self.text.is_empty() {
            return Some(0);
        }
        let rel_x = (x - layout.origin_x).max(gpui::px(0.0));
        let idx = layout.line.closest_index_for_x(rel_x);
        Some(clamp_char_boundary(&self.text, idx))
    }

    /// Handle a left mouse button press on this text field: moves cursor to the
    /// clicked glyph (or extends selection when Shift is held; double-click selects
    /// the word; triple-click selects all).
    pub fn handle_mouse_down(&mut self, event: &MouseDownEvent) {
        if event.click_count >= 3 {
            self.select_all();
            return;
        }
        let Some(idx) = self.closest_index_for_x(event.position.x) else {
            return;
        };
        if event.click_count == 2 && !self.text.is_empty() {
            self.select_word_at(idx);
            return;
        }
        self.set_cursor(idx, event.modifiers.shift);
    }

    /// Handle mouse movement while the left button is dragged to extend selection.
    /// Returns `true` if the cursor or selection changed.
    pub fn handle_mouse_move(&mut self, event: &MouseMoveEvent) -> bool {
        if !event.dragging() {
            return false;
        }
        let Some(idx) = self.closest_index_for_x(event.position.x) else {
            return false;
        };
        let prev_cursor = self.cursor;
        let prev_anchor = self.selection_anchor;
        self.set_cursor(idx, true);
        self.cursor != prev_cursor || self.selection_anchor != prev_anchor
    }

    fn select_word_at(&mut self, byte_idx: usize) {
        let idx = clamp_char_boundary(&self.text, byte_idx);
        if self.text.is_empty() {
            self.cursor = 0;
            self.selection_anchor = None;
            return;
        }
        // Pick the character at or just before idx to classify word vs non-word.
        let sample_char = self.text[idx..]
            .chars()
            .next()
            .or_else(|| self.text[..idx].chars().next_back());
        let Some(ch) = sample_char else {
            return;
        };
        let target_is_word = is_word_char(ch);
        let target_is_ws = ch.is_whitespace();

        let matches = |c: char| {
            if target_is_ws {
                c.is_whitespace()
            } else {
                !c.is_whitespace() && is_word_char(c) == target_is_word
            }
        };

        let mut start = idx;
        for (i, c) in self.text[..idx].char_indices().rev() {
            if matches(c) {
                start = i;
            } else {
                break;
            }
        }
        let mut end = idx;
        for (rel_i, c) in self.text[idx..].char_indices() {
            if matches(c) {
                end = idx + rel_i + c.len_utf8();
            } else {
                break;
            }
        }
        self.selection_anchor = Some(start);
        self.cursor = end;
        if self.selection_anchor == Some(self.cursor) {
            self.selection_anchor = None;
        }
    }

    /// Insert `s` at the current cursor position (replacing any active selection),
    /// enforcing optional `max_chars` and `digits_only` filtering.
    pub fn insert_str(&mut self, s: &str, max_chars: Option<usize>, digits_only: bool) {
        self.insert_filtered(s, max_chars, |c| {
            if c.is_control() {
                return None;
            }
            if digits_only && !c.is_ascii_digit() {
                return None;
            }
            Some(c)
        });
    }

    /// Insert `s` at the current cursor position (replacing any active selection),
    /// mapping/filtering each character through `filter` and enforcing optional `max_chars`.
    pub fn insert_filtered(
        &mut self,
        s: &str,
        max_chars: Option<usize>,
        mut filter: impl FnMut(char) -> Option<char>,
    ) {
        let sel_range = self.selected_range();
        let sel_chars = sel_range
            .as_ref()
            .map(|r| self.text[r.clone()].chars().count())
            .unwrap_or(0);
        let mut current_chars = self.text.chars().count().saturating_sub(sel_chars);
        let mut to_insert = String::new();
        for c in s.chars() {
            if max_chars.is_some_and(|max| current_chars >= max) {
                break;
            }
            if let Some(mapped) = filter(c) {
                to_insert.push(mapped);
                current_chars += 1;
            }
        }
        if !to_insert.is_empty() {
            if let Some(range) = sel_range {
                self.text.drain(range.clone());
                self.cursor = range.start;
                self.selection_anchor = None;
            }
            self.cursor = clamp_char_boundary(&self.text, self.cursor);
            self.text.insert_str(self.cursor, &to_insert);
            self.cursor += to_insert.len();
        }
    }

    pub fn move_left(&mut self) {
        self.move_left_with_selection(false);
    }

    pub fn move_left_with_selection(&mut self, extend: bool) {
        if !extend && let Some(range) = self.selected_range() {
            self.cursor = range.start;
            self.selection_anchor = None;
            return;
        }
        let cur = clamp_char_boundary(&self.text, self.cursor);
        let next = if cur == 0 {
            0
        } else {
            self.text[..cur]
                .char_indices()
                .next_back()
                .map(|(prev, _)| prev)
                .unwrap_or(0)
        };
        self.set_cursor(next, extend);
    }

    pub fn move_right(&mut self) {
        self.move_right_with_selection(false);
    }

    pub fn move_right_with_selection(&mut self, extend: bool) {
        if !extend && let Some(range) = self.selected_range() {
            self.cursor = range.end;
            self.selection_anchor = None;
            return;
        }
        let cur = clamp_char_boundary(&self.text, self.cursor);
        let next = if cur >= self.text.len() {
            self.text.len()
        } else {
            self.text[cur..]
                .chars()
                .next()
                .map(|ch| cur + ch.len_utf8())
                .unwrap_or(self.text.len())
        };
        self.set_cursor(next, extend);
    }

    pub fn move_word_left(&mut self) {
        self.move_word_left_with_selection(false);
    }

    pub fn move_word_left_with_selection(&mut self, extend: bool) {
        let cur = clamp_char_boundary(&self.text, self.cursor);
        let next = self.word_left_boundary(cur);
        self.set_cursor(next, extend);
    }

    fn word_left_boundary(&self, from: usize) -> usize {
        if from == 0 {
            return 0;
        }
        let before = &self.text[..from];
        let mut iter = before.char_indices().rev().peekable();
        // Skip trailing whitespace before the cursor.
        while let Some(&(_, c)) = iter.peek() {
            if c.is_whitespace() {
                iter.next();
            } else {
                break;
            }
        }
        let Some((first_idx, first_ch)) = iter.next() else {
            return 0;
        };
        let target_is_word = is_word_char(first_ch);
        let mut pos = first_idx;
        for (idx, c) in iter {
            if c.is_whitespace() || is_word_char(c) != target_is_word {
                break;
            }
            pos = idx;
        }
        pos
    }

    pub fn move_word_right(&mut self) {
        self.move_word_right_with_selection(false);
    }

    pub fn move_word_right_with_selection(&mut self, extend: bool) {
        let cur = clamp_char_boundary(&self.text, self.cursor);
        let next = self.word_right_boundary(cur);
        self.set_cursor(next, extend);
    }

    fn word_right_boundary(&self, from: usize) -> usize {
        if from >= self.text.len() {
            return self.text.len();
        }
        let after = &self.text[from..];
        let mut iter = after.char_indices().peekable();
        // Skip leading whitespace after the cursor.
        while let Some(&(_, c)) = iter.peek() {
            if c.is_whitespace() {
                iter.next();
            } else {
                break;
            }
        }
        let Some(&(_, first_ch)) = iter.peek() else {
            return self.text.len();
        };
        let target_is_word = is_word_char(first_ch);
        let mut offset = after.len();
        for (idx, c) in iter {
            if c.is_whitespace() || is_word_char(c) != target_is_word {
                offset = idx;
                break;
            }
        }
        from + offset
    }

    pub fn move_home(&mut self) {
        self.move_home_with_selection(false);
    }

    pub fn move_home_with_selection(&mut self, extend: bool) {
        self.set_cursor(0, extend);
    }

    pub fn move_end(&mut self) {
        self.move_end_with_selection(false);
    }

    pub fn move_end_with_selection(&mut self, extend: bool) {
        let end = self.text.len();
        self.set_cursor(end, extend);
    }

    pub fn backspace(&mut self) -> bool {
        if self.delete_selection() {
            return true;
        }
        self.cursor = clamp_char_boundary(&self.text, self.cursor);
        if self.cursor == 0 {
            return false;
        }
        if let Some((prev, _)) = self.text[..self.cursor].char_indices().next_back() {
            self.text.drain(prev..self.cursor);
            self.cursor = prev;
            return true;
        }
        false
    }

    pub fn delete_forward(&mut self) -> bool {
        if self.delete_selection() {
            return true;
        }
        self.cursor = clamp_char_boundary(&self.text, self.cursor);
        if self.cursor >= self.text.len() {
            return false;
        }
        if let Some(ch) = self.text[self.cursor..].chars().next() {
            let next = self.cursor + ch.len_utf8();
            self.text.drain(self.cursor..next);
            return true;
        }
        false
    }

    pub fn delete_word_left(&mut self) -> bool {
        if self.delete_selection() {
            return true;
        }
        self.cursor = clamp_char_boundary(&self.text, self.cursor);
        let end = self.cursor;
        if end == 0 {
            return false;
        }
        let start = self.word_left_boundary(end);
        if start < end {
            self.text.drain(start..end);
            self.cursor = start;
            return true;
        }
        false
    }

    /// Handle a GPUI `KeyDownEvent` for this text field.
    pub fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut gpui::App,
        opts: TextFieldOpts,
    ) -> TextFieldKeyOutcome {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let ctrl_or_cmd = mods.control || mods.platform;

        match key {
            "escape" => TextFieldKeyOutcome::Escape,
            "tab" => TextFieldKeyOutcome::Tab {
                reverse: mods.shift,
            },
            "enter" => TextFieldKeyOutcome::Submit,
            "left" => {
                if ctrl_or_cmd || mods.alt {
                    self.move_word_left_with_selection(mods.shift);
                } else {
                    self.move_left_with_selection(mods.shift);
                }
                TextFieldKeyOutcome::Changed
            }
            "right" => {
                if ctrl_or_cmd || mods.alt {
                    self.move_word_right_with_selection(mods.shift);
                } else {
                    self.move_right_with_selection(mods.shift);
                }
                TextFieldKeyOutcome::Changed
            }
            "home" => {
                self.move_home_with_selection(mods.shift);
                TextFieldKeyOutcome::Changed
            }
            "end" => {
                self.move_end_with_selection(mods.shift);
                TextFieldKeyOutcome::Changed
            }
            "backspace" => {
                if ctrl_or_cmd || mods.alt {
                    self.delete_word_left();
                } else {
                    self.backspace();
                }
                TextFieldKeyOutcome::Changed
            }
            "delete" => {
                self.delete_forward();
                TextFieldKeyOutcome::Changed
            }
            _ => {
                if ctrl_or_cmd && key.eq_ignore_ascii_case("a") {
                    self.select_all();
                    return TextFieldKeyOutcome::Changed;
                }
                if ctrl_or_cmd && key.eq_ignore_ascii_case("u") {
                    self.clear();
                    return TextFieldKeyOutcome::Changed;
                }
                if ctrl_or_cmd && key.eq_ignore_ascii_case("v") {
                    let pasted = cx
                        .read_from_clipboard()
                        .and_then(|item| item.text())
                        .or_else(crate::platform::clipboard::get_local_clipboard)
                        .unwrap_or_default();
                    let clean = pasted.replace(['\r', '\n'], " ");
                    if !clean.is_empty() {
                        self.insert_with_opts(&clean, opts);
                    }
                    return TextFieldKeyOutcome::Changed;
                }
                if ctrl_or_cmd && key.eq_ignore_ascii_case("c") {
                    let to_copy = match self.selected_range() {
                        Some(range) => &self.text[range],
                        None => self.text.as_str(),
                    };
                    if !to_copy.is_empty() {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                            to_copy.to_string(),
                        ));
                    }
                    return TextFieldKeyOutcome::Changed;
                }
                if ctrl_or_cmd && key.eq_ignore_ascii_case("x") {
                    if let Some(range) = self.selected_range() {
                        let cut = self.text[range].to_string();
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(cut));
                        self.delete_selection();
                    } else if !self.text.is_empty() {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(self.text.clone()));
                        self.clear();
                    }
                    return TextFieldKeyOutcome::Changed;
                }
                if !mods.control
                    && !mods.alt
                    && !mods.platform
                    && let Some(ch) = &event.keystroke.key_char
                    && !ch.is_empty()
                {
                    self.insert_with_opts(ch, opts);
                    return TextFieldKeyOutcome::Changed;
                }
                TextFieldKeyOutcome::Ignored
            }
        }
    }

    fn insert_with_opts(&mut self, s: &str, opts: TextFieldOpts) {
        if let Some(filter) = opts.char_filter {
            self.insert_filtered(s, opts.max_chars, |c| {
                if c.is_control() {
                    None
                } else {
                    filter(c)
                }
            });
        } else {
            self.insert_str(s, opts.max_chars, opts.digits_only);
        }
    }
}

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

#[inline]
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Render a consistent single-line GPUI text input box using Zed-style `ShapedLine`
/// layout for exact click-to-cursor positioning, selection highlight quads, and
/// crisp caret rendering.
pub fn text_input_box(
    id: impl Into<gpui::ElementId>,
    state: &TextFieldState,
    placeholder: &str,
    focused: bool,
    monospace: bool,
) -> gpui::Stateful<gpui::Div> {
    let font_family: &'static str = if monospace {
        "IBM Plex Mono"
    } else {
        "IBM Plex Sans"
    };
    let font_size = if monospace { px(12.0) } else { px(12.5) };
    let is_placeholder = state.is_empty();
    let display_text: SharedString = if is_placeholder {
        placeholder.replace('\n', " ").into()
    } else {
        state.text().replace('\n', " ").into()
    };
    let text_color: Hsla = if is_placeholder {
        theme::rock().into()
    } else {
        theme::splash().into()
    };
    let selection_range = if focused && !is_placeholder {
        state.selected_range()
    } else {
        None
    };
    let cursor_idx = if is_placeholder { 0 } else { state.cursor() };
    let last_layout = state.last_layout.clone();
    let selection_bg: Hsla = Hsla::from(theme::sky()).opacity(0.30);
    let caret_color: Hsla = theme::sky().into();

    let text_canvas = canvas(
        move |bounds, window, _cx| {
            let run = TextRun {
                len: display_text.len(),
                font: font(font_family),
                color: text_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window.text_system().shape_line(
                display_text.clone(),
                font_size,
                &[run],
                None,
            );
            let cursor_x = if is_placeholder {
                gpui::px(0.0)
            } else {
                line.x_for_index(cursor_idx)
            };
            let scroll_x = if focused && !is_placeholder && bounds.size.width > gpui::px(4.0) {
                let max_visible_x = bounds.size.width - gpui::px(3.0);
                if cursor_x > max_visible_x {
                    cursor_x - max_visible_x
                } else {
                    gpui::px(0.0)
                }
            } else {
                gpui::px(0.0)
            };
            let origin_x = bounds.origin.x - scroll_x;
            *last_layout.borrow_mut() = Some(LastTextLayout {
                line: line.clone(),
                origin_x,
                is_placeholder,
            });
            (line, origin_x, cursor_x, display_text.is_empty())
        },
        move |bounds, (line, origin_x, cursor_x, is_empty), window, cx| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                let line_height = bounds.size.height;
                let text_origin = point(origin_x, bounds.origin.y);

                // Selection highlight behind text.
                if let Some(range) = selection_range {
                    let start_x = origin_x + line.x_for_index(range.start);
                    let end_x = origin_x + line.x_for_index(range.end);
                    let sel_w = (end_x - start_x).max(gpui::px(2.0));
                    let sel_h = (font_size * 1.35).min(line_height);
                    let sel_y = bounds.origin.y + (line_height - sel_h) * 0.5;
                    window.paint_quad(fill(
                        Bounds::new(point(start_x, sel_y), size(sel_w, sel_h)),
                        selection_bg,
                    ));
                }

                // Shaped text line.
                if !is_empty {
                    let _ = line.paint(text_origin, line_height, gpui::TextAlign::Left, None, window, cx);
                }

                // Crisp 1.5px caret when focused.
                if focused {
                    let caret_h = px(14.0).min(line_height);
                    let caret_y = bounds.origin.y + (line_height - caret_h) * 0.5;
                    let caret_x = origin_x + cursor_x;
                    window.paint_quad(fill(
                        Bounds::new(point(caret_x, caret_y), size(px(1.5), caret_h)),
                        caret_color,
                    ));
                }
            });
        },
    )
    .flex_1()
    .min_w_0()
    .h_full();

    div()
        .id(id)
        .h(px(30.0))
        .px(px(8.0))
        .bg(theme::surface())
        .border_1()
        .border_color(if focused {
            theme::sky()
        } else {
            theme::border()
        })
        .flex()
        .items_center()
        .overflow_hidden()
        .cursor_text()
        .child(text_canvas)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_insert_and_cursor_movement() {
        let mut f = TextFieldState::new("hello world");
        assert_eq!(f.text(), "hello world");
        assert_eq!(f.split_at_cursor(), ("hello world", ""));

        f.move_left();
        assert_eq!(f.split_at_cursor(), ("hello worl", "d"));

        f.move_home();
        assert_eq!(f.split_at_cursor(), ("", "hello world"));
        f.move_left(); // clamped at 0
        assert_eq!(f.split_at_cursor(), ("", "hello world"));

        f.move_right();
        assert_eq!(f.split_at_cursor(), ("h", "ello world"));

        f.insert_str("i ", None, false);
        assert_eq!(f.text(), "hi ello world");
        assert_eq!(f.split_at_cursor(), ("hi ", "ello world"));

        f.move_end();
        assert_eq!(f.split_at_cursor(), ("hi ello world", ""));
        f.move_right(); // clamped at end
        assert_eq!(f.split_at_cursor(), ("hi ello world", ""));
    }

    #[test]
    fn cjk_and_emoji_utf8_cursor_and_editing() {
        let mut f = TextFieldState::new("日本🚀語");
        assert_eq!(f.split_at_cursor(), ("日本🚀語", ""));

        f.move_left();
        assert_eq!(f.split_at_cursor(), ("日本🚀", "語"));
        f.move_left();
        assert_eq!(f.split_at_cursor(), ("日本", "🚀語"));

        f.insert_str("🔥", None, false);
        assert_eq!(f.text(), "日本🔥🚀語");
        assert_eq!(f.split_at_cursor(), ("日本🔥", "🚀語"));

        assert!(f.backspace());
        assert_eq!(f.text(), "日本🚀語");
        assert_eq!(f.split_at_cursor(), ("日本", "🚀語"));

        assert!(f.delete_forward());
        assert_eq!(f.text(), "日本語");
        assert_eq!(f.split_at_cursor(), ("日本", "語"));

        f.move_home();
        assert!(!f.backspace());
        assert!(f.delete_forward());
        assert_eq!(f.text(), "本語");
        assert_eq!(f.split_at_cursor(), ("", "本語"));

        f.move_end();
        assert!(!f.delete_forward());
    }

    #[test]
    fn word_navigation_and_delete_word_left() {
        let mut f = TextFieldState::new("systemctl  restart-now foo_bar");
        f.move_word_left();
        assert_eq!(f.split_at_cursor(), ("systemctl  restart-now ", "foo_bar"));

        f.move_word_left();
        assert_eq!(f.split_at_cursor(), ("systemctl  restart-", "now foo_bar"));

        f.move_word_left();
        assert_eq!(f.split_at_cursor(), ("systemctl  restart", "-now foo_bar"));

        f.move_word_left();
        assert_eq!(f.split_at_cursor(), ("systemctl  ", "restart-now foo_bar"));

        f.move_word_left();
        assert_eq!(f.split_at_cursor(), ("", "systemctl  restart-now foo_bar"));

        f.move_word_right();
        assert_eq!(f.split_at_cursor(), ("systemctl", "  restart-now foo_bar"));

        f.move_word_right();
        assert_eq!(f.split_at_cursor(), ("systemctl  restart", "-now foo_bar"));

        f.move_word_right();
        assert_eq!(f.split_at_cursor(), ("systemctl  restart-", "now foo_bar"));

        f.move_end();
        assert!(f.delete_word_left());
        assert_eq!(f.text(), "systemctl  restart-now ");
        assert!(f.delete_word_left());
        assert_eq!(f.text(), "systemctl  restart-");
    }

    #[test]
    fn word_navigation_cjk_and_emoji() {
        let mut f = TextFieldState::new("こんにちは 🚀 世界");
        f.move_word_left();
        assert_eq!(f.split_at_cursor(), ("こんにちは 🚀 ", "世界"));
        f.move_word_left();
        assert_eq!(f.split_at_cursor(), ("こんにちは ", "🚀 世界"));
        f.move_word_left();
        assert_eq!(f.split_at_cursor(), ("", "こんにちは 🚀 世界"));

        f.move_word_right();
        assert_eq!(f.split_at_cursor(), ("こんにちは", " 🚀 世界"));
        f.move_word_right();
        assert_eq!(f.split_at_cursor(), ("こんにちは 🚀", " 世界"));
        f.move_word_right();
        assert_eq!(f.split_at_cursor(), ("こんにちは 🚀 世界", ""));
    }

    #[test]
    fn digits_only_and_max_chars() {
        let mut f = TextFieldState::default();
        f.insert_str("19a20b345", Some(5), true);
        assert_eq!(f.text(), "19203");
        assert_eq!(f.split_at_cursor(), ("19203", ""));

        // Already at max_chars = 5; further inserts are ignored.
        f.insert_str("99", Some(5), true);
        assert_eq!(f.text(), "19203");

        // Multi-byte chars count by Unicode scalar value, not bytes.
        let mut uni = TextFieldState::default();
        uni.insert_str("あいうえお", Some(3), false);
        assert_eq!(uni.text(), "あいう");
        assert_eq!(uni.text().chars().count(), 3);
    }

    #[test]
    fn split_at_cursor_utf8_safety_when_misaligned() {
        let mut f = TextFieldState {
            text: "a🚀b".to_string(),
            cursor: 2, // Inside the 4-byte 🚀 (bytes 1..5)
            selection_anchor: None,
            last_layout: Rc::new(RefCell::new(None)),
        };
        assert_eq!(f.split_at_cursor(), ("a", "🚀b"));

        f.cursor = 999; // Past end of string
        assert_eq!(f.split_at_cursor(), ("a🚀b", ""));

        f.set("new");
        assert_eq!(f.text(), "new");
        assert_eq!(f.split_at_cursor(), ("new", ""));

        f.clear();
        assert!(f.is_empty());
        assert_eq!(f.split_at_cursor(), ("", ""));
    }

    #[test]
    fn select_all_and_delete_selection() {
        let mut f = TextFieldState::new("hello world");
        assert_eq!(f.selected_range(), None);
        assert_eq!(f.selected_text(), "");

        f.select_all();
        assert_eq!(f.selected_range(), Some(0..11));
        assert_eq!(f.selected_text(), "hello world");

        assert!(f.delete_selection());
        assert_eq!(f.text(), "");
        assert_eq!(f.selected_range(), None);
        assert_eq!(f.cursor(), 0);
        assert!(!f.delete_selection());

        // select_all on empty string leaves no selection.
        f.select_all();
        assert_eq!(f.selected_range(), None);
    }

    #[test]
    fn shift_left_right_home_end_and_collapse() {
        let mut f = TextFieldState::new("abcdef");
        f.move_left_with_selection(true);
        f.move_left_with_selection(true);
        assert_eq!(f.selected_text(), "ef");
        assert_eq!(f.selected_range(), Some(4..6));

        // Moving left without shift collapses to selection start.
        f.move_left();
        assert_eq!(f.selected_range(), None);
        assert_eq!(f.cursor(), 4);

        // Extend right to end, then collapse right.
        f.move_right_with_selection(true);
        assert_eq!(f.selected_text(), "e");
        f.move_right();
        assert_eq!(f.selected_range(), None);
        assert_eq!(f.cursor(), 5);

        // Shift+Home selects from 5 back to 0.
        f.move_home_with_selection(true);
        assert_eq!(f.selected_text(), "abcde");
        assert_eq!(f.selected_range(), Some(0..5));

        // Shift+End from 0 (with anchor at 5) selects 5..6.
        f.move_end_with_selection(true);
        assert_eq!(f.selected_text(), "f");
        assert_eq!(f.selected_range(), Some(5..6));
    }

    #[test]
    fn replace_selection_on_insert_and_paste() {
        let mut f = TextFieldState::new("hello world");
        // Select "world" (6..11).
        f.set_cursor(6, false);
        f.set_cursor(11, true);
        assert_eq!(f.selected_text(), "world");

        f.insert_str("anchor", None, false);
        assert_eq!(f.text(), "hello anchor");
        assert_eq!(f.selected_range(), None);
        assert_eq!(f.split_at_cursor(), ("hello anchor", ""));

        // Select middle "lo an" and replace with single space.
        f.set_cursor(3, false);
        f.set_cursor(8, true);
        assert_eq!(f.selected_text(), "lo an");
        f.insert_str(" ", None, false);
        assert_eq!(f.text(), "hel chor");
        assert_eq!(f.split_at_cursor(), ("hel ", "chor"));

        // Max-chars replacement: replacing all 5 digits with 4 digits succeeds.
        let mut digits = TextFieldState::new("12345");
        digits.select_all();
        digits.insert_str("9876", Some(5), true);
        assert_eq!(digits.text(), "9876");
        assert_eq!(digits.selected_range(), None);

        // Backspace / delete_forward / delete_word_left delete active selection first.
        let mut b = TextFieldState::new("one two three");
        b.set_cursor(4, false);
        b.set_cursor(8, true);
        assert!(b.backspace());
        assert_eq!(b.text(), "one three");
        assert_eq!(b.split_at_cursor(), ("one ", "three"));

        b.set_cursor(4, false);
        b.set_cursor(9, true);
        assert!(b.delete_forward());
        assert_eq!(b.text(), "one ");

        b.select_all();
        assert!(b.delete_word_left());
        assert_eq!(b.text(), "");
    }

    #[test]
    fn set_cursor_clamps_cjk_and_emoji_utf8_boundaries() {
        let mut f = TextFieldState::new("日本🚀語");
        // "日" = 0..3, "本" = 3..6, "🚀" = 6..10, "語" = 10..13
        f.set_cursor(7, false); // Inside 🚀 (6..10) -> clamps to 6
        assert_eq!(f.cursor(), 6);
        assert_eq!(f.split_at_cursor(), ("日本", "🚀語"));

        // Extend selection into middle of 語 (byte 12 -> clamps to 10)
        f.set_cursor(12, true);
        assert_eq!(f.cursor(), 10);
        assert_eq!(f.selected_range(), Some(6..10));
        assert_eq!(f.selected_text(), "🚀");

        // Replace selected emoji with another emoji right in the middle
        f.insert_str("✨", None, false);
        assert_eq!(f.text(), "日本✨語");
        assert_eq!(f.split_at_cursor(), ("日本✨", "語"));

        // Clamping past end of string
        f.set_cursor(999, true);
        assert_eq!(f.selected_text(), "語");
    }
}
