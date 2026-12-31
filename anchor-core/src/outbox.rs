//! Sends a feature's messages to each device in order, without one device holding up another.

use std::{
    collections::{HashMap, VecDeque, hash_map::Entry},
    future::Future,
    sync::{Arc, Mutex},
};

use anchor_sdk::{LinkPreference, PeerId, PeersHandle, Session, SessionError, SessionGen};
use thiserror::Error;
use tokio::{sync::oneshot, task::JoinSet};

use crate::BoxFuture;

/// How many sends may wait for one device before more are refused.
const MAX_WAITING: usize = 256;

#[derive(Clone, Debug, Error)]
pub enum OutboxError {
    #[error("peer not connected")]
    NotConnected,
    #[error("too much is waiting for this device")]
    Full,
    #[error(transparent)]
    NotOpened(Arc<SessionError>),
}

/// A connection with the feature open on it.
#[derive(Clone)]
pub struct Channel {
    pub session: Session,
    pub id: u64,
}

type Opened = Result<Channel, OutboxError>;
type Job = Box<dyn FnOnce(Opened) -> BoxFuture<'static, ()> + Send>;
type Connection = (PeerId, SessionGen);

/// The waiting sends of one feature. Each connection has its own queue, with a task that
/// opens the feature and then runs them one at a time. Both are gone once the queue is empty.
/// If the feature doesn't open, everything waiting is told so and dropped, and the next send
/// tries again.
#[derive(Clone)]
pub struct Outbox {
    peers: PeersHandle,
    link: LinkPreference,
    name: &'static str,
    major: u32,
    /// Has an entry for exactly as long as the connection's task runs.
    queues: Arc<Mutex<HashMap<Connection, VecDeque<Job>>>>,
}

impl Outbox {
    pub fn new(peers: PeersHandle, link: LinkPreference, name: &'static str, major: u32) -> Self {
        Self { peers, link, name, major, queues: Arc::default() }
    }

    /// The connection to use for a device, to pass to [`Self::queue_on`].
    pub async fn connection(&self, peer: PeerId) -> Result<(SessionGen, Session), OutboxError> {
        let found = self.peers.session_for(peer, self.link).await;
        found.ok().flatten().ok_or(OutboxError::NotConnected)
    }

    /// Runs `send` after everything already waiting for this connection, and doesn't wait for it.
    /// It always runs, with an error if there is no channel to send on.
    pub fn queue_on<F>(
        &self,
        peer: PeerId,
        (generation, session): (SessionGen, Session),
        send: impl FnOnce(Opened) -> F + Send + 'static,
    ) where
        F: Future<Output = ()> + Send + 'static,
    {
        let key = (peer, generation);
        let job: Job = Box::new(move |opened| Box::pin(send(opened)));
        let mut queues = self.queues.lock().unwrap();
        match queues.entry(key) {
            Entry::Occupied(waiting) if waiting.get().len() >= MAX_WAITING => {
                tokio::spawn(job(Err(OutboxError::Full)));
            }
            Entry::Occupied(mut waiting) => {
                waiting.get_mut().push_back(job);
            }
            Entry::Vacant(queue) => {
                queue.insert(VecDeque::from([job]));
                tokio::spawn(self.clone().run_queue(key, session));
            }
        }
    }

    /// [`Self::queue_on`] the device's current connection. Waits for neither the feature nor `send`.
    pub async fn queue<F>(
        &self,
        peer: PeerId,
        send: impl FnOnce(Opened) -> F + Send + 'static,
    ) where
        F: Future<Output = ()> + Send + 'static,
    {
        match self.connection(peer).await {
            Ok(connection) => self.queue_on(peer, connection, send),
            Err(error) => {
                tokio::spawn(send(Err(error)));
            }
        }
    }

    /// Sends one record in turn, and returns once it's sent.
    pub async fn send_record(
        &self,
        peer: PeerId,
        type_url: &'static str,
        payload: impl FnOnce() -> Vec<u8> + Send + 'static,
    ) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.queue(peer, move |opened| async move {
            let _ = tx.send(send_record(opened, type_url, payload).await);
        })
        .await;
        rx.await.map_err(|e| e.to_string())?
    }

    async fn run_queue(self, key: Connection, session: Session) {
        while let Some(job) = self.next(key) {
            match session.open_capability(self.name, self.major).await {
                Ok(id) => job(Ok(Channel { session: session.clone(), id })).await,
                Err(error) => {
                    let error = OutboxError::NotOpened(Arc::new(error));
                    let waiting = self.queues.lock().unwrap().remove(&key).unwrap_or_default();
                    for job in std::iter::once(job).chain(waiting) {
                        job(Err(error.clone())).await;
                    }
                    return;
                }
            }
        }
    }

    /// Removes the queue if nothing is waiting. The caller must stop then.
    fn next(&self, key: Connection) -> Option<Job> {
        let mut queues = self.queues.lock().unwrap();
        let job = queues.get_mut(&key)?.pop_front();
        if job.is_none() {
            queues.remove(&key);
        }
        job
    }
}

pub async fn send_record(
    opened: Opened,
    type_url: &str,
    payload: impl FnOnce() -> Vec<u8>,
) -> Result<(), String> {
    let Channel { session, id } = opened.map_err(|e| e.to_string())?;
    session.send_record(id, type_url, payload()).await.map_err(|e| e.to_string())
}

/// Sends to several devices at once. Returns how many it was sent to.
pub(crate) async fn count_sent<F>(sends: impl IntoIterator<Item = F>) -> usize
where
    F: Future<Output = Result<(), String>> + Send + 'static,
{
    let sends: JoinSet<_> = sends.into_iter().collect();
    sends.join_all().await.into_iter().filter(Result::is_ok).count()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use anchor_sdk::{
        EndpointConfig, EndpointIdentity, LinkKind, NODE_ID_BYTES, PeerEndpoint, SHA256_BYTES,
        SessionIdentity, TrustedPeer, clipboard, v2,
    };
    use tokio::{sync::mpsc, time::timeout};

    use super::*;

    const SOON: Duration = Duration::from_secs(1);

    fn node(byte: u8, capabilities: Vec<v2::CapabilityAdvertisement>) -> (PeersHandle, [u8; SHA256_BYTES]) {
        let cert = rcgen::generate_simple_self_signed(vec!["anchor.local".into()]).unwrap();
        let identity = EndpointIdentity::from_pem(cert.cert.pem(), cert.signing_key.serialize_pem());
        let fingerprint = identity.certificate_fingerprint().unwrap();
        let peers = PeersHandle::start(EndpointConfig {
            bind_address: "127.0.0.1:0".parse().unwrap(),
            identity,
            session_identity: SessionIdentity {
                node_id: [byte; NODE_ID_BYTES],
                display_name: "Node".into(),
                device_kind: v2::DeviceKind::Desktop as i32,
                endpoints: vec![v2::EndpointAdvertisement { endpoint_id: "node".into(), capabilities }],
            },
        });
        (peers.unwrap(), fingerprint)
    }

    async fn trust(peers: &PeersHandle, (other, certificate_fingerprint): (&PeersHandle, [u8; SHA256_BYTES])) {
        let id = other.local_id();
        let trusted = TrustedPeer {
            id,
            display_name: "Other".into(),
            device_kind: v2::DeviceKind::Phone as i32,
            certificate_fingerprint,
            server_name: "anchor.local".into(),
        };
        peers.add_trusted_peer(trusted).await.unwrap();
        let address = PeerEndpoint::Udp(other.local_addr());
        peers.record_address(id, address, LinkKind::LanWifi).await.unwrap();
    }

    /// A PC, and a phone that opens the clipboard only when told to.
    struct Pair {
        pc: PeersHandle,
        phone: PeersHandle,
        outbox: Outbox,
        /// What became of each send, in order.
        done_tx: mpsc::UnboundedSender<(u32, bool)>,
        done: mpsc::UnboundedReceiver<(u32, bool)>,
    }

    impl Pair {
        async fn connected() -> Self {
            let (pc, pc_cert) = node(1, vec![clipboard::advertisement()]);
            let (phone, phone_cert) = node(2, vec![]);
            pc.answer_capability(clipboard::CAPABILITY_NAME, clipboard::CAPABILITY_MAJOR);
            trust(&pc, (&phone, phone_cert)).await;
            trust(&phone, (&pc, pc_cert)).await;
            let outbox = Outbox::new(
                pc.clone(),
                LinkPreference::Fastest,
                clipboard::CAPABILITY_NAME,
                clipboard::CAPABILITY_MAJOR,
            );
            let (done_tx, done) = mpsc::unbounded_channel();
            let pair = Self { pc, phone, outbox, done_tx, done };
            pair.connect().await;
            pair
        }

        async fn connect(&self) {
            self.pc.connect(self.phone.local_id()).await.unwrap();
        }

        async fn phone_session(&self) -> Option<Session> {
            let found = self.phone.session_for(self.pc.local_id(), LinkPreference::Fastest).await;
            found.unwrap().map(|(_, session)| session)
        }

        async fn phone_opens(&self) {
            let session = loop {
                match self.phone_session().await {
                    Some(session) => break session,
                    None => tokio::time::sleep(Duration::from_millis(1)).await,
                }
            };
            let (name, major) = (clipboard::CAPABILITY_NAME, clipboard::CAPABILITY_MAJOR);
            session.request_capability_open("node", name, major).await.unwrap();
        }

        async fn send(&self, number: u32) {
            let done = self.done_tx.clone();
            self.outbox
                .queue(self.phone.local_id(), move |opened| async move {
                    let text = || clipboard::encode_text([1; NODE_ID_BYTES], number.into(), "copied");
                    let sent = send_record(opened, clipboard::PUBLISH_TYPE_URL, text).await;
                    done.send((number, sent.is_ok())).unwrap();
                })
                .await;
        }

        async fn ended(&mut self, within: Duration) -> (u32, bool) {
            timeout(within, self.done.recv()).await.expect("still waiting").unwrap()
        }

        /// The queue goes just after its last send ends.
        async fn is_cleaned_up(&self) {
            let empty = async {
                while !self.outbox.queues.lock().unwrap().is_empty() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            timeout(SOON, empty).await.expect("a queue is left behind");
            // The task holds a clone of the outbox, so this shows that it's gone too.
            let gone = async {
                while Arc::strong_count(&self.outbox.queues) > 1 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            timeout(SOON, gone).await.expect("a task is left behind");
        }
    }

    #[tokio::test]
    async fn sends_wait_for_the_feature_and_keep_their_order() {
        let mut pair = Pair::connected().await;
        for number in 0..20 {
            pair.send(number).await;
        }
        assert!(timeout(Duration::from_millis(100), pair.done.recv()).await.is_err(), "too early");
        pair.phone_opens().await;
        for number in 0..20 {
            assert_eq!(pair.ended(SOON).await, (number, true));
        }
        pair.is_cleaned_up().await;
    }

    #[tokio::test]
    async fn everything_waiting_fails_together_if_the_feature_never_opens() {
        let mut pair = Pair::connected().await;
        for number in 0..3 {
            pair.send(number).await;
        }
        assert_eq!(pair.ended(Duration::from_secs(6)).await, (0, false));
        assert_eq!(pair.ended(SOON).await, (1, false));
        assert_eq!(pair.ended(SOON).await, (2, false));
        pair.is_cleaned_up().await;

        pair.phone_opens().await;
        let opened = async {
            loop {
                pair.send(3).await;
                if pair.done.recv().await == Some((3, true)) {
                    break;
                }
            }
        };
        timeout(SOON, opened).await.expect("the feature can't be used after it opens late");
        pair.is_cleaned_up().await;
    }

    #[tokio::test]
    async fn a_disconnect_ends_the_wait_and_reconnecting_works() {
        let mut pair = Pair::connected().await;
        pair.send(0).await;
        pair.send(1).await;
        pair.pc.disconnect(pair.phone.local_id()).await.unwrap();
        assert_eq!(pair.ended(SOON).await, (0, false));
        assert_eq!(pair.ended(SOON).await, (1, false));
        pair.is_cleaned_up().await;
        pair.send(2).await;
        assert_eq!(pair.ended(SOON).await, (2, false), "not connected");

        while pair.phone_session().await.is_some() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        pair.connect().await;
        pair.send(3).await;
        pair.phone_opens().await;
        assert_eq!(pair.ended(SOON).await, (3, true));
        pair.is_cleaned_up().await;
    }

    #[tokio::test]
    async fn a_full_queue_refuses_more() {
        let mut pair = Pair::connected().await;
        // One is being tried, apart from those waiting.
        pair.send(0).await;
        while pair.outbox.queues.lock().unwrap().values().any(|waiting| !waiting.is_empty()) {
            tokio::task::yield_now().await;
        }
        for number in 1..=MAX_WAITING as u32 {
            pair.send(number).await;
        }
        pair.send(1000).await;
        assert_eq!(pair.ended(SOON).await, (1000, false));
        pair.phone_opens().await;
        for number in 0..=MAX_WAITING as u32 {
            assert_eq!(pair.ended(SOON).await, (number, true));
        }
    }
}
