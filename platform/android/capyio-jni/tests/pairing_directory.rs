use capyio_android_jni::{
    AndroidPairingDirectoryError, android_pairing_directory_peer_count,
    canonicalize_android_pairing_directory,
};
use capyio_core::NodeId;

#[test]
fn empty_directory_is_canonical_and_stable() {
    let local = NodeId::new();
    let canonical = canonicalize_android_pairing_directory(
        &local.to_string(),
        br#"{ "peers" : [], "schemaVersion" : 1 }"#,
    )
    .unwrap();
    assert_eq!(canonical, br#"{"schemaVersion":1,"peers":[]}"#);
    assert_eq!(
        canonicalize_android_pairing_directory(&local.to_string(), &canonical).unwrap(),
        canonical
    );
    assert_eq!(
        android_pairing_directory_peer_count(&local.to_string(), &canonical).unwrap(),
        0
    );
}

#[test]
fn invalid_identity_and_directory_fail_closed() {
    assert_eq!(
        canonicalize_android_pairing_directory("not-a-node", br#"{"schemaVersion":1,"peers":[]}"#),
        Err(AndroidPairingDirectoryError::InvalidLocalNodeId)
    );
    assert!(
        canonicalize_android_pairing_directory(
            &NodeId::new().to_string(),
            br#"{"schemaVersion":1,"peers":[],"privateKey":"bad"}"#
        )
        .is_err()
    );
}
