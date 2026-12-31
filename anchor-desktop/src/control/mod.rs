//! Controlling a running Anchor with `anchor <command>`.
//!
//! The command line parses into a [`Request`], [`client`] sends it over the
//! single-instance socket, and [`server`] checks access and runs it.

pub mod client;
mod handler;
mod pairing;
mod request;
pub mod server;

pub use pairing::WaitingDevices;
pub use request::{Cli, Request};

#[cfg(test)]
mod tests {
    use std::{io::Read, os::unix::net::UnixListener, path::Path, time::Duration};

    use anchor_core::{
        AnchorCore, CliAccess, CoreConfig, EnvironmentCapabilities, VirtualOutputBackend,
    };
    use anchor_sdk::{
        EndpointConfig, EndpointIdentity, LinkKind, PeerEndpoint, PeerId, SessionIdentity,
        TrustedPeer, files, v2,
    };
    use tokio::sync::mpsc::unbounded_channel;

    use super::{
        request::{SettingsAction, StreamAction},
        *,
    };
    use crate::platform::AppCommand;

    fn node(byte: u8, name: &str, folder: &Path) -> (AnchorCore, TrustedPeer) {
        let cert = rcgen::generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
        let identity =
            EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
        let trusted = TrustedPeer {
            id: PeerId([byte; 32]),
            display_name: name.into(),
            device_kind: 0,
            certificate_fingerprint: identity.certificate_fingerprint().unwrap(),
            server_name: "anchor.local".into(),
        };
        let core = AnchorCore::start(CoreConfig {
            endpoint: EndpointConfig {
                bind_address: "127.0.0.1:0".parse().unwrap(),
                identity,
                session_identity: SessionIdentity {
                    node_id: [byte; 32],
                    display_name: name.into(),
                    device_kind: 0,
                    endpoints: vec![v2::EndpointAdvertisement {
                        endpoint_id: "io.anchor.node".into(),
                        capabilities: vec![files::advertisement()],
                    }],
                },
            },
            shared_folder: folder.into(),
            environment: EnvironmentCapabilities::default(),
            output_backend: Box::new(VirtualOutputBackend::default()),
        })
        .unwrap();
        (core, trusted)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn commands_reach_the_app_only_when_turned_on() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("a.sock");
        let received = dir.path().join("received");
        let (pc, pc_trust) = node(1, "PC", dir.path());
        let (tablet, tablet_trust) = node(2, "Tablet", &received);
        let (app, mut window) = unbounded_channel();
        let listener = UnixListener::bind(&socket).unwrap();
        server::spawn(
            listener,
            pc.clone(),
            app,
            &tokio::runtime::Handle::current(),
            None,
        )
        .unwrap();
        let ask = |request: Request| {
            let socket = socket.clone();
            async move {
                tokio::task::spawn_blocking(move || client::ask(&socket, request))
                    .await
                    .unwrap()
            }
        };
        let file = dir.path().join("photo.jpg");
        std::fs::write(&file, "picture").unwrap();
        let send = |file: &Path| Request::Send {
            files: vec![file.into()],
            device: None,
        };

        // Off by default, except for opening Anchor a second time.
        for request in [Request::Status, Request::Quit, send(&file)] {
            assert!(ask(request).await.unwrap_err().contains("is off"));
        }
        assert!(window.try_recv().is_err());
        let mut second_launch = std::os::unix::net::UnixStream::connect(&socket).unwrap();
        std::io::Write::write_all(&mut second_launch, b"show\n").unwrap();
        let mut answer = String::new();
        second_launch.read_to_string(&mut answer).unwrap();
        assert_eq!(answer, "ok\n");
        assert_eq!(window.recv().await, Some(AppCommand::Show));

        pc.system.load_settings(dir.path().join("settings.json"));
        pc.system.update_settings(|s| s.cli_access = CliAccess::Basic);
        assert!(ask(Request::Status).await.unwrap().text.contains("no devices"));
        assert_eq!(ask(send(&file)).await.unwrap_err(), "No device is connected");
        let start = StreamAction::Start { device: None, display: None };
        let start = ask(Request::Stream { action: start }).await;
        assert_eq!(start.unwrap_err(), "No device is connected");
        assert!(ask(Request::Hide).await.unwrap().data.is_object());
        assert_eq!(window.recv().await, Some(AppCommand::Hide));

        let settings = |action| ask(Request::Settings { action });
        let set = |name: &str, value: &str| {
            settings(Some(SettingsAction::Set {
                name: name.into(),
                value: value.into(),
            }))
        };
        let all = settings(None).await.unwrap();
        assert!(all.text.contains("usb_first") && all.data["encode_fps"].is_number());
        assert_eq!(set("link_priority", "wifi_first").await.unwrap().text, "wifi_first");
        assert_eq!(set("encode_fps", "30").await.unwrap().data, 30);
        assert_eq!(pc.system.state().settings.encode_fps, 30);
        assert!(set("encode_fps", "fast").await.is_err());
        for name in handler::WINDOW_ONLY {
            assert!(all.data.get(name).is_some(), "{name} was renamed");
            assert!(set(name, "true").await.unwrap_err().contains("only be changed in"));
        }

        pc.peers.add_trusted_peer(tablet_trust.clone()).await.unwrap();
        tablet.peers.add_trusted_peer(pc_trust).await.unwrap();
        let address = PeerEndpoint::Udp(tablet.peers.local_addr());
        pc.peers
            .record_address(tablet_trust.id, address, LinkKind::LanWifi)
            .await
            .unwrap();
        pc.peers.connect(tablet_trust.id).await.unwrap();

        assert_eq!(
            ask(send(&file)).await.unwrap().text,
            "Sent photo.jpg to Tablet"
        );
        let stream = |action| ask(Request::Stream { action });
        let start = || StreamAction::Start { device: None, display: None };
        let stopped = stream(StreamAction::Stop { device: None }).await.unwrap();
        assert_eq!(stopped.text, "Nothing was streaming to Tablet");
        assert_eq!(stopped.data["was_streaming"], false);
        let no_capture = stream(start()).await.unwrap_err();
        assert!(no_capture.contains("can't capture its screen"), "{no_capture}");
        pc.system.update_environment(|env| {
            env.screen_capture = anchor_core::CapabilityStatus::available("test");
        });
        // This one never opens the stream feature.
        let unable = stream(start()).await.unwrap_err();
        assert!(unable.starts_with("Tablet couldn't start the stream"), "{unable}");
        assert_eq!(ask(Request::Status).await.unwrap().data["streams"], serde_json::json!([]));
        tokio::time::timeout(Duration::from_secs(5), async {
            while std::fs::read(received.join("photo.jpg")).unwrap_or_default() != b"picture" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        // Only the window can pair a device when there is one.
        let pair = ask(Request::Pair { action: None }).await;
        assert!(pair.unwrap_err().contains("window"));

        assert!(ask(send(dir.path())).await.unwrap_err().contains("not a file"));
        let missing = ask(send(&dir.path().join("gone"))).await.unwrap_err();
        assert!(missing.contains("No such file"), "{missing}");

        // Turning it off applies at once.
        pc.system.update_settings(|s| s.cli_access = CliAccess::Off);
        assert!(ask(Request::Devices).await.unwrap_err().contains("is off"));
    }
}
