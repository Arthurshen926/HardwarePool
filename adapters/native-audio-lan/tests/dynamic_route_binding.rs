use capyio_audio::{AudioMediaPacket, AudioMediaStreamBinding, AudioStreamSpec};
use capyio_core::*;
use capyio_native_audio_lan::*;
use std::{collections::BTreeSet, net::UdpSocket, time::Duration};

fn context() -> (AudioMediaStreamBinding, Route, Session) {
    let session = Session::new(NodeId::new(), NodeId::new());
    let endpoint = |node_id| PortRef {
        node_id,
        capability_id: CapabilityId::new(),
        port_id: PortId::new(),
    };
    let route = Route {
        id: RouteId::new(),
        session_id: session.id,
        source: endpoint(session.local_node_id),
        sink: endpoint(session.remote_node_id),
        profile: ProfileId::audio_frames_v1(),
        backend: RouteBackend::AdapterManaged,
        compatible_formats: vec![],
        compatible_qos_modes: BTreeSet::new(),
        selected_format: None,
        selected_qos_mode: None,
        state: RouteState::Active,
        authorization: AuthorizationState::Authorized {
            expires_at_ms: Some(2000),
        },
        epoch: 19,
        diagnostic_ids: vec![],
    };
    let media = AudioMediaStreamBinding {
        session_id: session.id,
        route_id: route.id,
        stream_id: StreamId::new(),
        stream_epoch: 19,
        selected_spec: AudioStreamSpec::voice_interactive(),
    };
    (media, route, session)
}

#[test]
fn handoff_rejects_changed_grants_epochs_and_unsupported_contracts() {
    let (media, mut route, session) = context();
    let handoff =
        NativeLanRouteBinding::from_live_context(media.clone(), &route, &session, 1).unwrap();
    handoff
        .require_live_context(&route, &session, 1999)
        .unwrap();
    assert_eq!(handoff.expires_at_ms(), 2000);
    assert!(
        handoff
            .require_live_context(&route, &session, 2000)
            .is_err()
    );
    route.authorization = AuthorizationState::Authorized {
        expires_at_ms: Some(3000),
    };
    assert!(handoff.require_live_context(&route, &session, 1).is_err());
    route.authorization = AuthorizationState::Authorized {
        expires_at_ms: Some(2000),
    };
    route.backend = RouteBackend::CapyDataPlane;
    assert!(NativeLanRouteBinding::from_live_context(media.clone(), &route, &session, 1).is_err());
    route.backend = RouteBackend::AdapterManaged;
    route.epoch = i32::MAX as u64 + 1;
    let mut overflow = media.clone();
    overflow.stream_epoch = route.epoch as u32;
    assert!(NativeLanRouteBinding::from_live_context(overflow, &route, &session, 1).is_err());
    route.epoch = 19;
    route.authorization = AuthorizationState::Authorized {
        expires_at_ms: Some(9_007_199_254_740_992),
    };
    assert!(NativeLanRouteBinding::from_live_context(media, &route, &session, 1).is_err());
}

#[test]
fn real_udp_roundtrip_uses_dynamic_ids_not_lab_ids() {
    let (media, route, session) = context();
    let handoff = NativeLanRouteBinding::from_live_context(media, &route, &session, 1).unwrap();
    let left = UdpSocket::bind("127.0.0.1:0").unwrap();
    let right = UdpSocket::bind("127.0.0.1:0").unwrap();
    let left_addr = left.local_addr().unwrap();
    let right_addr = right.local_addr().unwrap();
    let config = |peer| NativeLanEndpointConfig {
        peer,
        read_timeout: Duration::from_millis(100),
        inflight_packet_capacity: 2,
    };
    let mut sender =
        NativeLanUdpEndpoint::from_socket(left, config(right_addr), handoff.media().clone())
            .unwrap();
    let mut receiver =
        NativeLanUdpEndpoint::from_socket(right, config(left_addr), handoff.media().clone())
            .unwrap();
    handoff.require_live_context(&route, &session, 2).unwrap();
    let packet = AudioMediaPacket {
        stream_id: handoff.media().stream_id,
        stream_epoch: 19,
        sequence: 0,
        source_timestamp_micros: 0,
        first_sample_index: 0,
        sample_count: 480,
        discontinuity: true,
        payload: vec![0; 960],
    };
    sender.send_packet(&packet).unwrap();
    assert_eq!(
        receiver.receive().unwrap(),
        NativeLanReceiveOutcome::Packet(packet)
    );
    let mut stopped = route;
    stopped.state = RouteState::Stopped;
    assert!(handoff.require_live_context(&stopped, &session, 3).is_err());
}

#[test]
fn only_exact_android_pcm_baselines_are_handed_off() {
    let (mut media, route, session) = context();
    media.selected_spec = AudioStreamSpec::media_balanced();
    let speaker =
        NativeLanRouteBinding::from_live_context(media.clone(), &route, &session, 1).unwrap();
    assert_eq!(
        speaker.media().selected_spec,
        AudioStreamSpec::media_balanced()
    );
    media.selected_spec.format.sample_rate_hz = 44_100;
    assert!(NativeLanRouteBinding::from_live_context(media, &route, &session, 1).is_err());
}
