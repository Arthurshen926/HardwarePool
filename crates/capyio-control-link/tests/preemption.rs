use capyio_core::{workstation::*, *};
use capyio_runtime::*;
use std::sync::{Arc, Barrier, Mutex};
fn endpoint(node: &NodeDescriptor, name: &str) -> PortRef {
    let cap = node
        .capabilities
        .values()
        .find(|c| c.display_name == name)
        .unwrap();
    PortRef {
        node_id: node.id,
        capability_id: cap.id,
        port_id: *cap.ports.keys().next().unwrap(),
    }
}
fn policy() -> PersonalPolicy {
    PersonalPolicy {
        trusted_personal: true,
        published: true,
        restore: RestorePolicy::OnTrustedReconnect,
    }
}
fn proposal(
    rt: &mut NodeRuntime,
    port: PortRef,
    trigger: IntentTrigger,
) -> (SessionId, PreemptRoute, RouteIntent) {
    let mut peer = capyio_testkit::windows_node();
    peer.id = NodeId::new();
    let source = endpoint(&peer, "System Mix");
    peer.capabilities
        .get_mut(&source.capability_id)
        .unwrap()
        .class = CapabilityClass::Speaker;
    let session_peer = peer.id;
    rt.register_peer(peer, true).unwrap();
    let s = rt.open_session(session_peer).unwrap();
    (
        s,
        PreemptRoute {
            operation_id: MessageId::new(),
            new_route_id: RouteId::new(),
            owner_port: port,
            expected_owner_fence: rt.owner_fence(port),
            expected_new_route_epoch: 0,
            trigger,
        },
        RouteIntent {
            source,
            sink: port,
            profile: ProfileId::audio_frames_v1(),
            restore: RestorePolicy::OnTrustedReconnect,
        },
    )
}
#[test]
fn two_sessions_race_one_fence_and_lost_reply_replays_after_drain() {
    let owner = capyio_testkit::android_node();
    let port = endpoint(&owner, "Phone Speaker");
    let mut rt = NodeRuntime::new(owner).unwrap();
    let (a, old, intent) = proposal(&mut rt, port, IntentTrigger::Manual);
    assert_eq!(
        rt.prepare_personal_offer(a, old, &intent, policy(), 1)
            .outcome,
        PreemptOutcome::Prepared
    );
    let first = rt.commit_preempt(a, old, policy(), 1);
    assert_eq!(first.outcome, PreemptOutcome::Committed);
    rt.activate_route(old.new_route_id).unwrap();
    let proposals = [
        proposal(&mut rt, port, IntentTrigger::Manual),
        proposal(&mut rt, port, IntentTrigger::Manual),
    ];
    let rt = Arc::new(Mutex::new(rt));
    let gate = Arc::new(Barrier::new(2));
    let workers = proposals.map(|(s, r, i)| {
        let rt = rt.clone();
        let gate = gate.clone();
        std::thread::spawn(move || {
            gate.wait();
            let result = rt
                .lock()
                .unwrap()
                .prepare_personal_offer(s, r, &i, policy(), 2);
            (s, r, result)
        })
    });
    let outcomes = workers.map(|w| w.join().unwrap());
    assert_eq!(
        outcomes
            .iter()
            .filter(|v| v.2.outcome == PreemptOutcome::Conflict)
            .count(),
        1
    );
    let (s, r, _) = outcomes
        .into_iter()
        .find(|v| v.2.outcome == PreemptOutcome::Prepared)
        .unwrap();
    let mut rt = rt.lock().unwrap();
    assert_eq!(
        rt.commit_preempt(s, r, policy(), 3).outcome,
        PreemptOutcome::Prepared
    );
    assert!(
        rt.acquire_route_port_lease(old.new_route_id, port, 1000, 3)
            .is_err()
    );
    assert!(rt.authorize_route(old.new_route_id, Some(1000)).is_err());
    assert_eq!(
        rt.route(old.new_route_id).unwrap().epoch,
        first.new_route_epoch.unwrap() + 1
    );
    let fence = rt.owner_fence(port);
    assert!(
        rt.acknowledge_drain(port, old.new_route_id, fence - 1, true)
            .is_err()
    );
    rt.acknowledge_drain(port, old.new_route_id, fence, false)
        .unwrap();
    assert_eq!(
        rt.commit_preempt(s, r, policy(), 3).outcome,
        PreemptOutcome::CleanupPending
    );
    rt.acknowledge_drain(port, old.new_route_id, fence, true)
        .unwrap();
    let result = rt.commit_preempt(s, r, policy(), 3);
    assert_eq!(result.outcome, PreemptOutcome::Committed);
    assert_eq!(rt.commit_preempt(s, r, policy(), 4), result);
    assert_eq!(
        rt.route(r.new_route_id).unwrap().state,
        RouteState::Starting
    );
    assert!(
        rt.release_route_port_lease(r.new_route_id, port, a)
            .is_err()
    );
    assert!(rt.route_port_lease_claim(r.new_route_id, port).is_some());
    assert_eq!(
        rt.prepare_preempt(a, r, policy(), 4).outcome,
        PreemptOutcome::Denied
    );
}
#[test]
fn construction_and_owner_reject_automatic_capture_even_with_trust_and_publication() {
    for class in [CapabilityClass::Camera, CapabilityClass::Microphone] {
        let mut owner = capyio_testkit::android_node();
        let port = endpoint(&owner, "Phone Speaker");
        owner
            .capabilities
            .get_mut(&port.capability_id)
            .unwrap()
            .class = class;
        let mut rt = NodeRuntime::new(owner).unwrap();
        for trigger in [
            IntentTrigger::Reconnect,
            IntentTrigger::Wake,
            IntentTrigger::Startup,
            IntentTrigger::AutomaticPreset,
        ] {
            let (s, r, i) = proposal(&mut rt, port, trigger);
            assert!(rt.validate_workstation_intent(&i, r.trigger).is_err());
            assert_eq!(
                rt.prepare_personal_offer(s, r, &i, policy(), 1).outcome,
                PreemptOutcome::Denied
            );
            assert!(rt.snapshot().routes.is_empty());
        }
    }
}

#[test]
fn renewable_authority_requires_a_live_fenced_claim_and_current_local_trust() {
    let owner = capyio_testkit::android_node();
    let port = endpoint(&owner, "Phone Speaker");
    let mut rt = NodeRuntime::new(owner).unwrap();
    let (s, q, i) = proposal(&mut rt, port, IntentTrigger::Manual);
    assert_eq!(
        rt.prepare_personal_offer(s, q, &i, policy(), 1000).outcome,
        PreemptOutcome::Prepared
    );
    let out = rt.commit_preempt(s, q, policy(), 1000);
    let expiry = out.grant_expires_at_ms.unwrap();
    rt.activate_route(q.new_route_id).unwrap();
    for now in (2_000..expiry).step_by(20_000) {
        rt.maintain_personal(s, q.new_route_id, policy(), now)
            .unwrap();
    }
    let r = rt.route(q.new_route_id).unwrap();
    assert_eq!(r.epoch, out.new_route_epoch.unwrap());
    assert!(
        matches!(r.authorization,AuthorizationState::Authorized{expires_at_ms:Some(t)} if t>expiry)
    );
    let revoked = PersonalPolicy {
        trusted_personal: false,
        ..policy()
    };
    assert!(
        rt.maintain_personal(s, q.new_route_id, revoked, expiry)
            .is_err()
    );
    let lease = rt
        .route_port_lease_claim(q.new_route_id, port)
        .unwrap()
        .expires_at_ms;
    assert!(
        rt.maintain_personal(s, q.new_route_id, policy(), lease)
            .is_err()
    );
    rt.cancel_personal_route(q.new_route_id).unwrap();
    assert!(
        rt.maintain_personal(s, q.new_route_id, policy(), expiry)
            .is_err()
    );
}

#[test]
fn requester_death_waits_for_old_hardware_before_reopening_port() {
    let owner = capyio_testkit::android_node();
    let port = endpoint(&owner, "Phone Speaker");
    let mut rt = NodeRuntime::new(owner).unwrap();
    let (a, old, i) = proposal(&mut rt, port, IntentTrigger::Manual);
    rt.prepare_personal_offer(a, old, &i, policy(), 1);
    rt.commit_preempt(a, old, policy(), 1);
    let (b, next, j) = proposal(&mut rt, port, IntentTrigger::Manual);
    assert_eq!(
        rt.prepare_personal_offer(b, next, &j, policy(), 2).outcome,
        PreemptOutcome::Prepared
    );
    rt.close_session(b).unwrap();
    let (c, third, k) = proposal(&mut rt, port, IntentTrigger::Manual);
    assert_eq!(
        rt.prepare_personal_offer(c, third, &k, policy(), 3).outcome,
        PreemptOutcome::Conflict
    );
    rt.acknowledge_drain(port, old.new_route_id, rt.owner_fence(port), true)
        .unwrap();
    assert_eq!(
        rt.prepare_personal_offer(c, third, &k, policy(), 4).outcome,
        PreemptOutcome::Prepared
    );
    assert_eq!(
        rt.commit_preempt(c, third, policy(), 4).outcome,
        PreemptOutcome::Committed
    );
}

#[test]
fn edge_pointer_grant_and_lease_renew_without_rebinding_the_stream_epoch() {
    let mut owner = capyio_testkit::android_node();
    let mut peer = capyio_testkit::windows_node();
    let sink = endpoint(&owner, "Phone Speaker");
    let source = endpoint(&peer, "System Mix");
    let profile = ProfileId::pointer_events_v1();
    for (node, endpoint) in [(&mut owner, sink), (&mut peer, source)] {
        let cap = node.capabilities.get_mut(&endpoint.capability_id).unwrap();
        cap.class = CapabilityClass::Pointer;
        let port = cap.ports.get_mut(&endpoint.port_id).unwrap();
        port.profile = profile.clone();
        port.formats = vec![FormatDescriptor::new("edge-pointer-v1")];
        port.qos_modes = [QosMode::Interactive].into();
        port.interoperability_mode = InteroperabilityMode::StandardPort;
    }
    let peer_id = peer.id;
    let mut runtime = NodeRuntime::new(owner).unwrap();
    runtime.register_peer(peer, true).unwrap();
    let session = runtime.open_session(peer_id).unwrap();
    let port = sink;
    let id = RouteId::new();
    let request = PreemptRoute {
        operation_id: MessageId::new(),
        new_route_id: id,
        owner_port: port,
        expected_owner_fence: runtime.owner_fence(port),
        expected_new_route_epoch: 0,
        trigger: IntentTrigger::Manual,
    };
    let intent = RouteIntent {
        source,
        sink,
        profile,
        restore: RestorePolicy::ManualOnly,
    };
    assert_eq!(
        runtime
            .prepare_personal_offer(session, request, &intent, policy(), 1000)
            .outcome,
        PreemptOutcome::Prepared
    );
    let committed = runtime.commit_preempt(session, request, policy(), 1000);
    assert_eq!(committed.outcome, PreemptOutcome::Committed);
    runtime.activate_route(id).unwrap();
    let expires = committed.grant_expires_at_ms.unwrap();
    for now in (2_000..=expires + 1).step_by(20_000) {
        runtime
            .maintain_personal(session, id, policy(), now)
            .unwrap();
        assert!(
            runtime
                .route_port_lease_claim(id, port)
                .unwrap()
                .expires_at_ms
                > now
        );
    }
    let route = runtime.route(id).unwrap();
    assert_eq!(route.epoch, committed.new_route_epoch.unwrap());
    assert_eq!(route.state, RouteState::Active);
    assert!(
        matches!(route.authorization, AuthorizationState::Authorized { expires_at_ms: Some(t) } if t > expires)
    );
}
