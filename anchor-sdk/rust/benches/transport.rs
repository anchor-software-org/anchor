//! Sophisticated Anchor v2 end-to-end latency & throughput benchmarks over real
//! mTLS QUIC (127.0.0.1):
//! - Control-plane RTT (`Ping`/`Pong` & `InputPointerRelative`)
//! - 0-RTT In-Band `StreamHeader` open + 1 KiB echo RTT
//! - Datagram 1-frag RTT, 64 KiB & 256 KiB frame round-trip (batch `send_datagrams`)
//! - `16x128 KiB` burst throughput
//! - Tail-latency percentiles (p50 / p95 / p99 / max) idle vs. under concurrent datagram load

use std::{
    hint::black_box,
    time::{Duration, Instant},
};

use anchor_sdk::{
    AcceptedSession, AnchorEndpoint, EndpointConfig, EndpointIdentity, Session, SessionEvent,
    SessionIdentity, camera, input, v2, video_frame,
};
use bytes::Bytes;
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use rcgen::generate_simple_self_signed;
use tokio::runtime::Runtime;

fn make_endpoint(endpoints: Vec<v2::EndpointAdvertisement>) -> (AnchorEndpoint, [u8; 32]) {
    let cert = generate_simple_self_signed(vec!["anchor.bench".into()]).unwrap();
    let identity = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
    let fp = identity.certificate_fingerprint().unwrap();
    let ep = AnchorEndpoint::bind(EndpointConfig {
        bind_address: "127.0.0.1:0".parse().unwrap(),
        identity,
        session_identity: SessionIdentity {
            node_id: [7; 32],
            display_name: "bench-peer".into(),
            device_kind: v2::DeviceKind::Desktop as i32,
            endpoints,
        },
    })
    .unwrap();
    (ep, fp)
}

struct BenchPair {
    client: Session,
    camera_cap_id: u64,
    input_cap_id: u64,
    flow_id: u64,
    _server_tasks: Vec<tokio::task::JoinHandle<()>>,
    _server_ep: AnchorEndpoint,
    _client_ep: AnchorEndpoint,
}

async fn make_pair(rt_handle: &tokio::runtime::Handle) -> BenchPair {
    let _guard = rt_handle.enter();
    let (server_ep, server_fp) = make_endpoint(vec![v2::EndpointAdvertisement {
        endpoint_id: camera::ENDPOINT_ID.into(),
        capabilities: vec![camera::advertisement(), input::advertisement()],
    }]);
    let addr = server_ep.local_addr().unwrap();
    let accept_ep = server_ep.clone();

    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<()>();
    let server_control = tokio::spawn(async move {
        let incoming = accept_ep.accept().await.unwrap();
        let AcceptedSession::Normal(session) = incoming.accept().await.unwrap() else {
            panic!("expected normal session");
        };

        // Datagram echo loop
        let dgram_session = session.clone();
        tokio::spawn(async move {
            while let Ok(datagram) = dgram_session.recv_datagram().await {
                while dgram_session.send_datagram(datagram.clone()).is_err() {
                    tokio::task::yield_now().await;
                }
            }
        });

        // 0-RTT in-band stream echo loop
        let stream_session = session.clone();
        tokio::spawn(async move {
            while let Ok(mut accepted) = stream_session.accept_stream().await {
                tokio::spawn(async move {
                    if let Ok(data) = accepted.stream.recv.read_to_end(64 * 1024).await {
                        let _ = accepted.stream.send.write_all(&data).await;
                        let _ = accepted.stream.send.finish();
                    }
                });
            }
        });

        let _ = ready_tx.send(());

        // Control event loop: approve capabilities/flows and echo Ping / Input records.
        while let Ok(event) = session.next_event().await {
            match event {
                SessionEvent::CapabilityOpenRequested {
                    request_id,
                    capability_session_id,
                    endpoint_id,
                    capability_name,
                    capability_major,
                } => {
                    let _ = session
                        .accept_capability_open(
                            request_id,
                            capability_session_id,
                            &endpoint_id,
                            &capability_name,
                            capability_major,
                        )
                        .await;
                }
                SessionEvent::DatagramFlowOpenRequested {
                    request_id,
                    flow_id,
                    ..
                } => {
                    let _ = session.accept_datagram_flow_open(request_id, flow_id).await;
                }
                SessionEvent::Ping { request_id, nonce } => {
                    let _ = session.pong(request_id, nonce).await;
                }
                SessionEvent::CapabilityRecord {
                    capability_session_id,
                    type_url,
                    payload,
                } => {
                    let _ = session
                        .send_record(capability_session_id, type_url, payload)
                        .await;
                }
                SessionEvent::SessionClosed { .. } => break,
                _ => {}
            }
        }
    });

    let (client_ep, _client_fp) = make_endpoint(vec![]);
    let client = client_ep
        .connect(addr, "anchor.bench", server_fp)
        .await
        .unwrap();
    let _ = ready_rx.await;

    let (_req, camera_cap_id) = client
        .request_capability_open(
            camera::ENDPOINT_ID,
            camera::CAPABILITY_NAME,
            camera::CAPABILITY_MAJOR,
        )
        .await
        .unwrap();
    assert!(matches!(
        client.next_event().await.unwrap(),
        SessionEvent::CapabilityOpened { .. }
    ));

    let (_req, input_cap_id) = client
        .request_capability_open(
            camera::ENDPOINT_ID,
            input::CAPABILITY_NAME,
            input::CAPABILITY_MAJOR,
        )
        .await
        .unwrap();
    assert!(matches!(
        client.next_event().await.unwrap(),
        SessionEvent::CapabilityOpened { .. }
    ));

    let (_flow_req, flow_id) = client
        .request_datagram_flow_open(camera_cap_id, camera::FRAME_TYPE_URL)
        .await
        .unwrap();
    assert!(matches!(
        client.next_event().await.unwrap(),
        SessionEvent::DatagramFlowOpened { .. }
    ));

    BenchPair {
        client,
        camera_cap_id,
        input_cap_id,
        flow_id,
        _server_tasks: vec![server_control],
        _server_ep: server_ep,
        _client_ep: client_ep,
    }
}

fn summarize_us(label: &str, mut samples_us: Vec<f64>) {
    samples_us.sort_by(|a, b| a.total_cmp(b));
    let n = samples_us.len();
    let p = |q: f64| samples_us[((n - 1) as f64 * q).round() as usize];
    eprintln!(
        "[tail-latency] {label:<34} p50={:6.1}µs  p95={:6.1}µs  p99={:6.1}µs  max={:6.1}µs  (n={n})",
        p(0.50),
        p(0.95),
        p(0.99),
        samples_us[n - 1]
    );
}

fn anchor_v2_benches(c: &mut Criterion) {
    let rt = Runtime::new().unwrap();
    let handle = rt.handle().clone();
    let pair = rt.block_on(make_pair(&handle));

    // ── Tail-latency report (idle vs. under concurrent datagram load) ───────
    rt.block_on(async {
        let mut idle = Vec::with_capacity(200);
        for i in 0..200u64 {
            let t0 = Instant::now();
            pair.client.ping(i).await.unwrap();
            assert!(matches!(
                pair.client.next_event().await.unwrap(),
                SessionEvent::Pong { nonce, .. } if nonce == i
            ));
            idle.push(t0.elapsed().as_secs_f64() * 1e6);
        }
        summarize_us("control_ping_rtt (idle)", idle);

        // Measure control RTT while blasting 64 KiB datagrams concurrently.
        let load_client = pair.client.clone();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg = stop.clone();
        let load_packets: Vec<Bytes> = video_frame::fragment_frame(
            video_frame::FRAME_KIND_CAMERA,
            pair.camera_cap_id,
            pair.flow_id,
            1,
            0,
            0,
            &vec![0x55u8; 64 * 1024],
        )
        .unwrap()
        .into_iter()
        .map(Bytes::from)
        .collect();
        let bg_send = tokio::spawn(async move {
            while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = load_client.send_datagrams(&load_packets);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        });
        let drain_client = pair.client.clone();
        let stop_drain = stop.clone();
        let bg_recv = tokio::spawn(async move {
            while !stop_drain.load(std::sync::atomic::Ordering::Relaxed) {
                let _ = tokio::time::timeout(Duration::from_millis(5), drain_client.recv_datagram()).await;
            }
        });

        let mut loaded = Vec::with_capacity(200);
        for i in 1000..1200u64 {
            let t0 = Instant::now();
            pair.client.ping(i).await.unwrap();
            assert!(matches!(
                pair.client.next_event().await.unwrap(),
                SessionEvent::Pong { nonce, .. } if nonce == i
            ));
            loaded.push(t0.elapsed().as_secs_f64() * 1e6);
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = bg_send.await;
        let _ = bg_recv.await;
        summarize_us("control_ping_rtt (under 64K load)", loaded);
    });

    // ── Criterion groups ────────────────────────────────────────────────────
    let mut ctrl_group = c.benchmark_group("control_and_stream_e2e");
    ctrl_group.warm_up_time(Duration::from_millis(400));
    ctrl_group.measurement_time(Duration::from_secs(2));

    ctrl_group.bench_function("ping_pong_rtt", |b| {
        let mut nonce = 0u64;
        b.iter(|| {
            nonce += 1;
            rt.block_on(async {
                pair.client.ping(nonce).await.unwrap();
                black_box(pair.client.next_event().await.unwrap());
            })
        })
    });

    let rel_payload = input::encode_pointer_relative(12_500, -4_200);
    ctrl_group.bench_function("input_relative_record_rtt", |b| {
        b.iter(|| {
            rt.block_on(async {
                pair.client
                    .send_record(
                        pair.input_cap_id,
                        input::POINTER_RELATIVE_TYPE_URL,
                        rel_payload.clone(),
                    )
                    .await
                    .unwrap();
                black_box(pair.client.next_event().await.unwrap());
            })
        })
    });

    let stream_body = vec![0x42u8; 1024];
    ctrl_group.bench_function("in_band_stream_open_echo_1KiB", |b| {
        b.iter(|| {
            rt.block_on(async {
                let mut s = pair
                    .client
                    .open_stream(pair.input_cap_id, input::TEXT_TYPE_URL)
                    .await
                    .unwrap();
                s.send.write_all(&stream_body).await.unwrap();
                s.send.finish().unwrap();
                black_box(s.recv.read_to_end(4096).await.unwrap());
            })
        })
    });
    ctrl_group.finish();

    let mut group = c.benchmark_group("datagram_transport");
    group.warm_up_time(Duration::from_millis(500));
    group.measurement_time(Duration::from_secs(2));

    let single = Bytes::from(
        video_frame::fragment_frame(
            video_frame::FRAME_KIND_CAMERA,
            pair.camera_cap_id,
            pair.flow_id,
            1,
            0,
            0,
            &vec![0u8; 900],
        )
        .unwrap()
        .into_iter()
        .next()
        .unwrap(),
    );
    group.bench_function("routed_round_trip_1frag", |b| {
        b.iter(|| {
            rt.block_on(async {
                pair.client.send_datagram(single.clone()).unwrap();
                black_box(pair.client.recv_datagram().await.unwrap());
            })
        })
    });

    for frame_bytes in [64 * 1024, 256 * 1024] {
        group.bench_with_input(
            BenchmarkId::new("frame_round_trip", frame_bytes),
            &frame_bytes,
            |b, &frame_bytes| {
                let payload = vec![0xABu8; frame_bytes];
                let mut reassembler = video_frame::Reassembler::default();
                b.iter(|| {
                    rt.block_on(async {
                        let packets: Vec<Bytes> = video_frame::fragment_frame(
                            video_frame::FRAME_KIND_CAMERA,
                            pair.camera_cap_id,
                            pair.flow_id,
                            1,
                            0,
                            0,
                            &payload,
                        )
                        .unwrap()
                        .into_iter()
                        .map(Bytes::from)
                        .collect();
                        while pair.client.send_datagrams(black_box(&packets)).is_err() {
                            tokio::task::yield_now().await;
                        }
                        loop {
                            let datagram = tokio::time::timeout(
                                Duration::from_secs(5),
                                pair.client.recv_datagram(),
                            )
                            .await
                            .expect("echo stalled — datagram lost")
                            .unwrap();
                            if let Some(frame) = reassembler.add_datagram(
                                &datagram,
                                video_frame::FRAME_KIND_CAMERA,
                                pair.camera_cap_id,
                                pair.flow_id,
                            ) {
                                break black_box(frame);
                            }
                        }
                    })
                })
            },
        );
    }

    const BURST_FRAMES: usize = 16;
    let burst_frame_bytes = 128 * 1024;
    group.throughput(Throughput::Bytes(
        (BURST_FRAMES * burst_frame_bytes) as u64,
    ));
    group.bench_function("burst_throughput_16x128KiB", |b| {
        let payload = vec![0xCDu8; burst_frame_bytes];
        let mut reassembler = video_frame::Reassembler::default();
        b.iter(|| {
            rt.block_on(async {
                for sequence in 0..BURST_FRAMES as u64 {
                    let packets: Vec<Bytes> = video_frame::fragment_frame(
                        video_frame::FRAME_KIND_CAMERA,
                        pair.camera_cap_id,
                        pair.flow_id,
                        sequence,
                        0,
                        0,
                        &payload,
                    )
                    .unwrap()
                    .into_iter()
                    .map(Bytes::from)
                    .collect();
                    while pair.client.send_datagrams(black_box(&packets)).is_err() {
                        tokio::task::yield_now().await;
                    }
                }
                let mut frames_done = 0usize;
                while frames_done < BURST_FRAMES {
                    let datagram = tokio::time::timeout(
                        Duration::from_secs(5),
                        pair.client.recv_datagram(),
                    )
                    .await
                    .expect("burst echo stalled — datagram lost")
                    .unwrap();
                    if reassembler
                        .add_datagram(
                            &datagram,
                            video_frame::FRAME_KIND_CAMERA,
                            pair.camera_cap_id,
                            pair.flow_id,
                        )
                        .is_some()
                    {
                        frames_done += 1;
                    }
                }
            })
        })
    });

    group.finish();
}

criterion_group!(benches, anchor_v2_benches);
criterion_main!(benches);
