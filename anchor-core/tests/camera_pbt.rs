//! Property tests for the shared webcam state (`CameraHandle`).

use anchor_core::CameraHandle;
use anchor_sdk::PeerId;
use proptest::prelude::*;

#[derive(Clone, Debug)]
enum Op {
    Request,
    /// The privileged helper finished creating `/dev/video42`, or was refused.
    Finish(bool),
    SelectPeer(Option<u8>),
    EndStream(u8, bool),
    DecodedFps(u32),
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        Just(Op::Request),
        any::<bool>().prop_map(Op::Finish),
        proptest::option::of(0u8..3).prop_map(Op::SelectPeer),
        (0u8..3, any::<bool>()).prop_map(|(p, failed)| Op::EndStream(p, failed)),
        (0u32..60).prop_map(Op::DecodedFps),
    ]
}

fn id(n: u8) -> PeerId {
    PeerId([n; 32])
}

proptest! {
    /// Changing the webcam output never changes which phone is streaming, a
    /// working `/dev` webcam is never lost, and a phone that is not selected
    /// cannot stop the one that is.
    #[test]
    fn output_changes_and_other_phones_never_disturb_the_stream(
        ops in prop::collection::vec(op(), 1..60),
    ) {
        let camera = CameraHandle::new();
        camera.set_pipewire_ready();
        let mut selected: Option<u8> = None;
        let mut has_v4l2 = false;

        for op in ops {
            let before = camera.state();
            match op {
                Op::Request => {
                    camera.request_loopback();
                    prop_assert_eq!(camera.state().creating_loopback, !has_v4l2);
                }
                // The output task only reports back on a request it was given.
                Op::Finish(_) if !before.creating_loopback => {}
                Op::Finish(ok) => {
                    has_v4l2 |= ok;
                    camera.finish_loopback(if ok {
                        Ok("/dev/video42".into())
                    } else {
                        Err("refused".into())
                    });
                    let after = camera.state();
                    prop_assert!(!after.creating_loopback);
                    prop_assert_eq!(after.loopback_error.is_some(), !ok);
                }
                Op::SelectPeer(peer) => {
                    selected = peer;
                    camera.set_source_peer(peer.map(id));
                }
                Op::EndStream(peer, failed) => {
                    camera.end_stream(id(peer), failed.then(|| "camera in use".into()));
                    if selected.is_some_and(|s| s != peer) {
                        prop_assert_eq!(camera.state(), before);
                    } else {
                        selected = None;
                    }
                }
                Op::DecodedFps(fps) => camera.set_decoded_fps(fps),
            }
            let state = camera.state();
            prop_assert_eq!(state.source_peer, selected.map(id));
            prop_assert_eq!(state.has_v4l2(), has_v4l2);
            prop_assert!(state.loopback_device.is_some());
        }
    }
}
