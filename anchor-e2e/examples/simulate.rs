//! Watch what several phones see during a scripted multi-monitor session.
//!
//! Runs the real `anchor` binary in an isolated headless Sway, connects three
//! simulated phones, and records their decoded screens side by side in real
//! time, so freezes and wrong monitors are visible.
//!
//! cargo run --example simulate -- out.mp4      (needs ffmpeg and mpv)

use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anchor_e2e::{
    bad_link::{BadLink, LinkQuality},
    phone_peer::{PhoneIdentity, TestPhonePeer},
    sway_harness::{HeadlessSway, ReadyInfo},
};
use anchor_sdk::v2::capabilities::input::PointerButton;

const W: usize = 640;
const H: usize = 360;
const FPS: u64 = 30;
const PHONES: usize = 3;

/// One simulated phone screen: decodes its own stream and keeps the last picture.
struct Screen {
    picture: Arc<Mutex<Vec<u8>>>,
    frames: Arc<AtomicU32>,
    to_decoder: mpsc::Sender<Vec<u8>>,
    decoder: Child,
}

impl Screen {
    fn new() -> Self {
        let mut decoder = Command::new("ffmpeg")
            .args(["-loglevel", "quiet", "-analyzeduration", "1", "-fpsprobesize", "0"])
            .args(["-threads", "1", "-f", "h264", "-i", "-"])
            .arg("-vf")
            .arg(format!(
                "scale={W}:{H}:force_original_aspect_ratio=decrease:flags=fast_bilinear,\
                 pad={W}:{H}:(ow-iw)/2:(oh-ih)/2"
            ))
            .args(["-fps_mode", "passthrough", "-pix_fmt", "rgb24", "-f", "rawvideo", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start ffmpeg decoder");
        let picture = Arc::new(Mutex::new(vec![0u8; W * H * 3]));
        let mut out = decoder.stdout.take().unwrap();
        let shared = picture.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; W * H * 3];
            while out.read_exact(&mut buf).is_ok() {
                shared.lock().unwrap().copy_from_slice(&buf);
            }
        });
        let mut input = decoder.stdin.take().unwrap();
        let (to_decoder, rx) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            while let Ok(au) = rx.recv() {
                if input.write_all(&au).is_err() {
                    break;
                }
            }
        });
        Self { picture, frames: Arc::default(), to_decoder, decoder }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.decoder.kill();
        let _ = self.decoder.wait();
    }
}

enum Do {
    Start(&'static str),
    Touch(f64, f64, &'static str),
    Press(bool),
}

/// Runs one phone until the returned sender is dropped.
fn run_phone(
    id: PhoneIdentity,
    ready: ReadyInfo,
    screen: &Screen,
) -> tokio::sync::mpsc::UnboundedSender<Do> {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let (to_decoder, frames) = (screen.to_decoder.clone(), screen.frames.clone());
    tokio::spawn(async move {
        let mut phone = TestPhonePeer::connect(id, &ready).await;
        let mut last_pts = 0;
        loop {
            loop {
                match rx.try_recv() {
                    Ok(Do::Start(output)) => phone.send_screen_start(output).await,
                    Ok(Do::Touch(x, y, output)) => {
                        phone.send_pointer_absolute(x, y, Some(output)).await;
                    }
                    Ok(Do::Press(down)) => phone.send_pointer_button(PointerButton::Left, down).await,
                    Err(tokio::sync::mpsc::error::TryRecvError::Empty) => break,
                    Err(_) => return phone.disconnect().await,
                }
            }
            if let Ok(au) = phone.recv_h264_frame(Duration::from_millis(8)).await {
                // Like a real phone, ask for a fresh picture after a gap.
                let pts = phone.last_frame_pts_us;
                if last_pts != 0 && pts.saturating_sub(last_pts) > 100_000 {
                    phone.send_request_keyframe().await;
                }
                last_pts = pts;
                frames.fetch_add(1, Ordering::Relaxed);
                let _ = to_decoder.send(au);
            }
        }
    });
    tx
}

/// Replace atomically: ffmpeg re-reads captions while we record.
fn caption(dir: &Path, name: &str, text: &str) {
    let tmp = dir.join(format!("{name}.tmp"));
    fs::write(&tmp, text).unwrap();
    fs::rename(tmp, dir.join(name)).unwrap();
}

struct Killed(Child);
impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Fill a monitor with a moving picture that names it.
fn paint_monitor(sway: &HeadlessSway, n: usize, colour: &str) -> Killed {
    sway.swaymsg(&["assign", &format!("[title=\"^mon{n}$\"]"), "output", &format!("HEADLESS-{n}")])
        .expect("assign");
    let graph = format!(
        "av://lavfi:color=c={colour}:s=640x360:r=30,\
         drawtext=text='MONITOR {n}':fontsize=70:fontcolor=white:x=(w-tw)/2:y=90,\
         drawtext=text='%{{pts\\:hms}}':fontsize=44:fontcolor=white:x=(w-tw)/2:y=200,\
         drawbox=x=0:y=330:w=640:h=30:color=black@0.4:t=fill,\
         drawtext=text='###':fontsize=30:fontcolor=white:x=mod(t*200\\,w):y=332"
    );
    Killed(
        Command::new("mpv")
            .args(["--no-config", "--no-audio", "--no-osc", "--no-input-default-bindings"])
            .args(["--vo=wlshm", "--keepaspect=no", "--cursor-autohide=no", "--really-quiet"])
            .arg(format!("--title=mon{n}"))
            .arg(graph)
            .env("XDG_RUNTIME_DIR", sway.runtime_dir.path())
            .env("WAYLAND_DISPLAY", &sway.wayland_display)
            .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent")
            .env_remove("DISPLAY")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()
            .expect("start mpv"),
    )
}

#[tokio::main]
async fn main() {
    let out = std::env::args().nth(1).unwrap_or_else(|| "simulation.mp4".into());
    let sway = HeadlessSway::start();
    let mut pictures: Vec<_> = [(1, "0xB03030"), (2, "0x208040"), (3, "0x3050B0")]
        .into_iter()
        .map(|(n, colour)| paint_monitor(&sway, n, colour))
        .collect();
    let set = |args: &[&str]| {
        let mut cmd = vec!["--", "output"];
        cmd.extend(args);
        sway.swaymsg(&cmd).unwrap_or_else(|e| panic!("{e}"));
    };
    // Identical sizes make a wrong monitor impossible to notice by size alone.
    set(&["HEADLESS-1", "resolution", "1920x1080@60Hz", "pos", "-1920", "0"]);
    set(&["HEADLESS-3", "resolution", "1920x1080@60Hz", "pos", "1920", "0", "scale", "1"]);

    let ids: Vec<_> =
        (0..PHONES).map(|i| PhoneIdentity::generate(0xA1 + i as u8, &format!("Phone {i}"))).collect();
    let anchor =
        sway.spawn_anchor(&ids.iter().map(PhoneIdentity::to_trusted_peer).collect::<Vec<_>>());
    let screens: Vec<_> = (0..PHONES).map(|_| Screen::new()).collect();
    let link = BadLink::start(anchor.ready.addr, LinkQuality::default()).await;
    let behind_link = ReadyInfo { addr: link.addr, ..anchor.ready.clone() };

    let text = tempfile::tempdir().unwrap();
    caption(text.path(), "step", "starting");
    let labels = ["PHONE A", "PHONE B", "PHONE C"];
    for i in 0..PHONES {
        caption(text.path(), &format!("p{i}"), labels[i]);
    }
    let mut filter = format!(
        "pad={}:{}:0:80:color=0x181818,drawtext=expansion=none:textfile={}/step:reload=1:fontsize=34:fontcolor=white:x=(w-tw)/2:y=22",
        W * PHONES,
        H + 130,
        text.path().display()
    );
    for i in 0..PHONES {
        filter += &format!(
            ",drawtext=expansion=none:textfile={}/p{i}:reload=1:fontsize=24:fontcolor=white:x={}-tw/2:y={}",
            text.path().display(),
            W * i + W / 2,
            H + 92
        );
    }
    let mut encoder = Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24"])
        .args(["-s", &format!("{}x{H}", W * PHONES), "-r", &FPS.to_string(), "-i", "-"])
        .args(["-vf", &filter, "-c:v", "libx264", "-preset", "veryfast", "-crf", "20"])
        .args(["-pix_fmt", "yuv420p", "-movflags", "+faststart", &out])
        .stdin(Stdio::piped())
        .spawn()
        .expect("start ffmpeg encoder");
    let stop = Arc::new(AtomicBool::new(false));
    let recorder = {
        let mut sink = encoder.stdin.take().unwrap();
        let sources: Vec<_> = screens.iter().map(|s| (s.picture.clone(), s.frames.clone())).collect();
        let (stop, dir) = (stop.clone(), text.path().to_path_buf());
        std::thread::spawn(move || {
            let begin = Instant::now();
            let mut grid = vec![0u8; W * PHONES * H * 3];
            let mut counts = [0u32; PHONES];
            for n in 0u64.. {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                for (i, (picture, frames)) in sources.iter().enumerate() {
                    let picture = picture.lock().unwrap();
                    for y in 0..H {
                        let at = (y * W * PHONES + i * W) * 3;
                        grid[at..at + W * 3].copy_from_slice(&picture[y * W * 3..(y + 1) * W * 3]);
                    }
                    if n % FPS == 0 {
                        let now = frames.load(Ordering::Relaxed);
                        let fps = now - counts[i];
                        caption(&dir, &format!("p{i}"), &format!("{}   {fps} fps", labels[i]));
                        counts[i] = now;
                    }
                }
                if sink.write_all(&grid).is_err() {
                    break;
                }
                let due = begin + Duration::from_millis((n + 1) * 1000 / FPS);
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
            }
        })
    };

    let a = run_phone(ids[0].clone(), anchor.ready.clone(), &screens[0]);
    let b = run_phone(ids[1].clone(), behind_link, &screens[1]);
    let c = run_phone(ids[2].clone(), anchor.ready.clone(), &screens[2]);
    let begin = Instant::now();
    let step = |text_: &str| {
        println!("{:5.1}s  {text_}", begin.elapsed().as_secs_f64());
        caption(text.path(), "step", text_);
    };
    let wait = |s: f64| tokio::time::sleep(Duration::from_secs_f64(s));

    step("Three phones, three monitors");
    a.send(Do::Start("HEADLESS-1")).unwrap();
    b.send(Do::Start("HEADLESS-2")).unwrap();
    c.send(Do::Start("HEADLESS-3")).unwrap();
    wait(5.0).await;

    step("A drags on monitor 1 while C tries to drag on monitor 3");
    a.send(Do::Touch(0.2, 0.5, "HEADLESS-1")).unwrap();
    a.send(Do::Press(true)).unwrap();
    wait(0.1).await;
    c.send(Do::Press(true)).unwrap();
    for i in 0..120 {
        let t = f64::from(i) / 120.0;
        a.send(Do::Touch(0.2 + 0.6 * t, 0.5, "HEADLESS-1")).unwrap();
        c.send(Do::Touch(0.5, 0.2 + 0.6 * t, "HEADLESS-3")).unwrap();
        wait(0.033).await;
    }
    c.send(Do::Press(false)).unwrap();
    a.send(Do::Press(false)).unwrap();
    wait(0.5).await;

    step("Phone B on bad Wi-Fi: 10% loss, 60-100 ms delay, 3 Mbit/s");
    link.set(LinkQuality {
        loss: 0.10,
        delay: Duration::from_millis(60),
        jitter: Duration::from_millis(40),
        kbit_per_s: Some(3_000),
        blackout: false,
    });
    wait(5.0).await;
    step("Phone B loses Wi-Fi completely");
    link.set(LinkQuality { blackout: true, ..Default::default() });
    wait(3.0).await;
    step("Phone B's Wi-Fi comes back");
    link.set(LinkQuality::default());
    wait(4.0).await;

    step("Monitor 3 changes to 1024x768");
    set(&["HEADLESS-3", "resolution", "1024x768@60Hz"]);
    wait(4.0).await;
    set(&["HEADLESS-3", "resolution", "1920x1080@60Hz"]);
    wait(1.5).await;

    step("Monitor 1 unplugged: B must stay on 2 and C on 3");
    // Otherwise Sway moves its window to monitor 2, which looks like a wrong stream.
    drop(pictures.remove(0));
    wait(0.3).await;
    sway.unplug_output("HEADLESS-1").expect("unplug");
    wait(5.0).await;

    step("Phone A joins phone B on monitor 2");
    a.send(Do::Start("HEADLESS-2")).unwrap();
    wait(4.0).await;

    step("Monitor 3 rotated (known bug: arrives sideways)");
    set(&["HEADLESS-3", "transform", "90"]);
    wait(4.0).await;

    stop.store(true, Ordering::Relaxed);
    recorder.join().unwrap();
    assert!(encoder.wait().unwrap().success(), "ffmpeg failed to write {out}");
    println!("wrote {out}");
}
