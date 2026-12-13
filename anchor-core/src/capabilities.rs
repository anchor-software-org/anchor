//! Extensible capability registry for `AnchorCore`.
//!
//! Built-in and third-party capabilities speak the exact same Anchor Protocol
//! v2 contract: a reverse-DNS namespace (`dev.example.lightbulb`), an
//! independent `major` version, and explicit protobuf `record_type_urls`.
//!
//! Implement [`CapabilityProvider`], register it in a [`CapabilityRegistry`],
//! and pass the registry to [`crate::AnchorCore::start_with_providers`]. The
//! registry automatically appends each provider's advertisement to the node's
//! `SessionHello` endpoint and routes inbound `CapabilityOpenRequested`,
//! `CapabilityRecord`, `CapabilityClosed`, and disconnect events to the owning
//! provider.

use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::Arc,
};

use anchor_sdk::{
    LinkPreference, PeerEvent, PeerId, PeersHandle, Session, SessionError, SessionEvent,
    SessionGen, v2,
};
use thiserror::Error;
use tokio::sync::broadcast;

use crate::services::SystemHandle;

/// Heap-allocated future returned by [`CapabilityProvider`] methods.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

type ActiveProviderKey = (PeerId, SessionGen, u64);
type ActiveProviderEntry = (String, Arc<dyn CapabilityProvider>);

/// Error returned when registering a provider in [`CapabilityRegistry`].
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum RegistryError {
    #[error("capability name must be a non-empty reverse-DNS identifier")]
    InvalidName,
    #[error("capability major version must be >= 1")]
    InvalidMajor,
    #[error("capability {name}@{major} is already registered")]
    DuplicateCapability { name: String, major: u32 },
}

/// Active peer/session context passed to [`CapabilityProvider`] callbacks.
#[derive(Clone)]
pub struct CapabilityContext {
    pub peer: PeerId,
    pub generation: SessionGen,
    pub capability_session_id: u64,
    pub endpoint_id: String,
    pub session: Session,
}

impl CapabilityContext {
    /// Send a typed protobuf record back to the peer on this capability session.
    pub async fn send_record(
        &self,
        type_url: impl Into<String>,
        payload: Vec<u8>,
    ) -> Result<(), SessionError> {
        self.session
            .send_record(self.capability_session_id, type_url, payload)
            .await
    }
}

/// Trait implemented by custom (or built-in) Anchor v2 capability providers.
///
/// Providers are registered once at startup via [`CapabilityRegistry`]. The
/// transport and control plane remain completely agnostic to provider payload
/// schemas, enforcing only the advertised `record_type_urls`.
pub trait CapabilityProvider: Send + Sync + 'static {
    /// Advertisement emitted in `SessionHello` (name, major, allowed type URLs,
    /// and whether datagrams are supported).
    fn advertisement(&self) -> v2::CapabilityAdvertisement;

    /// Authorization policy evaluated when an authenticated peer requests to
    /// open this capability. Return `Err((code, message))` to reject with a
    /// protocol error without closing the peer's QUIC session.
    fn on_open(
        &self,
        _ctx: CapabilityContext,
    ) -> BoxFuture<'_, Result<(), (v2::ErrorCode, String)>> {
        Box::pin(async { Ok(()) })
    }

    /// Handle an incoming typed control record for an open capability session.
    fn on_record(
        &self,
        ctx: CapabilityContext,
        type_url: String,
        payload: Vec<u8>,
    ) -> BoxFuture<'_, ()>;

    /// Called when the peer closes this capability session or disconnects.
    fn on_close(
        &self,
        _peer: PeerId,
        _generation: SessionGen,
        _capability_session_id: u64,
    ) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Collection of custom [`CapabilityProvider`]s attached to an `AnchorCore`.
#[derive(Clone, Default)]
pub struct CapabilityRegistry {
    providers: Vec<Arc<dyn CapabilityProvider>>,
}

impl CapabilityRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a capability provider. Rejects empty names, major version 0,
    /// and duplicate `(name, major)` pairs.
    pub fn register<P: CapabilityProvider>(&mut self, provider: P) -> Result<&mut Self, RegistryError> {
        self.register_arc(Arc::new(provider))
    }

    /// Register a pre-wrapped provider `Arc`.
    pub fn register_arc(
        &mut self,
        provider: Arc<dyn CapabilityProvider>,
    ) -> Result<&mut Self, RegistryError> {
        let adv = provider.advertisement();
        if adv.name.trim().is_empty() || !adv.name.contains('.') {
            return Err(RegistryError::InvalidName);
        }
        if adv.major == 0 {
            return Err(RegistryError::InvalidMajor);
        }
        if self.providers.iter().any(|existing| {
            let e = existing.advertisement();
            e.name == adv.name && e.major == adv.major
        }) {
            return Err(RegistryError::DuplicateCapability {
                name: adv.name,
                major: adv.major,
            });
        }
        self.providers.push(provider);
        Ok(self)
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    pub fn len(&self) -> usize {
        self.providers.len()
    }

    /// Advertisements for all registered providers, ready to merge into
    /// `SessionIdentity::endpoints`.
    pub fn advertisements(&self) -> Vec<v2::CapabilityAdvertisement> {
        self.providers.iter().map(|p| p.advertisement()).collect()
    }

    /// Append any registered capability advertisements not already present into
    /// the target endpoint's capability list.
    pub fn merge_into_endpoint(&self, endpoint: &mut v2::EndpointAdvertisement) {
        for adv in self.advertisements() {
            let exists = endpoint
                .capabilities
                .iter()
                .any(|c| c.name == adv.name && c.major == adv.major);
            if !exists {
                endpoint.capabilities.push(adv);
            }
        }
    }

    /// Spawn the single routing task dispatching peer capability events to
    /// registered providers. No-op if the registry is empty.
    pub(crate) fn spawn(self, peers: PeersHandle, system: SystemHandle) {
        if self.providers.is_empty() {
            return;
        }
        let mut by_key: HashMap<(String, u32), Arc<dyn CapabilityProvider>> = HashMap::new();
        for provider in self.providers {
            let adv = provider.advertisement();
            by_key.insert((adv.name, adv.major), provider);
        }

        let mut events = peers.subscribe();
        tokio::spawn(async move {
            let mut active: HashMap<ActiveProviderKey, ActiveProviderEntry> = HashMap::new();

            loop {
                match events.recv().await {
                    Ok(PeerEvent::Disconnected { peer, generation }) => {
                        let closing: Vec<_> = active
                            .keys()
                            .copied()
                            .filter(|(p, g, _)| *p == peer && *g == generation)
                            .collect();
                        for key in closing {
                            if let Some((_, provider)) = active.remove(&key) {
                                provider.on_close(key.0, key.1, key.2).await;
                            }
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event:
                            SessionEvent::CapabilityOpenRequested {
                                request_id,
                                capability_session_id,
                                endpoint_id,
                                capability_name,
                                capability_major,
                            },
                    }) => {
                        let Some(provider) =
                            by_key.get(&(capability_name.clone(), capability_major)).cloned()
                        else {
                            continue;
                        };
                        let Ok(Some((cur_gen, session))) =
                            peers.session_for(peer, LinkPreference::Fastest).await
                        else {
                            continue;
                        };
                        if cur_gen != generation {
                            continue;
                        }
                        let ctx = CapabilityContext {
                            peer,
                            generation,
                            capability_session_id,
                            endpoint_id: endpoint_id.clone(),
                            session: session.clone(),
                        };
                        match provider.on_open(ctx).await {
                            Ok(()) => {
                                match session
                                    .accept_capability_open(
                                        request_id,
                                        capability_session_id,
                                        &endpoint_id,
                                        &capability_name,
                                        capability_major,
                                    )
                                    .await
                                {
                                    Ok(()) => {
                                        active.insert(
                                            (peer, generation, capability_session_id),
                                            (endpoint_id, provider),
                                        );
                                    }
                                    Err(err) => {
                                        system.push_log(format!(
                                            "custom capability {capability_name}@{capability_major} accept failed: {err}"
                                        ));
                                    }
                                }
                            }
                            Err((code, message)) => {
                                let _ = session.reject_request(request_id, code, message).await;
                            }
                        }
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event:
                            SessionEvent::CapabilityRecord {
                                capability_session_id,
                                type_url,
                                payload,
                            },
                    }) => {
                        let Some((endpoint_id, provider)) =
                            active.get(&(peer, generation, capability_session_id)).cloned()
                        else {
                            continue;
                        };
                        let Ok(Some((cur_gen, session))) =
                            peers.session_for(peer, LinkPreference::Fastest).await
                        else {
                            continue;
                        };
                        if cur_gen != generation {
                            continue;
                        }
                        let ctx = CapabilityContext {
                            peer,
                            generation,
                            capability_session_id,
                            endpoint_id,
                            session,
                        };
                        tokio::spawn(async move {
                            provider.on_record(ctx, type_url, payload).await;
                        });
                    }
                    Ok(PeerEvent::SessionEvent {
                        peer,
                        generation,
                        event:
                            SessionEvent::CapabilityClosed {
                                capability_session_id,
                                ..
                            },
                    }) => {
                        if let Some((_, provider)) =
                            active.remove(&(peer, generation, capability_session_id))
                        {
                            tokio::spawn(async move {
                                provider.on_close(peer, generation, capability_session_id).await;
                            });
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        system.push_log(format!(
                            "custom capability router lagged; dropped {skipped} peer events"
                        ));
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                    _ => {}
                }
            }
        });
    }
}

/// Convenience helper for opening a custom capability on a connected peer and
/// waiting for its `CapabilityOpened` / `ProtocolError` response.
pub async fn open_peer_capability(
    peers: &PeersHandle,
    peer: PeerId,
    endpoint_id: &str,
    capability_name: &str,
    capability_major: u32,
) -> Result<(Session, u64), String> {
    let (generation, session) = peers
        .session_for(peer, LinkPreference::Fastest)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "peer not connected".to_string())?;
    let mut rx = peers.subscribe();
    let (request_id, cid) = session
        .request_capability_open(endpoint_id, capability_name, capability_major)
        .await
        .map_err(|e| e.to_string())?;

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "timed out waiting for {capability_name}@{capability_major} open"
            ));
        }
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(PeerEvent::SessionEvent {
                peer: ev_peer,
                generation: ev_gen,
                event:
                    SessionEvent::CapabilityOpened {
                        response_to,
                        capability_session_id,
                    },
            })) if ev_peer == peer
                && ev_gen == generation
                && response_to == request_id
                && capability_session_id == cid =>
            {
                return Ok((session, cid));
            }
            Ok(Ok(PeerEvent::SessionEvent {
                peer: ev_peer,
                generation: ev_gen,
                event:
                    SessionEvent::ProtocolError {
                        response_to,
                        code,
                        message,
                    },
            })) if ev_peer == peer && ev_gen == generation && response_to == request_id => {
                let code_label = v2::ErrorCode::try_from(code)
                    .map(|c| format!("{c:?}"))
                    .unwrap_or_else(|_| code.to_string());
                return Err(format!("peer rejected capability ({code_label}): {message}"));
            }
            Ok(Ok(PeerEvent::Disconnected {
                peer: ev_peer,
                generation: ev_gen,
            })) if ev_peer == peer && ev_gen == generation => {
                return Err("peer disconnected while opening capability".into());
            }
            Ok(Ok(_)) | Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                return Err("peer event stream closed".into());
            }
            Err(_) => {
                return Err(format!(
                    "timed out waiting for {capability_name}@{capability_major} open"
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyProvider {
        name: &'static str,
        major: u32,
    }

    impl CapabilityProvider for DummyProvider {
        fn advertisement(&self) -> v2::CapabilityAdvertisement {
            v2::CapabilityAdvertisement {
                name: self.name.into(),
                major: self.major,
                record_type_urls: vec!["type.googleapis.com/dev.anchor.demo.Ping".into()],
                supports_datagrams: false,
            }
        }

        fn on_record(
            &self,
            _ctx: CapabilityContext,
            _type_url: String,
            _payload: Vec<u8>,
        ) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
    }

    #[test]
    fn registry_validates_names_majors_and_duplicates() {
        let mut reg = CapabilityRegistry::new();
        assert_eq!(
            reg.register(DummyProvider {
                name: "invalid",
                major: 1
            })
            .err(),
            Some(RegistryError::InvalidName)
        );
        assert_eq!(
            reg.register(DummyProvider {
                name: "dev.anchor.demo",
                major: 0
            })
            .err(),
            Some(RegistryError::InvalidMajor)
        );
        reg.register(DummyProvider {
            name: "dev.anchor.demo.lightbulb",
            major: 1,
        })
        .unwrap();
        assert_eq!(
            reg.register(DummyProvider {
                name: "dev.anchor.demo.lightbulb",
                major: 1
            })
            .err(),
            Some(RegistryError::DuplicateCapability {
                name: "dev.anchor.demo.lightbulb".into(),
                major: 1
            })
        );
        // A different major version on the same namespace is allowed.
        reg.register(DummyProvider {
            name: "dev.anchor.demo.lightbulb",
            major: 2,
        })
        .unwrap();
        assert_eq!(reg.len(), 2);
    }

    #[test]
    fn merge_into_endpoint_is_idempotent() {
        let mut reg = CapabilityRegistry::new();
        reg.register(DummyProvider {
            name: "dev.anchor.demo.lightbulb",
            major: 1,
        })
        .unwrap();

        let mut ep = v2::EndpointAdvertisement {
            endpoint_id: "io.anchor.node".into(),
            capabilities: Vec::new(),
        };
        reg.merge_into_endpoint(&mut ep);
        reg.merge_into_endpoint(&mut ep);
        assert_eq!(ep.capabilities.len(), 1);
        assert_eq!(ep.capabilities[0].name, "dev.anchor.demo.lightbulb");
    }
}
