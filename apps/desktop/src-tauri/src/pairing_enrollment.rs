use std::{
    env,
    fs::OpenOptions,
    io::Write,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use capyio_control_credentials::ControlCredentialBundle;
use capyio_core::NodeId;
use capyio_pairing::{
    CertificateFingerprint, CredentialHandle, PairedPeerDirectory, PairedPeerRecord,
    PairingInvitation,
};
use rcgen::{
    BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use sha2::{Digest, Sha256};

use super::DesktopControlPlaneState;

pub(crate) fn create_invitation(
    control: &mut DesktopControlPlaneState,
    local_node_id: NodeId,
    local_display_name: &str,
    target_node_id: NodeId,
    target_display_name: &str,
) -> Result<PathBuf, String> {
    if target_node_id == local_node_id || target_node_id.as_uuid().is_nil() {
        return Err("target Node ID must identify another non-nil Node".to_owned());
    }
    if target_display_name.trim().is_empty() || target_display_name.len() > 128 {
        return Err("target display name must contain 1..=128 bytes".to_owned());
    }
    let store = control
        .pairing_store
        .clone()
        .ok_or_else(|| "pairing credential store is unavailable".to_owned())?;

    let issued = issue_identities(local_node_id, target_node_id)?;
    let mut windows_bundle_bytes = issued.windows_bundle.encode().map_err(|e| e.to_string())?;
    let windows_handle = handle("windows-dpapi:", &windows_bundle_bytes)?;
    let mut android_bundle_bytes = issued.android_bundle.encode().map_err(|e| e.to_string())?;
    let android_handle = handle("android-keystore:", &android_bundle_bytes)?;
    let paired_at_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock predates Unix epoch".to_owned())?
        .as_millis()
        .try_into()
        .map_err(|_| "system clock exceeds pairing timestamp range".to_owned())?;

    let result = (|| {
        let mut windows_directory = store.load_directory().map_err(|e| e.to_string())?;
        windows_directory
            .add(
                PairedPeerRecord::new(
                    target_node_id,
                    target_display_name.trim(),
                    issued.android_server_name.clone(),
                    windows_handle.clone(),
                    issued.android_leaf_fingerprint,
                    paired_at_ms,
                )
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;

        let mut android_directory =
            PairedPeerDirectory::new(target_node_id).map_err(|e| e.to_string())?;
        android_directory
            .add(
                PairedPeerRecord::new(
                    local_node_id,
                    local_display_name,
                    issued.windows_client_name,
                    android_handle,
                    issued.windows_leaf_fingerprint,
                    paired_at_ms,
                )
                .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        let invitation = PairingInvitation::new(
            target_node_id,
            android_directory.encode_json().map_err(|e| e.to_string())?,
            android_bundle_bytes.clone(),
        )
        .map_err(|e| e.to_string())?;
        let mut invitation_bytes = invitation.encode().map_err(|e| e.to_string())?;

        store
            .put_credential(&windows_handle, &windows_bundle_bytes)
            .map_err(|e| e.to_string())?;
        if let Err(error) = store.commit_directory(&windows_directory) {
            let _ = store.remove_credential(&windows_handle);
            invitation_bytes.fill(0);
            return Err(error.to_string());
        }
        control.attach_pairing_store(store.clone())?;
        let written = write_invitation(target_node_id, &invitation_bytes);
        invitation_bytes.fill(0);
        if written.is_err() {
            // The local pairing remains valid and auditable; generating another
            // invitation for the same peer is deliberately rejected.
            return written;
        }
        written
    })();
    windows_bundle_bytes.fill(0);
    android_bundle_bytes.fill(0);
    result
}

struct IssuedIdentities {
    windows_bundle: ControlCredentialBundle,
    android_bundle: ControlCredentialBundle,
    windows_leaf_fingerprint: CertificateFingerprint,
    android_leaf_fingerprint: CertificateFingerprint,
    windows_client_name: String,
    android_server_name: String,
}

fn issue_identities(local: NodeId, target: NodeId) -> Result<IssuedIdentities, String> {
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).map_err(|e| e.to_string())?;
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
    ];
    let ca_key = KeyPair::generate().map_err(|e| e.to_string())?;
    let ca_cert = ca_params.self_signed(&ca_key).map_err(|e| e.to_string())?;
    let ca_der = ca_cert.der().to_vec();
    let issuer = Issuer::new(ca_params, ca_key);
    let windows_name = format!("windows-{local}.capyio.local");
    let android_name = format!("android-{target}.capyio.local");
    let (windows_cert, windows_key) =
        leaf(&issuer, &windows_name, ExtendedKeyUsagePurpose::ClientAuth)?;
    let (android_cert, android_key) =
        leaf(&issuer, &android_name, ExtendedKeyUsagePurpose::ServerAuth)?;
    let windows_fingerprint = CertificateFingerprint::from_certificate_der(&windows_cert)
        .ok_or_else(|| "issued Windows certificate is invalid".to_owned())?;
    let android_fingerprint = CertificateFingerprint::from_certificate_der(&android_cert)
        .ok_or_else(|| "issued Android certificate is invalid".to_owned())?;
    Ok(IssuedIdentities {
        windows_bundle: ControlCredentialBundle::new(
            vec![windows_cert, ca_der.clone()],
            windows_key,
            ca_der.clone(),
        )
        .map_err(|e| e.to_string())?,
        android_bundle: ControlCredentialBundle::new(
            vec![android_cert, ca_der.clone()],
            android_key,
            ca_der,
        )
        .map_err(|e| e.to_string())?,
        windows_leaf_fingerprint: windows_fingerprint,
        android_leaf_fingerprint: android_fingerprint,
        windows_client_name: windows_name,
        android_server_name: android_name,
    })
}

fn leaf(
    issuer: &Issuer<'static, KeyPair>,
    name: &str,
    usage: ExtendedKeyUsagePurpose,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let mut params = CertificateParams::new(vec![name.to_owned()]).map_err(|e| e.to_string())?;
    params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    params.extended_key_usages = vec![usage];
    let key = KeyPair::generate().map_err(|e| e.to_string())?;
    let cert = params.signed_by(&key, issuer).map_err(|e| e.to_string())?;
    Ok((cert.der().to_vec(), key.serialize_der()))
}

fn handle(prefix: &str, bytes: &[u8]) -> Result<CredentialHandle, String> {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        write!(&mut hex, "{byte:02x}").map_err(|_| "credential handle encoding failed")?;
    }
    CredentialHandle::new(format!("{prefix}{hex}")).map_err(|e| e.to_string())
}

fn write_invitation(target: NodeId, bytes: &[u8]) -> Result<PathBuf, String> {
    let profile = env::var_os("USERPROFILE")
        .ok_or_else(|| "Windows user profile is unavailable".to_owned())?;
    let downloads = PathBuf::from(profile).join("Downloads");
    for suffix in 0..100_u8 {
        let short = target.to_string()[..8].to_owned();
        let name = if suffix == 0 {
            format!("CapyIO-Pair-{short}.cpi")
        } else {
            format!("CapyIO-Pair-{short}-{suffix}.cpi")
        };
        let path = downloads.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                file.write_all(bytes)
                    .map_err(|e| format!("cannot write invitation: {e}"))?;
                file.sync_all()
                    .map_err(|e| format!("cannot flush invitation: {e}"))?;
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(format!("cannot create invitation in Downloads: {error}")),
        }
    }
    Err("pairing invitation filename namespace is exhausted".to_owned())
}
