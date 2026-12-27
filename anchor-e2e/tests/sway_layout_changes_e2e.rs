//! Monitor layout changes while phones are connected: resolution, scale,
//! position, rotation, disable/enable, and one phone switching monitors.
//!
//! Uses the same isolated three-output headless Sway layout as
//! `sway_multimonitor_e2e.rs`.

use std::time::Duration;

use anchor_e2e::{
    h264::parse_access_unit,
    phone_peer::{PhoneIdentity, TestPhonePeer, recv_sps_idr_with_dims},
    sway_harness::HeadlessSway,
    wayland_probe::{ProbeEvent, WaylandInputProbe},
};
use anchor_sdk::v2::capabilities::screen::ScreenState;

const FRAME: Duration = Duration::from_secs(10);
const EVENT: Duration = Duration::from_secs(5);

/// Touch `output` at normalized (`x`, `y`) until the pointer lands at the
/// expected surface-local position. Layout changes reach the compositor, probe
/// and Anchor independently, so resend until they agree or time runs out.
async fn assert_touch_lands(
    phone: &TestPhonePeer,
    probe: &mut WaylandInputProbe,
    output: &str,
    (x, y): (f64, f64),
    (want_x, want_y): (f64, f64),
) {
    let deadline = tokio::time::Instant::now() + EVENT;
    let mut last = None;
    while tokio::time::Instant::now() < deadline {
        probe.drain();
        phone.send_pointer_absolute(x, y, Some(output)).await;
        while let Some(ev) = probe.next_event(Duration::from_millis(150)).await {
            if let ProbeEvent::PointerEnter { output, x, y }
            | ProbeEvent::PointerMotion { output, x, y } = ev
            {
                last = Some((output, x, y));
            }
        }
        if let Some((got, got_x, got_y)) = &last
            && got == output
            && (got_x - want_x).abs() <= 6.0
            && (got_y - want_y).abs() <= 6.0
        {
            return;
        }
        // Move away so an unchanged position still produces a fresh event.
        phone.send_pointer_absolute(0.9, 0.1, Some(output)).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("touch on {output} expected near ({want_x}, {want_y}), last landed at {last:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resolution_change_mid_stream_restarts_at_new_size() {
    let sway = HeadlessSway::start();
    let _probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);
    let id_a = PhoneIdentity::generate(0x61, "Phone A");
    let id_b = PhoneIdentity::generate(0x62, "Phone B");
    let anchor = sway.spawn_anchor(&[id_a.to_trusted_peer(), id_b.to_trusted_peer()]);
    let mut a = TestPhonePeer::connect(id_a, &anchor.ready).await;
    let mut b = TestPhonePeer::connect(id_b, &anchor.ready).await;
    a.send_screen_start("HEADLESS-1").await;
    b.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut a, 1280, 720, FRAME).await;
    recv_sps_idr_with_dims(&mut b, 1920, 1080, FRAME).await;

    sway.swaymsg(&["output", "HEADLESS-1", "resolution", "1600x900@60Hz"])
        .expect("resize HEADLESS-1");

    recv_sps_idr_with_dims(&mut a, 1600, 900, FRAME).await;
    a.wait_output_list(EVENT, |outs| {
        outs.iter()
            .any(|o| o.display_name == "HEADLESS-1" && o.width == 1600 && o.height == 900)
    })
    .await
    .expect("output list must report the new resolution");
    let frame = b
        .recv_h264_frame(EVENT)
        .await
        .expect("the other phone must keep streaming");
    assert!(!parse_access_unit(&frame).nal_types.is_empty());

    a.disconnect().await;
    b.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scale_change_mid_stream_keeps_touch_aligned() {
    let sway = HeadlessSway::start();
    let mut probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);
    let id = PhoneIdentity::generate(0x63, "Phone");
    let anchor = sway.spawn_anchor(&[id.to_trusted_peer()]);
    let mut phone = TestPhonePeer::connect(id, &anchor.ready).await;
    phone.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut phone, 1920, 1080, FRAME).await;
    assert_touch_lands(&phone, &mut probe, "HEADLESS-2", (0.25, 0.75), (480.0, 810.0)).await;

    sway.swaymsg(&["output", "HEADLESS-2", "scale", "2"])
        .expect("scale HEADLESS-2");
    assert_touch_lands(&phone, &mut probe, "HEADLESS-2", (0.25, 0.75), (240.0, 405.0)).await;

    phone.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn moving_a_monitor_keeps_touch_aligned() {
    let sway = HeadlessSway::start();
    let mut probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);
    let id = PhoneIdentity::generate(0x64, "Phone");
    let anchor = sway.spawn_anchor(&[id.to_trusted_peer()]);
    let mut phone = TestPhonePeer::connect(id, &anchor.ready).await;
    phone.send_screen_start("HEADLESS-1").await;
    recv_sps_idr_with_dims(&mut phone, 1280, 720, FRAME).await;
    assert_touch_lands(&phone, &mut probe, "HEADLESS-1", (0.25, 0.75), (320.0, 540.0)).await;

    // From the far left (negative coordinates) to the far right.
    sway.swaymsg(&["output", "HEADLESS-1", "pos", "3700", "300"])
        .expect("move HEADLESS-1");
    assert_touch_lands(&phone, &mut probe, "HEADLESS-1", (0.25, 0.75), (320.0, 540.0)).await;

    phone.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_phone_switches_monitors() {
    let sway = HeadlessSway::start();
    let mut probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);
    let id = PhoneIdentity::generate(0x65, "Phone");
    let anchor = sway.spawn_anchor(&[id.to_trusted_peer()]);
    let mut phone = TestPhonePeer::connect(id, &anchor.ready).await;
    phone.send_screen_start("HEADLESS-1").await;
    recv_sps_idr_with_dims(&mut phone, 1280, 720, FRAME).await;

    for (output, w, h, land) in [
        ("HEADLESS-3", 2560, 1440, (426.75, 720.0)),
        ("HEADLESS-2", 1920, 1080, (480.0, 810.0)),
        ("HEADLESS-1", 1280, 720, (320.0, 540.0)),
    ] {
        phone.send_select_output(output).await;
        recv_sps_idr_with_dims(&mut phone, w, h, FRAME).await;
        assert_touch_lands(&phone, &mut probe, output, (0.25, 0.75), land).await;
    }

    // The monitor it left must no longer accept its touches.
    probe.drain();
    phone.send_pointer_absolute(0.5, 0.5, Some("HEADLESS-3")).await;
    let stray = probe
        .wait_for(Duration::from_millis(350), |ev| {
            matches!(ev, ProbeEvent::PointerEnter { .. } | ProbeEvent::PointerMotion { .. })
                .then_some(ev)
        })
        .await;
    assert!(stray.is_none(), "touch on a deselected monitor landed: {stray:?}");

    phone.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn monitor_disabled_then_enabled_can_stream_again() {
    let sway = HeadlessSway::start();
    let _probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);
    let id = PhoneIdentity::generate(0x66, "Phone");
    let anchor = sway.spawn_anchor(&[id.to_trusted_peer()]);
    let mut phone = TestPhonePeer::connect(id, &anchor.ready).await;

    // Same connector name each time, like replugging a cable.
    for round in 0..3 {
        phone.send_screen_start("HEADLESS-3").await;
        recv_sps_idr_with_dims(&mut phone, 2560, 1440, FRAME).await;

        sway.swaymsg(&["output", "HEADLESS-3", "disable"])
            .expect("disable HEADLESS-3");
        recv_sps_idr_with_dims(&mut phone, 1280, 720, FRAME).await;

        sway.swaymsg(&["output", "HEADLESS-3", "enable"])
            .expect("enable HEADLESS-3");
        phone
            .wait_output_list(EVENT, |outs| {
                outs.iter()
                    .any(|o| o.display_name == "HEADLESS-3" && o.width == 2560)
            })
            .await
            .unwrap_or_else(|e| panic!("round {round}: {e}"));
    }

    phone.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "known bug: rotated monitors stream sideways (output transform is ignored)"]
async fn rotated_monitor_streams_upright_with_aligned_touch() {
    let sway = HeadlessSway::start();
    let mut probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);
    sway.swaymsg(&["output", "HEADLESS-2", "transform", "90"])
        .expect("rotate HEADLESS-2");
    let id = PhoneIdentity::generate(0x67, "Phone");
    let anchor = sway.spawn_anchor(&[id.to_trusted_peer()]);
    let mut phone = TestPhonePeer::connect(id, &anchor.ready).await;
    phone.send_screen_start("HEADLESS-2").await;

    // The phone is never told about rotation, so the video itself must be portrait.
    recv_sps_idr_with_dims(&mut phone, 1080, 1920, FRAME).await;
    assert_touch_lands(&phone, &mut probe, "HEADLESS-2", (0.25, 0.75), (270.0, 1440.0)).await;

    phone.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn picked_monitor_survives_another_being_unplugged() {
    let sway = HeadlessSway::start();
    let _probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);
    let id = PhoneIdentity::generate(0x67, "Phone");
    let anchor = sway.spawn_anchor(&[id.to_trusted_peer()]);
    let mut phone = TestPhonePeer::connect(id, &anchor.ready).await;

    let name_at = |list: &[anchor_sdk::screen::ScreenOutput], id: &str| {
        list.iter().find(|o| o.output_id == id).map(|o| o.display_name.clone())
    };
    // The first list arrives while connecting; an unknown pick makes the desktop resend it.
    phone.send_select_output("NOT-A-MONITOR").await;
    let list = phone.wait_output_list(FRAME, |l| l.len() == 3).await.unwrap();
    let position = list.iter().find(|o| o.display_name == "HEADLESS-3").unwrap().output_id.clone();

    // By position, the way an iPad starts.
    phone.send_screen_start(&position).await;
    recv_sps_idr_with_dims(&mut phone, 2560, 1440, FRAME).await;

    sway.swaymsg(&["output", "HEADLESS-1", "disable"]).expect("disable HEADLESS-1");
    let list = phone.wait_output_list(FRAME, |l| l.len() == 2).await.unwrap();
    let st = phone.wait_screen_status(ScreenState::Streaming, FRAME).await.unwrap();
    assert_eq!(name_at(&list, &st.output_id).as_deref(), Some("HEADLESS-3"));

    // Tapping the monitor that just vanished must not interrupt the stream.
    phone.send_select_output("HEADLESS-1").await;
    let st = phone.wait_screen_status(ScreenState::Streaming, FRAME).await.unwrap();
    assert_eq!(name_at(&list, &st.output_id).as_deref(), Some("HEADLESS-3"));
    phone.send_request_keyframe().await;
    recv_sps_idr_with_dims(&mut phone, 2560, 1440, FRAME).await;

    // Stop, then start again by name, the way Android does.
    phone.send_screen_stop().await;
    phone.wait_screen_status(ScreenState::Stopped, FRAME).await.unwrap();
    phone.send_screen_start("HEADLESS-3").await;
    recv_sps_idr_with_dims(&mut phone, 2560, 1440, FRAME).await;

    phone.disconnect().await;
}

/// A phone that watched for a while must see the next stream at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restarted_stream_shows_immediately() {
    let sway = HeadlessSway::start();
    let _probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);
    let id = PhoneIdentity::generate(0x68, "Phone");
    let anchor = sway.spawn_anchor(&[id.to_trusted_peer()]);
    let mut phone = TestPhonePeer::connect(id, &anchor.ready).await;

    phone.send_screen_start("HEADLESS-1").await;
    for _ in 0..180 {
        phone.recv_h264_frame(FRAME).await.unwrap();
    }
    phone.send_screen_stop().await;
    phone.wait_screen_status(ScreenState::Stopped, FRAME).await.unwrap();
    phone.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut phone, 1920, 1080, Duration::from_millis(1500)).await;

    phone.disconnect().await;
}
