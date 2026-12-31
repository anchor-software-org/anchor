//! LAN mDNS (`_anchor._udp.local.`) advertiser and browser, and the UDP 5028
//! responder that phones use to find this PC over USB tethering. Both follow
//! the user's settings while Anchor runs.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr, UdpSocket},
    thread,
    time::Duration,
};

use anchor_core::{DesktopSettings, LinkPriorityPolicy, SystemHandle};
use anchor_sdk::{LinkKind, NODE_ID_BYTES, PeerEndpoint, PeerId, PeersHandle};
use base64::Engine as _;
use mdns_sd::{IfKind, ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::runtime::Handle as TokioHandle;

const MDNS_SERVICE_TYPE: &str = "_anchor._udp.local.";
const PROBE_PORT: u16 = 5028;
const PROBE_REQUEST: &[u8] = b"ANCHOR_PROBE_V1";
const PROBE_REPLY_PREFIX: &str = "ANCHOR_HERE_V1\n";

pub struct DiscoveryConfig {
    pub node_id: [u8; NODE_ID_BYTES],
    pub display_name: String,
    pub quic_port: u16,
    pub cert_der: Vec<u8>,
}

impl DiscoveryConfig {
    fn certificate(&self) -> String {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&self.cert_der)
    }
}

pub fn start(cfg: DiscoveryConfig, peers: PeersHandle, system: SystemHandle, rt: TokioHandle) {
    let probe_reply = probe_reply(&cfg);
    let probe_system = system.clone();
    thread::Builder::new()
        .name("anchor-usb-probe".into())
        .spawn(move || match UdpSocket::bind(("0.0.0.0", PROBE_PORT)) {
            Ok(socket) => answer_probes(&socket, &probe_reply, &probe_system),
            Err(err) => probe_system.push_log(format!("USB link discovery unavailable: {err}")),
        })
        .ok();

    thread::Builder::new()
        .name("anchor-mdns".into())
        .spawn(move || {
            rt.block_on(while_enabled(
                &system,
                |settings| settings.mdns_discovery,
                || Mdns::start(&cfg, &peers, &rt),
            ));
        })
        .ok();
}

/// Keep what `start` returns for as long as the setting is on.
async fn while_enabled<T>(
    system: &SystemHandle,
    enabled: impl Fn(&DesktopSettings) -> bool,
    start: impl Fn() -> Option<T>,
) {
    let mut changes = system.watch();
    let mut running = None;
    loop {
        let on = enabled(&changes.borrow_and_update().settings);
        if !on {
            running = None;
        } else if running.is_none() {
            running = start();
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

fn probe_reply(cfg: &DiscoveryConfig) -> serde_json::Value {
    let id = encode_hex(&cfg.node_id);
    serde_json::json!({
        "node_id": id,
        "device_id": id,
        "device_name": cfg.display_name,
        "port": cfg.quic_port,
        "protocol_major": 2,
        "certificate": cfg.certificate(),
    })
}

fn answer_probes(socket: &UdpSocket, reply: &serde_json::Value, system: &SystemHandle) {
    let mut buf = [0u8; 256];
    while let Ok((len, src)) = socket.recv_from(&mut buf) {
        let settings = system.state().settings;
        if !settings.usb_probe_discovery || !buf[..len].starts_with(PROBE_REQUEST) {
            continue;
        }
        let mut reply = reply.clone();
        reply["prefer_usb"] = (settings.link_priority == LinkPriorityPolicy::UsbFirst).into();
        let _ = socket.send_to(format!("{PROBE_REPLY_PREFIX}{reply}").as_bytes(), src);
    }
}

/// Announces this PC and records the devices it finds, until dropped.
struct Mdns {
    daemon: ServiceDaemon,
    service: String,
}

impl Mdns {
    fn start(cfg: &DiscoveryConfig, peers: &PeersHandle, rt: &TokioHandle) -> Option<Self> {
        let daemon = ServiceDaemon::new().ok()?;
        // Android stops looking after the first answer, and phones connect over IPv4.
        let _ = daemon.disable_interface(IfKind::IPv6);
        let id = encode_hex(&cfg.node_id);
        let mut props = HashMap::from([
            ("node_id".to_string(), id.clone()),
            ("device_id".to_string(), id.clone()),
            ("device_name".to_string(), cfg.display_name.clone()),
            ("name".to_string(), cfg.display_name.clone()),
            ("proto".to_string(), "2".to_string()),
        ]);
        for (idx, chunk) in cfg.certificate().as_bytes().chunks(200).enumerate() {
            let chunk = String::from_utf8_lossy(chunk).into_owned();
            props.insert(format!("certificate{idx}"), chunk);
        }

        let instance = format!("anchor-{}", &id[..12]);
        let host = format!("{instance}.local.");
        if let Ok(info) =
            ServiceInfo::new(MDNS_SERVICE_TYPE, &instance, &host, "", cfg.quic_port, props)
        {
            let _ = daemon.register(info.enable_addr_auto());
        }

        if let Ok(events) = daemon.browse(MDNS_SERVICE_TYPE) {
            let (local_id, peers) = (PeerId(cfg.node_id), peers.clone());
            rt.spawn(async move {
                while let Ok(event) = events.recv_async().await {
                    if let ServiceEvent::ServiceResolved(info) = event {
                        record_found(&info, local_id, &peers).await;
                    }
                }
            });
        }
        let service = format!("{instance}.{MDNS_SERVICE_TYPE}");
        Some(Self { daemon, service })
    }
}

impl Drop for Mdns {
    fn drop(&mut self) {
        // Shutting down alone doesn't tell other devices that this PC is gone.
        if let Ok(done) = self.daemon.unregister(&self.service) {
            let _ = done.recv_timeout(Duration::from_secs(1));
        }
        let _ = self.daemon.shutdown();
    }
}

async fn record_found(info: &ResolvedService, local_id: PeerId, peers: &PeersHandle) {
    let Some(id) = info.get_property_val_str("node_id").and_then(decode_node_id) else {
        return;
    };
    if PeerId(id) == local_id {
        return;
    }
    let name = info
        .get_property_val_str("device_name")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    for ip in info.get_addresses_v4() {
        let addr = SocketAddr::new(IpAddr::V4(ip), info.get_port());
        let _ = peers
            .record_discovered(
                PeerId(id),
                name.clone(),
                PeerEndpoint::Udp(addr),
                LinkKind::LanWifi,
            )
            .await;
    }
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

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use anchor_core::EnvironmentCapabilities;

    use super::*;

    fn system() -> SystemHandle {
        SystemHandle::new(EnvironmentCapabilities::default())
    }

    #[test]
    fn usb_probe_follows_the_settings() {
        let cfg = DiscoveryConfig {
            node_id: [7; NODE_ID_BYTES],
            display_name: "studio-pc".into(),
            quic_port: 5027,
            cert_der: vec![1, 2, 3],
        };
        let pc = UdpSocket::bind("127.0.0.1:0").unwrap();
        let pc_addr = pc.local_addr().unwrap();
        let system = system();
        let pc_system = system.clone();
        thread::spawn(move || answer_probes(&pc, &probe_reply(&cfg), &pc_system));

        let phone = UdpSocket::bind("127.0.0.1:0").unwrap();
        let probe = |wait| {
            phone.set_read_timeout(Some(Duration::from_millis(wait))).unwrap();
            phone.send_to(PROBE_REQUEST, pc_addr).unwrap();
            let mut buf = [0; 4096];
            let len = phone.recv(&mut buf).ok()?;
            let text = std::str::from_utf8(&buf[..len]).unwrap();
            let json = text.strip_prefix(PROBE_REPLY_PREFIX).unwrap();
            Some(serde_json::from_str::<serde_json::Value>(json).unwrap())
        };

        let reply = probe(5000).unwrap();
        assert_eq!(reply["device_name"], "studio-pc");
        assert_eq!(reply["certificate"], "AQID");
        assert_eq!(reply["prefer_usb"], true);

        system.update_settings(|s| s.link_priority = LinkPriorityPolicy::WifiFirst);
        assert_eq!(probe(5000).unwrap()["prefer_usb"], false);

        system.update_settings(|s| s.usb_probe_discovery = false);
        assert!(probe(200).is_none());

        system.update_settings(|s| s.usb_probe_discovery = true);
        assert!(probe(5000).is_some());
    }

    #[test]
    fn mdns_runs_only_while_the_setting_is_on() {
        struct Running(Rc<Cell<i32>>);
        impl Drop for Running {
            fn drop(&mut self) {
                self.0.set(self.0.get() - 1);
            }
        }

        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (system, running, starts) = (system(), Rc::new(Cell::new(0)), Cell::new(0));
        let settings = |on| {
            system.update_settings(|s| s.mdns_discovery = on);
            system.push_log("unrelated change");
        };
        rt.block_on(async {
            let follow = while_enabled(
                &system,
                |s| s.mdns_discovery,
                || {
                    starts.set(starts.get() + 1);
                    running.set(running.get() + 1);
                    Some(Running(running.clone()))
                },
            );
            let steps = async {
                for (on, expected_starts) in [(true, 1), (false, 1), (true, 2), (true, 2)] {
                    settings(on);
                    tokio::task::yield_now().await;
                    assert_eq!((running.get(), starts.get()), (on as i32, expected_starts));
                }
            };
            tokio::select! {
                biased;
                _ = follow => unreachable!(),
                _ = steps => {}
            }
        });
    }
}
