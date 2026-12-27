//! Hostile multi-monitor situations: index shifts, layout storms, two people
//! touching at once, unplugging mid-drag, odd resolutions.

use std::time::Duration;

use anchor_e2e::{
    phone_peer::{PhoneIdentity, TestPhonePeer, recv_sps_idr_with_dims},
    sway_harness::{AnchorProcess, HeadlessSway},
    wayland_probe::{ProbeEvent, WaylandInputProbe},
};
use anchor_sdk::v2::capabilities::{input::PointerButton, screen::ScreenState};

const FRAME: Duration = Duration::from_secs(6);
const EVENT: Duration = Duration::from_secs(4);
const LEFT: u32 = 0x110;

async fn setup<const N: usize>(
    ids: [u8; N],
) -> (HeadlessSway, WaylandInputProbe, AnchorProcess, [TestPhonePeer; N]) {
    let sway = HeadlessSway::start();
    let probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);
    let ids = ids.map(|b| PhoneIdentity::generate(b, "Phone"));
    let trusted: Vec<_> = ids.iter().map(PhoneIdentity::to_trusted_peer).collect();
    let anchor = sway.spawn_anchor(&trusted);
    let mut phones = Vec::new();
    for id in ids {
        phones.push(TestPhonePeer::connect(id, &anchor.ready).await);
    }
    let phones = phones.try_into().ok().expect("one phone per id");
    (sway, probe, anchor, phones)
}

fn output(sway: &HeadlessSway, name: &str, args: &[&str]) {
    let mut cmd = vec!["--", "output", name];
    cmd.extend(args);
    sway.swaymsg(&cmd).unwrap_or_else(|e| panic!("{e}"));
}

/// Unplugging an earlier monitor shifts capture indexes. With identical
/// resolutions nothing errors, so the phone could silently get a neighbour.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unplugging_another_identical_monitor_never_switches_the_stream() {
    let (sway, _probe, _anchor, [mut phone]) = setup([0x71]).await;
    output(&sway, "HEADLESS-1", &["resolution", "1920x1080@60Hz", "pos", "-1920", "0"]);
    output(&sway, "HEADLESS-3", &["resolution", "1920x1080@60Hz", "scale", "1"]);
    phone.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut phone, 1920, 1080, FRAME).await;

    sway.unplug_output("HEADLESS-1").expect("unplug HEADLESS-1");
    tokio::time::sleep(Duration::from_millis(500)).await;

    // Resize only the monitor the phone selected. If the stream slid over to
    // HEADLESS-3, the phone never sees this size.
    output(&sway, "HEADLESS-2", &["resolution", "1600x900@60Hz"]);
    recv_sps_idr_with_dims(&mut phone, 1600, 900, FRAME).await;
    phone.disconnect().await;
}

/// Rapid changes must settle on the real layout, not an out-of-order snapshot.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn layout_storm_settles_on_the_real_layout() {
    let (sway, _probe, _anchor, [mut phone]) = setup([0x72]).await;
    let sizes = ["1280x720@60Hz", "1600x900@60Hz", "1024x768@60Hz"];
    for i in 0..60 {
        output(&sway, "HEADLESS-1", &["resolution", sizes[i % 3]]);
        output(&sway, "HEADLESS-3", &[if i % 2 == 0 { "disable" } else { "enable" }]);
    }
    output(&sway, "HEADLESS-1", &["resolution", "1440x900@60Hz"]);

    let mut last = None;
    while let Ok(list) = phone
        .wait_output_list(Duration::from_millis(800), |_| true)
        .await
    {
        let mut l: Vec<_> = list
            .into_iter()
            .map(|o| (o.display_name, o.width, o.height))
            .collect();
        l.sort();
        last = Some(l);
    }
    assert_eq!(
        last.expect("at least one output list"),
        vec![
            ("HEADLESS-1".to_string(), 1440, 900),
            ("HEADLESS-2".to_string(), 1920, 1080),
            ("HEADLESS-3".to_string(), 2560, 1440),
        ]
    );
    phone.send_screen_start("HEADLESS-1").await;
    recv_sps_idr_with_dims(&mut phone, 1440, 900, FRAME).await;
    phone.disconnect().await;
}

/// A compositor has one cursor. If phone B moves it between phone A's touch
/// and click, A's click must still land on A's monitor.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_phones_touching_at_once_click_their_own_monitors() {
    let (_sway, mut probe, _anchor, [mut a, mut b]) = setup([0x73, 0x74]).await;
    a.send_screen_start("HEADLESS-1").await;
    b.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut a, 1280, 720, FRAME).await;
    recv_sps_idr_with_dims(&mut b, 1920, 1080, FRAME).await;

    a.send_pointer_absolute(0.5, 0.5, Some("HEADLESS-1")).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    b.send_pointer_absolute(0.5, 0.5, Some("HEADLESS-2")).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    a.send_pointer_button(PointerButton::Left, true).await;

    let mut under = String::new();
    let clicked = probe
        .wait_for(EVENT, |ev| match ev {
            ProbeEvent::PointerEnter { output, .. } | ProbeEvent::PointerMotion { output, .. } => {
                under = output;
                None
            }
            ProbeEvent::PointerButton { button: LEFT, pressed: true, .. } => Some(under.clone()),
            _ => None,
        })
        .await
        .expect("click must reach the desktop");
    assert_eq!(clicked, "HEADLESS-1", "phone A's click landed on phone B's monitor");
    a.disconnect().await;
    b.disconnect().await;
}

/// The monitor disappears while a finger is down. The button must not stick.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unplugging_mid_drag_releases_the_button() {
    let (sway, mut probe, _anchor, [mut phone]) = setup([0x75]).await;
    phone.send_screen_start("HEADLESS-3").await;
    recv_sps_idr_with_dims(&mut phone, 2560, 1440, FRAME).await;
    phone.send_pointer_absolute(0.5, 0.5, Some("HEADLESS-3")).await;
    phone.send_pointer_button(PointerButton::Left, true).await;
    probe
        .wait_for(EVENT, |ev| {
            matches!(ev, ProbeEvent::PointerButton { button: LEFT, pressed: true, .. }).then_some(())
        })
        .await
        .expect("button down");

    sway.unplug_output("HEADLESS-3").expect("unplug HEADLESS-3");
    // The phone moves to the first monitor by itself.
    recv_sps_idr_with_dims(&mut phone, 1280, 720, FRAME).await;
    // A client only receives button events with pointer focus, so ask the seat:
    // a second press on another monitor is only delivered if the first ended.
    phone.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut phone, 1920, 1080, FRAME).await;
    probe.drain();
    phone.send_pointer_absolute(0.4, 0.4, Some("HEADLESS-2")).await;
    phone.send_pointer_absolute(0.5, 0.5, Some("HEADLESS-2")).await;
    phone.send_pointer_button(PointerButton::Left, true).await;
    let mut entered = false;
    probe
        .wait_for(EVENT, |ev| match ev {
            ProbeEvent::PointerEnter { output, .. } | ProbeEvent::PointerMotion { output, .. }
                if output == "HEADLESS-2" =>
            {
                entered = true;
                None
            }
            ProbeEvent::PointerButton { button: LEFT, pressed: true, .. } if entered => Some(()),
            _ => None,
        })
        .await
        .expect("a fresh press on another monitor must work after unplugging mid-drag");
    phone.disconnect().await;
}

/// Two phones mirroring one monitor: one leaving must not stop the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_phones_share_one_monitor_and_one_leaves() {
    let (_sway, _probe, _anchor, [mut a, mut b]) = setup([0x76, 0x77]).await;
    a.send_screen_start("HEADLESS-2").await;
    b.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut a, 1920, 1080, FRAME).await;
    recv_sps_idr_with_dims(&mut b, 1920, 1080, FRAME).await;
    a.disconnect().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    for _ in 0..20 {
        b.recv_h264_frame(EVENT).await.expect("remaining phone keeps streaming");
    }
    b.disconnect().await;
}

/// Sizes that are not multiples of 16, plus odd ones 4:2:0 video cannot hold.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn awkward_resolutions_stream() {
    let (sway, _probe, _anchor, [mut phone]) = setup([0x78]).await;
    phone.send_screen_start("HEADLESS-1").await;
    recv_sps_idr_with_dims(&mut phone, 1280, 720, FRAME).await;
    for (w, h) in [(1366, 768), (3440, 1440), (1080, 2400), (1365, 767)] {
        output(&sway, "HEADLESS-1", &["resolution", &format!("{w}x{h}@60Hz")]);
        // Odd sizes may be trimmed or padded by one pixel, but must still play.
        let deadline = tokio::time::Instant::now() + FRAME;
        loop {
            assert!(tokio::time::Instant::now() < deadline, "{w}x{h}: no keyframe at that size");
            let Ok(au) = phone.recv_h264_frame(Duration::from_secs(1)).await else { continue };
            if let Some(s) = anchor_e2e::h264::parse_access_unit(&au).sps
                && s.width.abs_diff(w) <= 1
                && s.height.abs_diff(h) <= 1
            {
                break;
            }
        }
    }
    phone.disconnect().await;
}

/// Every monitor goes away (laptop undocked, lid shut), then one returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn all_monitors_vanish_then_one_returns() {
    let (sway, _probe, _anchor, [mut phone]) = setup([0x79]).await;
    phone.send_screen_start("HEADLESS-1").await;
    recv_sps_idr_with_dims(&mut phone, 1280, 720, FRAME).await;
    for name in ["HEADLESS-1", "HEADLESS-2", "HEADLESS-3"] {
        output(&sway, name, &["disable"]);
    }
    phone.wait_screen_status(ScreenState::Stopped, EVENT).await.expect("stopped");
    tokio::time::sleep(Duration::from_millis(500)).await;
    output(&sway, "HEADLESS-2", &["enable"]);
    phone
        .wait_output_list(EVENT, |o| o.len() == 1 && o[0].display_name == "HEADLESS-2")
        .await
        .expect("phone must learn about the returning monitor");
    phone.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut phone, 1920, 1080, FRAME).await;
    phone.disconnect().await;
}

/// Undocking removes several monitors at once. The phone must end up on the one
/// that is left, and stay there when the others return.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn undocking_moves_the_phone_to_the_remaining_monitor() {
    let (sway, _probe, _anchor, [mut phone]) = setup([0x7a]).await;
    phone.send_screen_start("HEADLESS-1").await;
    recv_sps_idr_with_dims(&mut phone, 1280, 720, FRAME).await;
    sway.swaymsg(&["output HEADLESS-1 disable; output HEADLESS-2 disable"]).expect("undock");
    recv_sps_idr_with_dims(&mut phone, 2560, 1440, FRAME).await;

    output(&sway, "HEADLESS-1", &["enable"]);
    output(&sway, "HEADLESS-2", &["enable"]);
    phone.wait_output_list(EVENT, |o| o.len() == 3).await.expect("docked again");
    phone.send_request_keyframe().await;
    recv_sps_idr_with_dims(&mut phone, 2560, 1440, FRAME).await;
    phone.disconnect().await;
}
