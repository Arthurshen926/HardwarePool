use super::*;

pub const DIRECTORY_SCHEMA_V2: u8 = 2;
pub const MAX_ISSUER_DER: usize = 4096;

impl CertificateFingerprint {
    pub fn hex(self) -> String {
        encode_fingerprint(self)
    }
}

impl Serialize for CertificateFingerprint {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.hex())
    }
}

impl<'de> Deserialize<'de> for CertificateFingerprint {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        decode_fingerprint(&String::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairedPeerV2 {
    pub node_id: NodeId,
    pub display_name: String,
    pub leaf_sha256: CertificateFingerprint,
    pub issuer_ref: CertificateFingerprint,
    pub paired_at_ms: u64,
    pub state: PairingState,
    pub trusted_personal: bool,
    pub policy_revision: u64,
}

impl PairedPeerV2 {
    pub fn active(&self) -> bool {
        self.state == PairingState::Active
    }

    pub fn server_name(&self) -> String {
        format!("node-{}.capyio.local", self.node_id)
    }
}

#[derive(Clone, Debug)]
pub struct PairedPeerDirectoryV2 {
    local_node: NodeId,
    revision: u64,
    by_node: BTreeMap<NodeId, PairedPeerV2>,
    active_by_leaf: BTreeMap<CertificateFingerprint, NodeId>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct DirectoryDocument {
    schema_version: u8,
    local_node: NodeId,
    revision: u64,
    peers: Vec<PairedPeerV2>,
}

impl PairedPeerDirectoryV2 {
    pub fn new(local_node: NodeId) -> Result<Self, PairingError> {
        if local_node.as_uuid().is_nil() {
            return Err(PairingError::InvalidNodeId);
        }
        Ok(Self {
            local_node,
            revision: 0,
            by_node: BTreeMap::new(),
            active_by_leaf: BTreeMap::new(),
        })
    }
    pub fn local_node(&self) -> NodeId {
        self.local_node
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn peers(&self) -> impl ExactSizeIterator<Item = &PairedPeerV2> {
        self.by_node.values()
    }
    pub fn peer(&self, id: NodeId) -> Option<&PairedPeerV2> {
        self.by_node.get(&id)
    }
    pub fn active_by_leaf(&self, pin: CertificateFingerprint) -> Option<&PairedPeerV2> {
        self.active_by_leaf
            .get(&pin)
            .and_then(|id| self.by_node.get(id))
    }
    fn insert(&mut self, peer: PairedPeerV2) -> Result<(), PairingError> {
        if peer.node_id == self.local_node {
            return Err(PairingError::LocalNodeCannotBePaired);
        }
        if peer.node_id.as_uuid().is_nil() {
            return Err(PairingError::InvalidNodeId);
        }
        validate_display_name(&peer.display_name)?;
        if peer.policy_revision == 0 {
            return Err(PairingError::InvalidRevision);
        }
        if matches!(peer.state, PairingState::Revoked { revoked_at_ms } if revoked_at_ms < peer.paired_at_ms)
        {
            return Err(PairingError::InvalidRevocationTime);
        }
        if self.by_node.contains_key(&peer.node_id) {
            return Err(PairingError::DuplicatePeer(peer.node_id));
        }
        if self.peers().any(|p| p.leaf_sha256 == peer.leaf_sha256) {
            return Err(PairingError::DuplicateLeaf);
        }
        if self.by_node.len() >= MAX_PAIRED_PEERS {
            return Err(PairingError::CapacityReached);
        }
        if peer.active() {
            self.active_by_leaf.insert(peer.leaf_sha256, peer.node_id);
        }
        self.by_node.insert(peer.node_id, peer);
        Ok(())
    }
    fn next_revision(&self, expected: u64) -> Result<u64, PairingError> {
        if self.revision != expected {
            return Err(PairingError::RevisionConflict);
        }
        expected.checked_add(1).ok_or(PairingError::InvalidRevision)
    }
    pub fn add(&mut self, expected: u64, peer: PairedPeerV2) -> Result<(), PairingError> {
        let next = self.next_revision(expected)?;
        self.insert(peer)?;
        self.revision = next;
        Ok(())
    }
    pub fn set_trusted_personal(
        &mut self,
        expected: u64,
        id: NodeId,
        value: bool,
    ) -> Result<(), PairingError> {
        let next = self.next_revision(expected)?;
        let p = self
            .by_node
            .get_mut(&id)
            .filter(|p| p.active())
            .ok_or(PairingError::UnknownPeer(id))?;
        if p.trusted_personal != value {
            p.policy_revision = p
                .policy_revision
                .checked_add(1)
                .ok_or(PairingError::InvalidRevision)?;
            p.trusted_personal = value;
            self.revision = next;
        }
        Ok(())
    }
    pub fn revoke(&mut self, expected: u64, id: NodeId, time: u64) -> Result<(), PairingError> {
        let next = self.next_revision(expected)?;
        let p = self
            .by_node
            .get_mut(&id)
            .ok_or(PairingError::UnknownPeer(id))?;
        if time < p.paired_at_ms {
            return Err(PairingError::InvalidRevocationTime);
        }
        if p.active() {
            p.policy_revision = p
                .policy_revision
                .checked_add(1)
                .ok_or(PairingError::InvalidRevision)?;
            p.state = PairingState::Revoked {
                revoked_at_ms: time,
            };
            p.trusted_personal = false;
            self.active_by_leaf.remove(&p.leaf_sha256);
            self.revision = next;
        }
        Ok(())
    }
    pub fn encode_json(&self) -> Result<Vec<u8>, PairingError> {
        let bytes = serde_json::to_vec(&DirectoryDocument {
            schema_version: DIRECTORY_SCHEMA_V2,
            local_node: self.local_node,
            revision: self.revision,
            peers: self.peers().cloned().collect(),
        })
        .map_err(|_| PairingError::InvalidDirectoryJson)?;
        if bytes.len() > MAX_PAIRED_DIRECTORY_JSON_BYTES {
            return Err(PairingError::DirectoryTooLarge);
        }
        Ok(bytes)
    }
    pub fn decode_json(owner: NodeId, bytes: &[u8]) -> Result<Self, PairingError> {
        if bytes.len() > MAX_PAIRED_DIRECTORY_JSON_BYTES {
            return Err(PairingError::DirectoryTooLarge);
        }
        #[derive(Deserialize)]
        struct Version {
            #[serde(rename = "schemaVersion")]
            version: u8,
        }
        match serde_json::from_slice::<Version>(bytes)
            .map_err(|_| PairingError::InvalidDirectoryJson)?
            .version
        {
            1 => return Err(PairingError::RePairRequired),
            DIRECTORY_SCHEMA_V2 => (),
            _ => return Err(PairingError::UnsupportedDirectorySchema),
        }
        let doc: DirectoryDocument =
            serde_json::from_slice(bytes).map_err(|_| PairingError::InvalidDirectoryJson)?;
        if owner != doc.local_node {
            return Err(PairingError::InvalidNodeId);
        }
        let mut directory = Self::new(owner)?;
        for peer in doc.peers {
            directory.insert(peer)?;
        }
        if doc.revision < directory.by_node.len() as u64 {
            return Err(PairingError::InvalidRevision);
        }
        directory.revision = doc.revision;
        Ok(directory)
    }
}

/// Local prepare journal. Its payload contains only public trust material.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreparedPeerV2 {
    pub local_node: NodeId,
    pub expected_revision: u64,
    pub peer: PairedPeerV2,
    pub issuer_der: Vec<u8>,
}

impl PreparedPeerV2 {
    pub fn validate(&self) -> Result<(), PairingError> {
        if self.issuer_der.len() > MAX_ISSUER_DER
            || CertificateFingerprint::from_certificate_der(&self.issuer_der)
                != Some(self.peer.issuer_ref)
        {
            return Err(PairingError::InvalidCertificateFingerprint);
        }
        PairedPeerDirectoryV2::new(self.local_node)?.add(0, self.peer.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schema_bound_index_and_tombstones_survive_reload() {
        let local = NodeId::new();
        let mut d = PairedPeerDirectoryV2::new(local).unwrap();
        let p = PairedPeerV2 {
            node_id: NodeId::new(),
            display_name: "个人设备".repeat(10),
            leaf_sha256: CertificateFingerprint::new([17; 32]).unwrap(),
            issuer_ref: CertificateFingerprint::new([8; 32]).unwrap(),
            paired_at_ms: 1,
            state: PairingState::Active,
            trusted_personal: false,
            policy_revision: 1,
        };
        d.add(0, p.clone()).unwrap();
        d.revoke(1, p.node_id, 2).unwrap();
        let mut duplicate = p.clone();
        duplicate.node_id = NodeId::new();
        assert_eq!(d.add(2, duplicate), Err(PairingError::DuplicateLeaf));
        for n in 1..64 {
            let mut q = p.clone();
            q.node_id = NodeId::new();
            q.leaf_sha256 = CertificateFingerprint::new([n + 32; 32]).unwrap();
            d.add(d.revision(), q).unwrap();
        }
        let bytes = d.encode_json().unwrap();
        let mut d = PairedPeerDirectoryV2::decode_json(local, &bytes).unwrap();
        assert_eq!(d.peers().len(), 64);
        assert!(d.active_by_leaf(p.leaf_sha256).is_none());
        let mut extra = p;
        extra.node_id = NodeId::new();
        extra.leaf_sha256 = CertificateFingerprint::new([255; 32]).unwrap();
        assert_eq!(
            d.add(d.revision(), extra),
            Err(PairingError::CapacityReached)
        );
        assert!(matches!(
            PairedPeerDirectoryV2::decode_json(local, br#"{"schemaVersion":1,"peers":[]}"#),
            Err(PairingError::RePairRequired)
        ));
    }
}
