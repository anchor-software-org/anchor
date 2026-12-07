//! Hegel-inspired stateful property-based testing (PBT) gauntlet for Anchor v2:
//! - Model-checked `PeerTable` state machine over arbitrary randomized operation traces
//! - Wire framing (`ANCR 2.0`, `StreamHeader`, `ControlEnvelope`, `PairingInvitation`)
//!   boundary & panic-freedom properties

use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, SocketAddr},
};

use anchor_sdk::{
    CONTROL_MAGIC, ControlRecordBuffer, DialDirection, INVITATION_ID_BYTES, InstallDecision,
    LinkKind, LinkPreference, MAX_CONTROL_RECORD_BYTES, MAX_STREAM_HEADER_BYTES, NODE_ID_BYTES,
    PROTOCOL_MAJOR, PROTOCOL_MINOR, PeerEndpoint, PeerId, PeerTable, ProtocolViolation,
    SHA256_BYTES, SessionGen, TrustState, TrustedPeer, decode_first_control_record,
    decode_stream_header, encode_control_record_into, encode_first_control_record,
    encode_stream_header,
    peer_manager::{reconnect_backoff, simultaneous_dial_winner},
    v2,
    validate_control_envelope, validate_pairing_invitation,
};
use proptest::prelude::*;
use sha2::{Digest, Sha256};

// ── 1. Stateful PeerTable Model-Checking PBT ────────────────────────────────

#[derive(Clone, Debug)]
enum Op {
    AddTrusted {
        peer_idx: u8,
        fp_seed: u8,
    },
    RecordAddress {
        peer_idx: u8,
        port: u16,
        is_bt: bool,
        kind_idx: u8,
        ts: u64,
    },
    InstallSession {
        peer_idx: u8,
        fp_seed: u8,
        outbound: bool,
        kind_idx: u8,
    },
    MarkDisconnected {
        peer_idx: u8,
        gen_offset: i8,
    },
    Revoke {
        peer_idx: u8,
    },
    SetConnecting {
        peer_idx: u8,
        connecting: bool,
    },
    StartPairingPending {
        peer_idx: u8,
    },
}

fn kind_from_idx(idx: u8, is_bt: bool) -> LinkKind {
    if is_bt {
        return LinkKind::Bluetooth;
    }
    match idx % 4 {
        0 => LinkKind::UsbTether,
        1 => LinkKind::LanWifi,
        2 => LinkKind::Overlay,
        _ => LinkKind::Manual,
    }
}

fn peer_id(idx: u8) -> PeerId {
    PeerId([idx % 5 + 1; NODE_ID_BYTES])
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0u8..5, 1u8..4).prop_map(|(peer_idx, fp_seed)| Op::AddTrusted { peer_idx, fp_seed }),
        (0u8..5, 5000u16..5010, any::<bool>(), 0u8..4, 1u64..1000).prop_map(
            |(peer_idx, port, is_bt, kind_idx, ts)| Op::RecordAddress {
                peer_idx,
                port,
                is_bt,
                kind_idx,
                ts,
            }
        ),
        (0u8..5, 1u8..4, any::<bool>(), 0u8..5).prop_map(|(peer_idx, fp_seed, outbound, kind_idx)| {
            Op::InstallSession {
                peer_idx,
                fp_seed,
                outbound,
                kind_idx,
            }
        }),
        (0u8..5, -2i8..=2).prop_map(|(peer_idx, gen_offset)| Op::MarkDisconnected {
            peer_idx,
            gen_offset,
        }),
        (0u8..5).prop_map(|peer_idx| Op::Revoke { peer_idx }),
        (0u8..5, any::<bool>()).prop_map(|(peer_idx, connecting)| Op::SetConnecting {
            peer_idx,
            connecting,
        }),
        (0u8..5).prop_map(|peer_idx| Op::StartPairingPending { peer_idx }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(120))]

    #[test]
    fn peer_table_state_machine_preserves_all_security_and_routing_invariants(
        ops in prop::collection::vec(op_strategy(), 1..80)
    ) {
        let local_id = PeerId([0x03; NODE_ID_BYTES]);
        let mut table = PeerTable::new(local_id);

        // Reference oracle state
        let mut oracle_trust: HashMap<PeerId, TrustState> = HashMap::new();
        let mut oracle_fp: HashMap<PeerId, [u8; SHA256_BYTES]> = HashMap::new();
        let mut last_gen: HashMap<PeerId, u64> = HashMap::new();

        for op in ops {
            match op {
                Op::AddTrusted { peer_idx, fp_seed } => {
                    let id = peer_id(peer_idx);
                    let fp = [fp_seed; SHA256_BYTES];
                    table.add_trusted(TrustedPeer {
                        id,
                        display_name: format!("P{peer_idx}"),
                        device_kind: v2::DeviceKind::Phone as i32,
                        certificate_fingerprint: fp,
                        server_name: "anchor.local".into(),
                    });
                    oracle_trust.insert(id, TrustState::Trusted);
                    oracle_fp.insert(id, fp);
                }
                Op::RecordAddress { peer_idx, port, is_bt, kind_idx, ts } => {
                    let id = peer_id(peer_idx);
                    let kind = kind_from_idx(kind_idx, is_bt);
                    let endpoint = if is_bt {
                        PeerEndpoint::BluetoothRfcomm { mac: [peer_idx; 6], channel: (port % 30) as u8 }
                    } else {
                        PeerEndpoint::Udp(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port))
                    };
                    let trust_before = table.snapshot(id).map(|s| s.trust);
                    table.record_address(id, Some("Discovered".into()), Some(2), endpoint, kind, ts);
                    if let Some(snap_after) = table.snapshot(id) {
                        // Invariant: discovery NEVER upgrades trust (including Revoked -> Trusted).
                        if let Some(before) = trust_before {
                            prop_assert_eq!(snap_after.trust, before);
                        } else {
                            prop_assert_eq!(snap_after.trust, TrustState::Untrusted);
                        }
                    } else {
                        // The only valid reason `record_address` ignores an unknown ID is when
                        // that ID collides with an existing trusted peer's certificate fingerprint
                        // (stale/legacy mDNS guard).
                        prop_assert!(trust_before.is_none());
                        prop_assert!(
                            oracle_trust.iter().any(|(tid, st)| *st == TrustState::Trusted
                                && oracle_fp.get(tid) == Some(&id.0)),
                            "unknown peer was dropped without a trusted cert-fingerprint collision"
                        );
                    }
                }
                Op::InstallSession { peer_idx, fp_seed, outbound, kind_idx } => {
                    let id = peer_id(peer_idx);
                    let fp = [fp_seed; SHA256_BYTES];
                    let dir = if outbound { DialDirection::Outbound } else { DialDirection::Inbound };
                    let link = if kind_idx == 4 { LinkKind::Bluetooth } else { kind_from_idx(kind_idx, false) };

                    let (decision, _) = table.install_session(id, fp, dir, link, vec![], None);
                    let expected_trusted = oracle_trust.get(&id) == Some(&TrustState::Trusted);
                    let expected_fp_ok = oracle_fp.get(&id) == Some(&fp);

                    if !expected_trusted || !expected_fp_ok {
                        // Invariant: untrusted, revoked, or wrong-pin peers are ALWAYS rejected.
                        prop_assert_eq!(decision, InstallDecision::Rejected);
                    } else if let InstallDecision::Installed { generation, .. } = decision {
                        if let Some(&prev) = last_gen.get(&id) {
                            prop_assert!(generation.0 > prev, "SessionGen must be strictly monotonic");
                        }
                        last_gen.insert(id, generation.0);
                    }
                }
                Op::MarkDisconnected { peer_idx, gen_offset } => {
                    let id = peer_id(peer_idx);
                    let base = last_gen.get(&id).copied().unwrap_or(1);
                    let target_gen = SessionGen(base.saturating_add_signed(i64::from(gen_offset)));
                    let current_quic = table.select_link(id, LinkPreference::QuicOnly);
                    let current_bt = table.select_link(id, LinkPreference::BluetoothOnly);

                    let removed = table.mark_disconnected(id, target_gen);
                    let matched_any = current_quic.is_some_and(|(g, _)| g == target_gen)
                        || current_bt.is_some_and(|(g, _)| g == target_gen);
                    // Invariant: stale generation disconnects NEVER remove an active link.
                    prop_assert_eq!(removed, matched_any);
                }
                Op::Revoke { peer_idx } => {
                    let id = peer_id(peer_idx);
                    let had_peer = table.snapshot(id).is_some();
                    table.revoke(id);
                    if had_peer {
                        oracle_trust.insert(id, TrustState::Revoked);
                        oracle_fp.remove(&id);
                        let snap = table.snapshot(id).unwrap();
                        prop_assert_eq!(snap.trust, TrustState::Revoked);
                        prop_assert!(snap.active_links.is_empty());
                        prop_assert!(!matches!(
                            snap.connection,
                            anchor_sdk::PeerConnectionState::Connecting
                        ));
                    }
                }
                Op::SetConnecting { peer_idx, connecting } => {
                    let id = peer_id(peer_idx);
                    table.set_connecting(id, connecting);
                    if let Some(snap) = table.snapshot(id)
                        && snap.trust != TrustState::Trusted
                    {
                        prop_assert!(!matches!(
                            snap.connection,
                            anchor_sdk::PeerConnectionState::Connecting
                        ));
                    }
                }
                Op::StartPairingPending { peer_idx } => {
                    let id = peer_id(peer_idx);
                    let before = table.snapshot(id).map(|s| s.trust);
                    table.set_pairing_pending(id);
                    let after = table.snapshot(id).map(|s| s.trust);
                    match before {
                        Some(TrustState::Untrusted) => {
                            prop_assert_eq!(after, Some(TrustState::PairingPending));
                            oracle_trust.insert(id, TrustState::PairingPending);
                        }
                        other => {
                            // Never downgrades Trusted or resurrects Revoked.
                            prop_assert_eq!(after, other);
                        }
                    }
                }
            }

            // Global invariants checked after EVERY step:
            for snap in table.snapshots() {
                // 1. Untrusted / Revoked peers never hold active links.
                if snap.trust != TrustState::Trusted {
                    prop_assert!(snap.active_links.is_empty());
                }
                // 2. Candidate addresses have no duplicates and are sorted by LinkKind priority.
                let mut seen_eps = HashSet::new();
                for win in snap.addresses.windows(2) {
                    prop_assert!(win[0].kind <= win[1].kind, "addresses must stay priority-sorted");
                }
                for a in &snap.addresses {
                    prop_assert!(seen_eps.insert(a.endpoint), "duplicate candidate endpoint");
                }
                // 3. LinkPreference routing guarantees hold.
                if let Some((_, link)) = table.select_link(snap.id, LinkPreference::QuicOnly) {
                    prop_assert!(link.is_quic());
                }
                if let Some((_, link)) = table.select_link(snap.id, LinkPreference::BluetoothOnly) {
                    prop_assert!(link.is_bluetooth());
                }
            }
        }
    }

    #[test]
    fn simultaneous_dial_tie_breaker_is_always_antisymmetric_for_distinct_peers(
        a in any::<[u8; NODE_ID_BYTES]>(),
        b in any::<[u8; NODE_ID_BYTES]>(),
    ) {
        prop_assume!(a != b);
        let pa = PeerId(a);
        let pb = PeerId(b);
        prop_assert_ne!(simultaneous_dial_winner(pa, pb), simultaneous_dial_winner(pb, pa));
    }

    #[test]
    fn reconnect_backoff_is_always_bounded_between_187ms_and_30s(
        attempt in 0u32..50,
        jitter in -1.0f64..2.0f64,
    ) {
        let dur = reconnect_backoff(attempt, jitter);
        prop_assert!(dur.as_millis() >= 187);
        prop_assert!(dur.as_millis() <= 30_000);
    }

    // ── 2. Wire Framing & Boundary Fuzz/PBT ─────────────────────────────────

    #[test]
    fn arbitrary_bytes_never_panic_control_or_stream_header_decoders(
        raw in prop::collection::vec(any::<u8>(), 0..256)
    ) {
        let _ = decode_first_control_record(&raw);
        let _ = decode_stream_header(&raw);
    }

    #[test]
    fn stream_header_round_trips_for_all_valid_inputs(
        cap_id in 1u64..u64::MAX,
        suffix in "[a-zA-Z0-9._/-]{1,80}",
    ) {
        let header = v2::StreamHeader {
            capability_session_id: cap_id,
            payload_type_url: format!("type.googleapis.com/anchor.v2.{suffix}"),
        };
        let encoded = encode_stream_header(&header).unwrap();
        let (decoded, consumed) = decode_stream_header(&encoded).unwrap();
        prop_assert_eq!(decoded, header);
        prop_assert_eq!(consumed, encoded.len());
    }

    #[test]
    fn oversized_stream_header_is_always_rejected(
        extra in (MAX_STREAM_HEADER_BYTES + 1)..(MAX_STREAM_HEADER_BYTES + 256)
    ) {
        let header = v2::StreamHeader {
            capability_session_id: 1,
            payload_type_url: "a".repeat(extra),
        };
        prop_assert_eq!(
            encode_stream_header(&header),
            Err(ProtocolViolation::StreamHeaderTooLarge)
        );
    }

    #[test]
    fn ambiguous_request_and_response_correlation_is_always_rejected(
        req_id in 1u64..u64::MAX,
        resp_to in 1u64..u64::MAX,
    ) {
        let env = v2::ControlEnvelope {
            request_id: req_id,
            response_to: resp_to,
            body: Some(v2::control_envelope::Body::Ping(v2::Ping { nonce: 1 })),
        };
        prop_assert_eq!(
            validate_control_envelope(&env),
            Err(ProtocolViolation::AmbiguousCorrelation)
        );
    }

    #[test]
    fn pairing_invitation_rejects_expired_or_tampered_certificates(
        now_ms in 1000u64..1_000_000,
        delta in 0u64..1000,
        cert_len in 16usize..256,
        flip_idx in 0usize..16,
    ) {
        let cert = vec![0x5Au8; cert_len];
        let fp = Sha256::digest(&cert).to_vec();
        let mut expired = v2::PairingInvitation {
            protocol_version: Some(v2::ProtocolVersion {
                major: u32::from(PROTOCOL_MAJOR),
                minor: u32::from(PROTOCOL_MINOR),
            }),
            invitation_id: vec![1; INVITATION_ID_BYTES],
            endpoint: "192.0.2.5:5027".into(),
            inviter_node_id: Some(v2::NodeId { value: vec![2; NODE_ID_BYTES] }),
            inviter_certificate_fingerprint: fp.clone(),
            expires_at_unix_ms: now_ms - delta,
            pairing_nonce: vec![3; SHA256_BYTES],
            inviter_certificate_der: cert.clone(),
        };
        prop_assert_eq!(
            validate_pairing_invitation(&expired, now_ms),
            Err(ProtocolViolation::InvitationExpired)
        );

        // Make it unexpired, then flip 1 bit in the cert DER -> must fail pin check.
        expired.expires_at_unix_ms = now_ms + 5000;
        prop_assert_eq!(validate_pairing_invitation(&expired, now_ms), Ok(()));
        expired.inviter_certificate_der[flip_idx] ^= 0x01;
        prop_assert_eq!(
            validate_pairing_invitation(&expired, now_ms),
            Err(ProtocolViolation::CertificateFingerprintMismatch)
        );
    }

    #[test]
    fn control_preface_rejects_wrong_major_or_future_minor(
        bad_major in (0u8..=255).prop_filter("not current major", |m| *m != PROTOCOL_MAJOR),
        future_minor in (PROTOCOL_MINOR + 1)..=255u8,
    ) {
        let env = v2::ControlEnvelope {
            request_id: 0,
            response_to: 0,
            body: Some(v2::control_envelope::Body::PairingReject(v2::PairingReject {})),
        };
        let mut frame = encode_first_control_record(&env).unwrap();
        frame[CONTROL_MAGIC.len()] = bad_major;
        prop_assert_eq!(
            decode_first_control_record(&frame),
            Err(ProtocolViolation::UnsupportedControlVersion {
                major: bad_major,
                minor: PROTOCOL_MINOR,
            })
        );
        frame[CONTROL_MAGIC.len()] = PROTOCOL_MAJOR;
        frame[CONTROL_MAGIC.len() + 1] = future_minor;
        prop_assert_eq!(
            decode_first_control_record(&frame),
            Err(ProtocolViolation::UnsupportedControlVersion {
                major: PROTOCOL_MAJOR,
                minor: future_minor,
            })
        );
    }

    // ── 3. Latency-Optimization PBTs (Buffered Reader & Zero-Alloc Writer) ──

    #[test]
    fn buffered_control_reader_handles_arbitrary_chunk_splits_and_reusable_scratch(
        records in prop::collection::vec(
            (1u64..10_000, prop::collection::vec(any::<u8>(), 0..512)),
            1..24,
        ),
        chunk_sizes in prop::collection::vec(1usize..64, 1..64),
    ) {
        let mut scratch = Vec::new();
        let mut wire_stream = Vec::new();
        let mut expected = Vec::with_capacity(records.len());

        for (idx, (nonce, payload)) in records.into_iter().enumerate() {
            let env = if idx % 2 == 0 {
                v2::ControlEnvelope {
                    request_id: nonce,
                    response_to: 0,
                    body: Some(v2::control_envelope::Body::Ping(v2::Ping { nonce })),
                }
            } else {
                v2::ControlEnvelope {
                    request_id: 0,
                    response_to: 0,
                    body: Some(v2::control_envelope::Body::CapabilityRecord(
                        v2::CapabilityRecord {
                            capability_session_id: 1,
                            type_url: "type.googleapis.com/anchor.v2.test".into(),
                            payload,
                        },
                    )),
                }
            };
            encode_control_record_into(&env, &mut scratch).unwrap();
            wire_stream.extend_from_slice(&scratch);
            expected.push(env);
        }

        // Feed wire_stream into ControlRecordBuffer using arbitrary chunk splits
        // (including 1-byte chunks splitting varints and protobuf frames).
        let mut reader = ControlRecordBuffer::new();
        let mut decoded = Vec::new();
        let mut offset = 0usize;
        let mut ci = 0usize;
        while offset < wire_stream.len() {
            let step = chunk_sizes[ci % chunk_sizes.len()];
            ci += 1;
            let end = (offset + step).min(wire_stream.len());
            reader.push(&wire_stream[offset..end]);
            offset = end;
            while let Some(env) = reader.try_pop().unwrap() {
                decoded.push(env);
            }
        }

        prop_assert_eq!(decoded, expected);
        prop_assert_eq!(reader.try_pop().unwrap(), None);
    }

    #[test]
    fn buffered_control_reader_rejects_oversized_length_varint_immediately(
        oversize in (MAX_CONTROL_RECORD_BYTES as u64 + 1)..(MAX_CONTROL_RECORD_BYTES as u64 + 1_000_000)
    ) {
        let mut varint = Vec::new();
        let mut v = oversize;
        while v >= 0x80 {
            varint.push(((v as u8) & 0x7f) | 0x80);
            v >>= 7;
        }
        varint.push(v as u8);
        let mut reader = ControlRecordBuffer::new();
        reader.push(&varint);
        prop_assert_eq!(reader.try_pop(), Err(ProtocolViolation::ControlRecordTooLarge));
    }

    // ── 4. Stateful PairingController PBT ───────────────────────────────────

    #[test]
    fn pairing_controller_state_machine_enforces_single_approval_and_store_atomicity(
        steps in prop::collection::vec(0u8..5, 1..40),
        fp_byte in any::<u8>(),
    ) {
        use anchor_sdk::pairing::{PairedPeer, PairedPeerStore, PairingController, PairingState, PairingStateError};

        struct MockStore {
            fail: bool,
            saves: Vec<PairedPeer>,
        }
        impl PairedPeerStore for MockStore {
            type Error = ();
            fn save(&mut self, peer: &PairedPeer) -> Result<(), Self::Error> {
                if self.fail {
                    Err(())
                } else {
                    self.saves.push(peer.clone());
                    Ok(())
                }
            }
        }

        let valid_hello = v2::PairingHello {
            invitation_id: vec![1; INVITATION_ID_BYTES],
            node_id: Some(v2::NodeId { value: vec![9; NODE_ID_BYTES] }),
            display: Some(v2::PeerDisplayInfo {
                display_name: "Phone".into(),
                device_kind: v2::DeviceKind::Phone as i32,
            }),
            transcript_hash: vec![7; SHA256_BYTES],
        };
        let invalid_hello = v2::PairingHello {
            invitation_id: vec![],
            node_id: Some(v2::NodeId { value: vec![9; 3] }), // wrong length
            display: None,
            transcript_hash: vec![],
        };

        let mut controller = PairingController::default();
        let mut store = MockStore { fail: false, saves: Vec::new() };
        let mut expected_saves = 0usize;

        for step in steps {
            match step {
                0 => {
                    // Valid hello transitions to AwaitingUser without writing to store.
                    prop_assert!(controller.receive_hello(&valid_hello, [fp_byte; SHA256_BYTES]).is_ok());
                    prop_assert!(matches!(controller.state(), PairingState::AwaitingUser(_)));
                }
                1 => {
                    // Invalid hello is rejected and never alters save count.
                    prop_assert!(matches!(
                        controller.receive_hello(&invalid_hello, [fp_byte; SHA256_BYTES]),
                        Err(PairingStateError::InvalidHello(_))
                    ));
                }
                2 => {
                    // Approve with healthy store: succeeds iff AwaitingUser.
                    store.fail = false;
                    let was_awaiting = matches!(controller.state(), PairingState::AwaitingUser(_));
                    let res = controller.approve(&mut store);
                    if was_awaiting {
                        prop_assert!(res.is_ok());
                        prop_assert!(matches!(controller.state(), PairingState::Paired(_)));
                        expected_saves += 1;
                    } else {
                        prop_assert_eq!(res, Err(PairingStateError::NotAwaitingUser));
                    }
                }
                3 => {
                    // Approve with failing store: must stay AwaitingUser and never increment saves.
                    store.fail = true;
                    let was_awaiting = matches!(controller.state(), PairingState::AwaitingUser(_));
                    let res = controller.approve(&mut store);
                    if was_awaiting {
                        prop_assert_eq!(res, Err(PairingStateError::StoreFailed));
                        prop_assert!(matches!(controller.state(), PairingState::AwaitingUser(_)));
                    } else {
                        prop_assert_eq!(res, Err(PairingStateError::NotAwaitingUser));
                    }
                }
                _ => {
                    // Reject: succeeds iff AwaitingUser, never writes to store.
                    let was_awaiting = matches!(controller.state(), PairingState::AwaitingUser(_));
                    let res = controller.reject();
                    if was_awaiting {
                        prop_assert!(res.is_ok());
                        prop_assert_eq!(controller.state(), &PairingState::Rejected);
                    } else {
                        prop_assert_eq!(res, Err(PairingStateError::NotAwaitingUser));
                    }
                }
            }
            prop_assert_eq!(store.saves.len(), expected_saves);
        }
    }

    // ── 5. Two-Node Adversarial Reconnect / Crash / Zombie / Simultaneous Dial PBT ─

    #[test]
    fn two_node_reconnect_crash_zombie_and_simultaneous_dial_pbt(
        a_byte in 1u8..=250u8,
        b_delta in 1u8..=5u8,
        ops in prop::collection::vec(0u8..8u8, 1..60),
    ) {
        let a_id = PeerId([a_byte; NODE_ID_BYTES]);
        let b_id = PeerId([a_byte.wrapping_add(b_delta); NODE_ID_BYTES]);
        prop_assume!(a_id != b_id);

        let a_fp = [0xA1; SHA256_BYTES];
        let b_fp = [0xB2; SHA256_BYTES];

        let mut table_a = PeerTable::new(a_id);
        let mut table_b = PeerTable::new(b_id);
        table_a.add_trusted(TrustedPeer {
            id: b_id,
            display_name: "B".into(),
            device_kind: 2,
            certificate_fingerprint: b_fp,
            server_name: "anchor.local".into(),
        });
        table_b.add_trusted(TrustedPeer {
            id: a_id,
            display_name: "A".into(),
            device_kind: 1,
            certificate_fingerprint: a_fp,
            server_name: "anchor.local".into(),
        });

        let mut inc_a: u64 = 100;
        let mut seq_a: u64 = 1;
        let mut inc_b: u64 = 200;
        let mut seq_b: u64 = 1;
        let mut old_gens_a: Vec<SessionGen> = Vec::new();
        let mut old_gens_b: Vec<SessionGen> = Vec::new();

        for op in ops {
            match op {
                // 0: Simultaneous dial (same incarnation & dial_seq on both sides!)
                0 => {
                    let (dec_a_out, _) = table_a.install_session_with_epoch(
                        b_id, b_fp, DialDirection::Outbound, LinkKind::LanWifi, vec![], None, inc_b, seq_b,
                    );
                    let (dec_b_out, _) = table_b.install_session_with_epoch(
                        a_id, a_fp, DialDirection::Outbound, LinkKind::LanWifi, vec![], None, inc_a, seq_a,
                    );
                    let (dec_a_in, _) = table_a.install_session_with_epoch(
                        b_id, b_fp, DialDirection::Inbound, LinkKind::LanWifi, vec![], None, inc_b, seq_b,
                    );
                    let (dec_b_in, _) = table_b.install_session_with_epoch(
                        a_id, a_fp, DialDirection::Inbound, LinkKind::LanWifi, vec![], None, inc_a, seq_a,
                    );
                    if let InstallDecision::Installed { replaced: Some(r), .. } = dec_a_out { old_gens_a.push(r); }
                    if let InstallDecision::Installed { replaced: Some(r), .. } = dec_b_out { old_gens_b.push(r); }
                    if let InstallDecision::Installed { replaced: Some(r), .. } = dec_a_in { old_gens_a.push(r); }
                    if let InstallDecision::Installed { replaced: Some(r), .. } = dec_b_in { old_gens_b.push(r); }

                    let a_in_won = matches!(dec_a_in, InstallDecision::Installed { .. });
                    let b_in_won = matches!(dec_b_in, InstallDecision::Installed { .. });
                    prop_assert!(a_in_won ^ b_in_won, "simultaneous dial must converge to 1 session");
                }
                // 1: B silently crashes (A keeps zombie), B restarts with new incarnation and dials A.
                1 => {
                    table_b = PeerTable::new(b_id);
                    old_gens_b.clear();
                    table_b.add_trusted(TrustedPeer {
                        id: a_id,
                        display_name: "A".into(),
                        device_kind: 1,
                        certificate_fingerprint: a_fp,
                        server_name: "anchor.local".into(),
                    });
                    inc_b += 1;
                    seq_b = 1;
                    let (dec_a, _) = table_a.install_session_with_epoch(
                        b_id, b_fp, DialDirection::Inbound, LinkKind::LanWifi, vec![], None, inc_b, seq_b,
                    );
                    let (dec_b, _) = table_b.install_session_with_epoch(
                        a_id, a_fp, DialDirection::Outbound, LinkKind::LanWifi, vec![], None, inc_a, seq_a,
                    );
                    prop_assert!(matches!(dec_a, InstallDecision::Installed { .. }), "expected Installed");
                    prop_assert!(matches!(dec_b, InstallDecision::Installed { .. }), "expected Installed");
                    if let InstallDecision::Installed { replaced: Some(r), .. } = dec_a { old_gens_a.push(r); }
                }
                // 2: A silently crashes (B keeps zombie), A restarts with new incarnation and dials B.
                2 => {
                    table_a = PeerTable::new(a_id);
                    old_gens_a.clear();
                    table_a.add_trusted(TrustedPeer {
                        id: b_id,
                        display_name: "B".into(),
                        device_kind: 2,
                        certificate_fingerprint: b_fp,
                        server_name: "anchor.local".into(),
                    });
                    inc_a += 1;
                    seq_a = 1;
                    let (dec_b, _) = table_b.install_session_with_epoch(
                        a_id, a_fp, DialDirection::Inbound, LinkKind::LanWifi, vec![], None, inc_a, seq_a,
                    );
                    let (dec_a, _) = table_a.install_session_with_epoch(
                        b_id, b_fp, DialDirection::Outbound, LinkKind::LanWifi, vec![], None, inc_b, seq_b,
                    );
                    prop_assert!(matches!(dec_b, InstallDecision::Installed { .. }), "expected Installed");
                    prop_assert!(matches!(dec_a, InstallDecision::Installed { .. }), "expected Installed");
                    if let InstallDecision::Installed { replaced: Some(r), .. } = dec_b { old_gens_b.push(r); }
                }
                // 3: Half-open Wi-Fi drop on B (B's socket drops, A keeps zombie!) -> B bumps dial_seq and dials A.
                3 => {
                    if let Some((old_b_gen, _)) = table_b.select_link(a_id, LinkPreference::QuicOnly) {
                        table_b.mark_disconnected(a_id, old_b_gen);
                    }
                    seq_b += 1;
                    let (dec_a, _) = table_a.install_session_with_epoch(
                        b_id, b_fp, DialDirection::Inbound, LinkKind::LanWifi, vec![], None, inc_b, seq_b,
                    );
                    let (dec_b, _) = table_b.install_session_with_epoch(
                        a_id, a_fp, DialDirection::Outbound, LinkKind::LanWifi, vec![], None, inc_a, seq_a,
                    );
                    prop_assert!(matches!(dec_a, InstallDecision::Installed { .. }), "expected Installed");
                    prop_assert!(matches!(dec_b, InstallDecision::Installed { .. }), "expected Installed");
                    if let InstallDecision::Installed { replaced: Some(r), .. } = dec_a { old_gens_a.push(r); }
                }
                // 4: Half-open Wi-Fi drop on A (A's socket drops, B keeps zombie!) -> A bumps dial_seq and dials B.
                4 => {
                    if let Some((old_a_gen, _)) = table_a.select_link(b_id, LinkPreference::QuicOnly) {
                        table_a.mark_disconnected(b_id, old_a_gen);
                    }
                    seq_a += 1;
                    let (dec_b, _) = table_b.install_session_with_epoch(
                        a_id, a_fp, DialDirection::Inbound, LinkKind::LanWifi, vec![], None, inc_a, seq_a,
                    );
                    let (dec_a, _) = table_a.install_session_with_epoch(
                        b_id, b_fp, DialDirection::Outbound, LinkKind::LanWifi, vec![], None, inc_b, seq_b,
                    );
                    prop_assert!(matches!(dec_b, InstallDecision::Installed { .. }), "expected Installed");
                    prop_assert!(matches!(dec_a, InstallDecision::Installed { .. }), "expected Installed");
                    if let InstallDecision::Installed { replaced: Some(r), .. } = dec_b { old_gens_b.push(r); }
                }
                // 5: Delayed stale handshake from old dial_seq arrives late -> MUST be rejected!
                5 => {
                    if seq_b > 1 && table_a.select_link(b_id, LinkPreference::QuicOnly).is_some() {
                        let (dec, _) = table_a.install_session_with_epoch(
                            b_id, b_fp, DialDirection::Inbound, LinkKind::LanWifi, vec![], None, inc_b, seq_b - 1,
                        );
                        prop_assert_eq!(dec, InstallDecision::Rejected);
                    }
                }
                // 6: Stale disconnect callback fires out of order on A -> MUST NEVER evict live session!
                6 => {
                    if let Some(stale) = old_gens_a.pop() {
                        let before = table_a.select_link(b_id, LinkPreference::QuicOnly);
                        prop_assert!(!table_a.mark_disconnected(b_id, stale));
                        prop_assert_eq!(table_a.select_link(b_id, LinkPreference::QuicOnly), before);
                    }
                }
                // 7: Stale disconnect callback fires out of order on B -> MUST NEVER evict live session!
                _ => {
                    if let Some(stale) = old_gens_b.pop() {
                        let before = table_b.select_link(a_id, LinkPreference::QuicOnly);
                        prop_assert!(!table_b.mark_disconnected(a_id, stale));
                        prop_assert_eq!(table_b.select_link(a_id, LinkPreference::QuicOnly), before);
                    }
                }
            }
        }
    }
}
