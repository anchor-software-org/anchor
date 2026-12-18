//! Real headless Sway multi-monitor E2E integration tests.
//!
//! Spawns an isolated headless `sway` compositor with 3 outputs:
//! - `HEADLESS-1` at `-1280,-200` `1280x720` (scale 1.0)
//! - `HEADLESS-2` at `0,0` `1920x1080` (scale 1.0)
//! - `HEADLESS-3` at `1920,100` `2560x1440` (scale 1.5 -> logical 1707x960)
//!
//! Spawns the real `anchor` desktop binary (`ANCHOR_HEADLESS=1`), connects real
//! `anchor/2` QUIC mTLS `TestPhonePeer`s, and verifies H.264 Annex-B SPS/IDR
//! streaming, hotplug isolation, virtual display lifecycle, targeted pointer
//! landing coordinates (+ stale/unknown rejection), and disconnect key/button
//! auto-release using `WaylandInputProbe`.

use std::time::Duration;

use anchor_e2e::{
    h264::{SpsInfo, parse_access_unit},
    phone_peer::{PhoneIdentity, TestPhonePeer},
    sway_harness::HeadlessSway,
    wayland_probe::{ProbeEvent, WaylandInputProbe},
};
use anchor_sdk::v2::capabilities::{input::PointerButton, screen::ScreenState};

async fn recv_sps_idr_with_dims(
    peer: &mut TestPhonePeer,
    expected_w: u32,
    expected_h: u32,
    timeout: Duration,
) -> SpsInfo {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut last_sps = None;
    while let Some(rem) = deadline.checked_duration_since(tokio::time::Instant::now()) {
        if let Ok(au) = peer.recv_h264_frame(rem).await {
            let parsed = parse_access_unit(&au);
            if parsed.has_sps && parsed.has_pps && parsed.has_idr
                && let Some(sps) = parsed.sps
            {
                if sps.width == expected_w && sps.height == expected_h {
                    return sps;
                }
                last_sps = Some(sps);
            }
        }
    }
    panic!(
        "timed out waiting for H.264 SPS+PPS+IDR {expected_w}x{expected_h} (last seen: {last_sps:?})"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_multimonitor_h264_streaming() {
    let sway = HeadlessSway::start();
    // Map probe surfaces so every headless output renders real non-empty pixels.
    let _probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);

    let id1 = PhoneIdentity::generate(0x11, "Phone 1");
    let id2 = PhoneIdentity::generate(0x12, "Phone 2");
    let id3 = PhoneIdentity::generate(0x13, "Phone 3");

    let anchor = sway.spawn_anchor(&[
        id1.to_trusted_peer(),
        id2.to_trusted_peer(),
        id3.to_trusted_peer(),
    ]);
    assert!(anchor.ready.outputs.contains(&"HEADLESS-1".to_string()));
    assert!(anchor.ready.outputs.contains(&"HEADLESS-2".to_string()));
    assert!(anchor.ready.outputs.contains(&"HEADLESS-3".to_string()));

    let mut p1 = TestPhonePeer::connect(id1, &anchor.ready).await;
    let mut p2 = TestPhonePeer::connect(id2, &anchor.ready).await;
    let mut p3 = TestPhonePeer::connect(id3, &anchor.ready).await;

    // Start 3 concurrent streams targeting 3 distinct monitors with distinct resolutions.
    p1.send_screen_start("HEADLESS-1").await;
    p2.send_screen_start("HEADLESS-2").await;
    p3.send_screen_start("HEADLESS-3").await;

    let (sps1, sps2, sps3) = tokio::join!(
        recv_sps_idr_with_dims(&mut p1, 1280, 720, Duration::from_secs(10)),
        recv_sps_idr_with_dims(&mut p2, 1920, 1080, Duration::from_secs(10)),
        recv_sps_idr_with_dims(&mut p3, 2560, 1440, Duration::from_secs(10)),
    );

    assert_eq!((sps1.width, sps1.height), (1280, 720));
    assert_eq!((sps2.width, sps2.height), (1920, 1080));
    assert_eq!((sps3.width, sps3.height), (2560, 1440));

    p1.disconnect().await;
    p2.disconnect().await;
    p3.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hotplug_unplug_stops_affected_peer_and_isolates_unaffected_peer() {
    let sway = HeadlessSway::start();
    let _probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);

    let id_a = PhoneIdentity::generate(0x21, "Phone A");
    let id_b = PhoneIdentity::generate(0x22, "Phone B");
    let anchor = sway.spawn_anchor(&[id_a.to_trusted_peer(), id_b.to_trusted_peer()]);

    let mut phone_a = TestPhonePeer::connect(id_a, &anchor.ready).await;
    let mut phone_b = TestPhonePeer::connect(id_b, &anchor.ready).await;

    phone_a.send_screen_start("HEADLESS-1").await;
    phone_b.send_screen_start("HEADLESS-3").await;

    // Verify both peers are actively receiving valid H.264 frames.
    recv_sps_idr_with_dims(&mut phone_a, 1280, 720, Duration::from_secs(10)).await;
    recv_sps_idr_with_dims(&mut phone_b, 2560, 1440, Duration::from_secs(10)).await;

    // Unplug HEADLESS-3 live in Sway!
    sway.unplug_output("HEADLESS-3").expect("unplug HEADLESS-3");

    // Phone B must receive ScreenStatus(Stopped) and updated ScreenOutputList without HEADLESS-3.
    phone_b
        .wait_screen_status(ScreenState::Stopped, Duration::from_secs(5))
        .await
        .expect("Phone B must receive ScreenStatus(Stopped) on unplug");
    let list_b = phone_b
        .wait_output_list(Duration::from_secs(5), |outs| {
            !outs.iter().any(|o| o.display_name == "HEADLESS-3")
        })
        .await
        .expect("Phone B must receive updated output list without HEADLESS-3");
    assert_eq!(list_b.len(), 2);

    // Phone A must ALSO receive the broadcast output list without HEADLESS-3,
    // AND continue receiving valid H.264 frames from HEADLESS-1 uninterrupted.
    let list_a = phone_a
        .wait_output_list(Duration::from_secs(5), |outs| {
            !outs.iter().any(|o| o.display_name == "HEADLESS-3")
        })
        .await
        .expect("Phone A must receive broadcast output list");
    assert_eq!(list_a.len(), 2);

    // Phone A still gets frames on HEADLESS-1.
    let frame = phone_a
        .recv_h264_frame(Duration::from_secs(5))
        .await
        .expect("Phone A must continue streaming HEADLESS-1 after HEADLESS-3 unplug");
    assert!(!parse_access_unit(&frame).nal_types.is_empty());

    phone_a.disconnect().await;
    phone_b.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn virtual_display_lifecycle_hotplug_stream_and_unplug() {
    let sway = HeadlessSway::start();
    let _probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);

    let id = PhoneIdentity::generate(0x31, "Phone Virtual");
    let anchor = sway.spawn_anchor(&[id.to_trusted_peer()]);
    let mut phone = TestPhonePeer::connect(id, &anchor.ready).await;

    // Create a 4th virtual output (HEADLESS-4) dynamically at 1600x900.
    sway.swaymsg(&["create_output"]).expect("create HEADLESS-4");
    sway.swaymsg(&[
        "output",
        "HEADLESS-4",
        "resolution",
        "1600x900@60Hz",
        "pos",
        "4480",
        "0",
        "scale",
        "1",
    ])
    .expect("configure HEADLESS-4");

    // output_watcher -> DisplayHandle::set_outputs -> broadcast ScreenOutputList with HEADLESS-4.
    let list = phone
        .wait_output_list(Duration::from_secs(5), |outs| {
            outs.iter()
                .any(|o| o.display_name == "HEADLESS-4" && o.width == 1600 && o.height == 900)
        })
        .await
        .expect("Phone must observe newly created HEADLESS-4 (1600x900)");
    assert_eq!(list.len(), 4);

    // Stream the new virtual output and verify H.264 SPS dimensions = 1600x900.
    phone.send_screen_start("HEADLESS-4").await;
    let sps = recv_sps_idr_with_dims(&mut phone, 1600, 900, Duration::from_secs(10)).await;
    assert_eq!((sps.width, sps.height), (1600, 900));

    // Unplug HEADLESS-4 -> Phone receives Stopped + updated output list (3 outputs).
    sway.unplug_output("HEADLESS-4").expect("unplug HEADLESS-4");
    phone
        .wait_screen_status(ScreenState::Stopped, Duration::from_secs(5))
        .await
        .expect("Phone must receive Stopped after HEADLESS-4 unplug");
    let after = phone
        .wait_output_list(Duration::from_secs(5), |outs| {
            !outs.iter().any(|o| o.display_name == "HEADLESS-4")
        })
        .await
        .expect("Phone must observe HEADLESS-4 removal");
    assert_eq!(after.len(), 3);

    phone.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn targeted_pointer_landing_and_stale_unknown_rejection() {
    let sway = HeadlessSway::start();
    let mut probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);

    let id_a = PhoneIdentity::generate(0x41, "Phone A");
    let id_b = PhoneIdentity::generate(0x42, "Phone B");
    let anchor = sway.spawn_anchor(&[id_a.to_trusted_peer(), id_b.to_trusted_peer()]);

    let mut phone_a = TestPhonePeer::connect(id_a, &anchor.ready).await;
    let mut phone_b = TestPhonePeer::connect(id_b, &anchor.ready).await;

    // Phone A streams HEADLESS-1 (-1280,-200, 1280x720, scale 1.0)
    // Phone B streams HEADLESS-3 (1920,100, 2560x1440, scale 1.5 -> logical 1707x960)
    phone_a.send_screen_start("HEADLESS-1").await;
    phone_b.send_screen_start("HEADLESS-3").await;
    recv_sps_idr_with_dims(&mut phone_a, 1280, 720, Duration::from_secs(10)).await;
    recv_sps_idr_with_dims(&mut phone_b, 2560, 1440, Duration::from_secs(10)).await;

    probe.drain();

    // 1. Phone A sends targeted PointerAbsolute(0.5, 0.5) on HEADLESS-1 -> lands near (640, 360)
    phone_a
        .send_pointer_absolute(0.5, 0.5, Some("HEADLESS-1"))
        .await;
    let (x1, y1) = probe
        .wait_for(Duration::from_secs(3), |ev| match ev {
            ProbeEvent::PointerEnter { output, x, y }
            | ProbeEvent::PointerMotion { output, x, y }
                if output == "HEADLESS-1" =>
            {
                Some((x, y))
            }
            _ => None,
        })
        .await
        .expect("pointer must land on HEADLESS-1");
    assert!(
        (x1 - 640.0).abs() <= 4.0 && (y1 - 360.0).abs() <= 4.0,
        "HEADLESS-1 landing ({x1:.1}, {y1:.1}) expected near (640, 360)"
    );

    // 2. Phone B sends targeted PointerAbsolute(0.25, 0.75) on HEADLESS-3 (scale 1.5 -> logical ~1707x960)
    // Expected logical coords: (1707 * 0.25 = 426.75, 960 * 0.75 = 720.0)
    probe.drain();
    phone_b
        .send_pointer_absolute(0.25, 0.75, Some("HEADLESS-3"))
        .await;
    let (x3, y3) = probe
        .wait_for(Duration::from_secs(3), |ev| match ev {
            ProbeEvent::PointerEnter { output, x, y }
            | ProbeEvent::PointerMotion { output, x, y }
                if output == "HEADLESS-3" =>
            {
                Some((x, y))
            }
            _ => None,
        })
        .await
        .expect("pointer must land on HEADLESS-3");
    assert!(
        (x3 - 426.75).abs() <= 6.0 && (y3 - 720.0).abs() <= 6.0,
        "HEADLESS-3 landing ({x3:.1}, {y3:.1}) expected near (426.8, 720.0)"
    );

    // 3. Stale / cross-peer / unknown targets from Phone A must be REJECTED (zero pointer events!)
    tokio::time::sleep(Duration::from_millis(50)).await;
    probe.drain();
    phone_a
        .send_pointer_absolute(0.1, 0.1, Some("HEADLESS-3"))
        .await;
    phone_a
        .send_pointer_absolute(0.1, 0.1, Some("NONEXISTENT-99"))
        .await;
    let unexpected = probe
        .wait_for(Duration::from_millis(350), |ev| match ev {
            ProbeEvent::PointerEnter { .. } | ProbeEvent::PointerMotion { .. } => Some(ev),
            _ => None,
        })
        .await;
    assert!(
        unexpected.is_none(),
        "stale/cross-peer/unknown target must be rejected, but got {unexpected:?}"
    );

    phone_a.disconnect().await;
    phone_b.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disconnect_auto_releases_held_keys_and_buttons() {
    let sway = HeadlessSway::start();
    let mut probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);

    let id = PhoneIdentity::generate(0x51, "Phone Input");
    let anchor = sway.spawn_anchor(&[id.to_trusted_peer()]);
    let mut phone = TestPhonePeer::connect(id, &anchor.ready).await;

    // Stream HEADLESS-2 and position pointer on HEADLESS-2 so button presses hit our probe.
    phone.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut phone, 1920, 1080, Duration::from_secs(10)).await;

    phone
        .send_pointer_absolute(0.5, 0.5, Some("HEADLESS-2"))
        .await;
    probe
        .wait_for(Duration::from_secs(3), |ev| match ev {
            ProbeEvent::PointerEnter { output, .. } | ProbeEvent::PointerMotion { output, .. }
                if output == "HEADLESS-2" =>
            {
                Some(())
            }
            _ => None,
        })
        .await
        .expect("pointer entered HEADLESS-2");

    // Hold HID key 0x04 (KEY_A -> evdev 30) and Left pointer button (BTN_LEFT -> 0x110).
    phone.send_key_hid(0x04, true).await;
    phone.send_pointer_button(PointerButton::Left, true).await;

    let mut saw_key_down = false;
    let mut saw_btn_down = false;
    probe
        .wait_for(Duration::from_secs(3), |ev| {
            match ev {
                ProbeEvent::Key {
                    key: 30,
                    pressed: true,
                } => saw_key_down = true,
                ProbeEvent::PointerButton {
                    button: 0x110,
                    pressed: true,
                    ..
                } => saw_btn_down = true,
                _ => {}
            }
            (saw_key_down && saw_btn_down).then_some(())
        })
        .await
        .expect("WaylandInputProbe must observe key-down (30) and BTN_LEFT-down (0x110)");

    // Disconnect abruptly WITHOUT sending key-up or button-up!
    phone.disconnect().await;

    // Desktop must synthesize BOTH key-up (30) and BTN_LEFT-up (0x110) into Wayland!
    let mut saw_key_up = false;
    let mut saw_btn_up = false;
    probe
        .wait_for(Duration::from_secs(4), |ev| {
            match ev {
                ProbeEvent::Key {
                    key: 30,
                    pressed: false,
                } => saw_key_up = true,
                ProbeEvent::PointerButton {
                    button: 0x110,
                    pressed: false,
                    ..
                } => saw_btn_up = true,
                _ => {}
            }
            (saw_key_up && saw_btn_up).then_some(())
        })
        .await
        .expect("disconnect must auto-release held KEY_A (30) and BTN_LEFT (0x110)");
}
