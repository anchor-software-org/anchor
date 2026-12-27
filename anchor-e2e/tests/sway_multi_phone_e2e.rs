//! Several phones at once: simultaneous drags, shared keyboard, bad Wi-Fi,
//! reconnects and many streams.

use std::time::Duration;

use anchor_e2e::{
    bad_link::{BadLink, LinkQuality},
    h264::parse_access_unit,
    phone_peer::{PhoneIdentity, TestPhonePeer, recv_sps_idr_with_dims},
    sway_harness::{AnchorProcess, HeadlessSway, ReadyInfo},
    wayland_probe::{ProbeEvent, WaylandInputProbe},
};
use anchor_sdk::v2::capabilities::input::PointerButton;
use tokio::time::Instant;

const FRAME: Duration = Duration::from_secs(6);
const LEFT: u32 = 0x110;
const KEY_A: u32 = 30;
const HID_A: u32 = 0x04;
const HID_LEFT_SHIFT: u32 = 0xE1;

fn start(count: u8) -> (HeadlessSway, WaylandInputProbe, AnchorProcess, Vec<PhoneIdentity>) {
    let sway = HeadlessSway::start();
    let probe = WaylandInputProbe::connect(&sway.wayland_socket_path(), 3);
    let ids: Vec<_> =
        (0..count).map(|i| PhoneIdentity::generate(0x81 + i, &format!("Phone {i}"))).collect();
    let trusted: Vec<_> = ids.iter().map(PhoneIdentity::to_trusted_peer).collect();
    let anchor = sway.spawn_anchor(&trusted);
    (sway, probe, anchor, ids)
}

fn through(link: &BadLink, ready: &ReadyInfo) -> ReadyInfo {
    ReadyInfo { addr: link.addr, ..ready.clone() }
}

#[derive(Debug)]
struct Watched {
    fps: f64,
    longest_gap: Duration,
}

/// Receive for `period`, reporting frame rate and the longest freeze.
async fn watch(phone: &mut TestPhonePeer, period: Duration) -> Watched {
    let begin = Instant::now();
    let (mut last, mut frames, mut longest_gap) = (begin, 0u32, Duration::ZERO);
    while let Some(left) = period.checked_sub(begin.elapsed()) {
        if phone.recv_h264_frame(left).await.is_ok() {
            longest_gap = longest_gap.max(last.elapsed());
            last = Instant::now();
            frames += 1;
        }
    }
    Watched {
        fps: f64::from(frames) / period.as_secs_f64(),
        longest_gap: longest_gap.max(last.elapsed()),
    }
}

/// There is one cursor. A second phone must not tear the first phone's drag.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_phone_cannot_tear_a_drag_in_progress() {
    let (_sway, mut probe, anchor, ids) = start(2);
    let mut a = TestPhonePeer::connect(ids[0].clone(), &anchor.ready).await;
    let mut b = TestPhonePeer::connect(ids[1].clone(), &anchor.ready).await;
    a.send_screen_start("HEADLESS-1").await;
    b.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut a, 1280, 720, FRAME).await;
    recv_sps_idr_with_dims(&mut b, 1920, 1080, FRAME).await;

    let step = Duration::from_millis(10);
    a.send_pointer_absolute(0.3, 0.3, Some("HEADLESS-1")).await;
    a.send_pointer_button(PointerButton::Left, true).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    probe.drain();
    b.send_pointer_absolute(0.5, 0.5, Some("HEADLESS-2")).await;
    b.send_pointer_button(PointerButton::Left, true).await;
    for i in 0..20 {
        let t = f64::from(i) / 20.0;
        a.send_pointer_absolute(0.3 + 0.3 * t, 0.3, Some("HEADLESS-1")).await;
        tokio::time::sleep(step).await;
        b.send_pointer_absolute(0.5, 0.5 + 0.3 * t, Some("HEADLESS-2")).await;
        tokio::time::sleep(step).await;
    }
    b.send_pointer_button(PointerButton::Left, false).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    a.send_pointer_button(PointerButton::Left, false).await;

    let (mut good, mut torn) = (0, Vec::new());
    probe
        .wait_for(FRAME, |ev| match ev {
            ProbeEvent::PointerMotion { output, x, y } | ProbeEvent::PointerEnter { output, x, y } => {
                if output == "HEADLESS-1" && (383.0..=769.0).contains(&x) && (y - 216.0).abs() < 2.0 {
                    good += 1;
                } else {
                    torn.push((output, x, y));
                }
                None
            }
            ProbeEvent::PointerButton { button: LEFT, pressed: false, .. } => Some(()),
            _ => None,
        })
        .await
        .expect("drag must end");
    println!("drag: {good} points on phone A's path, {} torn", torn.len());
    assert!(torn.is_empty(), "phone B tore phone A's drag, e.g. {:?}", torn[0]);
    assert!(good >= 15, "phone A's drag lost points: {good}");
    // B must work normally again once A lets go.
    probe.drain();
    b.send_pointer_absolute(0.4, 0.4, Some("HEADLESS-2")).await;
    b.send_pointer_button(PointerButton::Left, true).await;
    probe
        .wait_for(FRAME, |ev| {
            matches!(ev, ProbeEvent::PointerButton { button: LEFT, pressed: true, .. }).then_some(())
        })
        .await
        .expect("phone B can press after phone A's drag");
}

/// Shift must work for the phone holding it, and only for that phone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shift_applies_only_to_the_phone_holding_it() {
    let (_sway, mut probe, anchor, ids) = start(2);
    let a = TestPhonePeer::connect(ids[0].clone(), &anchor.ready).await;
    let b = TestPhonePeer::connect(ids[1].clone(), &anchor.ready).await;
    a.send_key_hid(HID_LEFT_SHIFT, true).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let mut shift = false;
    for (name, phone, want_shift) in [("A", &a, true), ("B", &b, false), ("A", &a, true)] {
        phone.send_key_hid(HID_A, true).await;
        let shifted = probe
            .wait_for(FRAME, |ev| match ev {
                ProbeEvent::Modifiers { depressed } => {
                    shift = depressed & 1 != 0;
                    None
                }
                ProbeEvent::Key { key: KEY_A, pressed: true } => Some(shift),
                _ => None,
            })
            .await
            .unwrap_or_else(|| panic!("phone {name}'s key must arrive"));
        assert_eq!(shifted, want_shift, "wrong Shift state for phone {name}");
        phone.send_key_hid(HID_A, false).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Shortcuts such as Ctrl+C need the modifier, and the next plain key must not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn every_modifier_reaches_the_desktop_and_lets_go() {
    const HID_B: u32 = 0x05;
    const KEY_B: u32 = 48;
    let (_sway, mut probe, anchor, ids) = start(1);
    let phone = TestPhonePeer::connect(ids[0].clone(), &anchor.ready).await;
    let mut mask = 0;
    for (name, modifier, want) in
        [("Ctrl", 0xE0, 4), ("Shift", 0xE1, 1), ("Alt", 0xE2, 8), ("Super", 0xE3, 64)]
    {
        for (key, down) in [
            (modifier, true),
            (HID_A, true),
            (HID_A, false),
            (modifier, false),
            (HID_B, true),
            (HID_B, false),
        ] {
            phone.send_key_hid(key, down).await;
        }
        let mut during = None;
        let after = probe
            .wait_for(FRAME, |ev| match ev {
                ProbeEvent::Modifiers { depressed } => {
                    mask = depressed;
                    None
                }
                ProbeEvent::Key { key: KEY_A, pressed: true } => {
                    during = Some(mask);
                    None
                }
                ProbeEvent::Key { key: KEY_B, pressed: true } => Some(mask),
                _ => None,
            })
            .await
            .expect("keys must arrive");
        assert_eq!((during, after), (Some(want), 0), "{name}");
    }
}

/// Both hold the same key; one letting go must not release it for the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn same_key_held_by_two_phones_stays_down_until_both_release() {
    let (_sway, mut probe, anchor, ids) = start(2);
    let a = TestPhonePeer::connect(ids[0].clone(), &anchor.ready).await;
    let b = TestPhonePeer::connect(ids[1].clone(), &anchor.ready).await;
    a.send_key_hid(HID_A, true).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    b.send_key_hid(HID_A, true).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    b.send_key_hid(HID_A, false).await;
    let early = probe
        .wait_for(Duration::from_millis(500), |ev| {
            matches!(ev, ProbeEvent::Key { key: KEY_A, pressed: false }).then_some(())
        })
        .await;
    assert!(early.is_none(), "key released while phone A still holds it");
    a.send_key_hid(HID_A, false).await;
    probe
        .wait_for(FRAME, |ev| {
            matches!(ev, ProbeEvent::Key { key: KEY_A, pressed: false }).then_some(())
        })
        .await
        .expect("key released after both let go");
}

/// Awful Wi-Fi, then no Wi-Fi, for one phone must not slow the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_phone_on_bad_wifi_does_not_slow_the_other() {
    let (_sway, _probe, anchor, ids) = start(2);
    let link = BadLink::start(anchor.ready.addr, LinkQuality::default()).await;
    let mut a = TestPhonePeer::connect(ids[0].clone(), &anchor.ready).await;
    let mut b = TestPhonePeer::connect(ids[1].clone(), &through(&link, &anchor.ready)).await;
    a.send_screen_start("HEADLESS-2").await;
    b.send_screen_start("HEADLESS-2").await;
    recv_sps_idr_with_dims(&mut a, 1920, 1080, FRAME).await;
    recv_sps_idr_with_dims(&mut b, 1920, 1080, FRAME).await;

    let period = Duration::from_secs(3);
    let (base, base_b) = tokio::join!(watch(&mut a, period), watch(&mut b, period));
    println!("both good:   A {base:?}  B {base_b:?}");
    link.set(LinkQuality {
        loss: 0.10,
        delay: Duration::from_millis(60),
        jitter: Duration::from_millis(40),
        kbit_per_s: Some(3_000),
        blackout: false,
    });
    let (poor, poor_b) = tokio::join!(watch(&mut a, period), watch(&mut b, period));
    println!("B bad Wi-Fi: A {poor:?}  B {poor_b:?}");
    link.set(LinkQuality { blackout: true, ..Default::default() });
    let (dark, dark_b) = tokio::join!(watch(&mut a, period), watch(&mut b, period));
    println!("B no Wi-Fi:  A {dark:?}  B {dark_b:?}");
    link.set(LinkQuality::default());
    b.send_request_keyframe().await;
    recv_sps_idr_with_dims(&mut b, 1920, 1080, FRAME).await;
    let (_, after_b) = tokio::join!(watch(&mut a, period), watch(&mut b, period));
    println!("B recovered: B {after_b:?}");

    for (name, w) in [("bad Wi-Fi", &poor), ("no Wi-Fi", &dark)] {
        assert!(w.fps > base.fps * 0.8, "{name} on B slowed A: {w:?}, was {base:?}");
        assert!(w.longest_gap < Duration::from_millis(400), "{name} on B froze A: {w:?}");
    }
    assert!(after_b.fps > base_b.fps * 0.8, "B never recovered: {after_b:?}");
}

/// A phone that vanished without a goodbye comes straight back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn vanished_phone_reconnects_while_another_keeps_streaming() {
    let (_sway, _probe, anchor, ids) = start(2);
    let link = BadLink::start(anchor.ready.addr, LinkQuality::default()).await;
    let mut a = TestPhonePeer::connect(ids[0].clone(), &anchor.ready).await;
    let mut b = TestPhonePeer::connect(ids[1].clone(), &through(&link, &anchor.ready)).await;
    a.send_screen_start("HEADLESS-1").await;
    b.send_screen_start("HEADLESS-3").await;
    recv_sps_idr_with_dims(&mut a, 1280, 720, FRAME).await;
    recv_sps_idr_with_dims(&mut b, 2560, 1440, FRAME).await;

    let id_b = ids[1].clone();
    let ready = anchor.ready.clone();
    let (kept, ()) = tokio::join!(watch(&mut a, Duration::from_secs(5)), async {
        // The desktop hears nothing, so it still believes the old session is up.
        link.set(LinkQuality { blackout: true, ..Default::default() });
        tokio::time::sleep(Duration::from_millis(500)).await;
        let began = Instant::now();
        let mut again = TestPhonePeer::connect(id_b, &ready).await;
        again.send_screen_start("HEADLESS-3").await;
        recv_sps_idr_with_dims(&mut again, 2560, 1440, FRAME).await;
        println!("reconnected and streaming after {:?}", began.elapsed());
        let w = watch(&mut again, Duration::from_secs(1)).await;
        println!("reconnected phone: {w:?}");
        assert!(w.fps > 15.0, "reconnected phone barely streams: {w:?}");
    });
    println!("phone A meanwhile: {kept:?}");
    assert!(kept.longest_gap < Duration::from_millis(400), "A froze: {kept:?}");
}

/// Eight phones over three monitors, each on the right one.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn eight_phones_stream_at_once() {
    let (_sway, _probe, anchor, ids) = start(8);
    let screens = [("HEADLESS-1", 1280, 720), ("HEADLESS-2", 1920, 1080), ("HEADLESS-3", 2560, 1440)];
    let mut tasks = Vec::new();
    for (i, id) in ids.into_iter().enumerate() {
        let ready = anchor.ready.clone();
        let (name, w, h) = screens[i % 3];
        tasks.push(tokio::spawn(async move {
            let mut phone = TestPhonePeer::connect(id, &ready).await;
            phone.send_screen_start(name).await;
            recv_sps_idr_with_dims(&mut phone, w, h, Duration::from_secs(12)).await;
            let begin = Instant::now();
            let seen = watch(&mut phone, Duration::from_secs(4)).await;
            phone.send_request_keyframe().await;
            // Still the right monitor at the end, not only at the start.
            while begin.elapsed() < Duration::from_secs(12) {
                if let Ok(au) = phone.recv_h264_frame(Duration::from_secs(2)).await
                    && let Some(s) = parse_access_unit(&au).sps
                {
                    assert_eq!((s.width, s.height), (w, h));
                    return (name, seen, true);
                }
            }
            (name, seen, false)
        }));
    }
    for (i, t) in tasks.into_iter().enumerate() {
        let (name, seen, keyframe) = t.await.expect("phone task");
        println!("phone {i} {name}: {seen:?}");
        assert!(seen.fps > 10.0, "phone {i} starved: {seen:?}");
        assert!(keyframe, "phone {i} never got the keyframe it asked for");
    }
}
