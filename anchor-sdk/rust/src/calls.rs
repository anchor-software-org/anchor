//! Wire helpers for the `org.anchor.calls@1` capability.

use crate::v2::{self, CapabilityAdvertisement, EndpointAdvertisement};
use prost::Message;

pub const ENDPOINT_ID: &str = "io.anchor.desktop";
pub const CAPABILITY_NAME: &str = "org.anchor.calls";
pub const CAPABILITY_MAJOR: u32 = 1;
pub const STATE_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.calls.CallState";
pub const COMMAND_TYPE_URL: &str = "type.googleapis.com/anchor.v2.capabilities.calls.CallCommand";
pub const BT_PAIR_OFFER_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.calls.BluetoothPairOffer";
pub const BT_PAIR_STATUS_TYPE_URL: &str =
    "type.googleapis.com/anchor.v2.capabilities.calls.BluetoothPairStatus";

pub fn advertisement() -> CapabilityAdvertisement {
    CapabilityAdvertisement {
        name: CAPABILITY_NAME.into(),
        major: CAPABILITY_MAJOR,
        record_type_urls: vec![
            STATE_TYPE_URL.into(),
            COMMAND_TYPE_URL.into(),
            BT_PAIR_OFFER_TYPE_URL.into(),
            BT_PAIR_STATUS_TYPE_URL.into(),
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

pub type CallState = v2::capabilities::calls::CallState;
pub type CallStatePhase = v2::capabilities::calls::CallStatePhase;
pub type CallCommand = v2::capabilities::calls::CallCommand;
pub type CallCommandAction = v2::capabilities::calls::CallCommandAction;
pub type BluetoothPairOffer = v2::capabilities::calls::BluetoothPairOffer;
pub type BluetoothPairStatus = v2::capabilities::calls::BluetoothPairStatus;

pub fn encode_state(state: CallState) -> Vec<u8> {
    state.encode_to_vec()
}

pub fn decode_state(bytes: &[u8]) -> Result<CallState, prost::DecodeError> {
    CallState::decode(bytes)
}

pub fn encode_command(command: CallCommand) -> Vec<u8> {
    command.encode_to_vec()
}

pub fn decode_command(bytes: &[u8]) -> Result<CallCommand, prost::DecodeError> {
    CallCommand::decode(bytes)
}

pub fn encode_bt_pair_offer(offer: BluetoothPairOffer) -> Vec<u8> {
    offer.encode_to_vec()
}

pub fn decode_bt_pair_offer(bytes: &[u8]) -> Result<BluetoothPairOffer, prost::DecodeError> {
    BluetoothPairOffer::decode(bytes)
}

pub fn encode_bt_pair_status(status: BluetoothPairStatus) -> Vec<u8> {
    status.encode_to_vec()
}

pub fn decode_bt_pair_status(bytes: &[u8]) -> Result<BluetoothPairStatus, prost::DecodeError> {
    BluetoothPairStatus::decode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_state_and_command_round_trip() {
        let state = CallState {
            call_id: "call-1".into(),
            caller_name: "Alex Rivera".into(),
            caller_number: "+1 555-0142".into(),
            phase: CallStatePhase::Ringing as i32,
            muted: false,
            audio_on_pc: false,
            started_at_unix_ms: 1_700_000_000_000,
            can_answer: true,
            can_hangup: true,
        };
        assert_eq!(decode_state(&encode_state(state.clone())).unwrap(), state);

        let cmd = CallCommand {
            call_id: "call-1".into(),
            action: CallCommandAction::Answer as i32,
            muted: false,
            audio_on_pc: true,
            phone_number: String::new(),
        };
        assert_eq!(decode_command(&encode_command(cmd.clone())).unwrap(), cmd);

        let dial_cmd = CallCommand {
            call_id: String::new(),
            action: CallCommandAction::Dial as i32,
            muted: false,
            audio_on_pc: true,
            phone_number: "+1 555-0199".into(),
        };
        assert_eq!(
            decode_command(&encode_command(dial_cmd.clone())).unwrap(),
            dial_cmd
        );

        let urls = advertisement().record_type_urls;
        assert!(urls.contains(&STATE_TYPE_URL.into()));
        assert!(urls.contains(&COMMAND_TYPE_URL.into()));
    }
}
