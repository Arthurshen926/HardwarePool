#![forbid(unsafe_code)]

//! Fixed-size LAN discovery candidate records. This crate performs no I/O and
//! grants no trust: a decoded record is only a hint for a later authenticated
//! connection attempt.

use capyio_core::NodeId;
use thiserror::Error;
use uuid::Uuid;

pub const DISCOVERY_RECORD_BYTES: usize = 32;
pub const DISCOVERY_VERSION: u8 = 1;
const MAGIC: [u8; 4] = *b"CPYD";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiscoveryAnnouncement {
    pub node_id: NodeId,
    pub control_port: u16,
    /// Random per-process value used only to distinguish restarts. It is not a
    /// credential, challenge, replay window or stable identity.
    pub instance_nonce: u64,
}

impl DiscoveryAnnouncement {
    pub fn new(
        node_id: NodeId,
        control_port: u16,
        instance_nonce: u64,
    ) -> Result<Self, DiscoveryError> {
        if node_id.as_uuid().is_nil() {
            return Err(DiscoveryError::NilNodeId);
        }
        if control_port == 0 {
            return Err(DiscoveryError::InvalidControlPort);
        }
        if instance_nonce == 0 {
            return Err(DiscoveryError::InvalidInstanceNonce);
        }
        Ok(Self {
            node_id,
            control_port,
            instance_nonce,
        })
    }

    #[must_use]
    pub fn encode(self) -> [u8; DISCOVERY_RECORD_BYTES] {
        let mut bytes = [0_u8; DISCOVERY_RECORD_BYTES];
        bytes[..4].copy_from_slice(&MAGIC);
        bytes[4] = DISCOVERY_VERSION;
        // Byte 5 is the flags field. Version 1 requires its zero value.
        bytes[6..8].copy_from_slice(&self.control_port.to_be_bytes());
        bytes[8..24].copy_from_slice(self.node_id.as_uuid().as_bytes());
        bytes[24..32].copy_from_slice(&self.instance_nonce.to_be_bytes());
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, DiscoveryError> {
        if bytes.len() != DISCOVERY_RECORD_BYTES {
            return Err(DiscoveryError::InvalidLength(bytes.len()));
        }
        if bytes[..4] != MAGIC {
            return Err(DiscoveryError::InvalidMagic);
        }
        if bytes[4] != DISCOVERY_VERSION {
            return Err(DiscoveryError::UnsupportedVersion(bytes[4]));
        }
        if bytes[5] != 0 {
            return Err(DiscoveryError::UnknownFlags(bytes[5]));
        }
        let control_port = u16::from_be_bytes([bytes[6], bytes[7]]);
        let node_id = NodeId::from_uuid(
            Uuid::from_slice(&bytes[8..24]).map_err(|_| DiscoveryError::InvalidNodeId)?,
        );
        let instance_nonce = u64::from_be_bytes(
            bytes[24..32]
                .try_into()
                .map_err(|_| DiscoveryError::InvalidInstanceNonce)?,
        );
        Self::new(node_id, control_port, instance_nonce)
    }
}

#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
pub enum DiscoveryError {
    #[error("discovery record has invalid length {0}")]
    InvalidLength(usize),
    #[error("discovery record has unknown magic")]
    InvalidMagic,
    #[error("discovery record version {0} is unsupported")]
    UnsupportedVersion(u8),
    #[error("discovery record flags {0:#04x} are unknown")]
    UnknownFlags(u8),
    #[error("discovery record has an invalid Node ID")]
    InvalidNodeId,
    #[error("discovery record must not use the nil Node ID")]
    NilNodeId,
    #[error("discovery control port must be non-zero")]
    InvalidControlPort,
    #[error("discovery instance nonce must be non-zero")]
    InvalidInstanceNonce,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn announcement() -> DiscoveryAnnouncement {
        DiscoveryAnnouncement::new(NodeId::new(), 42420, 0x0102_0304_0506_0708)
            .expect("valid announcement")
    }

    #[test]
    fn exact_record_round_trips_without_endpoint_or_secret() {
        let value = announcement();
        let encoded = value.encode();
        assert_eq!(encoded.len(), DISCOVERY_RECORD_BYTES);
        assert_eq!(&encoded[..8], b"CPYD\x01\x00\xa5\xb4");
        assert_eq!(DiscoveryAnnouncement::decode(&encoded), Ok(value));
    }

    #[test]
    fn framing_and_future_fields_fail_closed() {
        let encoded = announcement().encode();
        for length in [0, 1, DISCOVERY_RECORD_BYTES - 1] {
            assert!(matches!(
                DiscoveryAnnouncement::decode(&encoded[..length]),
                Err(DiscoveryError::InvalidLength(_))
            ));
        }
        let mut trailing = encoded.to_vec();
        trailing.push(0);
        assert!(matches!(
            DiscoveryAnnouncement::decode(&trailing),
            Err(DiscoveryError::InvalidLength(_))
        ));
        let mut invalid = encoded;
        invalid[0] = b'X';
        assert_eq!(
            DiscoveryAnnouncement::decode(&invalid),
            Err(DiscoveryError::InvalidMagic)
        );
        invalid = encoded;
        invalid[4] = 2;
        assert_eq!(
            DiscoveryAnnouncement::decode(&invalid),
            Err(DiscoveryError::UnsupportedVersion(2))
        );
        invalid = encoded;
        invalid[5] = 1;
        assert_eq!(
            DiscoveryAnnouncement::decode(&invalid),
            Err(DiscoveryError::UnknownFlags(1))
        );
    }

    #[test]
    fn zero_identity_port_and_nonce_are_rejected() {
        assert_eq!(
            DiscoveryAnnouncement::new(NodeId::from_uuid(Uuid::nil()), 1, 1),
            Err(DiscoveryError::NilNodeId)
        );
        assert_eq!(
            DiscoveryAnnouncement::new(NodeId::new(), 0, 1),
            Err(DiscoveryError::InvalidControlPort)
        );
        assert_eq!(
            DiscoveryAnnouncement::new(NodeId::new(), 1, 0),
            Err(DiscoveryError::InvalidInstanceNonce)
        );
    }

    #[test]
    fn decoded_zero_fields_are_rejected() {
        let encoded = announcement().encode();
        let mut invalid = encoded;
        invalid[6..8].fill(0);
        assert_eq!(
            DiscoveryAnnouncement::decode(&invalid),
            Err(DiscoveryError::InvalidControlPort)
        );
        invalid = encoded;
        invalid[8..24].fill(0);
        assert_eq!(
            DiscoveryAnnouncement::decode(&invalid),
            Err(DiscoveryError::NilNodeId)
        );
        invalid = encoded;
        invalid[24..32].fill(0);
        assert_eq!(
            DiscoveryAnnouncement::decode(&invalid),
            Err(DiscoveryError::InvalidInstanceNonce)
        );
    }
}
