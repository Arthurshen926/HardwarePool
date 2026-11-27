use super::*;
use capyio_protocol::ValidatedPortLeaseResponse;

// Allow one bounded inbox worth of asynchronous status traffic before a reply.
// Four concurrently starting capabilities can exceed the old eight-message cap.
pub(super) const MAX_EXCHANGE_MESSAGES: usize = 32;

/// Bounded demultiplexing on the sole control owner. A peer can publish or
/// heartbeat while processing a lease; neither is the lease's response.
pub(super) fn receive_lease(
    link: &mut CatalogControlLink,
    node: &Arc<Mutex<DesktopNodeState>>,
    request: MessageId,
    route: RouteId,
    port: PortRef,
) -> Result<ValidatedPortLeaseResponse, String> {
    for _ in 0..MAX_EXCHANGE_MESSAGES {
        match link.receive_control_message().map_err(|e| e.to_string())? {
            ReceivedControlMessage::PortLeaseRequest(request) => {
                let response = {
                    let mut state = node.lock().map_err(|_| "node lock poisoned")?;
                    link.prepare_port_lease_response(
                        &mut state.runtime,
                        request,
                        super::unix_now_ms()?,
                    )
                    .map_err(|e| e.to_string())?
                };
                link.send_port_lease_response(response)
                    .map_err(|e| e.to_string())?;
            }
            ReceivedControlMessage::PortLeaseResponse(response) => {
                return correlate(response, request, route, port);
            }
            ReceivedControlMessage::Catalog(catalog) => {
                let mut state = node.lock().map_err(|_| "Node state lock poisoned")?;
                link.apply_catalog(&mut state.runtime, catalog)
                    .map_err(|e| e.to_string())?;
            }
            ReceivedControlMessage::Heartbeat(heartbeat) if !heartbeat.acknowledgement => {
                link.send_heartbeat(heartbeat.sequence, true)
                    .map_err(|e| e.to_string())?;
            }
            ReceivedControlMessage::ControllerSettingsState(value) => {
                controller_settings::received(
                    &link.peer_node_id().to_string(),
                    &link.session_id().to_string(),
                    value,
                );
            }
            ReceivedControlMessage::RouteStatus(status) => {
                apply_intervening_route(link, node, &status)?;
            }
            ReceivedControlMessage::DisplaySessionControl(_) => {}
            _ => return Err("peer returned an unexpected lease control message".into()),
        }
    }
    Err("peer lease response limit exceeded".into())
}

pub(super) fn apply_intervening_route(
    link: &mut CatalogControlLink,
    node: &Arc<Mutex<DesktopNodeState>>,
    status: &capyio_protocol::ValidatedRouteStatus,
) -> Result<(), String> {
    // The audio owner must preserve endpoint offers and handle new reverse
    // proposals itself after this bounded exchange, including unknown Routes.
    if native_audio_route::defer(status) {
        return Ok(());
    }
    if camera_route::defer(status) || controller_control::defer(status) {
        return Ok(());
    }
    if display_workflow::retired_route(&status.route) {
        return Ok(());
    }
    let mut state = node.lock().map_err(|_| "Node lock poisoned")?;
    let existing = state
        .runtime
        .route(status.route.id)
        .map_err(|e| e.to_string())?;
    if existing.session_id != link.session_id() {
        return Err("unrelated Route belongs to another Session".into());
    }
    link.apply_route_status(&mut state.runtime, status, false)
        .map_err(|e| e.to_string())?;
    if matches!(
        status.route.state,
        RouteState::Stopped | RouteState::Failed | RouteState::Offline
    ) || status.route.authorization == AuthorizationState::Denied
    {
        let route = state
            .runtime
            .route(status.route.id)
            .map_err(|e| e.to_string())?;
        if route.state == RouteState::Draft && route.authorization == AuthorizationState::Pending {
            state
                .runtime
                .deny_pending_route(status.route.id)
                .map_err(|e| e.to_string())?;
        } else if !matches!(
            route.state,
            RouteState::Stopped | RouteState::Failed | RouteState::Offline
        ) {
            state
                .runtime
                .set_route_active(status.route.id, false, unix_now_ms()?)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn correlate(
    response: ValidatedPortLeaseResponse,
    request: MessageId,
    route: RouteId,
    port: PortRef,
) -> Result<ValidatedPortLeaseResponse, String> {
    if response.request_message_id != request || response.route_id != route || response.port != port
    {
        return Err("peer returned a mismatched lease response".into());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    use capyio_control_tls::{
        AuthenticatedControlClientChannel, AuthenticatedControlServer, CertificateFingerprint,
        ControlTlsBinding, ControlTlsClientIdentity, ControlTlsEndpoint, ControlTlsServerIdentity,
    };
    use capyio_core::{CapabilityId, NodeDescriptor, NodeId, PortId};
    use capyio_protocol::{
        PortLeaseOutcome, decode_control_heartbeat, encode_catalog_snapshot,
        encode_control_heartbeat, encode_port_lease_response,
    };
    use rcgen::{
        BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
        KeyUsagePurpose,
    };
    use std::net::Ipv4Addr;

    struct Loopback {
        link: CatalogControlLink,
        peer: AuthenticatedControlClientChannel,
        node: Arc<Mutex<DesktopNodeState>>,
        catalog: NodeDescriptor,
        session: capyio_core::SessionId,
        route: RouteId,
        port: PortRef,
    }

    fn identities() -> (ControlTlsServerIdentity, ControlTlsClientIdentity) {
        let mut params = CertificateParams::new(Vec::<String>::new()).expect("CA parameters");
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![
            KeyUsagePurpose::KeyCertSign,
            KeyUsagePurpose::DigitalSignature,
        ];
        let key = KeyPair::generate().expect("CA key");
        let ca = params
            .self_signed(&key)
            .expect("CA certificate")
            .der()
            .to_vec();
        let issuer = Issuer::new(params, key);
        let leaf = |name: &str, usage| {
            let mut params =
                CertificateParams::new(vec![name.to_owned()]).expect("leaf parameters");
            params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
            params.extended_key_usages = vec![usage];
            let key = KeyPair::generate().expect("leaf key");
            (
                params
                    .signed_by(&key, &issuer)
                    .expect("leaf certificate")
                    .der()
                    .to_vec(),
                key.serialize_der(),
            )
        };
        let (server, server_key) = leaf("localhost", ExtendedKeyUsagePurpose::ServerAuth);
        let (client, client_key) = leaf("control-test-peer", ExtendedKeyUsagePurpose::ClientAuth);
        let server_pin = CertificateFingerprint::from_certificate_der(&server).expect("server pin");
        let client_pin = CertificateFingerprint::from_certificate_der(&client).expect("client pin");
        (
            ControlTlsServerIdentity {
                expected_peer_certificate: client_pin,
                certificate_chain_der: vec![server, ca.clone()],
                private_key_der: server_key,
                client_ca_der: ca.clone(),
            },
            ControlTlsClientIdentity {
                expected_peer_certificate: server_pin,
                certificate_chain_der: vec![client, ca.clone()],
                private_key_der: client_key,
                server_ca_der: ca,
            },
        )
    }

    fn connected() -> Loopback {
        let node = DesktopNodeState::fixture().expect("desktop fixture");
        let snapshot = node.runtime.snapshot();
        let route = node
            .runtime
            .route(
                capyio_testkit::DemoLab::new()
                    .unwrap()
                    .routes
                    .phone_microphone_to_windows,
            )
            .expect("fixture Route");
        let catalog = snapshot
            .peers
            .iter()
            .find(|peer| peer.id == route.source.node_id)
            .expect("peer catalog")
            .clone();
        let (session, route_id, port) = (route.session_id, route.id, route.source);
        let binding =
            ControlTlsBinding::new(session, snapshot.local_node.id, catalog.id).expect("binding");
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("loopback listener");
        let address = listener.local_addr().expect("listener address");
        let (server_identity, client_identity) = identities();
        let server = AuthenticatedControlServer::from_listener(
            listener,
            server_identity,
            binding,
            Duration::from_secs(2),
        )
        .expect("TLS server");
        let accepted = thread::spawn(move || {
            CatalogControlLink::from_accepted(server.accept().expect("accept TLS"))
        });
        let peer = AuthenticatedControlClientChannel::connect(
            ControlTlsEndpoint {
                address,
                io_timeout: Duration::from_secs(2),
            },
            "localhost",
            client_identity,
            binding,
        )
        .expect("connect TLS");
        Loopback {
            link: accepted.join().expect("accept worker"),
            peer,
            node: Arc::new(Mutex::new(node)),
            catalog,
            session,
            route: route_id,
            port,
        }
    }

    #[cfg(windows)]
    #[test]
    fn personal_controller_mode_requests_preempt_the_previous_same_peer_route() {
        use crate::{
            ControllerReceiver, ResolvedControlDial, controller_control,
            controller_workflow::{ControllerMode, sink},
        };
        use capyio_control_credentials::NodeIdentityV2;
        use capyio_core::{
            AuthorizationState, CapabilityClass, FormatDescriptor, ProfileId, RouteBackend,
            RouteState, SessionId,
        };
        use capyio_pairing::{
            CredentialHandle, PairedControlCandidate, PairedPeerV2, PairingState, PreparedPeerV2,
        };
        use capyio_protocol::{decode_route_status, encode_route_status};
        use capyio_windows_pairing_store::WindowsPairingStore;

        let base =
            std::env::temp_dir().join(format!("capyio-controller-handoff-{}", NodeId::new()));
        let store = WindowsPairingStore::open_v2(&base).unwrap();
        let local = store.identity().unwrap().node_id();
        let remote = NodeId::new();
        let peer_identity = NodeIdentityV2::generate(remote).unwrap();
        let pin = CertificateFingerprint::from_certificate_der(peer_identity.leaf_der()).unwrap();
        let proposal = PreparedPeerV2 {
            local_node: local,
            expected_revision: 0,
            issuer_der: peer_identity.issuer_der().to_vec(),
            peer: PairedPeerV2 {
                node_id: remote,
                display_name: "Tablet fixture".into(),
                leaf_sha256: pin,
                issuer_ref: CertificateFingerprint::from_certificate_der(
                    peer_identity.issuer_der(),
                )
                .unwrap(),
                paired_at_ms: 1,
                state: PairingState::Active,
                trusted_personal: false,
                policy_revision: 1,
            },
        };
        store
            .stage_enrollment(&serde_json::to_vec(&proposal).unwrap())
            .unwrap();
        store.commit_pending_enrollment().unwrap();
        store.set_peer_trusted_personal(remote, 1, true).unwrap();

        let mut desktop = DesktopNodeState::with_local_identity(local).unwrap();
        let mut tablet = capyio_android_host::decode_android_catalog_json(include_str!(
            "../../../../platform/android/fixtures/android-core-catalog-v1.json"
        ))
        .unwrap();
        tablet.id = remote;
        let cap = tablet
            .capabilities
            .values_mut()
            .find(|c| c.class == CapabilityClass::Microphone)
            .unwrap();
        cap.class = CapabilityClass::Gamepad;
        let port = cap.ports.values_mut().next().unwrap();
        port.profile = ProfileId::gamepad_state_v1();
        port.formats = vec![FormatDescriptor::new("gamepad-state-v1")];
        let source = PortRef {
            node_id: remote,
            capability_id: cap.id,
            port_id: port.id,
        };
        let session = SessionId::new();
        desktop.runtime.register_peer(tablet.clone(), true).unwrap();
        desktop
            .runtime
            .open_session_with_id(session, remote)
            .unwrap();
        let mut producer = capyio_runtime::NodeRuntime::new(tablet).unwrap();
        producer
            .register_peer(desktop.runtime.snapshot().local_node, true)
            .unwrap();
        producer.open_session_with_id(session, local).unwrap();

        let transport = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let endpoint = transport.local_addr().unwrap();
        let (server, client) = identities();
        let timeout = Duration::from_secs(2);
        let binding = ControlTlsBinding::new(session, local, remote).unwrap();
        let server =
            AuthenticatedControlServer::from_listener(transport, server, binding, timeout).unwrap();
        let accepted =
            thread::spawn(move || CatalogControlLink::from_accepted(server.accept().unwrap()));
        let mut peer = AuthenticatedControlClientChannel::connect(
            ControlTlsEndpoint {
                address: endpoint,
                io_timeout: timeout,
            },
            "localhost",
            client,
            binding,
        )
        .unwrap();
        let mut link = accepted.join().unwrap();
        let dial = ResolvedControlDial {
            candidate: PairedControlCandidate {
                node_id: remote,
                endpoint,
                server_name: "localhost".into(),
                credential_handle: CredentialHandle::new("windows-dpapi:handoff-test").unwrap(),
                peer_certificate_sha256: pin,
                instance_nonce: 1,
            },
            display_name: "Tablet fixture".into(),
            store,
        };
        let node = Arc::new(Mutex::new(desktop));
        let gamepad = Arc::new(Mutex::new(ControllerReceiver::default()));
        let mut owner = controller_control::Coordinator::default();
        let mut previous = None;
        for mode in [
            ControllerMode::Ds4,
            ControllerMode::Dsu,
            ControllerMode::Xbox360,
            ControllerMode::Ds4,
        ] {
            let (capability_id, port_id) = sink(mode);
            let target = PortRef {
                node_id: local,
                capability_id,
                port_id,
            };
            let route = producer
                .create_route(session, source, target, RouteBackend::AdapterManaged)
                .unwrap();
            peer.send_envelope(
                &encode_route_status(session, producer.route(route).unwrap()).unwrap(),
            )
            .unwrap();
            let capyio_control_link::ReceivedControlMessage::RouteStatus(status) =
                link.receive_control_message().unwrap()
            else {
                panic!("expected RouteStatus");
            };
            if previous.is_some() {
                apply_intervening_route(&mut link, &node, &status).unwrap();
                owner
                    .receive_deferred(&mut link, &node, &gamepad, &dial)
                    .unwrap();
            } else {
                assert!(
                    owner
                        .receive(&mut link, &node, &gamepad, &dial, &status)
                        .unwrap()
                );
            }
            if let Some(old) = previous {
                let stopped = decode_route_status(&peer.receive_envelope().unwrap())
                    .unwrap()
                    .route;
                assert_eq!((stopped.id, stopped.state), (old, RouteState::Stopped));
            }
            let reply = decode_route_status(&peer.receive_envelope().unwrap())
                .unwrap()
                .route;
            assert_eq!(reply.id, route);
            assert!(matches!(
                reply.authorization,
                AuthorizationState::Authorized { .. }
            ));
            assert_eq!(gamepad.lock().unwrap().workflow.mode(), Some(mode));
            node.lock()
                .unwrap()
                .runtime
                .set_route_active(route, true, crate::unix_now_ms().unwrap())
                .unwrap();
            gamepad.lock().unwrap().workflow.active();
            previous = Some(route);
        }
        owner.local_stop(&node, &gamepad).unwrap();
        drop(dial);
        std::fs::remove_dir_all(base).unwrap();
    }

    fn heartbeat(pair: &mut Loopback, sequence: u64, acknowledgement: bool) {
        pair.peer
            .send_envelope(
                &encode_control_heartbeat(pair.session, sequence, acknowledgement)
                    .expect("heartbeat encoding"),
            )
            .expect("send heartbeat");
    }

    fn response(
        pair: &mut Loopback,
        request: MessageId,
        route: RouteId,
        port: PortRef,
        outcome: PortLeaseOutcome,
    ) {
        let expiry = matches!(
            outcome,
            PortLeaseOutcome::Acquired | PortLeaseOutcome::Renewed
        )
        .then_some(5_000);
        pair.peer
            .send_envelope(
                &encode_port_lease_response(pair.session, request, route, port, outcome, expiry)
                    .expect("lease encoding"),
            )
            .expect("send lease reply");
    }

    fn assert_heartbeat_ack(pair: &mut Loopback, sequence: u64) {
        let acknowledgement = decode_control_heartbeat(
            &pair
                .peer
                .receive_envelope()
                .expect("receive heartbeat acknowledgement"),
        )
        .expect("heartbeat decoding");
        assert_eq!(acknowledgement.sequence, sequence);
        assert!(acknowledgement.acknowledgement);
    }

    #[test]
    fn controller_settings_do_not_interrupt_lease_acquisition() {
        let mut pair = connected();
        let peer_id = pair.catalog.id.to_string();
        let session_id = pair.session.to_string();
        controller_settings::connected(&peer_id, &session_id);
        let settings = capyio_protocol::new_envelope(
            Some(pair.session),
            capyio_protocol::v1::envelope::Payload::ControllerSettingsState(
                capyio_protocol::v1::ControllerSettingsState {
                    touchpad_options: Some(7268),
                    revision: 17,
                    motion_enabled: true,
                    haptics_strength: 65,
                    request_id: 0,
                    error: String::new(),
                },
            ),
        );
        pair.peer
            .send_envelope(&capyio_protocol::encode_envelope_checked(&settings).unwrap())
            .unwrap();
        let request = MessageId::new();
        let (route, port) = (pair.route, pair.port);
        response(&mut pair, request, route, port, PortLeaseOutcome::Acquired);
        assert_eq!(
            receive_lease(&mut pair.link, &pair.node, request, route, port)
                .unwrap()
                .outcome,
            PortLeaseOutcome::Acquired
        );
        let value = serde_json::to_value(
            controller_settings::get_remote_controller_settings(peer_id.clone()).unwrap(),
        )
        .unwrap();
        assert_eq!(value["revision"], 17);
        controller_settings::disconnected(&peer_id, &session_id);
    }

    #[test]
    fn lease_reply_applies_intervening_catalog_and_acknowledges_heartbeat_over_tls() {
        let mut pair = connected();
        for (index, outcome) in [
            PortLeaseOutcome::Acquired,
            PortLeaseOutcome::Renewed,
            PortLeaseOutcome::Released,
        ]
        .into_iter()
        .enumerate()
        {
            let request = MessageId::new();
            let sequence = index as u64 + 1;
            heartbeat(&mut pair, sequence, false);
            pair.catalog.display_name = format!("Catalog update {sequence}");
            pair.peer
                .send_envelope(
                    &encode_catalog_snapshot(pair.session, &pair.catalog)
                        .expect("catalog encoding"),
                )
                .expect("send catalog");
            let (route, port) = (pair.route, pair.port);
            response(&mut pair, request, route, port, outcome);
            let received = receive_lease(&mut pair.link, &pair.node, request, route, port)
                .expect("correlated reply after asynchronous messages");
            assert_eq!(received.outcome, outcome);
            assert_eq!(received.request_message_id, request);
            let snapshot = pair.node.lock().expect("node").runtime.snapshot();
            assert_eq!(
                snapshot
                    .peers
                    .iter()
                    .find(|peer| peer.id == pair.catalog.id)
                    .expect("updated peer")
                    .display_name,
                pair.catalog.display_name
            );
            assert_heartbeat_ack(&mut pair, sequence);
        }
    }

    #[test]
    fn lease_reply_rejects_mismatched_request_route_and_every_port_identity_over_tls() {
        let mut pair = connected();
        let request = MessageId::new();
        let (route, port) = (pair.route, pair.port);
        for (returned_request, returned_route, returned_port) in [
            (MessageId::new(), route, port),
            (request, RouteId::new(), port),
            (
                request,
                route,
                PortRef {
                    node_id: NodeId::new(),
                    ..port
                },
            ),
            (
                request,
                route,
                PortRef {
                    capability_id: CapabilityId::new(),
                    ..port
                },
            ),
            (
                request,
                route,
                PortRef {
                    port_id: PortId::new(),
                    ..port
                },
            ),
        ] {
            response(
                &mut pair,
                returned_request,
                returned_route,
                returned_port,
                PortLeaseOutcome::Acquired,
            );
            assert_eq!(
                receive_lease(&mut pair.link, &pair.node, request, route, port)
                    .expect_err("different correlation identity"),
                "peer returned a mismatched lease response"
            );
        }
    }

    #[test]
    fn lease_reply_after_a_full_status_burst_is_accepted() {
        let mut pair = connected();
        let request = MessageId::new();
        let (route, port) = (pair.route, pair.port);
        for sequence in 1..MAX_EXCHANGE_MESSAGES as u64 {
            heartbeat(&mut pair, sequence, false);
        }
        response(&mut pair, request, route, port, PortLeaseOutcome::Renewed);
        assert_eq!(
            receive_lease(&mut pair.link, &pair.node, request, route, port)
                .expect("reply at exchange bound")
                .outcome,
            PortLeaseOutcome::Renewed
        );
        for sequence in 1..MAX_EXCHANGE_MESSAGES as u64 {
            assert_heartbeat_ack(&mut pair, sequence);
        }
    }

    #[test]
    fn lease_wait_stops_at_the_exchange_bound_without_draining_more() {
        let mut pair = connected();
        let request = MessageId::new();
        let (route, port) = (pair.route, pair.port);
        for sequence in 1..=MAX_EXCHANGE_MESSAGES as u64 + 1 {
            heartbeat(&mut pair, sequence, false);
        }
        response(&mut pair, request, route, port, PortLeaseOutcome::Released);
        assert_eq!(
            receive_lease(&mut pair.link, &pair.node, request, route, port)
                .expect_err("bounded wait"),
            "peer lease response limit exceeded"
        );
        for sequence in 1..=MAX_EXCHANGE_MESSAGES as u64 {
            assert_heartbeat_ack(&mut pair, sequence);
        }
        assert!(
            matches!(pair.link.receive_control_message().expect("next message retained"), ReceivedControlMessage::Heartbeat(heartbeat) if heartbeat.sequence == MAX_EXCHANGE_MESSAGES as u64 + 1)
        );
        assert!(
            matches!(pair.link.receive_control_message().expect("later reply retained"), ReceivedControlMessage::PortLeaseResponse(reply) if reply.request_message_id == request)
        );
    }

    #[test]
    fn unsolicited_heartbeat_acknowledgement_is_not_a_lease_reply() {
        let mut pair = connected();
        heartbeat(&mut pair, 1, true);
        assert_eq!(
            receive_lease(
                &mut pair.link,
                &pair.node,
                MessageId::new(),
                pair.route,
                pair.port
            )
            .expect_err("unexpected acknowledgement"),
            "peer returned an unexpected lease control message"
        );
    }
}
