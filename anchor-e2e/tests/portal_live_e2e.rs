//! Live XDG Desktop Portal multi-monitor smoke test (`#[ignore]` by default).
//!
//! Run manually inside a live GNOME or KDE Plasma Wayland session with:
//! `CARGO_TARGET_DIR=/home/hiatus/Projects/.anchor-shared-target cargo test --test portal_live_e2e -- --ignored --nocapture`

use std::{
    fs,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anchor_e2e::{
    h264::parse_access_unit,
    phone_peer::{PhoneIdentity, TestPhonePeer},
    sway_harness::ReadyInfo,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "requires a live GNOME/KDE session with XDG Desktop Portal + PipeWire"]
async fn live_portal_multimonitor_smoke() {
    let config_dir = tempfile::tempdir().expect("create XDG_CONFIG_HOME");
    let v2_dir = config_dir.path().join("anchor").join("v2");
    fs::create_dir_all(&v2_dir).unwrap();

    let id = PhoneIdentity::generate(0x61, "Portal Phone");
    anchor_core::trust_store::save_trusted_peers(
        &v2_dir.join("trusted_peers.txt"),
        &[id.to_trusted_peer()],
    )
    .unwrap();

    let ready_file = config_dir.path().join("ready.json");
    let bin = std::env::var("ANCHOR_BIN")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from("/home/hiatus/Projects/.anchor-shared-target/debug/anchor")
        });

    let mut child = Command::new(&bin)
        .env("ANCHOR_HEADLESS", "1")
        .env("ANCHOR_BIND_ADDR", "127.0.0.1:0")
        .env("ANCHOR_READY_FILE", &ready_file)
        .env("XDG_CONFIG_HOME", config_dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn headless anchor on live portal session");

    let deadline = Instant::now() + Duration::from_secs(10);
    let ready: ReadyInfo = loop {
        assert!(Instant::now() < deadline, "timed out waiting for ready file");
        if let Ok(raw) = fs::read_to_string(&ready_file)
            && let Ok(info) = serde_json::from_str(&raw)
        {
            break info;
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    let mut phone = TestPhonePeer::connect(id, &ready).await;
    phone.send_screen_start("").await;

    let frame = phone
        .recv_h264_frame(Duration::from_secs(20))
        .await
        .expect("portal session should deliver an H.264 frame after user approval");
    let parsed = parse_access_unit(&frame);
    assert!(!parsed.nal_types.is_empty());

    phone.disconnect().await;
    let _ = child.kill();
    let _ = child.wait();
}
