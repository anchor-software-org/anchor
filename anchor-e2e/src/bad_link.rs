//! `BadLink`: UDP relay between one phone and the desktop that simulates poor
//! Wi-Fi (loss, delay, jitter, limited bandwidth, total blackout).

use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::{
    net::UdpSocket,
    task::JoinHandle,
    time::{Instant, sleep_until},
};

/// Packets that would wait longer than this behind a full link are dropped.
const MAX_QUEUE: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, Default)]
pub struct LinkQuality {
    /// Chance from 0.0 to 1.0 that a packet is lost.
    pub loss: f64,
    pub delay: Duration,
    /// Extra random delay per packet, which also reorders packets.
    pub jitter: Duration,
    /// `None` means unlimited.
    pub kbit_per_s: Option<u64>,
    pub blackout: bool,
}

pub struct BadLink {
    /// Give this address to the phone instead of the desktop's.
    pub addr: SocketAddr,
    quality: Arc<Mutex<LinkQuality>>,
    task: JoinHandle<()>,
}

impl BadLink {
    pub async fn start(desktop: SocketAddr, quality: LinkQuality) -> Self {
        let front = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind link"));
        let back = Arc::new(UdpSocket::bind("127.0.0.1:0").await.expect("bind link"));
        back.connect(desktop).await.expect("connect link");
        let addr = front.local_addr().unwrap();
        let quality = Arc::new(Mutex::new(quality));
        let shared = quality.clone();
        let task = tokio::spawn(async move {
            let mut phone = None;
            let (mut up, mut down) = (Direction::new(1), Direction::new(2));
            let (mut a, mut b) = (vec![0u8; 65_536], vec![0u8; 65_536]);
            loop {
                tokio::select! {
                    Ok((n, from)) = front.recv_from(&mut a) => {
                        phone = Some(from);
                        if let Some(at) = up.schedule(*shared.lock().unwrap(), n) {
                            let (back, pkt) = (back.clone(), a[..n].to_vec());
                            tokio::spawn(async move {
                                sleep_until(at).await;
                                let _ = back.send(&pkt).await;
                            });
                        }
                    }
                    Ok(n) = back.recv(&mut b) => {
                        let Some(to) = phone else { continue };
                        if let Some(at) = down.schedule(*shared.lock().unwrap(), n) {
                            let (front, pkt) = (front.clone(), b[..n].to_vec());
                            tokio::spawn(async move {
                                sleep_until(at).await;
                                let _ = front.send_to(&pkt, to).await;
                            });
                        }
                    }
                    else => tokio::time::sleep(Duration::from_millis(1)).await,
                }
            }
        });
        Self { addr, quality, task }
    }

    pub fn set(&self, quality: LinkQuality) {
        *self.quality.lock().unwrap() = quality;
    }
}

impl Drop for BadLink {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Direction {
    rng: u64,
    free_at: Instant,
}

impl Direction {
    fn new(seed: u64) -> Self {
        Self { rng: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), free_at: Instant::now() }
    }

    /// Fixed-seed xorshift, so a failing run can be repeated.
    fn random(&mut self) -> f64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 11) as f64 / (1u64 << 53) as f64
    }

    /// When to deliver a packet, or `None` if it is lost.
    fn schedule(&mut self, q: LinkQuality, bytes: usize) -> Option<Instant> {
        let now = Instant::now();
        if q.blackout || self.random() < q.loss {
            return None;
        }
        let mut at = now;
        if let Some(kbit) = q.kbit_per_s {
            let start = self.free_at.max(now);
            if start - now > MAX_QUEUE {
                return None;
            }
            self.free_at = start + Duration::from_micros(bytes as u64 * 8_000 / kbit.max(1));
            at = self.free_at;
        }
        Some(at + q.delay + q.jitter.mul_f64(self.random()))
    }
}
