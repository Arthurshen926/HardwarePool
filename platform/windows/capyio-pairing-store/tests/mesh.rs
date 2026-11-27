#![cfg(windows)]
use capyio_control_credentials::NodeIdentityV2;
use capyio_core::NodeId;
use capyio_pairing::{CertificateFingerprint, PairedPeerV2, PairingState, PreparedPeerV2};
use capyio_windows_pairing_store::{PairingStoreError, WindowsPairingStore};
use std::{
    fs,
    path::PathBuf,
    sync::{Arc, Barrier},
    thread,
};

struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!("capyio-store-test-{}", NodeId::new()));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}
fn proposal(store: &WindowsPairingStore, peer: &NodeIdentityV2, revision: u64) -> Vec<u8> {
    let data = PreparedPeerV2 {
        local_node: store.identity().unwrap().node_id(),
        expected_revision: revision,
        issuer_der: peer.issuer_der().to_vec(),
        peer: PairedPeerV2 {
            node_id: peer.node_id(),
            display_name: "Windows".into(),
            leaf_sha256: CertificateFingerprint::from_certificate_der(peer.leaf_der()).unwrap(),
            issuer_ref: CertificateFingerprint::from_certificate_der(peer.issuer_der()).unwrap(),
            paired_at_ms: 1,
            state: PairingState::Active,
            trusted_personal: false,
            policy_revision: 1,
        },
    };
    serde_json::to_vec(&data).unwrap()
}
#[test]
fn concurrent_dpapi_initialization_and_explicit_v1_migration() {
    let root = Root::new();
    let legacy = root.0.join("CapyIO/Control/Pairing");
    fs::create_dir_all(&legacy).unwrap();
    let previous = br#"{"schemaVersion":1,"peers":[]}"#;
    fs::write(legacy.join("peers-v1.json"), previous).unwrap();
    let start = Arc::new(Barrier::new(5));
    let stores: Vec<_> = thread::scope(|s| {
        let workers: Vec<_> = (0..5)
            .map(|_| {
                let (start, root) = (start.clone(), &root.0);
                s.spawn(move || {
                    start.wait();
                    WindowsPairingStore::open_v2(root).unwrap()
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).collect()
    });
    let store = &stores[0];
    let id = store.identity().unwrap();
    assert_ne!(
        id.node_id().to_string(),
        "00000000-0000-4000-8000-000000000001"
    );
    for s in &stores {
        assert_eq!(s.identity().unwrap().leaf_der(), id.leaf_der());
        assert!(
            s.load_v2()
                .unwrap_err()
                .to_string()
                .contains("RePairRequired")
        );
    }
    let lock = store.claim_daemon().unwrap();
    assert!(stores[1].claim_daemon().is_err());
    drop(lock);
    store.reset_v2_pairing().unwrap();
    assert_eq!(fs::read(legacy.join("peers-v1.json")).unwrap(), previous);
    let other = WindowsPairingStore::open_v2(&Root::new().0)
        .unwrap()
        .identity()
        .unwrap();
    assert_ne!(other.node_id(), id.node_id());
    let blob = fs::read(legacy.join("identity-v2.dpapi")).unwrap();
    assert!(NodeIdentityV2::decode_secret(&blob).is_err());
    fs::write(legacy.join("identity-v2.dpapi"), b"corrupt").unwrap();
    assert!(matches!(
        WindowsPairingStore::open_v2(&root.0),
        Err(PairingStoreError::IdentityUnavailable(_))
    ));
}
#[test]
fn journal_recovery_preserves_other_peers_and_rejects_stale_revisions() {
    let root = Root::new();
    let store = WindowsPairingStore::open_v2(&root.0).unwrap();
    let first = NodeIdentityV2::generate(NodeId::new()).unwrap();
    let second = NodeIdentityV2::generate(NodeId::new()).unwrap();
    store
        .stage_enrollment(&proposal(&store, &first, 0))
        .unwrap();
    assert_eq!(store.load_v2().unwrap().peers().len(), 0);
    let reopened = WindowsPairingStore::open_v2(&root.0).unwrap();
    assert_eq!(
        reopened
            .commit_pending_enrollment()
            .unwrap()
            .unwrap()
            .node_id,
        first.node_id()
    );
    assert!(
        store
            .stage_enrollment(&proposal(&store, &second, 0))
            .is_err()
    );
    store
        .stage_enrollment(&proposal(&store, &second, 1))
        .unwrap();
    store.commit_pending_enrollment().unwrap();
    store
        .set_peer_trusted_personal(first.node_id(), 2, true)
        .unwrap();
    assert!(
        store
            .set_peer_trusted_personal(second.node_id(), 2, true)
            .is_err()
    );
    store.reset_v2_pairing().unwrap();
    let dir = store.load_v2().unwrap();
    assert_eq!(dir.peers().len(), 2);
    assert_eq!(dir.revision(), 3);
    assert!(dir.peer(first.node_id()).unwrap().trusted_personal);
    let pin = dir.peer(second.node_id()).unwrap().leaf_sha256;
    assert_eq!(dir.active_by_leaf(pin).unwrap().node_id, second.node_id());
    store.revoke_v2(second.node_id(), 3, 3).unwrap();
    assert!(store.load_v2().unwrap().active_by_leaf(pin).is_none());
    let third = NodeIdentityV2::generate(NodeId::new()).unwrap();
    store
        .stage_enrollment(&proposal(&store, &third, 4))
        .unwrap();
    store
        .set_peer_trusted_personal(first.node_id(), 4, false)
        .unwrap();
    assert!(store.commit_pending_enrollment().is_err());
    assert!(store.pending_enrollment().unwrap().is_none());
    assert!(store.load_v2().unwrap().peer(third.node_id()).is_none());
    assert!(!store.directory_path().join("credentials-v1").exists());
}
