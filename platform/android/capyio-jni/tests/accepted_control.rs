use std::{collections::BTreeSet, net::TcpListener, thread, time::Duration};

use capyio_android_jni::AndroidCatalogRuntimeV1;
use capyio_control_link::CatalogControlLink;
use capyio_control_tls::{
    AuthenticatedControlClientChannel, AuthenticatedControlServer, ControlTlsClientIdentity,
    ControlTlsEndpoint, ControlTlsNodeBinding, ControlTlsServerIdentity,
};
use capyio_core::{CapabilityId, NodeDescriptor, PortDirection, SessionId, SessionState};
use capyio_pairing::CertificateFingerprint;
use capyio_runtime::NodeRuntime;
use capyio_testkit::windows_node;
use rcgen::{
    BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};

const ANDROID_FIXTURE: &str = include_str!("../../fixtures/android-core-catalog-v1.json");

#[test]
fn accepted_authenticated_peer_exchanges_catalogs_and_remains_owned() {
    let mut android = AndroidCatalogRuntimeV1::new(ANDROID_FIXTURE).unwrap();
    let android_node = android.snapshot().local_node;
    let windows_node = windows_node();
    let expected = ControlTlsNodeBinding::new(android_node.id, windows_node.id).unwrap();
    let (server_identity, client_identity) = identities();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = listener.local_addr().unwrap();
    let server = AuthenticatedControlServer::from_listener_fresh_session(
        listener,
        server_identity,
        expected,
        Duration::from_secs(2),
    )
    .unwrap();

    let client_node = windows_node.clone();
    let android_display_name = android_node.display_name.clone();
    let worker = thread::spawn(move || {
        let channel = AuthenticatedControlClientChannel::connect_fresh_session(
            ControlTlsEndpoint {
                address: endpoint,
                io_timeout: Duration::from_secs(2),
            },
            "localhost",
            client_identity,
            expected,
        )
        .unwrap();
        let mut runtime = NodeRuntime::new(client_node.clone()).unwrap();
        let mut link =
            CatalogControlLink::admit_dialed_new_peer(&mut runtime, channel, android_display_name)
                .unwrap();
        let selected = source_capabilities(&client_node);
        let outgoing = link.prepare_catalog(&runtime, &selected).unwrap();
        link.send_catalog(outgoing).unwrap();
        let incoming = link.receive_catalog().unwrap();
        link.apply_catalog(&mut runtime, incoming).unwrap();
        (link, runtime)
    });

    let channel = server.accept().unwrap();
    let selected = source_capabilities(&android_node);
    let android_link = android
        .admit_accepted_catalog_exchange(channel, windows_node.display_name.clone(), &selected)
        .unwrap();
    let (windows_link, windows_runtime) = worker.join().unwrap();

    assert!(!android_link.is_closed());
    assert!(!windows_link.is_closed());
    let android_snapshot = android.snapshot();
    assert_eq!(android_snapshot.sessions.len(), 1);
    assert_eq!(android_snapshot.peers[0].id, windows_node.id);
    assert_eq!(
        android_snapshot.peers[0].capabilities,
        windows_node.capabilities
    );
    let windows_snapshot = windows_runtime.snapshot();
    assert_eq!(windows_snapshot.peers[0].id, android_node.id);
    assert_eq!(
        windows_snapshot.peers[0].capabilities,
        android_node.capabilities
    );
}

#[test]
fn invalid_first_catalog_closes_the_admitted_android_session() {
    let mut android = AndroidCatalogRuntimeV1::new(ANDROID_FIXTURE).unwrap();
    let android_node = android.snapshot().local_node;
    let windows_node = windows_node();
    let expected = ControlTlsNodeBinding::new(android_node.id, windows_node.id).unwrap();
    let (server_identity, client_identity) = identities();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = listener.local_addr().unwrap();
    let server = AuthenticatedControlServer::from_listener_fresh_session(
        listener,
        server_identity,
        expected,
        Duration::from_secs(2),
    )
    .unwrap();
    let wrong_catalog =
        capyio_protocol::encode_catalog_snapshot(SessionId::new(), &windows_node).unwrap();
    let worker = thread::spawn(move || {
        let mut channel = AuthenticatedControlClientChannel::connect_fresh_session(
            ControlTlsEndpoint {
                address: endpoint,
                io_timeout: Duration::from_secs(2),
            },
            "localhost",
            client_identity,
            expected,
        )
        .unwrap();
        channel.send_envelope(&wrong_catalog).unwrap();
    });

    let channel = server.accept().unwrap();
    assert!(
        android
            .admit_accepted_catalog_exchange(channel, windows_node.display_name, &BTreeSet::new(),)
            .is_err()
    );
    worker.join().unwrap();
    let snapshot = android.snapshot();
    assert_eq!(snapshot.sessions.len(), 1);
    assert_eq!(snapshot.sessions[0].state, SessionState::Closed);
}

fn source_capabilities(node: &NodeDescriptor) -> BTreeSet<CapabilityId> {
    node.capabilities
        .iter()
        .filter(|(_, capability)| {
            capability
                .ports
                .values()
                .any(|port| port.direction == PortDirection::Source)
        })
        .map(|(id, _)| *id)
        .collect()
}

fn identities() -> (ControlTlsServerIdentity, ControlTlsClientIdentity) {
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(vec!["CapyIO Test CA".to_owned()]).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::DigitalSignature,
    ];
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::from_params(&ca_params, &ca_key);

    let server_key = KeyPair::generate().unwrap();
    let mut server_params = CertificateParams::new(vec!["localhost".to_owned()]).unwrap();
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    let server = server_params.signed_by(&server_key, &issuer).unwrap();

    let client_key = KeyPair::generate().unwrap();
    let mut client_params = CertificateParams::new(vec!["client.capyio.test".to_owned()]).unwrap();
    client_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
    let client = client_params.signed_by(&client_key, &issuer).unwrap();

    let ca_der = ca.der().to_vec();
    let server_der = server.der().to_vec();
    let client_der = client.der().to_vec();
    (
        ControlTlsServerIdentity {
            expected_peer_certificate: CertificateFingerprint::from_certificate_der(&client_der)
                .unwrap(),
            certificate_chain_der: vec![server_der.clone()],
            private_key_der: server_key.serialize_der(),
            client_ca_der: ca_der.clone(),
        },
        ControlTlsClientIdentity {
            expected_peer_certificate: CertificateFingerprint::from_certificate_der(&server_der)
                .unwrap(),
            certificate_chain_der: vec![client_der],
            private_key_der: client_key.serialize_der(),
            server_ca_der: ca_der,
        },
    )
}
