//! Symmetric Anchor v2 QUIC endpoint.
//!
//! One `AnchorEndpoint` binds a single UDP socket and supports both outbound
//! `connect()` / `connect_pairing()` and inbound `accept()`, so Linux,
//! Android, and iOS peers share the exact same transport symmetry.

use std::{net::SocketAddr, sync::Arc};

use quinn_proto::HashedConnectionIdGenerator;
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::danger::{ClientCertVerified, ClientCertVerifier},
};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{
    AcceptedSession, PairingSession, SHA256_BYTES, Session, SessionError, SessionIdentity,
    quinn_transport, session::DialSeqs,
};

/// Local TLS leaf certificate + private key material for an `AnchorEndpoint`.
#[derive(Clone, Debug)]
pub struct EndpointIdentity {
    certificate_pem: String,
    private_key_pem: String,
}

impl EndpointIdentity {
    pub fn from_pem(
        certificate_pem: impl Into<String>,
        private_key_pem: impl Into<String>,
    ) -> Self {
        Self {
            certificate_pem: certificate_pem.into(),
            private_key_pem: private_key_pem.into(),
        }
    }

    pub fn certificate_der(&self) -> Result<Vec<u8>, EndpointError> {
        let mut pem = self.certificate_pem.as_bytes();
        rustls_pemfile::certs(&mut pem)
            .next()
            .transpose()
            .map_err(|_| EndpointError::InvalidIdentity("certificate PEM is invalid"))?
            .map(|cert| cert.as_ref().to_vec())
            .ok_or(EndpointError::InvalidIdentity("certificate PEM is empty"))
    }

    pub fn certificate_fingerprint(&self) -> Result<[u8; SHA256_BYTES], EndpointError> {
        let der = self.certificate_der()?;
        Ok(Sha256::digest(&der).into())
    }

    fn cert_and_key(
        &self,
    ) -> Result<(Vec<CertificateDer<'static>>, rustls::pki_types::PrivateKeyDer<'static>), EndpointError>
    {
        let mut cert_pem = self.certificate_pem.as_bytes();
        let certs = rustls_pemfile::certs(&mut cert_pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| EndpointError::InvalidIdentity("certificate PEM is invalid"))?;
        if certs.is_empty() {
            return Err(EndpointError::InvalidIdentity("certificate PEM is empty"));
        }
        let mut key_pem = self.private_key_pem.as_bytes();
        let key = rustls_pemfile::private_key(&mut key_pem)
            .map_err(|_| EndpointError::InvalidIdentity("private key PEM is invalid"))?
            .ok_or(EndpointError::InvalidIdentity("private key PEM is empty"))?;
        Ok((certs, key))
    }

    /// The same after every restart, so a peer that still holds a connection to
    /// the last run is told it's gone instead of waiting for its timeout.
    fn quic_config(&self) -> Result<quinn::EndpointConfig, EndpointError> {
        let (_, key) = self.cert_and_key()?;
        let derive = |purpose: &str| -> [u8; SHA256_BYTES] {
            Sha256::new_with_prefix(purpose).chain_update(key.secret_der()).finalize().into()
        };
        let mut config = quinn::EndpointConfig::new(Arc::new(ResetKey(derive("anchor reset key"))));
        let id_seed = derive("anchor connection ids");
        let id_key = u64::from_le_bytes(id_seed[..8].try_into().expect("8 bytes"));
        config.cid_generator(move || Box::new(HashedConnectionIdGenerator::from_key(id_key)));
        Ok(config)
    }

    fn server_config(&self) -> Result<rustls::ServerConfig, EndpointError> {
        let (certs, key) = self.cert_and_key()?;
        rustls::ServerConfig::builder()
            .with_client_cert_verifier(Arc::new(RequireClientCertForPinCheck::new()))
            .with_single_cert(certs, key)
            .map_err(|_| EndpointError::InvalidIdentity("certificate and private key do not match"))
    }

    fn client_config(
        &self,
        expected_fingerprint: Option<[u8; SHA256_BYTES]>,
    ) -> Result<rustls::ClientConfig, EndpointError> {
        let (certs, key) = self.cert_and_key()?;
        rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedServerCertVerifier::new(
                expected_fingerprint,
            )))
            .with_client_auth_cert(certs, key)
            .map_err(|_| EndpointError::InvalidIdentity("certificate and private key do not match"))
    }
}

struct ResetKey([u8; SHA256_BYTES]);

impl quinn::crypto::HmacKey for ResetKey {
    fn sign(&self, data: &[u8], signature_out: &mut [u8]) {
        let inner = Sha256::new_with_prefix(self.0).chain_update(data).finalize();
        let outer = Sha256::new_with_prefix(self.0).chain_update(inner).finalize();
        signature_out.copy_from_slice(&outer);
    }

    fn signature_len(&self) -> usize {
        SHA256_BYTES
    }

    fn verify(&self, data: &[u8], signature: &[u8]) -> Result<(), quinn::crypto::CryptoError> {
        let mut expected = [0; SHA256_BYTES];
        self.sign(data, &mut expected);
        if expected == signature { Ok(()) } else { Err(quinn::crypto::CryptoError) }
    }
}

#[derive(Clone, Debug)]
pub struct EndpointConfig {
    pub bind_address: SocketAddr,
    pub identity: EndpointIdentity,
    pub session_identity: SessionIdentity,
}

#[derive(Debug, Error)]
pub enum EndpointError {
    #[error("Anchor endpoint identity is invalid: {0}")]
    InvalidIdentity(&'static str),
    #[error("failed to configure Anchor QUIC transport")]
    TransportConfiguration,
    #[error("failed to bind Anchor endpoint: {0}")]
    Bind(#[source] std::io::Error),
    #[error(transparent)]
    Session(#[from] SessionError),
}

/// An incoming QUIC connection awaiting handshake classification (normal
/// session vs. pairing-only session).
pub struct IncomingConnection {
    incoming: quinn::Incoming,
    session_identity: SessionIdentity,
    dial_seqs: DialSeqs,
}

impl IncomingConnection {
    pub fn remote_address(&self) -> SocketAddr {
        self.incoming.remote_address()
    }

    /// Complete the QUIC + TLS + `ANCR 2.0` handshake and classify whether the
    /// peer initiated a normal session or a pairing session.
    ///
    /// Callers MUST verify `session.peer_certificate_fingerprint()` against
    /// their trusted peer store before exposing any capabilities.
    pub async fn accept(self) -> Result<AcceptedSession, EndpointError> {
        Ok(Session::accept_classified(self.incoming, self.session_identity, &self.dial_seqs).await?)
    }
}

/// Symmetric Anchor v2 QUIC endpoint supporting both outbound dialing and
/// inbound listening on one UDP socket.
#[derive(Clone)]
pub struct AnchorEndpoint {
    endpoint: quinn::Endpoint,
    identity: EndpointIdentity,
    session_identity: SessionIdentity,
    dial_seqs: DialSeqs,
}

impl AnchorEndpoint {
    pub fn bind(config: EndpointConfig) -> Result<Self, EndpointError> {
        crate::crypto::install_default_provider();
        let server_config = quinn_transport::server_config(config.identity.server_config()?)
            .map_err(|_| EndpointError::TransportConfiguration)?;
        let socket =
            quinn_transport::bind_udp_socket(config.bind_address).map_err(EndpointError::Bind)?;
        let runtime = quinn::default_runtime()
            .ok_or_else(|| EndpointError::Bind(std::io::Error::other("no async runtime")))?;
        let endpoint = quinn::Endpoint::new(
            config.identity.quic_config()?,
            Some(server_config),
            socket,
            runtime,
        )
        .map_err(EndpointError::Bind)?;
        Ok(Self {
            endpoint,
            identity: config.identity,
            session_identity: config.session_identity,
            dial_seqs: DialSeqs::default(),
        })
    }

    pub fn local_addr(&self) -> Result<SocketAddr, EndpointError> {
        self.endpoint.local_addr().map_err(EndpointError::Bind)
    }

    /// Accept the next incoming QUIC connection, or `None` once closed.
    pub async fn accept(&self) -> Option<IncomingConnection> {
        let incoming = self.endpoint.accept().await?;
        Some(IncomingConnection {
            incoming,
            session_identity: self.session_identity.clone(),
            dial_seqs: self.dial_seqs.clone(),
        })
    }

    /// Dial a paired peer whose leaf TLS certificate SHA-256 fingerprint is
    /// pinned in `expected_fingerprint`. Rejects at the TLS handshake if the
    /// peer presents any other certificate.
    pub async fn connect(
        &self,
        addr: SocketAddr,
        server_name: &str,
        expected_fingerprint: [u8; SHA256_BYTES],
    ) -> Result<Session, EndpointError> {
        let tls = self.identity.client_config(Some(expected_fingerprint))?;
        let client_config =
            quinn_transport::client_config(tls).map_err(|_| EndpointError::TransportConfiguration)?;
        let connection = self
            .endpoint
            .connect_with(client_config, addr, server_name)
            .map_err(SessionError::Connect)?
            .await
            .map_err(SessionError::Connection)?;
        Ok(Session::connect_on(connection, self.session_identity.clone(), &self.dial_seqs).await?)
    }

    /// Dial a peer for a pairing-only session. Pass `Some(fingerprint)` when
    /// pairing from a QR/mDNS invitation that carried a pin, or `None` for
    /// direct-address pairing where the user verifies the transcript SAS.
    pub async fn connect_pairing(
        &self,
        addr: SocketAddr,
        server_name: &str,
        expected_fingerprint: Option<[u8; SHA256_BYTES]>,
    ) -> Result<PairingSession, EndpointError> {
        let tls = self.identity.client_config(expected_fingerprint)?;
        let client_config =
            quinn_transport::client_config(tls).map_err(|_| EndpointError::TransportConfiguration)?;
        let connection = self
            .endpoint
            .connect_with(client_config, addr, server_name)
            .map_err(SessionError::Connect)?
            .await
            .map_err(SessionError::Connection)?;
        Ok(PairingSession::connect_on(connection).await?)
    }

    /// Record that the link to this peer dropped, so its next session replaces
    /// one the peer may still think is alive.
    pub(crate) fn bump_dial_seq(&self, peer: [u8; SHA256_BYTES]) {
        self.dial_seqs.bump(peer);
    }

    pub fn close(&self) {
        self.endpoint.close(0u32.into(), b"endpoint closed");
    }

    /// Waits until closed connections have said so to the other side.
    pub(crate) async fn wait_idle(&self) {
        self.endpoint.wait_idle().await;
    }
}

/// Requires every connecting peer to present a leaf certificate and prove
/// possession of its private key during TLS 1.3; pin matching happens at the
/// session/PeerManager boundary so both paired and pairing connections share
/// one QUIC listener.
#[derive(Debug)]
struct RequireClientCertForPinCheck {
    algs: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl RequireClientCertForPinCheck {
    fn new() -> Self {
        let provider = crate::crypto::default_provider();
        Self {
            algs: provider.signature_verification_algorithms,
        }
    }
}

impl ClientCertVerifier for RequireClientCertForPinCheck {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}

/// Verifies the server's leaf certificate against a pinned SHA-256 fingerprint
/// (or accepts any valid TLS-1.3-authenticated leaf during direct pairing).
#[derive(Debug)]
struct PinnedServerCertVerifier {
    expected_fingerprint: Option<[u8; SHA256_BYTES]>,
    algs: rustls::crypto::WebPkiSupportedAlgorithms,
}

impl PinnedServerCertVerifier {
    fn new(expected_fingerprint: Option<[u8; SHA256_BYTES]>) -> Self {
        let provider = crate::crypto::default_provider();
        Self {
            expected_fingerprint,
            algs: provider.signature_verification_algorithms,
        }
    }
}

impl ServerCertVerifier for PinnedServerCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if let Some(expected) = self.expected_fingerprint {
            let actual: [u8; SHA256_BYTES] = Sha256::digest(end_entity.as_ref()).into();
            if actual != expected {
                return Err(rustls::Error::InvalidCertificate(
                    rustls::CertificateError::BadSignature,
                ));
            }
        }
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.algs)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.algs)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algs.supported_schemes()
    }
}
