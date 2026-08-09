//! Mobile-oriented FIPS client crate.
//!
//! This crate is the stable Rust package boundary for Android wrappers today
//! and iOS wrappers later. The implementation currently delegates to the
//! embedded mobile facade in the root `fips` crate, while exposing product-name
//! aliases for FIPS Drop so new bindings do not need to learn the older
//! dropbox terminology.

pub mod application;
pub mod quic;
#[cfg(feature = "nostr-discovery")]
pub mod session;

pub use fips::mobile::{
    DROPBOX_BLOB_REPAIR_BATCH_SIZE, DROPBOX_BLOB_WINDOW_SIZE, DROPBOX_CHUNK_DATA_BYTES,
    DROPBOX_CHUNK_WINDOW_SIZE, DROPBOX_INLINE_PAYLOAD_BYTES, DROPBOX_MAX_FILE_BYTES,
    DROPBOX_MAX_SEND_ATTEMPTS, FIPS_DROP_BLOB_REPAIR_BATCH_SIZE, FIPS_DROP_BLOB_WINDOW_SIZE,
    FIPS_DROP_CHUNK_DATA_BYTES, FIPS_DROP_CHUNK_WINDOW_SIZE, FIPS_DROP_INLINE_PAYLOAD_BYTES,
    FIPS_DROP_MAX_FILE_BYTES, FIPS_DROP_MAX_SEND_ATTEMPTS, FipsMobileClient, FipsMobileConfig,
    FipsMobileError, FipsPushstrMessage, MOBILE_RESPONSE_PORT, PUSHSTR_SERVICE_PORT,
    build_dropbox_put_message,
};

pub use fips::{
    Config, EmbeddedNodeStatus, Identity, IdentityError, NodeAddr, PeerIdentity, ServicePacket,
    decode_npub, encode_npub,
};

#[cfg(feature = "nostr-discovery")]
pub use fips::{config::NostrDiscoveryConfig, quic::FipsQuicOptions};

pub use fips::dropbox::{
    DROPBOX_BLOB_CHUNK_DATA_BYTES as FIPS_DROP_BLOB_CHUNK_DATA_BYTES,
    DROPBOX_BLOB_MISSING_REPORT_LIMIT as FIPS_DROP_BLOB_MISSING_REPORT_LIMIT,
    DROPBOX_SERVICE_PORT as FIPS_DROP_SERVICE_PORT, DropboxError as FipsDropError,
    DropboxMessage as FipsDropMessage, DropboxResult as FipsDropResult,
    encode_b64 as encode_fips_drop_b64, sha256_hex as fips_drop_sha256_hex,
};

pub use application::{
    FIPS_APPLICATION_FRAME_BYTES, FIPS_APPLICATION_FRAME_HEADER_BYTES, FIPS_APPLICATION_MAX_CHUNKS,
    FIPS_APPLICATION_MAX_PAYLOAD_BYTES, FIPS_APPLICATION_PROTOCOL_VERSION, FipsApplicationEnvelope,
    FipsApplicationError, FipsApplicationFrameAssembler, fips_application_service_frames,
};

#[cfg(feature = "nostr-discovery")]
pub use session::{
    FipsMobileQuicSession, FipsMobileQuicSessionConfig, FipsMobileQuicSessionError,
    FipsMobileQuicSessionStatus,
};

/// Product-name alias for building a single-payload FIPS Drop message.
pub fn build_fips_drop_put_message(
    name: &str,
    mime: Option<String>,
    data: &[u8],
) -> FipsDropResult<FipsDropMessage> {
    fips::mobile::build_fips_drop_put_message(name, mime, data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fips_drop_aliases_match_embedded_client_defaults() {
        assert_eq!(MOBILE_RESPONSE_PORT, 49_152);
        assert_eq!(PUSHSTR_SERVICE_PORT, 49_153);
        assert_eq!(FIPS_DROP_SERVICE_PORT, 4_242);
        assert_eq!(FIPS_DROP_CHUNK_DATA_BYTES, FIPS_DROP_BLOB_CHUNK_DATA_BYTES);
        assert_eq!(FIPS_DROP_BLOB_WINDOW_SIZE, DROPBOX_BLOB_WINDOW_SIZE);
    }

    #[test]
    fn builds_product_named_put_message() {
        let data = b"mobile crate smoke test";
        let message = build_fips_drop_put_message("note.txt", Some("text/plain".to_string()), data)
            .expect("put message builds");
        let expected_sha256 = fips_drop_sha256_hex(data);

        match message {
            FipsDropMessage::Put {
                name,
                mime,
                size,
                sha256,
                ..
            } => {
                assert_eq!(name, "note.txt");
                assert_eq!(mime.as_deref(), Some("text/plain"));
                assert_eq!(size, Some(data.len() as u64));
                assert_eq!(sha256.as_deref(), Some(expected_sha256.as_str()));
            }
            other => panic!("unexpected message: {other:?}"),
        }
    }

    #[cfg(feature = "nostr-discovery")]
    #[tokio::test]
    async fn persistent_quic_session_requires_a_connection_before_io() {
        let mut session = FipsMobileQuicSession::new(
            Identity::generate(),
            FipsMobileQuicSessionConfig::default(),
        );

        assert_eq!(session.status(), FipsMobileQuicSessionStatus::Idle);
        assert!(matches!(
            session.send(b"hello").await,
            Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::NotConnected
            ))
        ));
        assert!(matches!(
            session.receive().await,
            Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::NotConnected
            ))
        ));
        assert!(matches!(
            session.send_datagram(b"audio"),
            Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::NotConnected
            ))
        ));
        assert!(matches!(
            session.max_datagram_size(),
            Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::NotConnected
            ))
        ));
    }

    #[cfg(feature = "nostr-discovery")]
    #[tokio::test]
    async fn persistent_quic_session_cannot_restart_after_stop() {
        let mut session = FipsMobileQuicSession::new(
            Identity::generate(),
            FipsMobileQuicSessionConfig::default(),
        );

        session.stop().await.expect("idle session stops");
        assert_eq!(session.status(), FipsMobileQuicSessionStatus::Stopped);
        assert!(matches!(
            session.connect("npub1invalid").await,
            Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::Stopped
            ))
        ));
    }

    #[cfg(feature = "nostr-discovery")]
    #[tokio::test]
    async fn accepting_session_requires_advert_to_start_before_completion() {
        let mut session = FipsMobileQuicSession::new(
            Identity::generate(),
            FipsMobileQuicSessionConfig::default(),
        );

        assert!(matches!(
            session.accept().await,
            Err(FipsMobileQuicSessionError::Status(
                FipsMobileQuicSessionStatus::Idle
            ))
        ));
    }
}
