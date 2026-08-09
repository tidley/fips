//! Bounded, port-agnostic transport primitives for application service traffic.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Protocol version for [`FipsApplicationEnvelope`] and service frames.
pub const FIPS_APPLICATION_PROTOCOL_VERSION: u8 = 1;

/// Maximum payload bytes in one application service frame.
pub const FIPS_APPLICATION_FRAME_BYTES: usize = 800;

/// Bytes in a service frame before its payload.
pub const FIPS_APPLICATION_FRAME_HEADER_BYTES: usize = 13;

/// Maximum frames that compose one application payload.
pub const FIPS_APPLICATION_MAX_CHUNKS: u16 = 128;

/// Maximum application payload size after reassembly.
pub const FIPS_APPLICATION_MAX_PAYLOAD_BYTES: usize =
    FIPS_APPLICATION_FRAME_BYTES * FIPS_APPLICATION_MAX_CHUNKS as usize;

/// A transport-neutral application envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FipsApplicationEnvelope {
    pub version: u8,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<String>,
}

impl FipsApplicationEnvelope {
    /// Create an application envelope with a positive, caller-supplied message ID.
    pub fn app(message_id: u64, frame: String) -> Result<Self, FipsApplicationError> {
        if message_id == 0 {
            return Err(FipsApplicationError::MessageId);
        }
        Ok(Self {
            version: FIPS_APPLICATION_PROTOCOL_VERSION,
            kind: "app".to_string(),
            message_id: Some(message_id),
            frame: Some(frame),
        })
    }

    /// Create a non-application control envelope.
    pub fn control(kind: impl Into<String>, frame: Option<String>) -> Self {
        Self {
            version: FIPS_APPLICATION_PROTOCOL_VERSION,
            kind: kind.into(),
            message_id: None,
            frame,
        }
    }

    /// Serialize this envelope for service-frame transport.
    pub fn encode(&self) -> Result<Vec<u8>, FipsApplicationError> {
        Ok(serde_json::to_vec(self)?)
    }

    /// Parse a received envelope.
    pub fn decode(bytes: &[u8]) -> Result<Self, FipsApplicationError> {
        Ok(serde_json::from_slice(bytes)?)
    }
}

/// Reassembles one replay-protected sequence of bounded application frames.
#[derive(Debug, Default)]
pub struct FipsApplicationFrameAssembler {
    frame_id: Option<u64>,
    last_completed_frame_id: u64,
    chunk_count: u16,
    chunks: Vec<Option<Vec<u8>>>,
}

impl FipsApplicationFrameAssembler {
    /// Add one frame and return its payload once all chunks have arrived.
    pub fn push(&mut self, packet: &[u8]) -> Result<Option<Vec<u8>>, FipsApplicationError> {
        if packet.len() < FIPS_APPLICATION_FRAME_HEADER_BYTES
            || packet.len() > FIPS_APPLICATION_FRAME_HEADER_BYTES + FIPS_APPLICATION_FRAME_BYTES
            || packet[0] != FIPS_APPLICATION_PROTOCOL_VERSION
        {
            return Err(FipsApplicationError::InvalidFrame);
        }
        let frame_id = u64::from_be_bytes(packet[1..9].try_into().expect("frame header length"));
        let chunk_index =
            u16::from_be_bytes(packet[9..11].try_into().expect("frame header length"));
        let chunk_count =
            u16::from_be_bytes(packet[11..13].try_into().expect("frame header length"));
        if chunk_count == 0
            || chunk_count > FIPS_APPLICATION_MAX_CHUNKS
            || chunk_index >= chunk_count
        {
            return Err(FipsApplicationError::InvalidChunk);
        }
        if self.frame_id != Some(frame_id) && frame_id <= self.last_completed_frame_id {
            return Err(FipsApplicationError::Replay);
        }
        if self.frame_id != Some(frame_id) {
            self.frame_id = Some(frame_id);
            self.chunk_count = chunk_count;
            self.chunks = vec![None; usize::from(chunk_count)];
        }
        if self.chunk_count != chunk_count {
            return Err(FipsApplicationError::ChunkCountChanged);
        }
        self.chunks[usize::from(chunk_index)] =
            Some(packet[FIPS_APPLICATION_FRAME_HEADER_BYTES..].to_vec());
        if self.chunks.iter().any(Option::is_none) {
            return Ok(None);
        }
        let payload: Vec<u8> = self.chunks.iter().flatten().flatten().copied().collect();
        if payload.len() > FIPS_APPLICATION_MAX_PAYLOAD_BYTES {
            return Err(FipsApplicationError::PayloadTooLarge);
        }
        self.frame_id = None;
        self.last_completed_frame_id = frame_id;
        self.chunks.clear();
        Ok(Some(payload))
    }
}

/// Encode one application payload as bounded service frames.
pub fn fips_application_service_frames(
    frame_id: u64,
    payload: &[u8],
) -> Result<Vec<Vec<u8>>, FipsApplicationError> {
    if payload.len() > FIPS_APPLICATION_MAX_PAYLOAD_BYTES {
        return Err(FipsApplicationError::PayloadTooLarge);
    }
    let chunks = if payload.is_empty() {
        vec![&[][..]]
    } else {
        payload.chunks(FIPS_APPLICATION_FRAME_BYTES).collect()
    };
    let chunk_count =
        u16::try_from(chunks.len()).map_err(|_| FipsApplicationError::PayloadTooLarge)?;
    Ok(chunks
        .into_iter()
        .enumerate()
        .map(|(index, chunk)| {
            let mut packet = Vec::with_capacity(FIPS_APPLICATION_FRAME_HEADER_BYTES + chunk.len());
            packet.push(FIPS_APPLICATION_PROTOCOL_VERSION);
            packet.extend_from_slice(&frame_id.to_be_bytes());
            packet.extend_from_slice(
                &u16::try_from(index)
                    .expect("chunk count fits u16")
                    .to_be_bytes(),
            );
            packet.extend_from_slice(&chunk_count.to_be_bytes());
            packet.extend_from_slice(chunk);
            packet
        })
        .collect())
}

/// Errors from bounded application transport encoding and decoding.
#[derive(Debug, Error)]
pub enum FipsApplicationError {
    #[error("application service frame is invalid")]
    InvalidFrame,
    #[error("application service frame chunk is invalid")]
    InvalidChunk,
    #[error("application service frame was replayed")]
    Replay,
    #[error("application service frame chunk count changed")]
    ChunkCountChanged,
    #[error("application payload is too large")]
    PayloadTooLarge,
    #[error("application message ID must be positive")]
    MessageId,
    #[error("application envelope JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_out_of_order() {
        let payload = vec![7; FIPS_APPLICATION_FRAME_BYTES * 2 + 1];
        let frames = fips_application_service_frames(42, &payload).unwrap();
        let mut assembler = FipsApplicationFrameAssembler::default();
        assert!(assembler.push(&frames[1]).unwrap().is_none());
        assert!(assembler.push(&frames[0]).unwrap().is_none());
        assert_eq!(assembler.push(&frames[2]).unwrap(), Some(payload));
    }

    #[test]
    fn frames_reject_replays_and_oversized_packets() {
        let frames = fips_application_service_frames(1, b"frame").unwrap();
        let mut assembler = FipsApplicationFrameAssembler::default();
        assert_eq!(assembler.push(&frames[0]).unwrap(), Some(b"frame".to_vec()));
        assert!(assembler.push(&frames[0]).is_err());
        let mut oversized = frames[0].clone();
        oversized.extend(std::iter::repeat_n(0, FIPS_APPLICATION_FRAME_BYTES));
        assert!(
            FipsApplicationFrameAssembler::default()
                .push(&oversized)
                .is_err()
        );
    }

    #[test]
    fn app_envelopes_require_a_positive_id_and_round_trip() {
        let envelope = FipsApplicationEnvelope::app(7, r#"{"query":"hello"}"#.to_string()).unwrap();
        assert_eq!(
            FipsApplicationEnvelope::decode(&envelope.encode().unwrap()).unwrap(),
            envelope
        );
        assert!(FipsApplicationEnvelope::app(0, "frame".to_string()).is_err());
    }
}
