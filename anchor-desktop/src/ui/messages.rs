//! GPUI Messages UI for `org.anchor.sms@1`.
//!
//! Matches Anchor v2's Nord slate desktop aesthetic (`theme::ink`, `theme::surface`,
//! `theme::border`, `theme::sky`, `theme::green`) with sharp 0px geometry and quiet
//! 1px borders.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anchor_core::{
    AnchorCore, FilesState, OperationState, PendingSms, SmsChatMessage, SmsState,
    SmsThreadSummary, TransferDirection,
};
use anchor_sdk::PeerId;
use gpui::{
    AnyElement, Context, FocusHandle, FontWeight, Image, ImageFormat, InteractiveElement,
    IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit,
    ParentElement, Render, ScrollHandle, ScrollWheelEvent, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, UniformListScrollHandle, Window, div, img,
    prelude::FluentBuilder, uniform_list,
};
use tokio::runtime::Handle as TokioHandle;

use super::text_input::{TextFieldKeyOutcome, TextFieldOpts, TextFieldState, text_input_box};
use super::theme::{self, spx as px};

const INITIAL_PAGE_LIMIT: u32 = 40;
const OLDER_PAGE_LIMIT: u32 = 30;
const THREAD_ROW_HEIGHT: f32 = 64.0;
const LOAD_OLDER_THRESHOLD_PX: f32 = -120.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ImageCacheKey {
    Avatar {
        thread_id: i64,
        len: usize,
        hash: u64,
    },
    Attachment {
        part_id: i64,
        len: usize,
        hash: u64,
    },
}

type ImageCache = HashMap<ImageCacheKey, Option<Arc<Image>>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ActiveField {
    None,
    Search,
    Recipient,
    Composer,
}

/// Pure UI state for the Messages panel, usable both internally by `MessagesPanel`
/// and independently if a caller wants to drive keyboard input directly.
#[derive(Clone, Debug, Default)]
pub struct MessagesUiState {
    pub selected_thread: Option<i64>,
    pub search_query: TextFieldState,
    pub composing_new: bool,
    pub new_recipient: TextFieldState,
    pub draft_body: TextFieldState,
    pub active_field: ActiveField,
}

impl Default for ActiveField {
    fn default() -> Self {
        Self::None
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessagesAction {
    SendMessage {
        thread_id: i64,
        address: String,
        body: String,
    },
    SelectFirstMatch,
}

impl MessagesUiState {
    fn active_field_mut(&mut self) -> Option<&mut TextFieldState> {
        match self.active_field {
            ActiveField::Search => Some(&mut self.search_query),
            ActiveField::Recipient => Some(&mut self.new_recipient),
            ActiveField::Composer => Some(&mut self.draft_body),
            ActiveField::None => None,
        }
    }

    /// Process a GPUI `KeyDownEvent` against the currently active text field.
    /// Returns `(changed, action)` where `changed` indicates the view should re-render
    /// and `action` is `Some` when Enter triggers a send or thread selection.
    pub fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut gpui::App,
        active_thread: Option<(i64, &str)>,
    ) -> (bool, Option<MessagesAction>) {
        let Some(field) = self.active_field_mut() else {
            if event.keystroke.key == "escape" && self.composing_new {
                self.composing_new = false;
                self.new_recipient.clear();
                return (true, None);
            }
            return (false, None);
        };

        let outcome = field.handle_key_down(event, cx, TextFieldOpts::default());
        match outcome {
            TextFieldKeyOutcome::Changed => (true, None),
            TextFieldKeyOutcome::Ignored => (false, None),
            TextFieldKeyOutcome::Escape => {
                match self.active_field {
                    ActiveField::Search if !self.search_query.is_empty() => {
                        self.search_query.clear();
                    }
                    _ if self.composing_new => {
                        self.composing_new = false;
                        self.new_recipient.clear();
                        self.active_field = ActiveField::None;
                    }
                    _ => {
                        self.active_field = ActiveField::None;
                    }
                }
                (true, None)
            }
            TextFieldKeyOutcome::Tab { .. } => {
                if self.composing_new {
                    self.active_field = match self.active_field {
                        ActiveField::Recipient => ActiveField::Composer,
                        _ => ActiveField::Recipient,
                    };
                    (true, None)
                } else {
                    (false, None)
                }
            }
            TextFieldKeyOutcome::Submit => match self.active_field {
                ActiveField::Search => (true, Some(MessagesAction::SelectFirstMatch)),
                ActiveField::Recipient => {
                    if !self.new_recipient.text().trim().is_empty() {
                        self.active_field = ActiveField::Composer;
                        (true, None)
                    } else {
                        (false, None)
                    }
                }
                ActiveField::Composer => {
                    let body = self.draft_body.text().trim().to_string();
                    if body.is_empty() {
                        return (false, None);
                    }
                    let target = if self.composing_new {
                        let addr = self.new_recipient.text().trim().to_string();
                        if addr.is_empty() {
                            None
                        } else {
                            Some((0, addr))
                        }
                    } else {
                        active_thread.map(|(tid, addr)| (tid, addr.to_string()))
                    };
                    if let Some((thread_id, address)) = target {
                        self.draft_body.clear();
                        (
                            true,
                            Some(MessagesAction::SendMessage {
                                thread_id,
                                address,
                                body,
                            }),
                        )
                    } else {
                        (false, None)
                    }
                }
                ActiveField::None => (false, None),
            },
        }
    }
}

/// Self-contained GPUI view entity for SMS conversations and messaging.
///
/// Embed in `AnchorApp` via `cx.new(|cx| MessagesPanel::new(core, rt, cx))` and
/// call `panel.update(cx, |p, cx| p.set_peer(peer_id, cx))` when switching peers.
pub struct MessagesPanel {
    core: AnchorCore,
    rt: TokioHandle,
    peer: Option<PeerId>,
    ui: MessagesUiState,
    focus_handle: FocusHandle,
    /// Cached snapshot of `core.sms.state()`, refreshed only when `sms_watch` fires.
    /// Avoids cloning all 328+ threads and message histories on every render/keystroke.
    sms_state: SmsState,
    /// Cached snapshot of `core.files.state()`, used to track MMS attachment downloads.
    files_state: FilesState,
    /// Attachment `transfer_id` prefixes requested by clicking a bubble, to auto-open on completion.
    pending_open_attachments: HashSet<String>,
    /// Cached indices into `sms_state.conversations[&peer]` matching `ui.search_query`.
    filtered_indices: Vec<usize>,
    /// Cached decoded-ready `Arc<gpui::Image>` entries for contact avatars and MMS thumbnails.
    image_cache: ImageCache,
    /// Local read watermark (`(peer, thread_id) -> latest_timestamp_ms`) so opening a
    /// thread clears its unread badge immediately (Android forbids non-default SMS apps
    /// from writing `read = 1` back to `content://sms`). Re-arms automatically when a
    /// newer message arrives.
    read_watermarks: HashMap<(PeerId, i64), u64>,
    /// Virtualized scroll handle for the left thread list (`uniform_list`).
    thread_list_scroll: UniformListScrollHandle,
    /// Scroll handle for the right message history pane.
    message_scroll: ScrollHandle,
    /// Scroll to the newest message once the active thread's messages are ready.
    pending_scroll_to_bottom: bool,
    /// `(message_id, timestamp_ms)` anchor to preserve scroll position when older messages prepend.
    pending_prepend_anchor: Option<(i64, u64)>,
    /// Guard preventing duplicate `request_messages` calls for the same `(peer, thread_id, oldest_ts)`.
    last_requested_page: Option<(PeerId, i64, i64)>,
}

impl MessagesPanel {
    pub fn new(core: AnchorCore, rt: TokioHandle, cx: &mut Context<Self>) -> Self {
        let initial_state = core.sms.state();
        let initial_files = core.files.state();
        let mut sms_watch = core.sms.watch();
        let mut files_watch = core.files.watch();
        let (wake_tx, mut wake_rx) = tokio::sync::mpsc::channel::<()>(16);
        let wake_files = wake_tx.clone();
        rt.spawn(async move {
            while sms_watch.changed().await.is_ok() {
                if wake_tx.try_send(()).is_err() && wake_tx.is_closed() {
                    break;
                }
            }
        });
        rt.spawn(async move {
            while files_watch.changed().await.is_ok() {
                if wake_files.try_send(()).is_err() && wake_files.is_closed() {
                    break;
                }
            }
        });

        cx.spawn(async move |this, cx| {
            while wake_rx.recv().await.is_some() {
                if this
                    .update(cx, |panel, cx| {
                        panel.sync_from_core();
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        Self {
            core,
            rt,
            peer: None,
            ui: MessagesUiState::default(),
            focus_handle: cx.focus_handle(),
            sms_state: initial_state,
            files_state: initial_files,
            pending_open_attachments: HashSet::new(),
            filtered_indices: Vec::new(),
            image_cache: HashMap::new(),
            read_watermarks: HashMap::new(),
            thread_list_scroll: UniformListScrollHandle::new(),
            message_scroll: ScrollHandle::new(),
            pending_scroll_to_bottom: false,
            pending_prepend_anchor: None,
            last_requested_page: None,
        }
    }

    /// Switch the active peer shown by this panel.
    /// Automatically requests the peer's conversation list if not yet cached.
    pub fn set_peer(&mut self, peer: PeerId, cx: &mut Context<Self>) {
        if self.peer == Some(peer) {
            return;
        }
        self.peer = Some(peer);
        self.ui = MessagesUiState::default();
        self.image_cache.clear();
        self.pending_scroll_to_bottom = true;
        self.pending_prepend_anchor = None;
        self.last_requested_page = None;
        self.sms_state = self.core.sms.state();
        self.rebuild_filtered_indices();

        let has_threads = self
            .sms_state
            .conversations
            .get(&peer)
            .is_some_and(|list| !list.is_empty());
        if has_threads {
            self.maybe_auto_select_thread();
        } else {
            let sms = self.core.sms.clone();
            self.rt.spawn(async move {
                sms.request_conversations(peer).await;
            });
        }
        cx.notify();
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// Refresh the cached `SmsState` from `core.sms` and track whether the active
    /// conversation received its initial page, prepended older messages, or appended new ones.
    fn sync_from_core(&mut self) {
        let new_state = self.core.sms.state();

        if let (Some(peer), Some(tid)) = (self.peer, self.ui.selected_thread)
            && !self.ui.composing_new
        {
            let old_thread = self.sms_state.messages.get(&(peer, tid));
            let new_thread = new_state.messages.get(&(peer, tid));

            let old_msgs = old_thread.map(|t| t.messages.as_slice()).unwrap_or(&[]);
            let new_msgs = new_thread.map(|t| t.messages.as_slice()).unwrap_or(&[]);

            let old_oldest = old_msgs.first().map(|m| (m.message_id, m.timestamp_ms));
            let new_oldest = new_msgs.first().map(|m| (m.message_id, m.timestamp_ms));
            let old_newest = old_msgs.last().map(|m| (m.message_id, m.timestamp_ms));
            let new_newest = new_msgs.last().map(|m| (m.message_id, m.timestamp_ms));

            if old_msgs.is_empty() && !new_msgs.is_empty() {
                self.pending_scroll_to_bottom = true;
                self.pending_prepend_anchor = None;
            } else if let (Some(old_first), Some(new_first)) = (old_oldest, new_oldest)
                && (new_first.1 < old_first.1
                    || (new_first.1 == old_first.1 && new_first.0 < old_first.0))
            {
                let old_has_header =
                    old_thread.is_some_and(|t| t.has_more_before || t.loading);
                let header_offset = usize::from(old_has_header);
                let top_msg_idx = self.message_scroll.top_item().saturating_sub(header_offset);
                let anchor = old_msgs
                    .get(top_msg_idx)
                    .or_else(|| old_msgs.first())
                    .map(|m| (m.message_id, m.timestamp_ms));
                self.pending_prepend_anchor = anchor;
                self.pending_scroll_to_bottom = false;
            } else if let (Some(old_last), Some(new_last)) = (old_newest, new_newest)
                && new_last != old_last
            {
                let max_h = self.message_scroll.max_offset().height;
                let offset_y = self.message_scroll.offset().y;
                let dist_from_bottom = max_h + offset_y;
                if max_h <= px(0.0) || dist_from_bottom <= px(140.0) {
                    self.pending_scroll_to_bottom = true;
                }
            }
        }

        self.sms_state = new_state;
        self.files_state = self.core.files.state();
        if !self.pending_open_attachments.is_empty() {
            let mut completed_paths: Vec<(String, PathBuf)> = Vec::new();
            for tid in &self.pending_open_attachments {
                if let Some(path) = find_downloaded_attachment(&self.files_state, tid) {
                    completed_paths.push((tid.clone(), path));
                }
            }
            for (tid, path) in completed_paths {
                self.pending_open_attachments.remove(&tid);
                crate::platform::portal::open_path(std::path::Path::new(&path), false);
            }
        }
        self.rebuild_filtered_indices();
        self.maybe_auto_select_thread();
    }

    fn open_or_download_attachment(
        &mut self,
        peer: PeerId,
        part_id: i64,
        cx: &mut Context<Self>,
    ) {
        let transfer_id = attachment_transfer_id(part_id);
        if let Some(path) = find_downloaded_attachment(&self.files_state, &transfer_id) {
            crate::platform::portal::open_path(std::path::Path::new(&path), false);
            return;
        }
        if !self.pending_open_attachments.insert(transfer_id.clone()) {
            return;
        }
        let sms = self.core.sms.clone();
        self.rt.spawn(async move {
            sms.request_attachment(peer, part_id, transfer_id).await;
        });
        cx.notify();
    }

    fn rebuild_filtered_indices(&mut self) {
        self.filtered_indices.clear();
        let Some(peer) = self.peer else {
            return;
        };
        let Some(threads) = self.sms_state.conversations.get(&peer) else {
            return;
        };
        let q = self.ui.search_query.text().trim().to_lowercase();
        if q.is_empty() {
            self.filtered_indices.extend(0..threads.len());
            return;
        }
        for (ix, t) in threads.iter().enumerate() {
            if t.display_name.to_lowercase().contains(&q)
                || t.address.to_lowercase().contains(&q)
                || t.last_body.to_lowercase().contains(&q)
            {
                self.filtered_indices.push(ix);
            }
        }
    }

    fn maybe_auto_select_thread(&mut self) {
        let Some(peer) = self.peer else {
            return;
        };
        if self.ui.composing_new || self.ui.selected_thread.is_some() {
            return;
        }
        if let Some(first) = self
            .sms_state
            .conversations
            .get(&peer)
            .and_then(|v| v.first())
        {
            let tid = first.thread_id;
            self.ui.selected_thread = Some(tid);
            self.pending_scroll_to_bottom = true;
            self.pending_prepend_anchor = None;
            self.last_requested_page = None;
            if !self.sms_state.messages.contains_key(&(peer, tid)) {
                let sms = self.core.sms.clone();
                self.rt.spawn(async move {
                    sms.request_messages(peer, tid, 0, INITIAL_PAGE_LIMIT).await;
                });
            }
        }
    }

    fn select_thread(&mut self, thread_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = self.peer else {
            return;
        };
        let changed = self.ui.selected_thread != Some(thread_id) || self.ui.composing_new;
        self.ui.composing_new = false;
        self.ui.selected_thread = Some(thread_id);
        self.ui.active_field = ActiveField::Composer;
        if let Some(ts) = self
            .sms_state
            .conversations
            .get(&peer)
            .and_then(|list| list.iter().find(|t| t.thread_id == thread_id))
            .map(|t| t.last_timestamp_ms)
        {
            self.read_watermarks.insert((peer, thread_id), ts);
        }
        window.focus(&self.focus_handle);

        if changed {
            self.pending_scroll_to_bottom = true;
            self.pending_prepend_anchor = None;
            self.last_requested_page = None;
        }

        let summary_latest_ts = self
            .sms_state
            .conversations
            .get(&peer)
            .and_then(|list| list.iter().find(|t| t.thread_id == thread_id))
            .map(|t| t.last_timestamp_ms)
            .unwrap_or(0);
        let needs_load = self
            .sms_state
            .messages
            .get(&(peer, thread_id))
            .is_none_or(|m| {
                if m.loading {
                    return false;
                }
                if m.messages.is_empty() {
                    return true;
                }
                let cached_latest = m
                    .messages
                    .iter()
                    .map(|msg| msg.timestamp_ms)
                    .max()
                    .unwrap_or(0);
                summary_latest_ts > cached_latest
            });
        if needs_load {
            let sms = self.core.sms.clone();
            self.rt.spawn(async move {
                sms.request_messages(peer, thread_id, 0, INITIAL_PAGE_LIMIT)
                    .await;
            });
        }
        cx.notify();
    }

    fn maybe_load_older_messages(&mut self) {
        let Some(peer) = self.peer else {
            return;
        };
        if self.ui.composing_new {
            return;
        }
        let Some(tid) = self.ui.selected_thread else {
            return;
        };
        let Some(thread_msgs) = self.sms_state.messages.get(&(peer, tid)) else {
            return;
        };
        if !thread_msgs.has_more_before || thread_msgs.loading {
            return;
        }
        let Some(oldest_ts) = thread_msgs
            .messages
            .first()
            .map(|m| m.timestamp_ms as i64)
            .filter(|&ts| ts > 0)
        else {
            return;
        };
        let key = (peer, tid, oldest_ts);
        if self.last_requested_page == Some(key) {
            return;
        }
        self.last_requested_page = Some(key);
        let sms = self.core.sms.clone();
        self.rt.spawn(async move {
            sms.request_messages(peer, tid, oldest_ts, OLDER_PAGE_LIMIT)
                .await;
        });
    }

    fn trigger_send(&mut self, thread_id: i64, address: String, body: String) {
        let Some(peer) = self.peer else {
            return;
        };
        if body.trim().is_empty() || address.trim().is_empty() {
            return;
        }
        self.pending_scroll_to_bottom = true;
        let sms = self.core.sms.clone();
        self.rt.spawn(async move {
            let _ = sms.send_to_address(peer, thread_id, address, body).await;
        });
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(peer) = self.peer else {
            return;
        };

        let active_thread: Option<(i64, String)> = self.ui.selected_thread.and_then(|tid| {
            self.sms_state
                .conversations
                .get(&peer)
                .and_then(|list| list.iter().find(|t| t.thread_id == tid))
                .map(|t| (t.thread_id, t.address.clone()))
        });
        let active_ref = active_thread.as_ref().map(|(tid, addr)| (*tid, addr.as_str()));

        let prev_query = self.ui.search_query.text().to_string();

        let (changed, action) = self.ui.handle_key_down(event, cx, active_ref);

        if self.ui.search_query.text() != prev_query {
            self.rebuild_filtered_indices();
        }

        match action {
            Some(MessagesAction::SendMessage {
                thread_id,
                address,
                body,
            }) => {
                self.trigger_send(thread_id, address, body);
            }
            Some(MessagesAction::SelectFirstMatch) => {
                if let Some(&first_ix) = self.filtered_indices.first()
                    && let Some(first) = self
                        .sms_state
                        .conversations
                        .get(&peer)
                        .and_then(|list| list.get(first_ix))
                {
                    let tid = first.thread_id;
                    self.select_thread(tid, window, cx);
                    return;
                }
            }
            None => {}
        }
        if changed {
            cx.notify();
        }
    }

    fn render_thread_rows(
        &mut self,
        peer: PeerId,
        range: Range<usize>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(threads) = self.sms_state.conversations.get(&peer) else {
            return Vec::new();
        };
        let now_ms = current_time_ms();
        let composing_new = self.ui.composing_new;
        let selected_thread = self.ui.selected_thread;

        let mut rows = Vec::with_capacity(range.len());
        for filtered_pos in range {
            let Some(&thread_ix) = self.filtered_indices.get(filtered_pos) else {
                continue;
            };
            let Some(thread) = threads.get(thread_ix) else {
                continue;
            };
            let tid = thread.thread_id;
            let selected = !composing_new && selected_thread == Some(tid);
            let locally_read = self
                .peer
                .and_then(|p| self.read_watermarks.get(&(p, tid)))
                .is_some_and(|&wm| thread.last_timestamp_ms <= wm);
            let is_unread = thread.unread && !selected && !locally_read;
            let time_str = format_timestamp_ms(thread.last_timestamp_ms, now_ms);
            let title = truncate_single_line(&thread.display_name, 22);
            let preview = truncate_single_line(&thread.last_body, 30);
            let avatar_img = cached_avatar(&mut self.image_cache, tid, &thread.avatar_jpeg);

            rows.push(
                div()
                    .id(SharedString::from(format!("sms-thread-{tid}")))
                    .w_full()
                    .h(px(THREAD_ROW_HEIGHT))
                    .flex_none()
                    .overflow_hidden()
                    .border_b_1()
                    .border_color(theme::border())
                    .bg(if selected {
                        theme::water_mid()
                    } else {
                        theme::ink()
                    })
                    .cursor_pointer()
                    .hover(|s| {
                        if selected {
                            s.bg(theme::water_mid())
                        } else {
                            s.bg(theme::surface())
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_thread(tid, window, cx);
                    }))
                    .child(
                        div()
                            .size_full()
                            .when(selected, |el| el.border_l_2().border_color(theme::sky()))
                            .pl(if selected { px(10.0) } else { px(12.0) })
                            .pr(px(12.0))
                            .py(px(8.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(render_avatar(avatar_img, &thread.display_name, 36.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .justify_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_size(px(13.0))
                                                    .line_height(px(17.0))
                                                    .font_weight(if is_unread {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::MEDIUM
                                                    })
                                                    .text_color(theme::splash())
                                                    .child(title),
                                            )
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(5.0))
                                                    .when(is_unread, |el| {
                                                        el.child(
                                                            div()
                                                                .w(px(6.0))
                                                                .h(px(6.0))
                                                                .flex_none()
                                                                .bg(theme::sky()),
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .whitespace_nowrap()
                                                            .text_size(px(10.5))
                                                            .line_height(px(14.0))
                                                            .text_color(theme::rock())
                                                            .child(time_str),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_size(px(12.0))
                                            .line_height(px(16.0))
                                            .text_color(if is_unread {
                                                theme::rock_highlight()
                                            } else {
                                                theme::rock()
                                            })
                                            .child(preview),
                                    ),
                            ),
                    )
                    .into_any_element(),
            );
        }
        rows
    }

    fn render_left_pane(&self, peer: PeerId, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let search_focused = self.ui.active_field == ActiveField::Search;
        let has_query = !self.ui.search_query.is_empty();
        let filtered_count = self.filtered_indices.len();
        let all_empty = self
            .sms_state
            .conversations
            .get(&peer)
            .is_none_or(|list| list.is_empty());

        div()
            .w(px(268.0))
            .h_full()
            .flex_none()
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::ink())
            .flex()
            .flex_col()
            .min_h_0()
            // Top toolbar: New message + Refresh
            .child(
                div()
                    .flex_none()
                    .px(px(12.0))
                    .py(px(9.0))
                    .border_b_1()
                    .border_color(theme::border())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        flat_primary_btn("sms-new-msg", "New message").on_click(cx.listener(
                            |this, _, window, cx| {
                                this.ui.composing_new = true;
                                this.ui.active_field = ActiveField::Recipient;
                                window.focus(&this.focus_handle);
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        flat_quiet_btn("sms-refresh-list", "Refresh").on_click(cx.listener(
                            move |this, _, _, _| {
                                let sms = this.core.sms.clone();
                                this.rt.spawn(async move {
                                    sms.request_conversations(peer).await;
                                });
                            },
                        )),
                    ),
            )
            // Search filter input
            .child(
                div()
                    .flex_none()
                    .px(px(12.0))
                    .py(px(8.0))
                    .border_b_1()
                    .border_color(theme::border())
                    .child(
                        text_input_box(
                            "sms-search-box",
                            &self.ui.search_query,
                            "Filter threads...",
                            search_focused,
                            false,
                        )
                        .w_full()
                        .gap(px(6.0))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                this.ui.active_field = ActiveField::Search;
                                this.ui.search_query.handle_mouse_down(event);
                                window.focus(&this.focus_handle);
                                cx.notify();
                            }),
                        )
                        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                            if this.ui.active_field == ActiveField::Search
                                && this.ui.search_query.handle_mouse_move(event)
                            {
                                cx.notify();
                            }
                        }))
                        .when(has_query, |el| {
                            el.child(
                                div()
                                    .id("sms-search-clear")
                                    .flex_none()
                                    .px(px(3.0))
                                    .text_size(px(12.0))
                                    .text_color(theme::rock())
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(theme::splash()))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(|this, _, _window, cx| {
                                            cx.stop_propagation();
                                            this.ui.search_query.clear();
                                            this.rebuild_filtered_indices();
                                            cx.notify();
                                        }),
                                    )
                                    .child("×"),
                            )
                        }),
                    ),
            )
            // Virtualized scrollable thread list clipped cleanly below the search bar
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(if filtered_count == 0 {
                        div()
                            .flex_1()
                            .min_h_0()
                            .px(px(12.0))
                            .py(px(16.0))
                            .text_size(px(12.0))
                            .text_color(theme::rock())
                            .child(if all_empty {
                                "No conversations synced yet."
                            } else {
                                "No matching threads."
                            })
                            .into_any_element()
                    } else {
                        uniform_list(
                            "sms-thread-list",
                            filtered_count,
                            cx.processor(move |this, range, _window, cx| {
                                this.render_thread_rows(peer, range, cx)
                            }),
                        )
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .track_scroll(self.thread_list_scroll.clone())
                        .into_any_element()
                    }),
            )
    }

    fn render_right_pane(&mut self, peer: PeerId, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let active_summary: Option<SmsThreadSummary> = if self.ui.composing_new {
            None
        } else {
            self.ui.selected_thread.and_then(|tid| {
                self.sms_state
                    .conversations
                    .get(&peer)
                    .and_then(|list| list.iter().find(|t| t.thread_id == tid))
                    .cloned()
            })
        };

        let can_compose = self.ui.composing_new || active_summary.is_some();
        let send_target: Option<(i64, String)> = if self.ui.composing_new {
            let addr = self.ui.new_recipient.text().trim().to_string();
            if addr.is_empty() {
                None
            } else {
                Some((0, addr))
            }
        } else {
            active_summary
                .as_ref()
                .map(|s| (s.thread_id, s.address.clone()))
        };

        let header = self.render_conversation_header(peer, active_summary.as_ref(), cx);
        let history = self.render_message_history(peer, active_summary.as_ref(), cx);

        div()
            .flex_1()
            .h_full()
            .min_w_0()
            .min_h_0()
            .bg(theme::ink())
            .flex()
            .flex_col()
            .child(header)
            .child(history)
            .when(can_compose, |el| {
                el.child(self.render_composer(send_target, cx))
            })
    }

    fn render_conversation_header(
        &mut self,
        peer: PeerId,
        active_summary: Option<&SmsThreadSummary>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.ui.composing_new {
            let rec_focused = self.ui.active_field == ActiveField::Recipient;
            return div()
                .flex_none()
                .px(px(16.0))
                .py(px(10.0))
                .border_b_1()
                .border_color(theme::border())
                .bg(theme::ink())
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.0))
                        .text_color(theme::rock())
                        .child("To:"),
                )
                .child(
                    text_input_box(
                        "sms-recipient-box",
                        &self.ui.new_recipient,
                        "Phone number (e.g. +15551234567)",
                        rec_focused,
                        false,
                    )
                    .flex_1()
                    .min_w_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.ui.active_field = ActiveField::Recipient;
                            this.ui.new_recipient.handle_mouse_down(event);
                            window.focus(&this.focus_handle);
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                        if this.ui.active_field == ActiveField::Recipient
                            && this.ui.new_recipient.handle_mouse_move(event)
                        {
                            cx.notify();
                        }
                    })),
                )
                .child(
                    flat_quiet_btn("sms-cancel-new", "Cancel").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.ui.composing_new = false;
                            this.ui.new_recipient.clear();
                            this.ui.active_field = ActiveField::None;
                            cx.notify();
                        },
                    )),
                )
                .into_any_element();
        }

        if let Some(summary) = active_summary {
            let tid = summary.thread_id;
            let avatar_img = cached_avatar(&mut self.image_cache, tid, &summary.avatar_jpeg);
            return div()
                .flex_none()
                .px(px(16.0))
                .py(px(10.0))
                .border_b_1()
                .border_color(theme::border())
                .bg(theme::ink())
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(render_avatar(avatar_img, &summary.display_name, 32.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .w_full()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(13.5))
                                        .line_height(px(18.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme::splash())
                                        .child(summary.display_name.clone()),
                                )
                                .when(
                                    !summary.address.is_empty()
                                        && summary.address != summary.display_name,
                                    |el| {
                                        el.child(
                                            div()
                                                .w_full()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_size(px(11.0))
                                                .line_height(px(15.0))
                                                .text_color(theme::rock())
                                                .child(summary.address.clone()),
                                        )
                                    },
                                ),
                        ),
                )
                .child(
                    flat_quiet_btn("sms-reload-thread", "Reload").on_click(cx.listener(
                        move |this, _, _, _| {
                            this.last_requested_page = None;
                            this.pending_scroll_to_bottom = true;
                            let sms = this.core.sms.clone();
                            this.rt.spawn(async move {
                                sms.request_messages(peer, tid, 0, INITIAL_PAGE_LIMIT).await;
                            });
                        },
                    )),
                )
                .into_any_element();
        }

        div()
            .flex_none()
            .px(px(16.0))
            .py(px(12.0))
            .border_b_1()
            .border_color(theme::border())
            .text_size(px(12.5))
            .text_color(theme::rock())
            .child("Select a conversation or start a new message")
            .into_any_element()
    }

    fn render_message_history(
        &mut self,
        peer: PeerId,
        active_summary: Option<&SmsThreadSummary>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let now_ms = current_time_ms();
        let tid = active_summary.map(|s| s.thread_id);
        let thread_msgs = if self.ui.composing_new {
            None
        } else {
            self.ui
                .selected_thread
                .and_then(|t| self.sms_state.messages.get(&(peer, t)))
        };

        let oldest_ts = thread_msgs
            .and_then(|t| t.messages.first())
            .map(|m| m.timestamp_ms as i64)
            .unwrap_or(0);
        let has_more = thread_msgs.is_some_and(|t| t.has_more_before);
        let loading = thread_msgs.is_some_and(|t| t.loading);
        let has_messages = thread_msgs.is_some_and(|t| !t.messages.is_empty());
        let show_top_banner = tid.is_some() && has_messages && (has_more || loading);

        let is_group = thread_msgs
            .map(|t| is_group_conversation(active_summary, &t.messages))
            .unwrap_or(false);

        let message_elements: Vec<AnyElement> = match thread_msgs {
            Some(t) => t
                .messages
                .iter()
                .map(|m| {
                    render_message_bubble(
                        m,
                        peer,
                        now_ms,
                        is_group,
                        &mut self.image_cache,
                        &self.files_state,
                        &self.pending_open_attachments,
                        cx,
                    )
                })
                .collect(),
            None => Vec::new(),
        };

        let recent_outgoing_bodies: Vec<&str> = thread_msgs
            .map(|t| {
                t.messages
                    .iter()
                    .rev()
                    .take(8)
                    .filter(|m| m.outgoing)
                    .map(|m| m.body.as_str())
                    .collect()
            })
            .unwrap_or_default();

        let pending_elements: Vec<AnyElement> = self
            .sms_state
            .pending
            .iter()
            .filter(|p| {
                if p.peer != peer {
                    return false;
                }
                if recent_outgoing_bodies.contains(&p.body.as_str()) {
                    return false;
                }
                if self.ui.composing_new {
                    let rec = self.ui.new_recipient.text().trim();
                    !rec.is_empty() && p.address == rec
                } else if let Some(selected_tid) = self.ui.selected_thread {
                    p.thread_id == selected_tid
                        || active_summary
                            .is_some_and(|s| !s.address.is_empty() && p.address == s.address)
                } else {
                    false
                }
            })
            .map(render_pending_bubble)
            .collect();

        let has_pending = !pending_elements.is_empty();

        // Apply deferred scroll positioning (initial bottom scroll or prepend anchor).
        let mut just_adjusted_scroll = false;
        if self.pending_scroll_to_bottom {
            if has_messages || has_pending {
                self.message_scroll.scroll_to_bottom();
                self.pending_scroll_to_bottom = false;
            }
            just_adjusted_scroll = true;
        } else if let Some((anchor_id, anchor_ts)) = self.pending_prepend_anchor.take() {
            if let Some(t) = thread_msgs
                && let Some(idx) = t
                    .messages
                    .iter()
                    .position(|m| m.message_id == anchor_id && m.timestamp_ms == anchor_ts)
            {
                let header_offset = usize::from(show_top_banner);
                self.message_scroll.scroll_to_top_of_item(header_offset + idx);
            }
            just_adjusted_scroll = true;
        }

        // Auto-load older messages if the user is already scrolled near the top.
        if !just_adjusted_scroll
            && has_more
            && !loading
            && self.message_scroll.max_offset().height > px(0.0)
            && self.message_scroll.offset().y >= px(LOAD_OLDER_THRESHOLD_PX)
        {
            self.maybe_load_older_messages();
        }

        div()
            .id("sms-msg-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.message_scroll)
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _window, _cx| {
                if this.pending_scroll_to_bottom || this.pending_prepend_anchor.is_some() {
                    return;
                }
                let delta_y = event.delta.pixel_delta(px(20.0)).y;
                let max_h = this.message_scroll.max_offset().height;
                if delta_y > px(0.0) || max_h > px(0.0) {
                    let projected_y = (this.message_scroll.offset().y + delta_y).min(px(0.0));
                    if projected_y >= px(LOAD_OLDER_THRESHOLD_PX) {
                        this.maybe_load_older_messages();
                    }
                }
            }))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .p(px(16.0))
            // Top pagination / loading indicator
            .when(show_top_banner, |el| {
                let thread_id = tid.unwrap_or(0);
                el.child(
                    div()
                        .flex_none()
                        .w_full()
                        .pb(px(4.0))
                        .flex()
                        .justify_center()
                        .child(if loading {
                            div()
                                .px(px(12.0))
                                .py(px(5.0))
                                .text_size(px(11.5))
                                .text_color(theme::rock())
                                .child("Loading older messages…")
                                .into_any_element()
                        } else {
                            div()
                                .id("sms-load-earlier")
                                .px(px(12.0))
                                .py(px(5.0))
                                .border_1()
                                .border_color(theme::border())
                                .bg(theme::surface())
                                .text_size(px(11.5))
                                .text_color(theme::rock_highlight())
                                .cursor_pointer()
                                .hover(|s| s.border_color(theme::sky()).text_color(theme::splash()))
                                .on_click(cx.listener(move |this, _, _, _| {
                                    this.last_requested_page = Some((peer, thread_id, oldest_ts));
                                    let sms = this.core.sms.clone();
                                    this.rt.spawn(async move {
                                        sms.request_messages(
                                            peer,
                                            thread_id,
                                            oldest_ts,
                                            OLDER_PAGE_LIMIT,
                                        )
                                        .await;
                                    });
                                }))
                                .child("Load older messages")
                                .into_any_element()
                        }),
                )
            })
            // Loading indicator when initial load is in flight
            .when(loading && !has_messages, |el| {
                el.child(
                    div()
                        .flex_none()
                        .py(px(16.0))
                        .text_size(px(12.0))
                        .text_color(theme::rock())
                        .child("Loading messages..."),
                )
            })
            // Messages (each row is flex_none so variable-height bubbles never shrink or clip)
            .children(message_elements)
            // Pending / status-tracked outbound SMS operations
            .children(pending_elements)
            // Empty state
            .when(!loading && !has_messages && !has_pending, |el| {
                el.child(
                    div()
                        .flex_none()
                        .py(px(24.0))
                        .text_size(px(12.5))
                        .text_color(theme::rock())
                        .child(if self.ui.composing_new {
                            "Enter a recipient above and type your message below."
                        } else if active_summary.is_some() {
                            "No messages in this conversation."
                        } else {
                            "Messages synced from your phone appear here."
                        }),
                )
            })
    }

    fn render_composer(
        &self,
        send_target: Option<(i64, String)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let focused = self.ui.active_field == ActiveField::Composer;
        let can_send = send_target.is_some() && !self.ui.draft_body.text().trim().is_empty();
        let target_for_click = send_target;

        div()
            .flex_none()
            .px(px(14.0))
            .py(px(10.0))
            .border_t_1()
            .border_color(theme::border())
            .bg(theme::ink())
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                text_input_box(
                    "sms-composer-input",
                    &self.ui.draft_body,
                    "Write a message... (Enter to send)",
                    focused,
                    false,
                )
                .flex_1()
                .min_w_0()
                .h(px(36.0))
                .px(px(12.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        this.ui.active_field = ActiveField::Composer;
                        this.ui.draft_body.handle_mouse_down(event);
                        window.focus(&this.focus_handle);
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                    if this.ui.active_field == ActiveField::Composer
                        && this.ui.draft_body.handle_mouse_move(event)
                    {
                        cx.notify();
                    }
                })),
            )
            .child(
                div()
                    .id("sms-send-btn")
                    .flex_none()
                    .h(px(36.0))
                    .px(px(16.0))
                    .bg(if can_send {
                        theme::sky()
                    } else {
                        theme::surface()
                    })
                    .border_1()
                    .border_color(if can_send {
                        theme::sky()
                    } else {
                        theme::border()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if can_send {
                        theme::ink()
                    } else {
                        theme::rock()
                    })
                    .cursor_pointer()
                    .when(can_send, |el| el.hover(|s| s.bg(theme::sky_hover())))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let body = this.ui.draft_body.text().trim().to_string();
                        if body.is_empty() {
                            return;
                        }
                        if let Some((tid, addr)) = target_for_click.clone() {
                            this.ui.draft_body.clear();
                            this.trigger_send(tid, addr, body);
                            cx.notify();
                        }
                    }))
                    .child("Send"),
            )
    }
}

impl Render for MessagesPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(peer) = self.peer else {
            return div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.0))
                .text_color(theme::rock())
                .child("No peer selected.")
                .into_any_element();
        };

        let left = self.render_left_pane(peer, cx);
        let right = self.render_right_pane(peer, cx);

        div()
            .flex_1()
            .size_full()
            .min_h_0()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .border_1()
            .border_color(theme::border())
            .bg(theme::ink())
            .flex()
            .child(left)
            .child(right)
            .into_any_element()
    }
}

// ── Image sniffing & caching ────────────────────────────────────────────────

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn detect_image_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        Some(ImageFormat::Jpeg)
    } else if bytes.len() >= 8
        && bytes[..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]
    {
        Some(ImageFormat::Png)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else if bytes.len() >= 6 && (&bytes[0..6] == b"GIF87a" || &bytes[0..6] == b"GIF89a") {
        Some(ImageFormat::Gif)
    } else if bytes.len() >= 2 && &bytes[0..2] == b"BM" {
        Some(ImageFormat::Bmp)
    } else {
        None
    }
}

fn cached_image(cache: &mut ImageCache, key: ImageCacheKey, bytes: &[u8]) -> Option<Arc<Image>> {
    if bytes.is_empty() {
        return None;
    }
    if let Some(entry) = cache.get(&key) {
        return entry.clone();
    }
    let image = detect_image_format(bytes)
        .map(|format| Arc::new(Image::from_bytes(format, bytes.to_vec())));
    cache.insert(key, image.clone());
    image
}

fn cached_avatar(cache: &mut ImageCache, thread_id: i64, bytes: &[u8]) -> Option<Arc<Image>> {
    if bytes.is_empty() {
        return None;
    }
    let key = ImageCacheKey::Avatar {
        thread_id,
        len: bytes.len(),
        hash: fnv1a_64(bytes),
    };
    cached_image(cache, key, bytes)
}

fn cached_attachment(cache: &mut ImageCache, part_id: i64, bytes: &[u8]) -> Option<Arc<Image>> {
    if bytes.is_empty() {
        return None;
    }
    let key = ImageCacheKey::Attachment {
        part_id,
        len: bytes.len(),
        hash: fnv1a_64(bytes),
    };
    cached_image(cache, key, bytes)
}

// ── Rendering primitives (sharp 0px geometry, Nord slate) ───────────────────

fn render_initials_box(initials: String, size: f32) -> AnyElement {
    let font_size = if size >= 34.0 { 12.5 } else { 11.0 };
    div()
        .w(px(size))
        .h(px(size))
        .flex_none()
        .bg(theme::surface())
        .border_1()
        .border_color(theme::border())
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(font_size))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::rock_highlight())
        .child(initials)
        .into_any_element()
}

fn render_avatar(avatar: Option<Arc<Image>>, display_name: &str, size: f32) -> AnyElement {
    let initials = initials_for(display_name);
    if let Some(data) = avatar {
        let fallback_initials = initials.clone();
        return div()
            .w(px(size))
            .h(px(size))
            .flex_none()
            .overflow_hidden()
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .child(
                img(data)
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .with_fallback(move || render_initials_box(fallback_initials.clone(), size)),
            )
            .into_any_element();
    }
    render_initials_box(initials, size)
}

fn is_group_conversation(
    summary: Option<&SmsThreadSummary>,
    messages: &[SmsChatMessage],
) -> bool {
    if let Some(s) = summary
        && (s.address.contains(',') || s.address.contains(';'))
    {
        return true;
    }
    let mut first_sender: Option<&str> = None;
    for m in messages.iter().filter(|m| !m.outgoing) {
        let sender = if !m.address.is_empty() {
            m.address.as_str()
        } else {
            m.display_name.as_str()
        };
        if sender.is_empty() {
            continue;
        }
        match first_sender {
            None => first_sender = Some(sender),
            Some(first) if first != sender => return true,
            Some(_) => {}
        }
    }
    false
}

fn attachment_transfer_id(part_id: i64) -> String {
    format!("mms_part_{part_id}")
}

fn find_downloaded_attachment(files: &FilesState, transfer_id: &str) -> Option<PathBuf> {
    files
        .transfers
        .iter()
        .rev()
        .find(|t| {
            t.direction == TransferDirection::Receive
                && t.state == OperationState::Completed
                && t.file_name.starts_with(transfer_id)
                && t.final_path.as_ref().is_some_and(|p| p.exists())
        })
        .and_then(|t| t.final_path.clone())
}

enum AttachmentStatus {
    Downloaded,
    Downloading(Option<u8>),
    NotDownloaded,
}

fn attachment_status(
    files: &FilesState,
    pending_open: &HashSet<String>,
    part_id: i64,
) -> AttachmentStatus {
    let tid = attachment_transfer_id(part_id);
    if find_downloaded_attachment(files, &tid).is_some() {
        return AttachmentStatus::Downloaded;
    }
    if let Some(active) = files.transfers.iter().rev().find(|t| {
        t.direction == TransferDirection::Receive
            && t.file_name.starts_with(&tid)
            && matches!(
                t.state,
                OperationState::Queued | OperationState::Sent | OperationState::Accepted
            )
    }) {
        let pct = (active.size_bytes > 0)
            .then(|| ((active.bytes_done.saturating_mul(100)) / active.size_bytes).min(100) as u8);
        return AttachmentStatus::Downloading(pct);
    }
    if pending_open.contains(&tid) {
        return AttachmentStatus::Downloading(None);
    }
    AttachmentStatus::NotDownloaded
}

#[allow(clippy::too_many_arguments)]
fn render_message_bubble(
    msg: &SmsChatMessage,
    peer: PeerId,
    now_ms: u64,
    is_group: bool,
    image_cache: &mut ImageCache,
    files_state: &FilesState,
    pending_open: &HashSet<String>,
    cx: &mut Context<MessagesPanel>,
) -> AnyElement {
    let time_str = format_timestamp_ms(msg.timestamp_ms, now_ms);
    let sender_label: Option<String> = if is_group && !msg.outgoing {
        let label = if !msg.display_name.is_empty() {
            msg.display_name.trim()
        } else {
            msg.address.trim()
        };
        (!label.is_empty()).then(|| label.to_string())
    } else {
        None
    };

    let attachments: Vec<AnyElement> = msg
        .attachments
        .iter()
        .map(|att| {
            let part_id = att.part_id;
            let status = attachment_status(files_state, pending_open, part_id);
            let action_label = match status {
                AttachmentStatus::Downloaded => "Open ↗".to_string(),
                AttachmentStatus::Downloading(Some(pct)) => format!("Downloading {pct}%…"),
                AttachmentStatus::Downloading(None) => "Downloading…".to_string(),
                AttachmentStatus::NotDownloaded => "Download & Open ↗".to_string(),
            };
            let is_downloading = matches!(status, AttachmentStatus::Downloading(_));

            if let Some(data) = cached_attachment(image_cache, part_id, &att.thumbnail_jpeg) {
                div()
                    .id(("sms-att", part_id as u64))
                    .w(px(240.0))
                    .overflow_hidden()
                    .bg(theme::ink())
                    .border_1()
                    .border_color(if is_downloading {
                        theme::sky()
                    } else {
                        theme::border()
                    })
                    .cursor_pointer()
                    .hover(|s| s.border_color(theme::sky()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_or_download_attachment(peer, part_id, cx);
                    }))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .max_h(px(220.0))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(data)
                                    .max_w(px(240.0))
                                    .max_h(px(220.0))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .px(px(8.0))
                            .py(px(4.0))
                            .border_t_1()
                            .border_color(theme::border())
                            .bg(theme::surface())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(10.5))
                                    .text_color(theme::rock_highlight())
                                    .child(att.mime_type.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .whitespace_nowrap()
                                    .text_size(px(10.5))
                                    .text_color(theme::sky())
                                    .child(action_label),
                            ),
                    )
                    .into_any_element()
            } else {
                let kind = if att.mime_type.starts_with("video/") {
                    "Video"
                } else if att.mime_type.starts_with("audio/") {
                    "Audio"
                } else {
                    "Attachment"
                };
                let subtype = att
                    .mime_type
                    .split('/')
                    .nth(1)
                    .unwrap_or(&att.mime_type)
                    .to_string();
                div()
                    .id(("sms-att", part_id as u64))
                    .w(px(240.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .bg(theme::ink())
                    .border_1()
                    .border_color(if is_downloading {
                        theme::sky()
                    } else {
                        theme::border()
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::water_deep()).border_color(theme::sky()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_or_download_attachment(peer, part_id, cx);
                    }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(12.0))
                            .text_color(theme::splash())
                            .child(format!("{kind} · {subtype}")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .text_size(px(11.5))
                            .text_color(theme::sky())
                            .child(action_label),
                    )
                    .into_any_element()
            }
        })
        .collect();

    div()
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .when(msg.outgoing, |el| el.items_end())
        .when(!msg.outgoing, |el| el.items_start())
        .when_some(sender_label, |el, label| {
            el.child(
                div()
                    .mb(px(3.0))
                    .text_size(px(11.0))
                    .line_height(px(15.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::rock_highlight())
                    .child(label),
            )
        })
        .child(
            div()
                .max_w(px(520.0))
                .min_w_0()
                .px(px(13.0))
                .py(px(9.0))
                .rounded_tl(px(10.0))
                .rounded_tr(px(10.0))
                .rounded_bl(if msg.outgoing { px(10.0) } else { px(2.0) })
                .rounded_br(if msg.outgoing { px(2.0) } else { px(10.0) })
                .bg(if msg.outgoing {
                    theme::water_mid()
                } else {
                    theme::surface()
                })
                .border_1()
                .border_color(if msg.outgoing {
                    theme::sky()
                } else {
                    theme::border()
                })
                .flex()
                .flex_col()
                .gap(px(6.0))
                .when(!attachments.is_empty(), |el| {
                    el.child(div().flex().flex_wrap().gap(px(6.0)).children(attachments))
                })
                .when(!msg.body.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(19.0))
                            .text_color(theme::splash())
                            .child(msg.body.clone()),
                    )
                }),
        )
        .when(!time_str.is_empty(), |el| {
            el.child(
                div()
                    .mt(px(3.0))
                    .text_size(px(10.5))
                    .line_height(px(14.0))
                    .text_color(theme::rock())
                    .child(time_str),
            )
        })
        .into_any_element()
}

fn render_pending_bubble(op: &PendingSms) -> AnyElement {
    let (badge_label, badge_color, border_color) = match &op.state {
        OperationState::Queued | OperationState::Sent | OperationState::Accepted => {
            ("Sending…".to_string(), theme::rock_highlight(), theme::sky())
        }
        OperationState::Completed => ("Sent".to_string(), theme::rock(), theme::sky()),
        OperationState::OutcomeUnknown => (
            "Outcome unknown (disconnected before ack — not retried)".to_string(),
            theme::warning(),
            theme::warning(),
        ),
        OperationState::Failed { reason } => (
            format!("Failed: {reason}"),
            theme::danger(),
            theme::danger(),
        ),
    };

    div()
        .flex_none()
        .w_full()
        .flex()
        .flex_col()
        .items_end()
        .child(
            div()
                .max_w(px(520.0))
                .min_w_0()
                .px(px(13.0))
                .py(px(9.0))
                .rounded_tl(px(10.0))
                .rounded_tr(px(10.0))
                .rounded_bl(px(10.0))
                .rounded_br(px(2.0))
                .bg(theme::water_mid())
                .border_1()
                .border_color(border_color)
                .child(
                    div()
                        .text_size(px(13.0))
                        .line_height(px(19.0))
                        .text_color(theme::splash())
                        .child(op.body.clone()),
                ),
        )
        .child(
            div()
                .mt(px(3.0))
                .text_size(px(10.5))
                .line_height(px(14.0))
                .text_color(badge_color)
                .child(badge_label),
        )
        .into_any_element()
}

fn flat_primary_btn(id: impl Into<gpui::ElementId>, label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(9.0))
        .py(px(4.0))
        .bg(theme::sky())
        .text_size(px(11.5))
        .text_color(theme::ink())
        .cursor_pointer()
        .hover(|s| s.bg(theme::sky_hover()))
        .child(label.to_string())
}

fn flat_quiet_btn(id: impl Into<gpui::ElementId>, label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px(px(8.0))
        .py(px(4.0))
        .border_1()
        .border_color(theme::border())
        .text_size(px(11.5))
        .text_color(theme::splash_ring())
        .cursor_pointer()
        .hover(|s| s.bg(theme::surface()).text_color(theme::splash()))
        .child(label.to_string())
}

/// Produce a clean 1–2 character avatar label that renders reliably in IBM Plex Sans
/// (never picking up emojis, punctuation, or phone-number formatting characters).
fn initials_for(name: &str) -> String {
    let alpha_words: Vec<char> = name
        .split_whitespace()
        .filter_map(|word| word.chars().find(|c| c.is_ascii_alphabetic()))
        .collect();

    if alpha_words.len() >= 2 {
        let mut s = String::with_capacity(2);
        s.push(alpha_words[0].to_ascii_uppercase());
        s.push(alpha_words[1].to_ascii_uppercase());
        return s;
    }

    if alpha_words.len() == 1 {
        let s: String = name
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .take(2)
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if !s.is_empty() {
            return s;
        }
    }

    // For unsaved phone numbers (e.g. "+1 (555) 123-4567"), use the last 2 digits
    // so distinct numbers don't all collapse to "+1" or "+(".
    let digits: Vec<char> = name.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() >= 2 {
        return digits[digits.len() - 2..].iter().collect();
    }
    if digits.len() == 1 {
        return digits[0].to_string();
    }

    "#".into()
}

fn truncate_single_line(s: &str, max_chars: usize) -> String {
    let mut single = String::with_capacity(s.len().min(max_chars * 4));
    let mut prev_space = true;
    for ch in s.chars() {
        if ch == '\n' || ch == '\r' || ch == '\t' || ch == ' ' {
            if !prev_space {
                single.push(' ');
                prev_space = true;
            }
        } else {
            single.push(ch);
            prev_space = false;
        }
    }
    let trimmed = single.trim_end();
    let mut chars = trimmed.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", collected.trim_end())
    } else {
        collected
    }
}

fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn format_timestamp_ms(ts_ms: u64, now_ms: u64) -> String {
    if ts_ms == 0 {
        return String::new();
    }
    if now_ms > ts_ms {
        let diff_secs = (now_ms - ts_ms) / 1000;
        if diff_secs < 60 {
            return "now".into();
        }
        if diff_secs < 3600 {
            return format!("{}m", diff_secs / 60);
        }
        if diff_secs < 86_400 {
            return format!("{}h", diff_secs / 3600);
        }
        if diff_secs < 86_400 * 7 {
            return format!("{}d", diff_secs / 86_400);
        }
    }
    let total_mins = (ts_ms / 1000) / 60;
    let hours = (total_mins / 60) % 24;
    let mins = total_mins % 60;
    format!("{hours:02}:{mins:02}")
}
