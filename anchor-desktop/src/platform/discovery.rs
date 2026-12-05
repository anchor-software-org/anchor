//! Real LAN mDNS (`_anchor._udp.local.`) advertiser + browser and USB tether
//! UDP probe responder (port 5028) feeding `PeersHandle::record_address()`.

use std::{
    collections::HashMap,
    net::{SocketAddr, UdpSocket},
    thread,
};

use anchor_sdk::{LinkKind, NODE_ID_BYTES, PeerEndpoint, PeerId, PeersHandle};
use base64::Engine as _;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::runtime::Handle as TokioHandle;

const MDNS_SERVICE_TYPE: &str = "_anchor._udp.local.";
const PROBE_PORT: u16 = 5028;
const PROBE_REQUEST: &[u8] = b"ANCHOR_PROBE_V1";
const PROBE_REPLY_PREFIX: &[u8] = b"ANCHOR_HERE_V1\n";

pub struct DiscoveryConfig {
    pub node_id: [u8; NODE_ID_BYTES],
    pub display_name: String,
    pub quic_port: u16,
    pub cert_der: Vec<u8>,
}

/// Start mDNS advertise + browse and the USB tether UDP 5028 probe responder.
/// Discovered peers are fed straight into `peers.record_address(...)`.
pub fn start(cfg: DiscoveryConfig, peers: PeersHandle, rt: TokioHandle) {
    let node_id_hex = encode_hex(&cfg.node_id);
    let cert_b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&cfg.cert_der);

    // 1. USB tether directed UDP probe responder (port 5028).
    let probe_reply = {
        let json = serde_json::json!({
            "node_id": node_id_hex,
            "device_id": node_id_hex,
            "device_name": cfg.display_name,
            "port": cfg.quic_port,
            "protocol_major": 2,
            "cert": cert_b64,
        });
        let mut buf = PROBE_REPLY_PREFIX.to_vec();
        buf.extend_from_slice(json.to_string().as_bytes());
        buf
    };
    thread::Builder::new()
        .name("anchor-usb-probe".into())
        .spawn(move || {
            let Ok(sock) = UdpSocket::bind(("0.0.0.0", PROBE_PORT)) else {
                return;
            };
            let mut buf = [0u8; 256];
            while let Ok((len, src)) = sock.recv_from(&mut buf) {
                if buf[..len].starts_with(PROBE_REQUEST) {
                    let _ = sock.send_to(&probe_reply, src);
                }
            }
        })
        .ok();

    // 2. mDNS advertise + browse for `_anchor._udp.local.`.
    let local_id = PeerId(cfg.node_id);
    let display_name = cfg.display_name.clone();
    let quic_port = cfg.quic_port;
    thread::Builder::new()
        .name("anchor-mdns".into())
        .spawn(move || {
            let Ok(daemon) = ServiceDaemon::new() else {
                return;
            };
            let mut props = HashMap::new();
            props.insert("node_id".to_string(), node_id_hex.clone());
            props.insert("device_id".to_string(), node_id_hex.clone());
            props.insert("device_name".to_string(), display_name.clone());
            props.insert("name".to_string(), display_name.clone());
            props.insert("proto".to_string(), "2".to_string());
            for (idx, chunk) in cert_b64.as_bytes().chunks(200).enumerate() {
                if let Ok(s) = std::str::from_utf8(chunk) {
                    props.insert(format!("certificate{idx}"), s.to_string());
                }
            }

            let instance = format!("anchor-{}", &node_id_hex[..12]);
            let host = format!("{instance}.local.");
            if let Ok(info) =
                ServiceInfo::new(MDNS_SERVICE_TYPE, &instance, &host, "", quic_port, props)
            {
                let _ = daemon.register(info.enable_addr_auto());
            }

            if let Ok(receiver) = daemon.browse(MDNS_SERVICE_TYPE) {
                while let Ok(event) = receiver.recv() {
                    if let ServiceEvent::ServiceResolved(info) = event {
                        let Some(hex_id) = info.get_property_val_str("node_id") else {
                            continue;
                        };
                        let Some(raw_id) = decode_node_id(hex_id) else {
                            continue;
                        };
                        let peer_id = PeerId(raw_id);
                        if peer_id == local_id {
                            continue;
                        }
                        let port = info.get_port();
                        let dev_name = info
                            .get_property_val_str("device_name")
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty());
                        for ip in info.get_addresses_v4() {
                            let addr = SocketAddr::new(std::net::IpAddr::V4(*ip), port);
                            let p = peers.clone();
                            let name = dev_name.clone();
                            rt.spawn(async move {
                                let _ = p
                                    .record_discovered(
                                        peer_id,
                                        name,
                                        PeerEndpoint::Udp(addr),
                                        LinkKind::LanWifi,
                                    )
                                    .await;
                            });
                        }
                    }
                }
            }
        })
        .ok();
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn decode_node_id(hex: &str) -> Option<[u8; NODE_ID_BYTES]> {
    if hex.len() != NODE_ID_BYTES * 2 {
        return None;
    }
    let mut out = [0u8; NODE_ID_BYTES];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}
