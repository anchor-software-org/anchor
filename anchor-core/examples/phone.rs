//! Stands in for a phone, to try a PC's screen and input over the real protocol.
//!
//!     phone ADDRESS FOLDER [ACTION...]
//!
//! Pairs on first use and keeps its identity in FOLDER, with the video it receives in `screen.h264`.
//! Actions run in order: move X Y (0 to 1), click, key HID_USAGE, hold HID_USAGE, text TEXT, scroll STEPS, wait SECONDS.

use std::{error::Error, fs, io::Write, net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use anchor_core::{AnchorCore, CoreConfig, EnvironmentCapabilities, VirtualOutputBackend};
use anchor_sdk::{
    EndpointConfig, EndpointIdentity, LinkKind, LinkPreference, PeerEndpoint, PeerEvent, PeerId, Session,
    SessionEvent, SessionIdentity, input, screen,
    v2::{self, capabilities as caps},
    video_frame::{FRAME_KIND_SCREEN, Reassembler},
};
use prost::Message;
use sha2::{Digest, Sha256};
use tokio::{sync::broadcast::Receiver, time::timeout};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const PATIENCE: Duration = Duration::from_secs(10);
const PC: &str = "io.anchor.desktop";

#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let address: SocketAddr = args.next().ok_or("give the PC's address")?.parse()?;
    let folder = PathBuf::from(args.next().ok_or("give a folder")?);
    fs::create_dir_all(&folder)?;

    let core = start(&folder)?;
    let pc = pair(&core, address, &folder).await?;
    let mut events = core.peers.subscribe();
    core.peers.record_address(pc, PeerEndpoint::Udp(address), LinkKind::LanWifi).await?;
    core.peers.connect(pc).await?;
    let (_, session) = core.peers.session_for(pc, LinkPreference::QuicOnly).await?.ok_or("not connected")?;
    println!("connected");

    let screen = open(&session, &mut events, screen::CAPABILITY_NAME).await?;
    let outputs = wait_for(&mut events, |event| match event {
        SessionEvent::CapabilityRecord { type_url, payload, .. } if type_url == screen::OUTPUT_LIST_TYPE_URL => {
            screen::ScreenOutputList::decode(payload.as_slice()).ok()
        }
        _ => None,
    })
    .await?
    .outputs;
    let output = outputs.first().ok_or("the PC has no screen to show")?;
    println!("screen {} {}x{}", output.display_name, output.width, output.height);

    let (_, flow) = session.request_datagram_flow_open(screen, screen::FRAME_TYPE_URL).await?;
    let start = caps::screen::ScreenStart {
        output_id: output.output_id.clone(),
        ..Default::default()
    };
    session.send_record(screen, screen::START_TYPE_URL, start.encode_to_vec()).await?;

    let mut video = fs::File::create(folder.join("screen.h264"))?;
    let (first_frame, mut has_frame) = tokio::sync::watch::channel(false);
    let frames = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let receiver = tokio::spawn({
        let (session, frames) = (session.clone(), frames.clone());
        async move {
            let mut reassembler = Reassembler::default();
            while let Ok(datagram) = session.recv_datagram_for_flow(flow).await {
                if let Some(frame) = reassembler.add_datagram(&datagram, FRAME_KIND_SCREEN, screen, flow) {
                    video.write_all(&frame).expect("save video");
                    frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    first_frame.send_replace(true);
                }
            }
        }
    });
    timeout(PATIENCE, has_frame.wait_for(|has| *has)).await.map_err(|_| "no picture arrived")??;
    println!("picture arrived");

    let input = open(&session, &mut events, input::CAPABILITY_NAME).await?;
    act(&session, input, args).await?;
    receiver.abort();
    println!("{} frames", frames.load(std::sync::atomic::Ordering::Relaxed));
    core.shutdown().await;
    Ok(())
}

fn start(folder: &std::path::Path) -> Result<AnchorCore> {
    let (cert, key) = (folder.join("cert.pem"), folder.join("key.pem"));
    if !key.exists() {
        let new = rcgen::generate_simple_self_signed(vec!["anchor.local".into()])?;
        fs::write(&cert, new.cert.pem())?;
        fs::write(&key, new.signing_key.serialize_pem())?;
    }
    let identity = EndpointIdentity::from_pem(fs::read_to_string(cert)?, fs::read_to_string(key)?);
    let node_id = Sha256::digest(identity.certificate_der()?).into();
    Ok(AnchorCore::start(CoreConfig {
        endpoint: EndpointConfig {
            bind_address: "127.0.0.1:0".parse()?,
            identity,
            session_identity: SessionIdentity {
                node_id,
                display_name: "Test phone".into(),
                device_kind: v2::DeviceKind::Phone as i32,
                endpoints: vec![v2::EndpointAdvertisement {
                    endpoint_id: "org.anchor.android.companion".into(),
                    capabilities: vec![screen::advertisement(), input::advertisement()],
                }],
            },
        },
        shared_folder: folder.join("received"),
        environment: EnvironmentCapabilities::default(),
        output_backend: Box::new(VirtualOutputBackend::default()),
    })?)
}

/// Pairs with the PC, which has to approve it, unless that was done before.
async fn pair(core: &AnchorCore, address: SocketAddr, folder: &std::path::Path) -> Result<PeerId> {
    let saved = folder.join("trusted_peers.txt");
    if let Some(pc) = anchor_core::trust_store::load_trusted_peers(&saved).into_iter().next() {
        let id = pc.id;
        core.peers.add_trusted_peer(pc).await?;
        return Ok(id);
    }
    println!("waiting for the PC to approve");
    let id = core.peers.pair_address(address).await?;
    anchor_core::trust_store::save_trusted_peers(&saved, &core.peers.trusted_peers().await?)?;
    println!("paired");
    Ok(id)
}

async fn wait_for<T>(
    events: &mut Receiver<PeerEvent>,
    mut wanted: impl FnMut(&SessionEvent) -> Option<T>,
) -> Result<T> {
    let found = timeout(PATIENCE, async {
        loop {
            if let PeerEvent::SessionEvent { event, .. } = events.recv().await?
                && let Some(found) = wanted(&event)
            {
                return Ok::<T, Box<dyn Error>>(found);
            }
        }
    });
    found.await.map_err(|_| "the PC did not answer")?
}

async fn open(session: &Session, events: &mut Receiver<PeerEvent>, name: &str) -> Result<u64> {
    let (request, capability) = session.request_capability_open(PC, name, 1).await?;
    wait_for(events, |event| match event {
        SessionEvent::CapabilityOpened { response_to, .. } if *response_to == request => Some(Ok(capability)),
        SessionEvent::ProtocolError { response_to, message, .. } if *response_to == request => {
            Some(Err(message.clone().into()))
        }
        _ => None,
    })
    .await?
}

async fn act(session: &Session, input: u64, mut args: impl Iterator<Item = String>) -> Result<()> {
    let key = |hid_usage, pressed| {
        let key = caps::input::InputKey { hid_usage, pressed };
        session.send_record(input, input::KEY_TYPE_URL, key.encode_to_vec())
    };
    while let Some(action) = args.next() {
        let mut next = || args.next().ok_or(format!("{action} needs a value"));
        match action.as_str() {
            "move" => {
                let to = caps::input::InputPointerAbsolute {
                    x: (next()?.parse::<f64>()? * 65_535.0) as u32,
                    y: (next()?.parse::<f64>()? * 65_535.0) as u32,
                    target_output_name: String::new(),
                };
                session.send_record(input, input::POINTER_ABSOLUTE_TYPE_URL, to.encode_to_vec()).await?;
            }
            "click" => {
                for pressed in [true, false] {
                    let button = caps::input::InputPointerButton {
                        button: caps::input::PointerButton::Left as i32,
                        pressed,
                    };
                    session.send_record(input, input::POINTER_BUTTON_TYPE_URL, button.encode_to_vec()).await?;
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
            }
            "key" => {
                let usage = next()?.parse()?;
                key(usage, true).await?;
                tokio::time::sleep(Duration::from_millis(80)).await;
                key(usage, false).await?;
            }
            // Stays down until something else lets it go.
            "hold" => key(next()?.parse()?, true).await?,
            "text" => {
                let text = caps::input::InputText { text_utf8: next()? };
                session.send_record(input, input::TEXT_TYPE_URL, text.encode_to_vec()).await?;
            }
            "scroll" => {
                let scroll = caps::input::InputScroll {
                    horizontal_120ths: 0,
                    vertical_120ths: (next()?.parse::<f64>()? * 120.0) as i32,
                };
                session.send_record(input, input::SCROLL_TYPE_URL, scroll.encode_to_vec()).await?;
            }
            "wait" => tokio::time::sleep(Duration::from_secs_f64(next()?.parse()?)).await,
            other => return Err(format!("unknown action {other}").into()),
        }
    }
    Ok(())
}
