//! Wire helpers for the `org.anchor.notifications@1` capability.

use prost::Message;

use crate::v2::{self, CapabilityAdvertisement, EndpointAdvertisement};

pub const ENDPOINT_ID: &str = "io.anchor.desktop";
pub const CAPABILITY_NAME: &str = "org.anchor.notifications";
pub const CAPABILITY_MAJOR: u32 = 1;
pub const POSTED_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.notifications.NotificationPosted";
pub const DISMISSED_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.notifications.NotificationDismissed";
pub const INVOKE_ACTION_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.notifications.NotificationInvokeAction";
pub const REPLY_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.notifications.NotificationReply";
pub const ACTION_RESULT_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.notifications.NotificationActionResult";

pub fn advertisement() -> CapabilityAdvertisement {
    CapabilityAdvertisement {
        name: CAPABILITY_NAME.into(),
        major: CAPABILITY_MAJOR,
        record_type_urls: vec![
            POSTED_TYPE_URL.into(),
            DISMISSED_TYPE_URL.into(),
            INVOKE_ACTION_TYPE_URL.into(),
            REPLY_TYPE_URL.into(),
            ACTION_RESULT_TYPE_URL.into(),
        ],
        supports_datagrams: false,
    }
}

pub fn endpoint_advertisement() -> EndpointAdvertisement {
    EndpointAdvertisement {
        endpoint_id: ENDPOINT_ID.into(),
        capabilities: vec![advertisement()],
    }
}

pub type NotificationPosted = v2::capabilities::notifications::NotificationPosted;
pub type NotificationAction = v2::capabilities::notifications::NotificationAction;
pub type NotificationDismissed = v2::capabilities::notifications::NotificationDismissed;
pub type NotificationInvokeAction = v2::capabilities::notifications::NotificationInvokeAction;
pub type NotificationReply = v2::capabilities::notifications::NotificationReply;
pub type NotificationActionResult = v2::capabilities::notifications::NotificationActionResult;

pub fn encode_posted(message: NotificationPosted) -> Vec<u8> {
    message.encode_to_vec()
}
pub fn decode_posted(bytes: &[u8]) -> Result<NotificationPosted, prost::DecodeError> {
    NotificationPosted::decode(bytes)
}
pub fn encode_dismissed(message: NotificationDismissed) -> Vec<u8> {
    message.encode_to_vec()
}
pub fn decode_dismissed(bytes: &[u8]) -> Result<NotificationDismissed, prost::DecodeError> {
    NotificationDismissed::decode(bytes)
}
pub fn encode_invoke_action(message: NotificationInvokeAction) -> Vec<u8> {
    message.encode_to_vec()
}
pub fn decode_invoke_action(bytes: &[u8]) -> Result<NotificationInvokeAction, prost::DecodeError> {
    NotificationInvokeAction::decode(bytes)
}
pub fn encode_reply(message: NotificationReply) -> Vec<u8> {
    message.encode_to_vec()
}
pub fn decode_reply(bytes: &[u8]) -> Result<NotificationReply, prost::DecodeError> {
    NotificationReply::decode(bytes)
}
pub fn encode_action_result(message: NotificationActionResult) -> Vec<u8> {
    message.encode_to_vec()
}
pub fn decode_action_result(bytes: &[u8]) -> Result<NotificationActionResult, prost::DecodeError> {
    NotificationActionResult::decode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posted_round_trip_and_advertisement_are_canonical() {
        let message = NotificationPosted {
            notification_id: "n-1".into(),
            application_id: "org.example.app".into(),
            application_name: "Example".into(),
            title: "Hello".into(),
            body: "Your verification code is 482910".into(),
            posted_at_unix_ms: 42,
            actions: vec![
                NotificationAction {
                    action_id: "act-0".into(),
                    label: "Reply".into(),
                    supports_reply: true,
                    reply_placeholder: "Message…".into(),
                },
                NotificationAction {
                    action_id: "act-1".into(),
                    label: "Mark read".into(),
                    supports_reply: false,
                    reply_placeholder: String::new(),
                },
            ],
            app_icon_png: vec![1, 2, 3],
            otp_code: "482910".into(),
            dismissible: true,
        };
        let decoded = decode_posted(&encode_posted(message.clone())).unwrap();
        assert_eq!(decoded, message);
        let urls = advertisement().record_type_urls;
        assert!(urls.contains(&POSTED_TYPE_URL.into()));
        assert!(urls.contains(&DISMISSED_TYPE_URL.into()));
        assert!(urls.contains(&INVOKE_ACTION_TYPE_URL.into()));
        assert!(urls.contains(&REPLY_TYPE_URL.into()));
        assert!(urls.contains(&ACTION_RESULT_TYPE_URL.into()));
    }

    #[test]
    fn reply_action_result_dismissed_and_invoke_round_trip() {
        let reply = NotificationReply {
            notification_id: "sbn:key:1".into(),
            action_id: "act-0".into(),
            reply_text: "On my way!".into(),
        };
        assert_eq!(decode_reply(&encode_reply(reply.clone())).unwrap(), reply);

        let result = NotificationActionResult {
            notification_id: "sbn:key:1".into(),
            action_id: "act-0".into(),
            ok: false,
            error: "expired".into(),
        };
        assert_eq!(
            decode_action_result(&encode_action_result(result.clone())).unwrap(),
            result
        );

        let dismissed = NotificationDismissed {
            notification_id: "sbn:key:1".into(),
        };
        assert_eq!(
            decode_dismissed(&encode_dismissed(dismissed.clone())).unwrap(),
            dismissed
        );

        let invoke = NotificationInvokeAction {
            notification_id: "sbn:key:1".into(),
            action_id: "act-1".into(),
        };
        assert_eq!(
            decode_invoke_action(&encode_invoke_action(invoke.clone())).unwrap(),
            invoke
        );
    }

    #[test]
    fn backward_compat_decode_legacy_posted_payload() {
        // Legacy protobuf bytes containing only fields 1 (notification_id="old-1"),
        // 4 (title="Hi"), and 7 (NotificationAction with only fields 1 & 2).
        #[derive(Clone, PartialEq, prost::Message)]
        struct LegacyAction {
            #[prost(string, tag = "1")]
            action_id: String,
            #[prost(string, tag = "2")]
            label: String,
        }
        #[derive(Clone, PartialEq, prost::Message)]
        struct LegacyPosted {
            #[prost(string, tag = "1")]
            notification_id: String,
            #[prost(string, tag = "4")]
            title: String,
            #[prost(message, repeated, tag = "7")]
            actions: Vec<LegacyAction>,
        }

        let legacy_bytes = LegacyPosted {
            notification_id: "old-1".into(),
            title: "Hi".into(),
            actions: vec![LegacyAction {
                action_id: "a1".into(),
                label: "Archive".into(),
            }],
        }
        .encode_to_vec();

        let decoded = decode_posted(&legacy_bytes).expect("legacy posted should decode");
        assert_eq!(decoded.notification_id, "old-1");
        assert_eq!(decoded.title, "Hi");
        assert_eq!(decoded.otp_code, "");
        assert!(!decoded.dismissible);
        assert_eq!(decoded.actions.len(), 1);
        assert_eq!(decoded.actions[0].action_id, "a1");
        assert_eq!(decoded.actions[0].label, "Archive");
        assert!(!decoded.actions[0].supports_reply);
        assert_eq!(decoded.actions[0].reply_placeholder, "");
    }
}
