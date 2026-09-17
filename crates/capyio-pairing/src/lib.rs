#![forbid(unsafe_code)]

//! Bounded post-pairing records. This crate never stores private keys and does
//! not turn an unauthenticated discovery packet into authority.

use std::collections::BTreeMap;

use capyio_core::NodeId;
use capyio_discovery::{DISCOVERY_CANDIDATE_TTL_MS, DiscoveryCandidate};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const MAX_PAIRED_PEERS: usize = 64;
pub const MAX_PEER_DISPLAY_NAME_BYTES: usize = 128;
pub const MAX_SERVER_NAME_BYTES: usize = 253;
pub const MAX_CREDENTIAL_HANDLE_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CertificateFingerprint([u8; 32]);

impl CertificateFingerprint {
    pub fn new(bytes: [u8; 32]) -> Result<Self, PairingError> {
        if bytes == [0; 32] {
            return Err(PairingError::InvalidCertificateFingerprint);
        }
        Ok(Self(bytes))
    }

    #[must_use]
    pub fn from_certificate_der(certificate_der: &[u8]) -> Option<Self> {
        if certificate_der.is_empty() {
            return None;
        }
        let bytes: [u8; 32] = Sha256::digest(certificate_der).into();
        Self::new(bytes).ok()
    }

    #[must_use]
    pub const fn as_bytes(self) -> [u8; 32] {
        self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CredentialHandle(String);

impl CredentialHandle {
    pub fn new(value: impl Into<String>) -> Result<Self, PairingError> {
        let value = value.into();
        if value.is_empty()
            || value.len() > MAX_CREDENTIAL_HANDLE_BYTES
            || !value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':')
            })
        {
            return Err(PairingError::InvalidCredentialHandle);
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PairingState {
    Active,
    Revoked { revoked_at_ms: u64 },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PairedPeerRecord {
    pub node_id: NodeId,
    pub display_name: String,
    pub server_name: String,
    pub credential_handle: CredentialHandle,
    pub peer_certificate_sha256: CertificateFingerprint,
    pub paired_at_ms: u64,
    pub state: PairingState,
}

impl PairedPeerRecord {
    pub fn new(
        node_id: NodeId,
        display_name: impl Into<String>,
        server_name: impl Into<String>,
        credential_handle: CredentialHandle,
        peer_certificate_sha256: CertificateFingerprint,
        paired_at_ms: u64,
    ) -> Result<Self, PairingError> {
        if node_id.as_uuid().is_nil() {
            return Err(PairingError::InvalidNodeId);
        }
        let display_name = display_name.into();
        validate_display_name(&display_name)?;
        let server_name = server_name.into();
        validate_server_name(&server_name)?;
        Ok(Self {
            node_id,
            display_name,
            server_name,
            credential_handle,
            peer_certificate_sha256,
            paired_at_ms,
            state: PairingState::Active,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PairedControlCandidate {
    pub node_id: NodeId,
    pub endpoint: std::net::SocketAddr,
    pub server_name: String,
    pub credential_handle: CredentialHandle,
    pub peer_certificate_sha256: CertificateFingerprint,
    pub instance_nonce: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CandidateTrust {
    Expired,
    Unpaired,
    Revoked,
    Paired(PairedControlCandidate),
}

#[derive(Clone, Debug)]
pub struct PairedPeerDirectory {
    local_node_id: NodeId,
    peers: BTreeMap<NodeId, PairedPeerRecord>,
}

impl PairedPeerDirectory {
    pub fn new(local_node_id: NodeId) -> Result<Self, PairingError> {
        if local_node_id.as_uuid().is_nil() {
            return Err(PairingError::InvalidNodeId);
        }
        Ok(Self {
            local_node_id,
            peers: BTreeMap::new(),
        })
    }

    pub fn add(&mut self, record: PairedPeerRecord) -> Result<(), PairingError> {
        if record.node_id == self.local_node_id {
            return Err(PairingError::LocalNodeCannotBePaired);
        }
        if self.peers.contains_key(&record.node_id) {
            return Err(PairingError::DuplicatePeer(record.node_id));
        }
        if self.peers.len() >= MAX_PAIRED_PEERS {
            return Err(PairingError::CapacityReached);
        }
        self.peers.insert(record.node_id, record);
        Ok(())
    }

    pub fn revoke(&mut self, node_id: NodeId, revoked_at_ms: u64) -> Result<(), PairingError> {
        let peer = self
            .peers
            .get_mut(&node_id)
            .ok_or(PairingError::UnknownPeer(node_id))?;
        if revoked_at_ms < peer.paired_at_ms {
            return Err(PairingError::InvalidRevocationTime);
        }
        peer.state = PairingState::Revoked { revoked_at_ms };
        Ok(())
    }

    #[must_use]
    pub fn classify(&self, candidate: DiscoveryCandidate, now_ms: u64) -> CandidateTrust {
        if now_ms.saturating_sub(candidate.last_seen_ms) > DISCOVERY_CANDIDATE_TTL_MS {
            return CandidateTrust::Expired;
        }
        let Some(peer) = self.peers.get(&candidate.node_id) else {
            return CandidateTrust::Unpaired;
        };
        if matches!(peer.state, PairingState::Revoked { .. }) {
            return CandidateTrust::Revoked;
        }
        CandidateTrust::Paired(PairedControlCandidate {
            node_id: candidate.node_id,
            endpoint: candidate.endpoint,
            server_name: peer.server_name.clone(),
            credential_handle: peer.credential_handle.clone(),
            peer_certificate_sha256: peer.peer_certificate_sha256,
            instance_nonce: candidate.instance_nonce,
        })
    }

    pub fn peers(&self) -> impl ExactSizeIterator<Item = &PairedPeerRecord> {
        self.peers.values()
    }
}

fn validate_display_name(value: &str) -> Result<(), PairingError> {
    if value.is_empty()
        || value.len() > MAX_PEER_DISPLAY_NAME_BYTES
        || value.chars().any(char::is_control)
    {
        Err(PairingError::InvalidDisplayName)
    } else {
        Ok(())
    }
}

fn validate_server_name(value: &str) -> Result<(), PairingError> {
    if value.is_empty()
        || value.len() > MAX_SERVER_NAME_BYTES
        || !value.is_ascii()
        || !value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b':' | b'[' | b']')
        })
    {
        Err(PairingError::InvalidServerName)
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Error, Eq, PartialEq)]
pub enum PairingError {
    #[error("paired Node ID is invalid")]
    InvalidNodeId,
    #[error("local Node cannot be added as a paired peer")]
    LocalNodeCannotBePaired,
    #[error("paired peer display name is invalid")]
    InvalidDisplayName,
    #[error("paired peer TLS server name is invalid")]
    InvalidServerName,
    #[error("secure credential handle is invalid")]
    InvalidCredentialHandle,
    #[error("peer certificate fingerprint is invalid")]
    InvalidCertificateFingerprint,
    #[error("paired peer {0} already exists; credential replacement must be explicit")]
    DuplicatePeer(NodeId),
    #[error("paired peer capacity reached")]
    CapacityReached,
    #[error("paired peer {0} is unknown")]
    UnknownPeer(NodeId),
    #[error("revocation time predates pairing")]
    InvalidRevocationTime,
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};

    use super::*;

    #[test]
    fn exact_pairing_upgrades_only_matching_fresh_discovery_candidate() {
        let local = NodeId::new();
        let peer = NodeId::new();
        let mut directory = PairedPeerDirectory::new(local).expect("directory");
        directory.add(record(peer, 100)).expect("pair peer");
        let candidate = candidate(peer, 110);

        let CandidateTrust::Paired(resolved) = directory.classify(candidate, 120) else {
            panic!("expected paired candidate");
        };
        assert_eq!(resolved.node_id, peer);
        assert_eq!(resolved.endpoint, candidate.endpoint);
        assert_eq!(resolved.server_name, "peer.capyio.test");
        assert_eq!(resolved.credential_handle.as_str(), "os-keystore:peer-1");
        assert_eq!(resolved.instance_nonce, candidate.instance_nonce);
    }

    #[test]
    fn unpaired_expired_and_revoked_candidates_never_become_connectable() {
        let local = NodeId::new();
        let peer = NodeId::new();
        let mut directory = PairedPeerDirectory::new(local).expect("directory");
        assert_eq!(
            directory.classify(candidate(peer, 10), 20),
            CandidateTrust::Unpaired
        );
        directory.add(record(peer, 30)).expect("pair peer");
        assert_eq!(
            directory.classify(candidate(peer, 10), 10 + DISCOVERY_CANDIDATE_TTL_MS + 1),
            CandidateTrust::Expired
        );
        directory.revoke(peer, 40).expect("revoke");
        assert_eq!(
            directory.classify(candidate(peer, 50), 51),
            CandidateTrust::Revoked
        );
    }

    #[test]
    fn pairing_records_reject_secret_like_or_ambiguous_metadata() {
        assert!(CredentialHandle::new("../../private-key.pem").is_err());
        assert!(CredentialHandle::new("os-keystore:peer_1").is_ok());
        assert!(CertificateFingerprint::from_certificate_der(&[]).is_none());
        assert!(CertificateFingerprint::new([0; 32]).is_err());
        let handle = CredentialHandle::new("os-keystore:peer-1").expect("handle");
        let fingerprint =
            CertificateFingerprint::from_certificate_der(b"certificate").expect("fingerprint");
        assert!(matches!(
            PairedPeerRecord::new(
                NodeId::new(),
                "bad\nname",
                "peer.capyio.test",
                handle.clone(),
                fingerprint,
                1,
            ),
            Err(PairingError::InvalidDisplayName)
        ));
        assert!(matches!(
            PairedPeerRecord::new(
                NodeId::new(),
                "Peer",
                "https://peer/",
                handle,
                fingerprint,
                1,
            ),
            Err(PairingError::InvalidServerName)
        ));
    }

    #[test]
    fn directory_is_bounded_and_rejects_silent_repairing() {
        let local = NodeId::new();
        let mut directory = PairedPeerDirectory::new(local).expect("directory");
        let first = NodeId::new();
        directory.add(record(first, 1)).expect("first");
        assert!(matches!(
            directory.add(record(first, 2)),
            Err(PairingError::DuplicatePeer(id)) if id == first
        ));
        for index in 1..MAX_PAIRED_PEERS {
            directory
                .add(record(NodeId::new(), index as u64 + 2))
                .expect("bounded peer");
        }
        assert_eq!(directory.peers().len(), MAX_PAIRED_PEERS);
        assert!(matches!(
            directory.add(record(NodeId::new(), 1000)),
            Err(PairingError::CapacityReached)
        ));
        assert_eq!(
            directory.revoke(first, 0),
            Err(PairingError::InvalidRevocationTime)
        );
    }

    fn record(node_id: NodeId, paired_at_ms: u64) -> PairedPeerRecord {
        PairedPeerRecord::new(
            node_id,
            "Test peer",
            "peer.capyio.test",
            CredentialHandle::new("os-keystore:peer-1").expect("handle"),
            CertificateFingerprint::from_certificate_der(b"certificate").expect("fingerprint"),
            paired_at_ms,
        )
        .expect("record")
    }

    fn candidate(node_id: NodeId, last_seen_ms: u64) -> DiscoveryCandidate {
        DiscoveryCandidate {
            node_id,
            endpoint: SocketAddr::new(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 9)), 42420),
            instance_nonce: 9,
            last_seen_ms,
        }
    }
}
