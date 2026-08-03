//! App-owned persistent QUIC session for mobile bridge callers.

use std::{sync::Arc, time::Duration};

use fips::{
    Identity,
    config::PeerConfig,
    discovery::nostr::{BootstrapEvent, NostrDiscovery},
    quic::{
        FipsQuicConnection, FipsQuicOptions, FipsQuicStream, accept_persistent,
        build_quic_nat_overlay_advert, connect_persistent,
    },
};
use thiserror::Error;

// The responder receives its traversal event when the shared UDP punch succeeds,
// then needs one event-loop turn to install the QUIC server on that socket.
const RESPONDER_QUIC_READY_DELAY: Duration = Duration::from_millis(100);

/// Settings for an app-owned persistent QUIC session.
#[derive(Clone, Debug)]
pub struct FipsMobileQuicSessionConfig {
    /// Nostr relay and STUN settings used to establish a direct UDP path.
    pub discovery: fips::config::NostrDiscoveryConfig,
    /// Timeout and frame-size limits for the persistent QUIC connection.
    pub quic: FipsQuicOptions,
}

impl Default for FipsMobileQuicSessionConfig {
    fn default() -> Self {
        Self {
            discovery: fips::config::NostrDiscoveryConfig::default(),
            quic: FipsQuicOptions::default(),
        }
    }
}

/// Observable session state for mobile bridge callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FipsMobileQuicSessionStatus {
    /// The facade owns an identity but has no active QUIC connection.
    Idle,
    /// No persistent stream is available for application I/O.
    NotConnected,
    /// The local NAT advert is published and this session is waiting for a caller.
    Accepting,
    /// A persistent, identity-verified QUIC stream is available.
    Connected,
    /// The facade has released all resources and cannot be reused.
    Stopped,
}

/// Errors returned by the persistent mobile session facade.
#[derive(Debug, Error)]
pub enum FipsMobileQuicSessionError {
    /// The requested operation is invalid for the current session state.
    #[error("persistent QUIC session is {0:?}")]
    Status(FipsMobileQuicSessionStatus),
    /// Nostr/STUN discovery failed before a direct path was established.
    #[error("nostr/stun discovery failed: {0}")]
    Discovery(#[from] fips::discovery::nostr::BootstrapError),
    /// The remote peer rejected or failed traversal.
    #[error("nostr/stun traversal to {peer_npub} failed: {reason}")]
    TraversalFailed { peer_npub: String, reason: String },
    /// Nostr/STUN discovery did not establish a direct path in time.
    #[error("nostr/stun traversal to {peer_npub} timed out after {timeout:?}")]
    TraversalTimeout {
        peer_npub: String,
        timeout: Duration,
    },
    /// Persistent QUIC setup or framed I/O failed.
    #[error("persistent QUIC failed: {0}")]
    Quic(#[from] fips::quic::FipsQuicError),
    /// The remote peer did not negotiate QUIC datagram support.
    #[error("persistent QUIC peer does not support datagrams")]
    DatagramsUnsupported,
    /// The stream opened by the peer did not include the session preface.
    #[error("persistent QUIC stream is missing its empty session preface")]
    InvalidStreamPreface,
}

/// Owns the identity, Nostr runtime, QUIC connection, and framed app stream.
pub struct FipsMobileQuicSession {
    identity: Identity,
    config: FipsMobileQuicSessionConfig,
    discovery: Option<Arc<NostrDiscovery>>,
    connection: Option<FipsQuicConnection>,
    stream: Option<FipsQuicStream>,
    stopped: bool,
}

impl FipsMobileQuicSession {
    /// Create an idle session that owns `identity` until [`Self::stop`] is called.
    pub fn new(identity: Identity, config: FipsMobileQuicSessionConfig) -> Self {
        Self {
            identity,
            config,
            discovery: None,
            connection: None,
            stream: None,
            stopped: false,
        }
    }

    /// Return the public Nostr identity owned by this facade.
    pub fn npub(&self) -> String {
        self.identity.npub()
    }

    /// Return the current lifecycle state.
    pub fn status(&self) -> FipsMobileQuicSessionStatus {
        if self.stopped {
            FipsMobileQuicSessionStatus::Stopped
        } else if self.stream.is_some() {
            FipsMobileQuicSessionStatus::Connected
        } else if self.discovery.is_some() {
            FipsMobileQuicSessionStatus::Accepting
        } else {
            FipsMobileQuicSessionStatus::Idle
        }
    }

    /// Establish Nostr/STUN traversal to `peer_npub`, then open one persistent framed stream.
    pub async fn connect(
        &mut self,
        peer_npub: impl Into<String>,
    ) -> Result<(), FipsMobileQuicSessionError> {
        if self.stopped {
            return Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::Stopped,
            ));
        }
        if self.stream.is_some() || self.discovery.is_some() {
            return Err(FipsMobileQuicSessionError::Status(self.status()));
        }

        let peer_npub = peer_npub.into();
        let mut discovery_config = self.config.discovery.clone();
        discovery_config.enabled = true;
        let discovery = NostrDiscovery::start(&self.identity, discovery_config).await?;
        discovery
            .request_connect(PeerConfig {
                npub: peer_npub.clone(),
                via_nostr: true,
                ..PeerConfig::default()
            })
            .await;

        let traversal = match self.wait_for_traversal(&discovery, &peer_npub).await {
            Ok(traversal) => traversal,
            Err(error) => {
                let _ = discovery.shutdown().await;
                return Err(error);
            }
        };
        tokio::time::sleep(RESPONDER_QUIC_READY_DELAY).await;
        let connection =
            match connect_persistent(&self.identity, traversal, self.config.quic.clone()).await {
                Ok(connection) => connection,
                Err(error) => {
                    let _ = discovery.shutdown().await;
                    return Err(error.into());
                }
            };
        let mut stream = match connection.open_bi().await {
            Ok(stream) => stream,
            Err(error) => {
                let _ = discovery.shutdown().await;
                return Err(error.into());
            }
        };
        // Opening a QUIC stream alone need not send packets. This preface makes
        // the stream observable before the accepting facade returns to its app.
        if let Err(error) = stream.send_frame(&[]).await {
            let _ = discovery.shutdown().await;
            return Err(error.into());
        }

        self.discovery = Some(discovery);
        self.connection = Some(connection);
        self.stream = Some(stream);
        Ok(())
    }

    /// Publish a FIPS NAT advert and begin accepting an incoming connection.
    ///
    /// This returns once the advert has been published. Call [`Self::accept`] to
    /// wait for traversal and complete the identity-verified QUIC connection.
    pub async fn start_accept(&mut self) -> Result<(), FipsMobileQuicSessionError> {
        if self.stopped {
            return Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::Stopped,
            ));
        }
        if self.stream.is_some() || self.discovery.is_some() {
            return Err(FipsMobileQuicSessionError::Status(self.status()));
        }

        let mut discovery_config = self.config.discovery.clone();
        discovery_config.enabled = true;
        discovery_config.advertise = true;
        let advert = build_quic_nat_overlay_advert(&discovery_config);
        let discovery = NostrDiscovery::start(&self.identity, discovery_config).await?;
        if let Err(error) = discovery.update_local_advert(Some(advert)).await {
            let _ = discovery.shutdown().await;
            return Err(error.into());
        }
        self.discovery = Some(discovery);
        Ok(())
    }

    /// Wait for traversal after [`Self::start_accept`] and accept the caller's
    /// identity-verified persistent QUIC connection.
    pub async fn accept(&mut self) -> Result<(), FipsMobileQuicSessionError> {
        if self.stopped {
            return Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::Stopped,
            ));
        }
        if self.stream.is_some() {
            return Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::Connected,
            ));
        }
        let discovery = self
            .discovery
            .as_ref()
            .ok_or(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::Idle,
            ))?;
        let traversal = match self.wait_for_incoming_traversal(discovery).await {
            Ok(traversal) => traversal,
            Err(error) => {
                let _ = self.shutdown_discovery().await;
                return Err(error);
            }
        };
        let connection =
            match accept_persistent(&self.identity, traversal, self.config.quic.clone()).await {
                Ok(connection) => connection,
                Err(error) => {
                    let _ = self.shutdown_discovery().await;
                    return Err(error.into());
                }
            };
        let mut stream = match connection.accept_bi().await {
            Ok(stream) => stream,
            Err(error) => {
                let _ = self.shutdown_discovery().await;
                return Err(error.into());
            }
        };
        match stream.recv_frame().await {
            Ok(preface) if preface.is_empty() => {}
            Ok(_) => return Err(FipsMobileQuicSessionError::InvalidStreamPreface),
            Err(error) => return Err(error.into()),
        }

        self.connection = Some(connection);
        self.stream = Some(stream);
        Ok(())
    }

    /// Send one length-delimited application frame on the persistent stream.
    pub async fn send(&mut self, payload: &[u8]) -> Result<(), FipsMobileQuicSessionError> {
        self.stream_mut()?.send_frame(payload).await?;
        Ok(())
    }

    /// Receive one length-delimited application frame from the persistent stream.
    pub async fn receive(&mut self) -> Result<Vec<u8>, FipsMobileQuicSessionError> {
        Ok(self.stream_mut()?.recv_frame().await?)
    }

    /// Return the current maximum lossy-media datagram payload accepted by both peers.
    pub fn max_datagram_size(&self) -> Result<usize, FipsMobileQuicSessionError> {
        self.connection()?
            .max_datagram_size()
            .ok_or(FipsMobileQuicSessionError::DatagramsUnsupported)
    }

    /// Send one unordered, unreliable media datagram.
    pub fn send_datagram(&self, payload: &[u8]) -> Result<(), FipsMobileQuicSessionError> {
        self.connection()?.send_datagram(payload)?;
        Ok(())
    }

    /// Receive one unordered, unreliable media datagram.
    pub async fn receive_datagram(&self) -> Result<Vec<u8>, FipsMobileQuicSessionError> {
        Ok(self.connection()?.recv_datagram().await?)
    }

    /// Release the framed stream, QUIC connection, and Nostr runtime permanently.
    pub async fn stop(&mut self) -> Result<(), FipsMobileQuicSessionError> {
        if self.stopped {
            return Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::Stopped,
            ));
        }

        self.stopped = true;
        self.stream.take();
        self.connection.take();
        self.shutdown_discovery().await?;
        Ok(())
    }

    async fn shutdown_discovery(&mut self) -> Result<(), FipsMobileQuicSessionError> {
        if let Some(discovery) = self.discovery.take() {
            discovery.shutdown().await?;
        }
        Ok(())
    }

    async fn wait_for_traversal(
        &self,
        discovery: &NostrDiscovery,
        peer_npub: &str,
    ) -> Result<fips::EstablishedTraversal, FipsMobileQuicSessionError> {
        let deadline = tokio::time::Instant::now() + self.config.quic.timeout;
        loop {
            for event in discovery.drain_events().await {
                match event {
                    BootstrapEvent::Established { traversal }
                        if traversal.peer_npub == peer_npub =>
                    {
                        return Ok(traversal);
                    }
                    BootstrapEvent::Failed {
                        peer_config,
                        reason,
                    } if peer_config.npub == peer_npub => {
                        return Err(FipsMobileQuicSessionError::TraversalFailed {
                            peer_npub: peer_npub.to_string(),
                            reason,
                        });
                    }
                    BootstrapEvent::Established { .. } | BootstrapEvent::Failed { .. } => {}
                }
            }

            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(FipsMobileQuicSessionError::TraversalTimeout {
                    peer_npub: peer_npub.to_string(),
                    timeout: self.config.quic.timeout,
                });
            }
            tokio::time::sleep(Duration::from_millis(25).min(deadline - now)).await;
        }
    }

    async fn wait_for_incoming_traversal(
        &self,
        discovery: &NostrDiscovery,
    ) -> Result<fips::EstablishedTraversal, FipsMobileQuicSessionError> {
        let deadline = tokio::time::Instant::now() + self.config.quic.timeout;
        loop {
            for event in discovery.drain_events().await {
                if let BootstrapEvent::Established { traversal } = event {
                    return Ok(traversal);
                }
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return Err(FipsMobileQuicSessionError::TraversalTimeout {
                    peer_npub: "incoming peer".to_string(),
                    timeout: self.config.quic.timeout,
                });
            }
            tokio::time::sleep(Duration::from_millis(25).min(deadline - now)).await;
        }
    }

    fn stream_mut(&mut self) -> Result<&mut FipsQuicStream, FipsMobileQuicSessionError> {
        if self.stopped {
            return Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::Stopped,
            ));
        }
        self.stream
            .as_mut()
            .ok_or(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::NotConnected,
            ))
    }

    fn connection(&self) -> Result<&FipsQuicConnection, FipsMobileQuicSessionError> {
        if self.stopped {
            return Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::Stopped,
            ));
        }
        self.connection
            .as_ref()
            .ok_or(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::NotConnected,
            ))
    }
}
