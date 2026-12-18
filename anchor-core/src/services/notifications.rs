use std::collections::HashMap;

use anchor_sdk::{LinkPreference, PeerEvent, PeerId, PeersHandle, SessionGen};
use tokio::sync::{broadcast, watch};

use crate::clipboard::ClipboardHandle;
use crate::services::system::SystemHandle;
use crate::types::{IdGen, OperationId};

/// Maximum number of actions accepted per notification.
pub const MAX_NOTIFICATION_ACTIONS: usize = 8;
/// Maximum reply text payload size in UTF-8 bytes.
pub const MAX_REPLY_TEXT_BYTES: usize = 4096;
/// High-bit tag for synthetic OTP clipboard OperationIds so they never collide
/// with peer-originated clipboard revisions.
const OTP_CLIPBOARD_OP_TAG: u64 = 1u64 << 62;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationActionItem {
    pub id: String,
    pub label: String,
    pub supports_reply: bool,
    pub reply_placeholder: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationItem {
    pub id: u64,
    pub remote_id: String,
    pub source_peer: PeerId,
    pub app_id: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub timestamp_ms: u64,
    pub app_icon_png: Vec<u8>,
    pub actions: Vec<NotificationActionItem>,
    pub otp_code: Option<String>,
    pub last_action_error: Option<String>,
}

/// Zero-dependency context-aware OTP / verification code extractor.
///
/// Requires explicit OTP/verification keyword context in `title` or `body` and
/// rejects common false positives: currency amounts, dates/times, phone numbers,
/// order/ticket `#` numbers, URLs, and standalone 4-digit years (`1900..=2099`).
pub fn extract_otp(title: &str, body: &str) -> Option<String> {
    let combined = if title.is_empty() {
        body.to_string()
    } else if body.is_empty() {
        title.to_string()
    } else {
        format!("{title}\n{body}")
    };
    if combined.is_empty() {
        return None;
    }

    let lower = combined.to_ascii_lowercase();
    if !has_otp_context(&lower) {
        return None;
    }

    let bytes = combined.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }

        // Scan a contiguous digit sequence, optionally containing a single
        // internal hyphen (e.g. `123-456` or `1234-5678`).
        let start = i;
        let mut end = i;
        let mut digits = String::new();
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            digits.push(bytes[end] as char);
            end += 1;
        }

        // Check for a hyphenated OTP like `123-456` or `1234-5678`, but not a
        // date like `2026-04-15` or phone like `555-123-4567`.
        if end + 1 < bytes.len()
            && bytes[end] == b'-'
            && bytes[end + 1].is_ascii_digit()
            && (digits.len() == 3 || digits.len() == 4)
        {
            let mut next_end = end + 1;
            let mut right_digits = String::new();
            while next_end < bytes.len() && bytes[next_end].is_ascii_digit() {
                right_digits.push(bytes[next_end] as char);
                next_end += 1;
            }
            let followed_by_more_hyphen_digits = next_end + 1 < bytes.len()
                && bytes[next_end] == b'-'
                && bytes[next_end + 1].is_ascii_digit();
            let is_year_range = digits.len() == 4
                && right_digits.len() == 4
                && digits
                    .parse::<u32>()
                    .is_ok_and(|y| (1900..=2099).contains(&y))
                && right_digits
                    .parse::<u32>()
                    .is_ok_and(|y| (1900..=2099).contains(&y));
            if !followed_by_more_hyphen_digits
                && !is_year_range
                && right_digits.len() == digits.len()
                && (digits.len() + right_digits.len()) <= 8
            {
                digits.push_str(&right_digits);
                end = next_end;
            }
        }

        i = end;

        if !(4..=8).contains(&digits.len()) {
            continue;
        }

        if is_false_positive(&combined, &lower, start, end, &digits) {
            continue;
        }

        return Some(digits);
    }

    None
}

fn has_otp_context(lower: &str) -> bool {
    const STRONG_KEYWORDS: &[&str] = &[
        "otp",
        "verification",
        "verify",
        "passcode",
        "one-time",
        "one time",
        "2fa",
        "mfa",
        "security code",
        "login code",
        "sign-in code",
        "sign in code",
        "auth code",
        "authentication code",
        "confirmation code",
        "confirm code",
        "access code",
        "reset code",
        "pin code",
        "your pin",
        "pin is",
        "pin:",
        "authenticate",
        "confirm login",
        "confirm your",
    ];
    if STRONG_KEYWORDS.iter().any(|kw| contains_word_or_phrase(lower, kw)) {
        return true;
    }

    // Bare "code" is common ("Your code is 482910"), but exclude non-OTP code phrases.
    if contains_word_or_phrase(lower, "code") {
        const NEGATIVE_CODE_PHRASES: &[&str] = &[
            "zip code",
            "postal code",
            "area code",
            "promo code",
            "coupon code",
            "discount code",
            "referral code",
            "error code",
            "status code",
            "http code",
            "exit code",
            "qr code",
            "bar code",
            "barcode",
            "source code",
        ];
        if !NEGATIVE_CODE_PHRASES
            .iter()
            .any(|neg| lower.contains(neg))
        {
            return true;
        }
    }

    false
}

fn contains_word_or_phrase(haystack: &str, needle: &str) -> bool {
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(needle) {
        let abs = offset + pos;
        let before_ok = haystack[..abs]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        let after_ok = haystack[abs + needle.len()..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        offset = abs + needle.len();
    }
    false
}

fn is_false_positive(
    combined: &str,
    lower: &str,
    start: usize,
    end: usize,
    digits: &str,
) -> bool {
    let before = &combined[..start];
    let after = &combined[end..];
    let before_lower = &lower[..start];
    let after_lower = &lower[end..];

    // 1. Standalone 4-digit years (1900..=2099).
    if digits.len() == 4
        && let Ok(year) = digits.parse::<u32>()
        && (1900..=2099).contains(&year)
    {
        return true;
    }

    // 2. Embedded inside an alphanumeric token or URL.
    if let Some(prev) = before.chars().next_back() {
        if prev.is_ascii_alphanumeric() {
            return true;
        }
    }
    if let Some(next) = after.chars().next() {
        if next.is_ascii_alphanumeric() {
            return true;
        }
    }
    // Check if the surrounding whitespace-delimited token is a URL.
    let tok_start = before
        .rfind(char::is_whitespace)
        .map_or(0, |idx| idx + 1);
    let tok_end = after
        .find(char::is_whitespace)
        .map_or(combined.len(), |idx| end + idx);
    let token_lower = &lower[tok_start..tok_end];
    if token_lower.contains("://") || token_lower.starts_with("www.") {
        return true;
    }

    // 3. Currency amounts: preceded by currency symbol or followed by `.dd` / currency code.
    let prev_non_ws = before.trim_end().chars().next_back();
    if matches!(prev_non_ws, Some('$' | '€' | '£' | '¥' | '₹' | '₩' | '¢')) {
        return true;
    }
    if after.starts_with('.') && after[1..].chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return true;
    }
    if before.ends_with('.') && before[..before.len() - 1].chars().next_back().is_some_and(|c| c.is_ascii_digit()) {
        return true;
    }
    let after_trimmed = after_lower.trim_start();
    if ["usd", "eur", "gbp", "cad", "aud", "jpy"]
        .iter()
        .any(|cur| {
            after_trimmed.starts_with(cur)
                && after_trimmed[cur.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_ascii_alphanumeric())
        })
    {
        return true;
    }

    // 4. Order / ticket / reference `#` numbers.
    if prev_non_ws == Some('#') {
        return true;
    }
    let prev_word = before_lower
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '#' | '-'))
        .rsplit(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or("");
    if matches!(
        prev_word,
        "order" | "invoice" | "ticket" | "tracking" | "case" | "ref" | "reference" | "receipt"
    ) {
        return true;
    }

    // 5. Dates & times: adjacent to `/` or `:`, or ISO date `-MM-DD` / `YYYY-`, or followed by am/pm.
    let prev_char = before.chars().next_back();
    let next_char = after.chars().next();
    if matches!(prev_char, Some('/' | ':')) || matches!(next_char, Some('/' | ':')) {
        return true;
    }
    if next_char == Some('-') && after[1..].chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return true;
    }
    if prev_char == Some('-') {
        let before_dash = &before[..before.len() - 1];
        // Allow single-letter Google-style prefix like `G-482910`, reject digit-dash like `2026-0415` or `555-1234`.
        if before_dash
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_digit())
        {
            return true;
        }
    }
    if ["am", "pm"].iter().any(|mer| {
        after_trimmed.starts_with(mer)
            && after_trimmed[mer.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_ascii_alphanumeric())
    }) {
        return true;
    }

    // 6. Phone numbers: preceded by `+` or phone-like context (`tel:`, `call`, `phone`, `(555)`).
    if prev_non_ws == Some('+') {
        return true;
    }
    if matches!(prev_word, "tel" | "phone" | "call" | "dial" | "ext") {
        return true;
    }
    if prev_char == Some('(') && next_char == Some(')') {
        return true;
    }
    // Check if part of a longer phone-like run of digits/spaces/hyphens/parens/plus (>= 9 digits total).
    let run_start = before
        .rfind(|c: char| !c.is_ascii_digit() && !matches!(c, '-' | ' ' | '(' | ')' | '+' | '.'))
        .map_or(0, |idx| idx + 1);
    let run_end = after
        .find(|c: char| !c.is_ascii_digit() && !matches!(c, '-' | ' ' | '(' | ')' | '+' | '.'))
        .map_or(combined.len(), |idx| end + idx);
    let phone_run = &combined[run_start..run_end];
    let total_run_digits = phone_run.chars().filter(|c| c.is_ascii_digit()).count();
    if total_run_digits >= 9 {
        return true;
    }

    false
}

#[derive(Clone)]
pub struct NotificationsHandle {
    peers: PeersHandle,
    open_outbound: std::sync::Arc<tokio::sync::Mutex<HashMap<(PeerId, SessionGen), u64>>>,
    state_tx: watch::Sender<Vec<NotificationItem>>,
    state_rx: watch::Receiver<Vec<NotificationItem>>,
}

impl NotificationsHandle {
    pub fn spawn(peers: PeersHandle, clipboard: ClipboardHandle, system: SystemHandle) -> Self {
        let (state_tx, state_rx) = watch::channel(Vec::<NotificationItem>::new());
        let open_outbound = std::sync::Arc::new(tokio::sync::Mutex::new(HashMap::new()));

        let mut peer_events = peers.subscribe();
        let ev_peers = peers.clone();
        let ev_tx = state_tx.clone();
        let ev_cache = open_outbound.clone();
        tokio::spawn(async move {
            let ids = IdGen::new();
            let otp_ops = IdGen::new();
            loop {
                match peer_events.recv().await {
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        ev_cache.lock().await.remove(&(peer, generation));
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event:
                            anchor_sdk::SessionEvent::CapabilityOpenRequested {
                                request_id,
                                capability_session_id,
                                endpoint_id,
                                capability_name,
                                capability_major,
                            },
                    }) if capability_name == anchor_sdk::notifications::CAPABILITY_NAME
                        && capability_major == anchor_sdk::notifications::CAPABILITY_MAJOR =>
                    {
                        if let Ok(Some((cur_gen, session))) =
                            ev_peers.session_for(peer, LinkPreference::Fastest).await
                            && cur_gen == generation
                            && session
                                .accept_capability_open(
                                    request_id,
                                    capability_session_id,
                                    &endpoint_id,
                                    &capability_name,
                                    capability_major,
                                )
                                .await
                                .is_ok()
                        {
                            ev_cache
                                .lock()
                                .await
                                .entry((peer, generation))
                                .or_insert(capability_session_id);
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::notifications::POSTED_TYPE_URL => {
                        if let Ok(posted) = anchor_sdk::notifications::decode_posted(&payload) {
                            let remote_id = if posted.notification_id.is_empty() {
                                format!("local-{}", ids.next())
                            } else {
                                posted.notification_id
                            };
                            let actions: Vec<NotificationActionItem> = posted
                                .actions
                                .into_iter()
                                .take(MAX_NOTIFICATION_ACTIONS)
                                .map(|a| NotificationActionItem {
                                    id: a.action_id,
                                    label: a.label,
                                    supports_reply: a.supports_reply,
                                    reply_placeholder: a.reply_placeholder,
                                })
                                .collect();
                            let explicit_otp = posted.otp_code.trim();
                            let otp_code = if !explicit_otp.is_empty() && explicit_otp.len() <= 32 {
                                Some(explicit_otp.to_string())
                            } else {
                                extract_otp(&posted.title, &posted.body)
                            };
                            let app_icon_png = if posted.app_icon_png.len() <= 65_536 {
                                posted.app_icon_png
                            } else {
                                Vec::new()
                            };

                            let auto_copy_code = otp_code.clone();
                            ev_tx.send_modify(|list| {
                                if let Some(existing) = list
                                    .iter_mut()
                                    .find(|n| n.source_peer == peer && n.remote_id == remote_id)
                                {
                                    existing.app_id = posted.application_id;
                                    existing.app_name = posted.application_name;
                                    existing.title = posted.title;
                                    existing.body = posted.body;
                                    existing.timestamp_ms = posted.posted_at_unix_ms;
                                    if !app_icon_png.is_empty() {
                                        existing.app_icon_png = app_icon_png;
                                    }
                                    existing.actions = actions;
                                    existing.otp_code = otp_code;
                                    existing.last_action_error = None;
                                } else {
                                    let item = NotificationItem {
                                        id: ids.next(),
                                        remote_id,
                                        source_peer: peer,
                                        app_id: posted.application_id,
                                        app_name: posted.application_name,
                                        title: posted.title,
                                        body: posted.body,
                                        timestamp_ms: posted.posted_at_unix_ms,
                                        app_icon_png,
                                        actions,
                                        otp_code,
                                        last_action_error: None,
                                    };
                                    list.insert(0, item);
                                    list.truncate(200);
                                }
                            });

                            if let Some(code) = auto_copy_code
                                && system.state().settings.otp_auto_copy
                                && clipboard.state().last_applied_text.as_deref()
                                    != Some(code.as_str())
                            {
                                let op_id = OperationId(otp_ops.next() | OTP_CLIPBOARD_OP_TAG);
                                let _ = clipboard.receive_from_peer(peer, op_id, code).await;
                            }
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::notifications::DISMISSED_TYPE_URL => {
                        if let Ok(dismissed) = anchor_sdk::notifications::decode_dismissed(&payload)
                            && !dismissed.notification_id.is_empty()
                        {
                            ev_tx.send_modify(|list| {
                                list.retain(|n| {
                                    !(n.source_peer == peer
                                        && n.remote_id == dismissed.notification_id)
                                });
                            });
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        event:
                            anchor_sdk::SessionEvent::CapabilityRecord {
                                type_url, payload, ..
                            },
                        ..
                    }) if type_url == anchor_sdk::notifications::ACTION_RESULT_TYPE_URL => {
                        if let Ok(result) =
                            anchor_sdk::notifications::decode_action_result(&payload)
                        {
                            ev_tx.send_modify(|list| {
                                if let Some(item) = list.iter_mut().find(|n| {
                                    n.source_peer == peer
                                        && n.remote_id == result.notification_id
                                }) {
                                    item.last_action_error = if result.ok {
                                        None
                                    } else if result.error.is_empty() {
                                        Some("action failed".into())
                                    } else {
                                        Some(result.error)
                                    };
                                }
                            });
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });

        Self {
            peers,
            open_outbound,
            state_tx,
            state_rx,
        }
    }

    pub fn list(&self, peer: Option<PeerId>) -> Vec<NotificationItem> {
        let all = self.state_rx.borrow();
        match peer {
            Some(p) => all.iter().filter(|n| n.source_peer == p).cloned().collect(),
            None => all.clone(),
        }
    }

    pub fn watch(&self) -> watch::Receiver<Vec<NotificationItem>> {
        self.state_rx.clone()
    }

    pub fn push(&self, item: NotificationItem) {
        self.state_tx.send_modify(|list| {
            list.insert(0, item);
            list.truncate(200);
        });
    }

    async fn send_record_to_peer(
        &self,
        peer: PeerId,
        type_url: &str,
        payload: Vec<u8>,
    ) -> Result<(), String> {
        let Some((session_gen, session)) = self
            .peers
            .session_for(peer, LinkPreference::Fastest)
            .await
            .ok()
            .flatten()
        else {
            return Err("peer not connected".into());
        };
        let mut cache = self.open_outbound.lock().await;
        let cid = crate::wire::ensure_capability_open(
            &self.peers,
            peer,
            session_gen,
            &session,
            anchor_sdk::notifications::CAPABILITY_NAME,
            anchor_sdk::notifications::CAPABILITY_MAJOR,
            &mut cache,
        )
        .await?;
        drop(cache);
        session
            .send_record(cid, type_url, payload)
            .await
            .map_err(|e| e.to_string())
    }

    /// Send a `NotificationPosted` record over `anchor/2` QUIC to `peer`.
    pub async fn send_posted(
        &self,
        peer: PeerId,
        app_name: impl Into<String>,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> Result<(), String> {
        let posted = anchor_sdk::notifications::NotificationPosted {
            notification_id: format!(
                "n-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis())
                    .unwrap_or(0)
            ),
            application_id: "org.anchor.app".into(),
            application_name: app_name.into(),
            title: title.into(),
            body: body.into(),
            posted_at_unix_ms: 0,
            actions: vec![],
            app_icon_png: vec![],
            otp_code: String::new(),
            dismissible: true,
        };
        self.send_posted_full(peer, posted).await
    }

    /// Send a full `NotificationPosted` record (with actions, reply metadata, OTP, etc.)
    /// over `anchor/2` QUIC to `peer`.
    pub async fn send_posted_full(
        &self,
        peer: PeerId,
        mut posted: anchor_sdk::notifications::NotificationPosted,
    ) -> Result<(), String> {
        posted.actions.truncate(MAX_NOTIFICATION_ACTIONS);
        let payload = anchor_sdk::notifications::encode_posted(posted);
        self.send_record_to_peer(peer, anchor_sdk::notifications::POSTED_TYPE_URL, payload)
            .await
    }

    /// Invoke a notification action button strictly on `item.source_peer`.
    pub async fn invoke_action(
        &self,
        local_id: u64,
        action_id: impl Into<String>,
    ) -> Result<(), String> {
        let action_id = action_id.into();
        if action_id.is_empty() {
            return Err("action_id is empty".into());
        }
        let item = self
            .state_rx
            .borrow()
            .iter()
            .find(|n| n.id == local_id)
            .cloned()
            .ok_or_else(|| "notification not found".to_string())?;
        if item.remote_id.is_empty() {
            return Err("notification has no remote_id".into());
        }
        let payload = anchor_sdk::notifications::encode_invoke_action(
            anchor_sdk::notifications::NotificationInvokeAction {
                notification_id: item.remote_id,
                action_id,
            },
        );
        self.send_record_to_peer(
            item.source_peer,
            anchor_sdk::notifications::INVOKE_ACTION_TYPE_URL,
            payload,
        )
        .await
    }

    /// Send an inline reply for a notification strictly to `item.source_peer`.
    pub async fn reply_to_notification(
        &self,
        local_id: u64,
        action_id: impl Into<String>,
        reply_text: impl Into<String>,
    ) -> Result<(), String> {
        let action_id = action_id.into();
        let reply_text = reply_text.into();
        if action_id.is_empty() {
            return Err("action_id is empty".into());
        }
        if reply_text.trim().is_empty() {
            return Err("reply text is empty".into());
        }
        if reply_text.len() > MAX_REPLY_TEXT_BYTES {
            return Err(format!(
                "reply text exceeds {MAX_REPLY_TEXT_BYTES} bytes"
            ));
        }
        let item = self
            .state_rx
            .borrow()
            .iter()
            .find(|n| n.id == local_id)
            .cloned()
            .ok_or_else(|| "notification not found".to_string())?;
        if item.remote_id.is_empty() {
            return Err("notification has no remote_id".into());
        }
        let payload = anchor_sdk::notifications::encode_reply(
            anchor_sdk::notifications::NotificationReply {
                notification_id: item.remote_id,
                action_id,
                reply_text,
            },
        );
        self.send_record_to_peer(
            item.source_peer,
            anchor_sdk::notifications::REPLY_TYPE_URL,
            payload,
        )
        .await
    }

    /// Dismiss a notification locally AND send `NotificationDismissed` strictly
    /// to `item.source_peer`.
    pub async fn dismiss_remote(&self, local_id: u64) -> Result<(), String> {
        let item = self
            .state_rx
            .borrow()
            .iter()
            .find(|n| n.id == local_id)
            .cloned();
        self.dismiss(local_id);
        let Some(item) = item else {
            return Err("notification not found".into());
        };
        if item.remote_id.is_empty() {
            return Ok(());
        }
        let payload = anchor_sdk::notifications::encode_dismissed(
            anchor_sdk::notifications::NotificationDismissed {
                notification_id: item.remote_id,
            },
        );
        self.send_record_to_peer(
            item.source_peer,
            anchor_sdk::notifications::DISMISSED_TYPE_URL,
            payload,
        )
        .await
    }

    /// Send an explicit `NotificationDismissed` record to `peer`.
    pub async fn send_dismissed(
        &self,
        peer: PeerId,
        notification_id: impl Into<String>,
    ) -> Result<(), String> {
        let payload = anchor_sdk::notifications::encode_dismissed(
            anchor_sdk::notifications::NotificationDismissed {
                notification_id: notification_id.into(),
            },
        );
        self.send_record_to_peer(peer, anchor_sdk::notifications::DISMISSED_TYPE_URL, payload)
            .await
    }

    /// Send a `NotificationActionResult` record to `peer`.
    pub async fn send_action_result(
        &self,
        peer: PeerId,
        result: anchor_sdk::notifications::NotificationActionResult,
    ) -> Result<(), String> {
        let payload = anchor_sdk::notifications::encode_action_result(result);
        self.send_record_to_peer(
            peer,
            anchor_sdk::notifications::ACTION_RESULT_TYPE_URL,
            payload,
        )
        .await
    }

    pub fn dismiss(&self, id: u64) {
        self.state_tx.send_modify(|list| list.retain(|n| n.id != id));
    }

    pub fn clear(&self, peer: Option<PeerId>) {
        self.state_tx.send_modify(|list| match peer {
            Some(p) => list.retain(|n| n.source_peer != p),
            None => list.clear(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_otp_recognizes_common_verification_messages() {
        assert_eq!(
            extract_otp("Messages", "Your verification code is 482910."),
            Some("482910".into())
        );
        assert_eq!(
            extract_otp("Google", "G-847291 is your Google verification code."),
            Some("847291".into())
        );
        assert_eq!(
            extract_otp("Signal", "Your one-time passcode is 123-456"),
            Some("123456".into())
        );
        assert_eq!(
            extract_otp("GitHub 2FA", "Use 93827410 to authenticate."),
            Some("93827410".into())
        );
        assert_eq!(
            extract_otp("Bank OTP", "PIN: 7391 for login"),
            Some("7391".into())
        );
        assert_eq!(
            extract_otp("Security code", "994102"),
            Some("994102".into())
        );
    }

    #[test]
    fn extract_otp_rejects_missing_keyword_context() {
        assert_eq!(extract_otp("Alice", "Meet me at 482910 Elm St"), None);
        assert_eq!(extract_otp("Calendar", "Room 4829 booked"), None);
        assert_eq!(extract_otp("Delivery", "Package 992817 arrived"), None);
        assert_eq!(extract_otp("Store", "Use promo code 482910 at checkout"), None);
        assert_eq!(extract_otp("Address", "Your zip code is 94107"), None);
    }

    #[test]
    fn extract_otp_rejects_currency_dates_times_phones_orders_and_years() {
        // Currency
        assert_eq!(
            extract_otp("Bank Verification", "Verify your $1234 payment"),
            None
        );
        assert_eq!(
            extract_otp("Bank Verification", "Verify payment of 1234.56 USD"),
            None
        );
        assert_eq!(
            extract_otp("Bank Verification", "Verify €4829 charge"),
            None
        );

        // Order / ticket `#` numbers
        assert_eq!(
            extract_otp("Order verification", "Your order #482910 has shipped"),
            None
        );
        assert_eq!(
            extract_otp("Verification", "Ticket #987654 is confirmed"),
            None
        );

        // Dates & times
        assert_eq!(
            extract_otp("Verification", "Verify appointment on 2026-04-15 at 10:30"),
            None
        );
        assert_eq!(
            extract_otp("Verification", "Verify date 12/25/2026 and time 14:30"),
            None
        );

        // Phone numbers
        assert_eq!(
            extract_otp("Verification", "Call +1 555-123-4567 to verify"),
            None
        );
        assert_eq!(
            extract_otp("Verification", "Phone (555) 123-4567 needs verification"),
            None
        );

        // Standalone 4-digit years
        assert_eq!(
            extract_otp("Security verification", "Updated policy for 2026"),
            None
        );
        assert_eq!(
            extract_otp("Account verify", "Copyright 1999-2025"),
            None
        );

        // Year ignored, real OTP still extracted
        assert_eq!(
            extract_otp(
                "Account verification",
                "Copyright 2026. Your verification code is 619204."
            ),
            Some("619204".into())
        );

        // URL digits rejected
        assert_eq!(
            extract_otp(
                "Verification",
                "Verify at https://example.com/verify/482910"
            ),
            None
        );
    }
}
