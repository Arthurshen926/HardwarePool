use super::*;
use capyio_control_credentials::NodeIdentityV2;
use capyio_pairing::{
    CertificateFingerprint, MAX_ISSUER_DER, PairedPeerDirectoryV2, PairedPeerRecord, PairedPeerV2,
    PairingError, PreparedPeerV2,
};
use std::sync::Arc;

const IDENTITY: &str = "identity-v2.dpapi";
const TRUST: &str = "peers-v2.json";
const PENDING: &str = "pending-v2.json";

impl WindowsPairingStore {
    pub fn open_v2_for_user() -> Result<Self, PairingStoreError> {
        Self::open_v2(&current_user_local_app_data()?)
    }
    pub fn open_v2(base: &Path) -> Result<Self, PairingStoreError> {
        let mut store = Self::from_local_app_data(base, NodeId::new())?;
        let _lock = store.write_lock()?;
        let path = store.root.join(IDENTITY);
        let identity = match read_bounded_optional(&path, MAX_PROTECTED_CREDENTIAL_BYTES)? {
            Some(bytes) => {
                let mut raw = protection::unprotect(&bytes)
                    .map_err(|e| PairingStoreError::IdentityUnavailable(e.to_string()))?;
                let result = NodeIdentityV2::decode_secret(&raw);
                raw.fill(0);
                result.map_err(PairingStoreError::IdentityUnavailable)?
            }
            None => {
                if store
                    .root
                    .join(TRUST)
                    .try_exists()
                    .map_err(PairingStoreError::Read)?
                    || store
                        .root
                        .join(PENDING)
                        .try_exists()
                        .map_err(PairingStoreError::Read)?
                {
                    return Err(PairingStoreError::IdentityUnavailable(
                        "identity missing from initialized store".into(),
                    ));
                }
                let identity = NodeIdentityV2::generate(NodeId::new())
                    .map_err(PairingStoreError::IdentityUnavailable)?;
                let mut bytes = identity
                    .encode_secret()
                    .map_err(PairingStoreError::IdentityUnavailable)?;
                let protected = protection::protect(&bytes);
                bytes.fill(0);
                atomic_write(&path, &protected?)?;
                identity
            }
        };
        store.local_node_id = identity.node_id();
        store.mesh_identity = Some(Arc::new(identity));
        if !store
            .root
            .join(TRUST)
            .try_exists()
            .map_err(PairingStoreError::Read)?
            && !store.has_legacy()?
        {
            store.write_v2(&PairedPeerDirectoryV2::new(store.local_node_id)?)?;
        }
        Ok(store)
    }

    fn has_legacy(&self) -> Result<bool, PairingStoreError> {
        for name in [
            DIRECTORY_FILE,
            CREDENTIAL_DIRECTORY,
            "node-identity-v1.json",
        ] {
            if self
                .root
                .join(name)
                .try_exists()
                .map_err(PairingStoreError::Read)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn control_port(&self) -> Result<Option<u16>, PairingStoreError> {
        let bytes = read_bounded_optional(&self.root.join("control-port-v2"), 2)?;
        bytes
            .map(|b| {
                b.try_into()
                    .ok()
                    .map(u16::from_be_bytes)
                    .filter(|n| *n != 0)
                    .ok_or(PairingStoreError::InvalidStoreIdentity)
            })
            .transpose()
    }
    pub fn remember_control_port(&self, port: u16) -> Result<(), PairingStoreError> {
        atomic_write(&self.root.join("control-port-v2"), &port.to_be_bytes())
    }
    fn endpoint_path(&self, leaf: CertificateFingerprint) -> PathBuf {
        self.root.join("endpoints-v2").join(leaf.hex())
    }
    pub fn endpoint_hint(
        &self,
        leaf: CertificateFingerprint,
    ) -> Result<Option<std::net::SocketAddr>, PairingStoreError> {
        let bytes = read_bounded_optional(&self.endpoint_path(leaf), 128)?;
        bytes
            .map(|s| {
                std::str::from_utf8(&s)
                    .ok()
                    .and_then(|v| v.parse().ok())
                    .ok_or(PairingStoreError::InvalidStoreIdentity)
            })
            .transpose()
    }
    pub fn remember_endpoint(
        &self,
        leaf: CertificateFingerprint,
        address: std::net::SocketAddr,
    ) -> Result<(), PairingStoreError> {
        if address.port() == 0 || address.ip().is_unspecified() || address.ip().is_multicast() {
            return Err(PairingStoreError::InvalidPath);
        }
        let _lock = self.write_lock()?;
        if self.load_v2()?.active_by_leaf(leaf).is_none() {
            return Err(PairingError::InvalidCertificateFingerprint.into());
        }
        atomic_write(&self.endpoint_path(leaf), address.to_string().as_bytes())
    }
    fn displaced_path(&self, pin: CertificateFingerprint, port: capyio_core::PortRef) -> PathBuf {
        self.root.join("displaced-v2").join(format!(
            "{}-{}-{}",
            pin.hex(),
            port.capability_id,
            port.port_id
        ))
    }
    pub fn auto_reclaim_suppressed(
        &self,
        pin: CertificateFingerprint,
        port: capyio_core::PortRef,
    ) -> Result<bool, PairingStoreError> {
        Ok(read_bounded_optional(&self.displaced_path(pin, port), 1)?.is_some_and(|v| v != b"0"))
    }
    pub fn record_displacement(
        &self,
        pin: CertificateFingerprint,
        port: capyio_core::PortRef,
        suppress: bool,
    ) -> Result<(), PairingStoreError> {
        let path = self.displaced_path(pin, port);
        if !suppress && !path.try_exists().map_err(PairingStoreError::Read)? {
            return Ok(());
        }
        fs::create_dir_all(path.parent().expect("displacement directory"))
            .map_err(PairingStoreError::Write)?;
        atomic_write(&path, if suppress { b"1" } else { b"0" })
    }
    pub fn auto_connect(&self) -> Result<bool, PairingStoreError> {
        match read_bounded_optional(&self.root.join("auto-connect-v2"), 1)?.as_deref() {
            None | Some(b"1") => Ok(true),
            Some(b"0") => Ok(false),
            _ => Err(PairingStoreError::InvalidStoreIdentity),
        }
    }
    pub fn set_auto_connect(&self, enabled: bool) -> Result<(), PairingStoreError> {
        atomic_write(
            &self.root.join("auto-connect-v2"),
            if enabled { b"1" } else { b"0" },
        )
    }
    pub fn identity(&self) -> Result<Arc<NodeIdentityV2>, PairingStoreError> {
        self.mesh_identity
            .clone()
            .ok_or(PairingStoreError::InvalidStoreIdentity)
    }
    fn lock_file(&self, name: &str) -> Result<File, PairingStoreError> {
        fs::create_dir_all(&self.root).map_err(PairingStoreError::Write)?;
        File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.root.join(name))
            .map_err(PairingStoreError::Write)
    }
    fn write_lock(&self) -> Result<File, PairingStoreError> {
        let lock = self.lock_file("trust-v2.lock")?;
        lock.lock().map_err(PairingStoreError::Write)?;
        Ok(lock)
    }
    pub fn claim_daemon(&self) -> Result<File, PairingStoreError> {
        let lock = self.lock_file("node-host-v2.lock")?;
        lock.try_lock()
            .map_err(|e| PairingStoreError::Write(e.into()))?;
        Ok(lock)
    }
    pub fn load_v2(&self) -> Result<PairedPeerDirectoryV2, PairingStoreError> {
        self.identity()?;
        let bytes = read_bounded_optional(&self.root.join(TRUST), MAX_PAIRED_DIRECTORY_JSON_BYTES)?
            .ok_or(PairingError::RePairRequired)?;
        Ok(PairedPeerDirectoryV2::decode_json(
            self.local_node_id,
            &bytes,
        )?)
    }
    fn write_v2(&self, dir: &PairedPeerDirectoryV2) -> Result<(), PairingStoreError> {
        atomic_write(&self.root.join(TRUST), &dir.encode_json()?)
    }
    /// One-time local migration acknowledgement. Repeating it preserves established v2 trust.
    pub fn reset_v2_pairing(&self) -> Result<(), PairingStoreError> {
        self.identity()?;
        let _lock = self.write_lock()?;
        match self.load_v2() {
            Ok(_) => Ok(()),
            Err(PairingStoreError::Pairing(PairingError::RePairRequired)) => {
                self.write_v2(&PairedPeerDirectoryV2::new(self.local_node_id)?)
            }
            Err(e) => Err(e),
        }
    }
    pub fn set_peer_trusted_personal(
        &self,
        id: NodeId,
        expected: u64,
        value: bool,
    ) -> Result<(), PairingStoreError> {
        let _lock = self.write_lock()?;
        let mut dir = self.load_v2()?;
        dir.set_trusted_personal(expected, id, value)?;
        self.write_v2(&dir)
    }
    pub fn revoke_v2(&self, id: NodeId, expected: u64, time: u64) -> Result<(), PairingStoreError> {
        let _lock = self.write_lock()?;
        let mut dir = self.load_v2()?;
        dir.revoke(expected, id, time)?;
        self.write_v2(&dir)
    }
    fn issuer_path(&self, issuer: CertificateFingerprint) -> PathBuf {
        self.root
            .join("issuers-v2")
            .join(format!("{}.der", issuer.hex()))
    }
    pub fn issuer(&self, reference: CertificateFingerprint) -> Result<Vec<u8>, PairingStoreError> {
        let bytes = read_bounded_optional(&self.issuer_path(reference), MAX_ISSUER_DER)?
            .ok_or(PairingStoreError::CredentialNotFound)?;
        if CertificateFingerprint::from_certificate_der(&bytes) != Some(reference) {
            return Err(PairingError::InvalidCertificateFingerprint.into());
        }
        Ok(bytes)
    }
    pub(super) fn pending_v2(&self) -> Result<Option<PreparedPeerV2>, String> {
        read_bounded_optional(&self.root.join(PENDING), MAX_PAIRED_DIRECTORY_JSON_BYTES)
            .map_err(|e| e.to_string())?
            .map(|bytes| self.decode_prepared(&bytes))
            .transpose()
    }
    fn decode_prepared(&self, bytes: &[u8]) -> Result<PreparedPeerV2, String> {
        if bytes.len() > MAX_PAIRED_DIRECTORY_JSON_BYTES {
            return Err("oversized pairing proposal".into());
        }
        let p: PreparedPeerV2 = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        p.validate().map_err(|e| e.to_string())?;
        if p.local_node != self.local_node_id || !p.peer.active() || p.peer.policy_revision != 1 {
            return Err("invalid prepared trust record".into());
        }
        Ok(p)
    }
    pub(super) fn stage_v2(&self, bytes: &[u8]) -> Result<(), String> {
        let _lock = self.write_lock().map_err(|e| e.to_string())?;
        let p = self.decode_prepared(bytes)?;
        if let Some(old) = self.pending_v2()?
            && (old.peer != p.peer || old.expected_revision != p.expected_revision)
        {
            return Err("another enrollment is pending recovery".into());
        }
        self.load_v2()
            .map_err(|e| e.to_string())?
            .add(p.expected_revision, p.peer.clone())
            .map_err(|e| e.to_string())?;
        atomic_write(&self.issuer_path(p.peer.issuer_ref), &p.issuer_der)
            .map_err(|e| e.to_string())?;
        atomic_write(&self.root.join(PENDING), bytes).map_err(|e| e.to_string())
    }
    pub(super) fn commit_v2(&self) -> Result<Option<PairedPeerRecord>, String> {
        let _lock = self.write_lock().map_err(|e| e.to_string())?;
        let Some(p) = self.pending_v2()? else {
            return Ok(None);
        };
        self.issuer(p.peer.issuer_ref).map_err(|e| e.to_string())?;
        let mut dir = self.load_v2().map_err(|e| e.to_string())?;
        if dir.peer(p.peer.node_id) != Some(&p.peer) {
            if dir.revision() != p.expected_revision {
                // This proposal can never be committed at its approved revision.
                // Keep the winning trust snapshot; a new ceremony may now prepare.
                fs::remove_file(self.root.join(PENDING)).map_err(|e| e.to_string())?;
                return Err(PairingError::RevisionConflict.to_string());
            }
            dir.add(p.expected_revision, p.peer.clone())
                .map_err(|e| e.to_string())?;
            self.write_v2(&dir).map_err(|e| e.to_string())?;
        }
        let record = project(&p.peer).map_err(|e| e.to_string())?;
        fs::remove_file(self.root.join(PENDING)).map_err(|e| e.to_string())?;
        Ok(Some(record))
    }
}

pub(super) fn project(p: &PairedPeerV2) -> Result<PairedPeerRecord, PairingError> {
    let mut record = PairedPeerRecord::new(
        p.node_id,
        p.display_name.clone(),
        p.server_name(),
        CredentialHandle::new(format!("mesh-v2:{}", p.node_id))?,
        p.leaf_sha256,
        p.paired_at_ms,
    )?;
    record.state = p.state;
    Ok(record)
}
