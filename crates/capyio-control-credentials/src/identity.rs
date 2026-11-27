use std::sync::Arc;

use super::ControlCredentialBundle;
use capyio_core::NodeId;
use rcgen::{
    BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose, PKCS_ECDSA_P256_SHA256,
};
use rustls::{
    RootCertStore,
    client::{WebPkiServerVerifier, danger::ServerCertVerifier},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    server::WebPkiClientVerifier,
    sign::CertifiedKey,
};

/// Operational identity. The issuer private key exists only during generation.
pub struct NodeIdentityV2 {
    node_id: NodeId,
    leaf: Vec<u8>,
    issuer: Vec<u8>,
    key: IdentityKey,
}
enum IdentityKey {
    Software(Vec<u8>),
    External(Arc<dyn rustls::sign::SigningKey>),
}
impl Drop for NodeIdentityV2 {
    fn drop(&mut self) {
        if let IdentityKey::Software(bytes) = &mut self.key {
            bytes.fill(0);
        }
    }
}

pub fn validate_node_certificate(node: NodeId, leaf: &[u8], issuer: &[u8]) -> Result<(), String> {
    if node.as_uuid().is_nil()
        || leaf.is_empty()
        || issuer.is_empty()
        || leaf.len() > 4096
        || issuer.len() > 4096
    {
        return Err("invalid node identity descriptor".into());
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut roots = RootCertStore::empty();
    roots
        .add(CertificateDer::from(issuer))
        .map_err(|e| e.to_string())?;
    let roots = Arc::new(roots);
    let name =
        ServerName::try_from(format!("node-{node}.capyio.local")).map_err(|e| e.to_string())?;
    let leaf = CertificateDer::from(leaf);
    let now = UnixTime::now();
    WebPkiServerVerifier::builder_with_provider(roots.clone(), provider.clone())
        .build()
        .map_err(|e| e.to_string())?
        .verify_server_cert(&leaf, &[], &name, &[], now)
        .map_err(|e| e.to_string())?;
    WebPkiClientVerifier::builder_with_provider(roots, provider)
        .build()
        .map_err(|e| e.to_string())?
        .verify_client_cert(&leaf, &[], now)
        .map_err(|e| e.to_string())?;
    Ok(())
}

impl NodeIdentityV2 {
    pub fn generate(node_id: NodeId) -> Result<Self, String> {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(|e| e.to_string())?;
        let (leaf, issuer) = Self::issue(node_id, &key)?;
        Self::from_parts(node_id, leaf, issuer, key.serialize_der())
    }
    fn issue(
        node_id: NodeId,
        key: &impl rcgen::PublicKeyData,
    ) -> Result<(Vec<u8>, Vec<u8>), String> {
        let mut ca = CertificateParams::new(Vec::<String>::new()).map_err(|e| e.to_string())?;
        ca.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        ca.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let ca_key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).map_err(|e| e.to_string())?;
        let issuer = ca
            .self_signed(&ca_key)
            .map_err(|e| e.to_string())?
            .der()
            .to_vec();
        let mut params = CertificateParams::new(vec![format!("node-{node_id}.capyio.local")])
            .map_err(|e| e.to_string())?;
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![
            ExtendedKeyUsagePurpose::ClientAuth,
            ExtendedKeyUsagePurpose::ServerAuth,
        ];
        let leaf = params
            .signed_by(key, &Issuer::new(ca, ca_key))
            .map_err(|e| e.to_string())?
            .der()
            .to_vec();
        Ok((leaf, issuer))
    }
    /// Issue a leaf for the uncompressed SEC1 point of a platform-owned P-256 key.
    pub fn issue_external(node_id: NodeId, point: &[u8]) -> Result<(Vec<u8>, Vec<u8>), String> {
        struct Point<'a>(&'a [u8]);
        impl rcgen::PublicKeyData for Point<'_> {
            fn der_bytes(&self) -> &[u8] {
                self.0
            }
            fn algorithm(&self) -> &'static rcgen::SignatureAlgorithm {
                &PKCS_ECDSA_P256_SHA256
            }
        }
        if point.len() != 65 || point[0] != 4 || node_id.as_uuid().is_nil() {
            return Err("invalid P-256 identity".into());
        }
        Self::issue(node_id, &Point(point))
    }
    pub fn from_signer(
        node_id: NodeId,
        leaf: Vec<u8>,
        issuer: Vec<u8>,
        signer: Arc<dyn rustls::sign::SigningKey>,
    ) -> Result<Self, String> {
        Self::validated(node_id, leaf, issuer, IdentityKey::External(signer))
    }
    fn from_parts(
        node_id: NodeId,
        leaf: Vec<u8>,
        issuer: Vec<u8>,
        pkcs8: Vec<u8>,
    ) -> Result<Self, String> {
        Self::validated(node_id, leaf, issuer, IdentityKey::Software(pkcs8))
    }
    fn validated(
        node_id: NodeId,
        leaf: Vec<u8>,
        issuer: Vec<u8>,
        key: IdentityKey,
    ) -> Result<Self, String> {
        let id = Self {
            node_id,
            leaf,
            issuer,
            key,
        };
        validate_node_certificate(node_id, &id.leaf, &id.issuer)?;
        let certified = id.certified_key()?;
        certified.keys_match().map_err(|e| e.to_string())?;
        if certified
            .key
            .choose_scheme(&[rustls::SignatureScheme::ECDSA_NISTP256_SHA256])
            .is_none()
        {
            return Err("identity does not have a P-256 operational signer".into());
        }
        Ok(id)
    }
    pub fn node_id(&self) -> NodeId {
        self.node_id
    }
    pub fn leaf_der(&self) -> &[u8] {
        &self.leaf
    }
    pub fn issuer_der(&self) -> &[u8] {
        &self.issuer
    }
    pub fn certified_key(&self) -> Result<Arc<CertifiedKey>, String> {
        let bytes = match &self.key {
            IdentityKey::External(key) => {
                return Ok(Arc::new(CertifiedKey::new(
                    vec![CertificateDer::from(self.leaf.clone())],
                    key.clone(),
                )));
            }
            IdentityKey::Software(bytes) => bytes,
        };
        let provider = rustls::crypto::ring::default_provider();
        let key = PrivateKeyDer::try_from(bytes.clone()).map_err(str::to_owned)?;
        CertifiedKey::from_der(
            vec![CertificateDer::from(self.leaf.clone())],
            key,
            &provider,
        )
        .map(Arc::new)
        .map_err(|e| e.to_string())
    }
    /// In-memory adapter for existing TLS consumers. Never persisted per peer.
    pub fn bundle_for(&self, peer_issuer: &[u8]) -> Result<ControlCredentialBundle, String> {
        let IdentityKey::Software(bytes) = &self.key else {
            return Err("identity key is non-exportable".into());
        };
        ControlCredentialBundle::new(
            vec![self.leaf.clone(), self.issuer.clone()],
            bytes.clone(),
            peer_issuer.to_vec(),
        )
        .map_err(|e| e.to_string())
    }
    /// Native secure-store payload. Caller protects and clears the returned bytes.
    pub fn encode_secret(&self) -> Result<Vec<u8>, String> {
        let mut bytes = b"CPYIDV02".to_vec();
        bytes.extend_from_slice(self.node_id.as_uuid().as_bytes());
        let mut bundle = self
            .bundle_for(&self.issuer)?
            .encode()
            .map_err(|e| e.to_string())?;
        bytes.extend_from_slice(&bundle);
        bundle.fill(0);
        Ok(bytes)
    }
    pub fn decode_secret(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 24 || &bytes[..8] != b"CPYIDV02" {
            return Err("invalid identity version".into());
        }
        let node =
            NodeId::from_uuid(uuid::Uuid::from_slice(&bytes[8..24]).map_err(|e| e.to_string())?);
        let (chain, key, issuer) = ControlCredentialBundle::decode(&bytes[24..])
            .map_err(|e| e.to_string())?
            .into_parts();
        if chain.len() != 2 || chain[1] != issuer {
            return Err("invalid identity chain".into());
        }
        Self::from_parts(node, chain[0].clone(), issuer, key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::PublicKeyData;
    #[test]
    fn external_signer_matches_issued_leaf_and_cannot_export() {
        let node = NodeId::new();
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).unwrap();
        let (leaf, issuer) = NodeIdentityV2::issue_external(node, key.der_bytes()).unwrap();
        let signer = rustls::crypto::ring::sign::any_ecdsa_type(
            &PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
        )
        .unwrap();
        let identity =
            NodeIdentityV2::from_signer(node, leaf.clone(), issuer.clone(), signer).unwrap();
        assert!(identity.encode_secret().is_err());
        assert!(identity.bundle_for(&issuer).is_err());
        let other = NodeIdentityV2::generate(node)
            .unwrap()
            .certified_key()
            .unwrap();
        assert!(NodeIdentityV2::from_signer(node, leaf, issuer, other.key.clone()).is_err());
    }
}
