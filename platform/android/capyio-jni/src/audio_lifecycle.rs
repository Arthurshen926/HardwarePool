//! Local cancellation never starts hardware or changes another audio Route.
use capyio_core::{
    AuthorizationState, Problem, ProblemCategory, ProblemId, ProblemSeverity, RouteId, RouteState,
};
use capyio_runtime::{NodeRuntime, RuntimeError};

pub(crate) fn stop_audio_route(
    runtime: &mut NodeRuntime,
    id: RouteId,
    now: u64,
) -> Result<(), RuntimeError> {
    let route = runtime.route(id)?.clone();
    if route.state == RouteState::Draft && route.authorization == AuthorizationState::Pending {
        runtime.deny_pending_route(id)?;
        return Ok(());
    }
    if route.state == RouteState::Draft
        && matches!(route.authorization, AuthorizationState::Authorized { .. })
    {
        // Core stops Prepared proposals, not Drafts. This metadata-only step
        // follows the Windows cancellation path; never issue begin_start.
        let prepared = runtime.prepare_route(
            id,
            route.compatible_formats.first().cloned(),
            route
                .compatible_qos_modes
                .first()
                .cloned()
                .ok_or(capyio_core::CoreError::NoCompatibleQos)?,
            now,
        );
        if let Err(error) = prepared {
            // Expiry/catalog loss must not make Cancel leave a live proposal
            // or its reserved socket/lease behind. Preserve the actual reason.
            if runtime.route(id)?.state != RouteState::Offline {
                runtime.report_route_offline(
                    id,
                    Problem {
                        id: ProblemId::new(),
                        code: "CAPY.ANDROID.AUDIO_CANCELLED_BEFORE_START".into(),
                        category: ProblemCategory::Route,
                        severity: ProblemSeverity::Info,
                        retryable: true,
                        related_node: None,
                        related_adapter: None,
                        related_route: Some(id),
                        human_message: "音频申请在启动前取消；原申请已失效，可重新申请".into(),
                        technical_detail: Some(error.to_string().chars().take(1000).collect()),
                    },
                )?;
            }
        }
    }
    if matches!(
        runtime.route(id)?.state,
        RouteState::Prepared | RouteState::Starting | RouteState::Active | RouteState::Offline
    ) {
        runtime.begin_route_stop(id)?;
    }
    if runtime.route(id)?.state == RouteState::Stopping {
        runtime.stop_route(id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use capyio_core::{
        CapabilityClass, NodeDescriptor, PortDirection, PortRef, ProfileId, RouteBackend,
    };
    use capyio_runtime::PortLeasePolicy;

    fn endpoint(
        node: &NodeDescriptor,
        class: CapabilityClass,
        direction: PortDirection,
    ) -> PortRef {
        node.capabilities
            .values()
            .find_map(|cap| {
                (cap.class == class)
                    .then(|| {
                        cap.ports
                            .values()
                            .find(|port| {
                                port.direction == direction
                                    && port.profile == ProfileId::audio_frames_v1()
                            })
                            .map(|port| PortRef {
                                node_id: node.id,
                                capability_id: cap.id,
                                port_id: port.id,
                            })
                    })
                    .flatten()
            })
            .unwrap()
    }

    fn setup() -> (NodeRuntime, RouteId, RouteId) {
        let android = capyio_testkit::android_node();
        let windows = capyio_testkit::windows_node();
        let mic = endpoint(&android, CapabilityClass::Microphone, PortDirection::Source);
        let capture = endpoint(&windows, CapabilityClass::Microphone, PortDirection::Sink);
        let playback = endpoint(
            &windows,
            CapabilityClass::Custom("system_audio_capture".into()),
            PortDirection::Source,
        );
        let speaker = endpoint(&android, CapabilityClass::Speaker, PortDirection::Sink);
        let mut runtime = NodeRuntime::new(android).unwrap();
        runtime.register_peer(windows, true).unwrap();
        let session = runtime.open_session(capture.node_id).unwrap();
        let microphone = runtime
            .create_route(session, mic, capture, RouteBackend::CapyDataPlane)
            .unwrap();
        let speaker_route = runtime
            .create_route(session, playback, speaker, RouteBackend::CapyDataPlane)
            .unwrap();
        for (id, port) in [(microphone, mic), (speaker_route, speaker)] {
            runtime
                .set_local_port_lease_policy(port, PortLeasePolicy::Exclusive)
                .unwrap();
            runtime.authorize_route(id, Some(10_000)).unwrap();
            runtime
                .acquire_route_port_lease(id, port, 5_000, 100)
                .unwrap();
        }
        (runtime, microphone, speaker_route)
    }

    #[test]
    fn cancel_authorized_proposal_releases_only_its_lease_without_starting() {
        let (mut runtime, mic, speaker) = setup();
        let before = runtime.route(speaker).unwrap().clone();
        let source = runtime.route(mic).unwrap().source;
        stop_audio_route(&mut runtime, mic, 101).unwrap();
        assert_eq!(runtime.route(mic).unwrap().state, RouteState::Stopped);
        assert_eq!(runtime.route(mic).unwrap().epoch, 0);
        assert!(runtime.route_port_lease_claim(mic, source).is_none());
        assert_eq!(runtime.route(speaker).unwrap(), &before);
        assert!(
            runtime
                .route_port_lease_claim(speaker, before.sink)
                .is_some()
        );
        stop_audio_route(&mut runtime, mic, 102).unwrap();
    }

    #[test]
    fn expired_proposal_can_still_be_cancelled_and_releases_lease() {
        let (mut runtime, mic, speaker) = setup();
        let source = runtime.route(mic).unwrap().source;
        stop_audio_route(&mut runtime, mic, 10_000).unwrap();
        assert_eq!(runtime.route(mic).unwrap().state, RouteState::Stopped);
        assert!(runtime.route_port_lease_claim(mic, source).is_none());
        assert_eq!(runtime.route(speaker).unwrap().state, RouteState::Draft);
        assert!(!runtime.snapshot().problems.is_empty());
    }

    #[test]
    fn twenty_duplex_cycles_release_one_direction_and_allow_fresh_requests() {
        let (mut runtime, mut mic, mut speaker) = setup();
        for cycle in 0..20 {
            for id in [mic, speaker] {
                let route = runtime.route(id).unwrap().clone();
                runtime
                    .prepare_route(
                        id,
                        route.compatible_formats.first().cloned(),
                        route.compatible_qos_modes.first().cloned().unwrap(),
                        101,
                    )
                    .unwrap();
                runtime.begin_route_start(id, 102).unwrap();
                runtime.activate_route(id).unwrap();
            }
            let (first, second) = if cycle % 2 == 0 {
                (mic, speaker)
            } else {
                (speaker, mic)
            };
            let survivor = runtime.route(second).unwrap().clone();
            stop_audio_route(&mut runtime, first, 103).unwrap();
            stop_audio_route(&mut runtime, first, 104).unwrap();
            assert_eq!(runtime.route(second).unwrap(), &survivor);
            stop_audio_route(&mut runtime, second, 105).unwrap();
            for (slot, source_owned) in [(&mut mic, true), (&mut speaker, false)] {
                let old = runtime.route(*slot).unwrap().clone();
                *slot = runtime
                    .create_route(old.session_id, old.source, old.sink, old.backend)
                    .unwrap();
                runtime.authorize_route(*slot, Some(10_000)).unwrap();
                runtime
                    .acquire_route_port_lease(
                        *slot,
                        if source_owned { old.source } else { old.sink },
                        5_000,
                        100,
                    )
                    .unwrap();
            }
        }
    }

    #[test]
    fn pending_cancellation_and_session_loss_are_idempotent() {
        let (mut runtime, mic, speaker) = setup();
        let old = runtime.route(mic).unwrap().clone();
        let pending = runtime
            .create_route(old.session_id, old.source, old.sink, old.backend)
            .unwrap();
        stop_audio_route(&mut runtime, pending, 101).unwrap();
        stop_audio_route(&mut runtime, pending, 102).unwrap();
        assert_eq!(
            runtime.route(pending).unwrap().authorization,
            AuthorizationState::Denied
        );
        runtime.set_peer_online(old.sink.node_id, false).unwrap();
        stop_audio_route(&mut runtime, mic, 103).unwrap();
        stop_audio_route(&mut runtime, speaker, 103).unwrap();
        assert_eq!(runtime.route(mic).unwrap().state, RouteState::Stopped);
        assert_eq!(runtime.route(speaker).unwrap().state, RouteState::Stopped);
    }
}
