use super::*;
use capyio_control_credentials::NodeIdentityV2;
use capyio_core::NodeId;
use capyio_pairing::{PairedPeerDirectoryV2, PreparedPeerV2};
use jni::{
    JavaVM, jni_sig, jni_str,
    objects::{Global, JObject, JValue},
};
use rustls::{
    SignatureAlgorithm, SignatureScheme,
    pki_types::SubjectPublicKeyInfoDer,
    sign::{Signer, SigningKey},
};
use std::sync::Arc;

#[derive(Clone)]
struct KeystoreKey {
    vm: Arc<JavaVM>,
    owner: Arc<Global<JObject<'static>>>,
    spki: Vec<u8>,
}
impl std::fmt::Debug for KeystoreKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AndroidKeystore(P-256)")
    }
}
impl SigningKey for KeystoreKey {
    fn choose_scheme(&self, offered: &[SignatureScheme]) -> Option<Box<dyn Signer>> {
        offered
            .contains(&SignatureScheme::ECDSA_NISTP256_SHA256)
            .then(|| Box::new(self.clone()) as Box<dyn Signer>)
    }
    fn public_key(&self) -> Option<SubjectPublicKeyInfoDer<'_>> {
        Some(self.spki.as_slice().into())
    }
    fn algorithm(&self) -> SignatureAlgorithm {
        SignatureAlgorithm::ECDSA
    }
}
impl Signer for KeystoreKey {
    fn scheme(&self) -> SignatureScheme {
        SignatureScheme::ECDSA_NISTP256_SHA256
    }
    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, rustls::Error> {
        if msg.is_empty() || msg.len() > 4096 {
            return Err(rustls::Error::General("invalid TLS signing input".into()));
        }
        // rustls invokes this on the native TLS worker. Never retain thread-local Env references.
        let der = self
            .vm
            .attach_current_thread(|env| -> jni::errors::Result<_> {
                let bytes = env.byte_array_from_slice(msg)?;
                let result = env
                    .call_method(
                        &*self.owner,
                        jni_str!("sign"),
                        jni_sig!("([B)[B"),
                        &[JValue::Object(bytes.as_ref())],
                    )?
                    .l()?;
                let result = env.cast_local::<JByteArray>(result)?;
                env.convert_byte_array(result)
            })
            .map_err(|_| rustls::Error::General("Android Keystore signing failed".into()))?;
        if !(8..=72).contains(&der.len()) {
            return Err(rustls::Error::General("invalid ECDSA signature".into()));
        }
        Ok(der)
    }
}
pub(super) fn load(
    env: &mut Env<'_>,
    local: NodeId,
    owner: JObject<'_>,
) -> Result<Arc<NodeIdentityV2>, String> {
    let bytes = |env: &mut Env<'_>, name| -> jni::errors::Result<Vec<u8>> {
        let value = env.get_field(&owner, name, jni_sig!("[B"))?.l()?;
        let array = env.cast_local::<JByteArray>(value)?;
        env.convert_byte_array(array)
    };
    let chain = bytes(env, jni_str!("chain")).map_err(|e| e.to_string())?;
    let spki = bytes(env, jni_str!("spki")).map_err(|e| e.to_string())?;
    let (len, data) = chain.split_at_checked(2).ok_or("invalid identity chain")?;
    let (leaf, issuer) = data
        .split_at_checked(u16::from_be_bytes([len[0], len[1]]) as usize)
        .ok_or("invalid leaf length")?;
    let key = KeystoreKey {
        vm: Arc::new(env.get_java_vm().map_err(|e| e.to_string())?),
        owner: Arc::new(env.new_global_ref(owner).map_err(|e| e.to_string())?),
        spki,
    };
    NodeIdentityV2::from_signer(local, leaf.to_vec(), issuer.to_vec(), Arc::new(key)).map(Arc::new)
}

pub(super) fn result_bytes(env: &mut Env<'_>, result: Result<Vec<u8>, String>) -> jbyteArray {
    match result {
        Ok(v) => byte_array(env, &v),
        Err(e) => {
            throw(env, "java/lang/IllegalStateException", e);
            ptr::null_mut()
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidCredentialStore_nativeIssue(
    mut unowned: EnvUnowned<'_>,
    _: JClass<'_>,
    id: JString<'_>,
    point: JByteArray<'_>,
) -> jbyteArray {
    unowned
        .with_env(|env| -> jni::errors::Result<_> {
            let result = (|| {
                let id = NodeId::from_str(&string(env, id)?).map_err(|e| e.to_string())?;
                let point = env.convert_byte_array(point).map_err(|e| e.to_string())?;
                let (leaf, issuer) = NodeIdentityV2::issue_external(id, &point)?;
                let mut bytes = (leaf.len() as u16).to_be_bytes().to_vec();
                bytes.extend(leaf);
                bytes.extend(issuer);
                Ok(bytes)
            })();
            Ok(result_bytes(env, result))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidPairingDirectoryStore_nativeUpdate(
    mut unowned: EnvUnowned<'_>,
    _: JClass<'_>,
    local: JString<'_>,
    existing: JByteArray<'_>,
    proposal: JByteArray<'_>,
    peer: JString<'_>,
    revision: jlong,
    trusted: jboolean,
) -> jbyteArray {
    unowned
        .with_env(|env| -> jni::errors::Result<_> {
            let result = (|| {
                let local = NodeId::from_str(&string(env, local)?).map_err(|e| e.to_string())?;
                let bytes = env
                    .convert_byte_array(existing)
                    .map_err(|e| e.to_string())?;
                let mut dir = if bytes.is_empty() {
                    PairedPeerDirectoryV2::new(local)
                } else {
                    PairedPeerDirectoryV2::decode_json(local, &bytes)
                }
                .map_err(|e| e.to_string())?;
                if !proposal.is_null() {
                    let bytes = pairing_directory_bytes(env, &proposal)?;
                    let p: PreparedPeerV2 =
                        serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                    p.validate().map_err(|e| e.to_string())?;
                    if p.local_node != local {
                        return Err("wrong enrollment owner".into());
                    }
                    if dir.peer(p.peer.node_id) != Some(&p.peer) {
                        if dir.revision() != p.expected_revision {
                            return Err("RevisionConflict".into());
                        }
                        dir.add(p.expected_revision, p.peer)
                            .map_err(|e| e.to_string())?;
                    }
                } else if !peer.is_null() {
                    let id = NodeId::from_str(&string(env, peer)?).map_err(|e| e.to_string())?;
                    dir.set_trusted_personal(positive_u64(revision, "revision")?, id, trusted)
                        .map_err(|e| e.to_string())?;
                }
                dir.encode_json().map_err(|e| e.to_string())
            })();
            Ok(result_bytes(env, result))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}
