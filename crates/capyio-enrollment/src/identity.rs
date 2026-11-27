use capyio_control_credentials::ControlCredentialBundle;
use capyio_control_credentials::NodeIdentityV2;
use capyio_core::NodeId;
use capyio_pairing::CertificateFingerprint;
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeerHello {
    pub version: u8,
    pub node_id: NodeId,
    pub name: String,
    pub nonce: [u8; 32],
    pub leaf: Vec<u8>,
    pub ca: Vec<u8>,
}

impl PeerHello {
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.version, 3 | 4)
            || self.node_id.as_uuid().is_nil()
            || self.name.trim().is_empty()
            || self.name.len() > 128
            || self.name.chars().any(char::is_control)
            || self.leaf.is_empty()
            || self.leaf.len() > 4096
            || self.ca.is_empty()
            || self.ca.len() > 4096
        {
            return Err("invalid enrollment identity".into());
        }
        Ok(())
    }
    pub fn server_name(&self) -> String {
        format!("node-{}.capyio.local", self.node_id)
    }
    pub fn fingerprint(&self) -> Result<CertificateFingerprint, String> {
        CertificateFingerprint::from_certificate_der(&self.leaf)
            .ok_or_else(|| "invalid enrollment certificate".into())
    }
}

pub struct LocalIdentity {
    pub hello: PeerHello,
    identity: Arc<NodeIdentityV2>,
}

impl LocalIdentity {
    pub fn generate(node_id: NodeId, name: String) -> Result<Self, String> {
        Self::for_attempt(Arc::new(NodeIdentityV2::generate(node_id)?), name, 3)
    }

    pub fn for_attempt(
        identity: Arc<NodeIdentityV2>,
        name: String,
        version: u8,
    ) -> Result<Self, String> {
        let mut nonce = [0; 32];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| "OS random source failed")?;
        let hello = PeerHello {
            version,
            node_id: identity.node_id(),
            name,
            nonce,
            leaf: identity.leaf_der().to_vec(),
            ca: identity.issuer_der().to_vec(),
        };
        hello.validate()?;
        Ok(Self { hello, identity })
    }

    pub(crate) fn certified_key(&self) -> Result<Arc<rustls::sign::CertifiedKey>, String> {
        self.identity.certified_key()
    }

    pub fn credential_for(&self, peer: &PeerHello) -> Result<ControlCredentialBundle, String> {
        peer.validate()?;
        self.identity.bundle_for(&peer.ca)
    }
}
