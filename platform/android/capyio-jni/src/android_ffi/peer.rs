use super::*;
use capyio_core::{NodeId, ProfileId, RouteState};
use std::sync::Arc;

fn personal_resource_allowed(
    profile: &ProfileId,
    personal_encrypted_port: bool,
    available_camera: bool,
    current_controller: bool,
    manual: bool,
) -> bool {
    personal_encrypted_port
        && (available_camera && *profile == ProfileId::video_frames_v1()
            || (current_controller || manual)
                && (*profile == ProfileId::imu_samples_v1()
                    || *profile == ProfileId::haptics_feedback_v1()))
}

pub(super) struct PeerConnection {
    pub peer: NodeId,
    pub peer_address: IpAddr,
    pub key: Arc<rustls::sign::CertifiedKey>,
    pub issuer: Vec<u8>,
    pub last_status: BTreeMap<capyio_core::RouteId, capyio_core::Route>,
    pub pin: capyio_pairing::CertificateFingerprint,
    pub published_catalog_revision: u64,
    pub published_controller_settings: Option<capyio_protocol::v1::ControllerSettingsState>,
    pub dialed: bool,
    pub next_heartbeat_sequence: u64,
    pub pending_heartbeat: Option<(u64, std::time::Instant)>,
    pub control_rtt: Option<std::time::Duration>,
}
pub(super) fn service(
    owner: &mut PeerConnection,
    link: &mut CatalogControlLink,
    runtime_handle: u64,
    store: &mesh::Store,
) -> Result<(), String> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before Unix epoch".to_owned())?
        .as_millis() as u64;
    workstation(owner, link, runtime_handle, store, now_ms)?;
    office::accept(runtime_handle, link, now_ms)?;
    #[cfg(target_os = "android")]
    edge::tick(
        runtime_handle,
        link,
        now_ms,
        store.personal(owner.peer, owner.pin),
    )?;
    if let Some(runtime) = catalog_runtimes()
        .lock()
        .map_err(|_| "native catalog Runtime registry is poisoned".to_owned())?
        .get_mut(&runtime_handle)
    {
        runtime.runtime.expire_port_leases(now_ms);
        camera_use::controls(runtime, link, now_ms)?;
        runtime.expire_touchpad_requests(now_ms);
    }
    let settings = catalog_runtimes()
        .lock()
        .map_err(|_| "Runtime registry poisoned")?
        .get(&runtime_handle)
        .and_then(|runtime| {
            runtime.controller_settings.clone().map(|mut state| {
                if let Some(reply) = runtime
                    .controller_settings_replies
                    .get(&(link.session_id(), owner.peer))
                {
                    state.request_id = reply.request_id;
                    state.error.clone_from(&reply.error);
                }
                state
            })
        });
    if settings != owner.published_controller_settings
        && let Some(value) = settings.as_ref()
    {
        link.send_controller_settings_state(value.clone())
            .map_err(|error| error.to_string())?;
        owner.published_controller_settings = settings;
    }
    if owner.dialed && owner.pending_heartbeat.is_none() {
        let sequence = owner.next_heartbeat_sequence;
        let sent = std::time::Instant::now();
        link.send_heartbeat(sequence, false)
            .map_err(|error| error.to_string())?;
        owner.pending_heartbeat = Some((sequence, sent));
        owner.next_heartbeat_sequence = sequence
            .checked_add(1)
            .ok_or("control heartbeat sequence exhausted")?;
    }
    let (catalog, publications, touchpad) = {
        let mut host = lock_catalog_runtime(runtime_handle)?;
        let publications = audio_use::publications(&mut host, link, now_ms)?;
        // Send a fresh catalog before Route proposals, on this peer's stream only.
        let revision = host.publication_revision();
        let catalog = if revision != owner.published_catalog_revision
            || publications.iter().any(|p| {
                matches!(
                    p,
                    audio_use::Publication::Status(..) | audio_use::Publication::ManualProposal(_)
                )
            }) {
            Some((
                link.prepare_catalog(&host.runtime, &host.published_source_capabilities())
                    .map_err(|e| e.to_string())?,
                revision,
            ))
        } else {
            None
        };
        let touchpad = touchpad_use::next_message(&mut host, runtime_handle, link, now_ms, || {
            store.personal(owner.peer, owner.pin)
        });
        (catalog, publications, touchpad)
    };
    if let Some((catalog, revision)) = catalog {
        link.send_catalog(catalog).map_err(|e| e.to_string())?;
        owner.published_catalog_revision = revision;
    }
    for message in publications {
        message.send(link, now_ms)?;
    }
    // Publish the Source catalog before Windows resolves the one-tap intent.
    if let Some(request) = touchpad {
        link.send_touchpad_use(request).map_err(|e| e.to_string())?;
    }
    match link.receive_control_message() {
        // A legacy peer may still emit display records on a healthy Session.
        Ok(ReceivedControlMessage::DisplaySessionControl(_)) => Ok(()),
        // Discard proposals for the retired camera receiver.
        Ok(ReceivedControlMessage::RouteStatus(status))
            if status.route.sink.capability_id.to_string()
                == "7d5ad480-23d8-4aac-9ea9-8e18672a7211" =>
        {
            Ok(())
        }
        Ok(ReceivedControlMessage::ControllerSettingsRequest(request)) => {
            let mut runtimes = catalog_runtimes()
                .lock()
                .map_err(|_| "Runtime registry poisoned")?;
            let runtime = runtimes.get_mut(&runtime_handle).ok_or("unknown Runtime")?;
            if request.touchpad_options.is_some() && !store.personal(owner.peer, owner.pin) {
                let rejected = runtime.controller_settings.clone();
                drop(runtimes);
                if let Some(mut state) = rejected {
                    state.request_id = request.request_id;
                    state.error = "personal_trust_required".into();
                    link.send_controller_settings_state(state)
                        .map_err(|e| e.to_string())?;
                }
                return Ok(());
            }
            let key = (link.session_id(), owner.peer);
            if let std::collections::btree_map::Entry::Vacant(slot) =
                runtime.controller_settings_requests.entry(key)
            {
                slot.insert(request);
            } else if let Some(mut state) = runtime.controller_settings.clone() {
                state.request_id = request.request_id;
                state.error = "settings_busy".to_owned();
                drop(runtimes);
                link.send_controller_settings_state(state)
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        }
        Ok(ReceivedControlMessage::ControllerSettingsState(_)) => Ok(()),
        Ok(ReceivedControlMessage::ControllerReceiverOffer(mut offer)) => {
            // Never let an offer redirect hardware payloads to another host.
            offer.host = owner.peer_address.to_string();
            if link.encrypted_media() {
                offer.port = 0;
                offer.token.clear();
            }
            let mut runtimes = catalog_runtimes()
                .lock()
                .map_err(|_| "native Runtime registry poisoned")?;
            let runtime = runtimes
                .get_mut(&runtime_handle)
                .ok_or("unknown native Runtime")?;
            runtime
                .controller_receivers
                .insert((link.session_id(), owner.peer), offer);
            Ok(())
        }
        Ok(ReceivedControlMessage::Heartbeat(heartbeat)) if !heartbeat.acknowledgement => {
            link.send_heartbeat(heartbeat.sequence, true)
                .map_err(|error| error.to_string())?;
            Ok(())
        }
        Ok(ReceivedControlMessage::Catalog(catalog)) => {
            let mut runtimes = catalog_runtimes()
                .lock()
                .map_err(|_| "native catalog Runtime registry is poisoned".to_owned())?;
            let runtime = runtimes
                .get_mut(&runtime_handle)
                .ok_or_else(|| "unknown native catalog Runtime handle".to_owned())?;
            link.apply_catalog(&mut runtime.runtime, catalog)
                .map(|_| ())
                .map_err(|error| error.to_string())
        }
        Ok(ReceivedControlMessage::RouteStatus(status)) => {
            let route = {
                let mut runtimes = catalog_runtimes()
                    .lock()
                    .map_err(|_| "native catalog Runtime registry is poisoned".to_owned())?;
                let runtime = runtimes
                    .get_mut(&runtime_handle)
                    .ok_or_else(|| "unknown native catalog Runtime handle".to_owned())?;
                let confirm = runtime.resource_requires_confirmation(&status.route);
                let mut route = link
                    .apply_route_status(&mut runtime.runtime, &status, !confirm)
                    .map_err(|error| error.to_string())?;
                if let Some(offer) = status.native_audio_data.as_deref() {
                    audio_use::receive_offer(runtime, &status.route, *offer, link, now_ms)?;
                }
                camera_use::receive_status(
                    runtime,
                    &status.route,
                    status.camera_data,
                    link,
                    owner.peer_address.to_string(),
                    now_ms,
                )?;
                if runtime.controller_use == Some(route.id)
                    && status.route.authorization == capyio_core::AuthorizationState::Denied
                {
                    controller_use::fail(runtime, route.id, "对方拒绝了手柄使用请求")?;
                }
                if confirm && status.route.authorization != capyio_core::AuthorizationState::Denied
                {
                    if runtime.audio_local_intent.contains(&route.id) {
                        // The local button already expresses consent. Wait for the
                        // remote owner's finite grant before issuing our matching
                        // grant; a Pending acknowledgement must not mint an
                        // independent eight-hour grant ahead of Windows' reply.
                        if route.authorization == capyio_core::AuthorizationState::Pending
                            && let capyio_core::AuthorizationState::Authorized {
                                expires_at_ms: Some(deadline),
                            } = status.route.authorization
                        {
                            runtime.enqueue_touchpad_request(route.id, now_ms)?;
                            runtime.touchpad_consent.resolve_bounded(
                                &mut runtime.runtime,
                                route.id,
                                true,
                                now_ms,
                                Some(deadline),
                            )?;
                            runtime.audio_status_pending.insert(route.id);
                            route = runtime
                                .runtime
                                .route(route.id)
                                .map_err(|e| e.to_string())?
                                .clone();
                        }
                    } else {
                        runtime.enqueue_touchpad_request(route.id, now_ms)?;
                        let endpoint = if status.route.source.node_id
                            == runtime.runtime.snapshot().local_node.id
                        {
                            status.route.source
                        } else {
                            status.route.sink
                        };
                        let personal =
                            link.encrypted_media() && store.personal(owner.peer, owner.pin);
                        let tablet_consent = personal
                            && runtime.touchpad_requires_confirmation(&route)
                            && link.published_port(route.source)
                            && runtime
                                .touchpad_use
                                .as_mut()
                                .is_some_and(|j| j.allows(link.session_id(), route.id, now_ms));
                        let current_controller = runtime
                            .controller_use
                            .and_then(|id| runtime.runtime.route(id).ok())
                            .is_some_and(|controller| {
                                controller.session_id == route.session_id
                                    && controller.sink.node_id == owner.peer
                                    && controller.profile == ProfileId::gamepad_state_v1()
                                    && matches!(
                                        controller.state,
                                        RouteState::Starting | RouteState::Active
                                    )
                                    && controller_use::authorized(runtime, controller, now_ms)
                            });
                        let personal_published = personal && link.published_port(endpoint);
                        if (tablet_consent
                            || personal_published
                                && status.manual_user_intent
                                && !camera_use::is_local_camera(runtime, &route)
                            || personal_resource_allowed(
                                &route.profile,
                                personal_published,
                                camera_use::can_auto_allow(runtime, &route),
                                current_controller,
                                status.manual_user_intent,
                            )
                            || runtime.controller_local_intent == Some(route.id)
                            || runtime
                                .camera_use
                                .as_ref()
                                .is_some_and(|use_| use_.route_id == route.id && use_.local_intent))
                            && route.authorization == capyio_core::AuthorizationState::Pending
                        {
                            runtime.resolve_touchpad_request(route.id, true, now_ms)?;
                            route = runtime
                                .runtime
                                .route(route.id)
                                .map_err(|e| e.to_string())?
                                .clone();
                        }
                    }
                }
                if runtime.controller_use == Some(route.id)
                    && matches!(
                        status.route.state,
                        capyio_core::RouteState::Stopped
                            | capyio_core::RouteState::Failed
                            | capyio_core::RouteState::Offline
                    )
                    && matches!(
                        route.state,
                        capyio_core::RouteState::Prepared
                            | capyio_core::RouteState::Starting
                            | capyio_core::RouteState::Active
                    )
                {
                    runtime
                        .runtime
                        .begin_route_stop(route.id)
                        .map_err(|e| e.to_string())?;
                    runtime
                        .runtime
                        .stop_route(route.id)
                        .map_err(|e| e.to_string())?;
                }
                audio_use::remote_status(runtime, &status, now_ms)?;
                if matches!(
                    status.route.state,
                    capyio_core::RouteState::Stopped
                        | capyio_core::RouteState::Failed
                        | capyio_core::RouteState::Offline
                ) || matches!(
                    status.route.authorization,
                    capyio_core::AuthorizationState::Revoked
                        | capyio_core::AuthorizationState::Denied
                ) {
                    runtime.media_streams.retain(|_, m| m.route != route.id);
                }
                runtime
                    .runtime
                    .route(route.id)
                    .map_err(|e| e.to_string())?
                    .clone()
            };
            if owner.last_status.get(&route.id) == Some(&route) && status.route == route {
                return Ok(());
            }
            owner.last_status.insert(route.id, route.clone());
            link.send_route_status(&route)
                .map_err(|error| error.to_string())
        }
        Ok(ReceivedControlMessage::PortLeaseRequest(request)) => {
            let mut runtimes = catalog_runtimes()
                .lock()
                .map_err(|_| "native catalog Runtime registry is poisoned".to_owned())?;
            let runtime = runtimes
                .get_mut(&runtime_handle)
                .ok_or_else(|| "unknown native catalog Runtime handle".to_owned())?;
            // Receiving a request may have blocked across the
            // lease deadline. Re-evaluate while owning Runtime
            // so Renew cannot revive a lease using pre-read time.
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|_| "system clock is before Unix epoch".to_owned())?
                .as_millis() as u64;
            runtime.runtime.expire_port_leases(now_ms);
            camera_use::controls(runtime, link, now_ms)?;
            let response = link
                .prepare_port_lease_response(&mut runtime.runtime, request, now_ms)
                .map_err(|e| e.to_string())?;
            drop(runtimes);
            link.send_port_lease_response(response)
                .map_err(|e| e.to_string())
        }
        Ok(ReceivedControlMessage::RouteCommand(command)) => {
            let (route, touchpad, haptics, gamepad) = {
                let mut runtimes = catalog_runtimes()
                    .lock()
                    .map_err(|_| "native catalog Runtime registry is poisoned".to_owned())?;
                let runtime = runtimes
                    .get_mut(&runtime_handle)
                    .ok_or_else(|| "unknown native catalog Runtime handle".to_owned())?;
                let touchpad = runtime.touchpad_requires_confirmation(
                    runtime
                        .runtime
                        .route(command.route_id)
                        .map_err(|e| e.to_string())?,
                );
                let haptics = !touchpad
                    && runtime
                        .runtime
                        .route(command.route_id)
                        .map_err(|e| e.to_string())?
                        .profile
                        == capyio_core::ProfileId::haptics_feedback_v1()
                    && runtime.resource_requires_confirmation(
                        runtime
                            .runtime
                            .route(command.route_id)
                            .map_err(|e| e.to_string())?,
                    );
                if touchpad
                    && command.action == capyio_protocol::RouteCommandAction::Stop
                    && runtime
                        .runtime
                        .route(command.route_id)
                        .map_err(|e| e.to_string())?
                        .session_id
                        == link.session_id()
                {
                    // Publish the explicit cancellation reason before
                    // changing Route state or waking the data worker.
                    secure_touchpad::stop_runtime(runtime_handle, Some(command.route_id));
                }
                let profile = &runtime
                    .runtime
                    .route(command.route_id)
                    .map_err(|e| e.to_string())?
                    .profile;
                let gamepad = (*profile == capyio_core::ProfileId::gamepad_state_v1()
                    || *profile == capyio_core::ProfileId::imu_samples_v1())
                    && runtime.resource_requires_confirmation(
                        runtime
                            .runtime
                            .route(command.route_id)
                            .map_err(|e| e.to_string())?,
                    );
                let audio = runtime
                    .runtime
                    .route(command.route_id)
                    .map_err(|e| e.to_string())?
                    .profile
                    == capyio_core::ProfileId::audio_frames_v1();
                let camera = runtime
                    .runtime
                    .route(command.route_id)
                    .map_err(|e| e.to_string())?
                    .profile
                    == capyio_core::ProfileId::video_frames_v1();
                let route = if touchpad || haptics || gamepad || audio || camera {
                    link.stage_route_command(&mut runtime.runtime, &command, now_ms)
                } else {
                    link.apply_route_command(&mut runtime.runtime, &command, now_ms)
                }
                .map_err(|error| error.to_string())?;
                (route, touchpad, haptics, gamepad)
            };
            if gamepad && command.action == capyio_protocol::RouteCommandAction::Start {
                let mut runtimes = catalog_runtimes()
                    .lock()
                    .map_err(|_| "native catalog Runtime registry is poisoned")?;
                let runtime = runtimes.get_mut(&runtime_handle).ok_or("unknown Runtime")?;
                let motion = route.profile == capyio_core::ProfileId::imu_samples_v1();
                if motion
                    && !runtime
                        .controller_use
                        .and_then(|id| runtime.runtime.route(id).ok())
                        .is_some_and(|r| {
                            r.session_id == route.session_id
                                && r.sink.node_id == route.sink.node_id
                                && controller_use::authorized(runtime, r, now_ms)
                        })
                {
                    return Err("controller motion requires an active paired controller".into());
                }
                if !motion && controller_use::controller_in_use(runtime, Some(route.id)) {
                    drop(runtimes);
                    return report_data_failure(
                        runtime_handle,
                        link,
                        route.id,
                        "controller is in use by another Route".into(),
                    );
                }
                if !link.encrypted_media() {
                    return Err("controller requires encrypted media".into());
                }
                {
                    let stream = capyio_core::StreamId::from_uuid(route.id.as_uuid());
                    if !controller_use::authorized(runtime, &route, now_ms) {
                        return Err("gamepad source lease revoked".into());
                    }
                    let keys = link
                        .accept_stream(
                            &route,
                            stream,
                            capyio_control_link::media::Delivery::DeadlineDatagram,
                            now_ms,
                        )
                        .map_err(|e| e.to_string())?;
                    media::install(runtime, &route, stream, keys)?;
                }
                if !motion {
                    runtime.controller_use = Some(route.id);
                }
                drop(runtimes);
                link.send_route_status(&route).map_err(|e| e.to_string())
            } else if haptics && command.action == capyio_protocol::RouteCommandAction::Start {
                let binding = capyio_control_tls::haptics::HapticsTlsBinding::from_route(
                    link.tls_binding(),
                    &route,
                    capyio_core::StreamId::new(),
                    now_ms,
                )
                .map_err(|e| e.to_string())?;
                let socket = std::net::TcpListener::bind((
                    link.socket_addresses().map_err(|e| e.to_string())?.0.ip(),
                    0,
                ))
                .map_err(|e| e.to_string())?;
                let listener = if link.encrypted_media() {
                    let media = link
                        .open_stream(
                            &route,
                            binding.stream_id,
                            capyio_control_link::media::Delivery::OrderedReliable,
                            now_ms,
                        )
                        .map_err(|e| e.to_string())?;
                    capyio_control_tls::haptics::HapticsTlsListener::from_cdp(
                        socket,
                        media,
                        binding,
                        Duration::from_secs(2),
                    )
                } else {
                    capyio_control_tls::haptics::HapticsTlsListener::from_signer(
                        socket,
                        owner.key.clone(),
                        owner.issuer.clone(),
                        owner.pin,
                        binding,
                        Duration::from_secs(2),
                    )
                }
                .map_err(|e| e.to_string())?;
                let offer = match secure_haptics::prepare(runtime_handle, binding, listener) {
                    Ok(offer) => offer,
                    Err(reason) => {
                        return report_data_failure(runtime_handle, link, route.id, reason);
                    }
                };
                link.send_haptics_data_offer(&route, offer)
                    .map_err(|e| e.to_string())
            } else if touchpad && command.action == capyio_protocol::RouteCommandAction::Start {
                let binding = capyio_control_tls::touchpad::TouchpadTlsBinding::from_route(
                    link.tls_binding(),
                    &route,
                    capyio_core::StreamId::new(),
                    now_ms,
                )
                .map_err(|e| e.to_string())?;
                let socket = std::net::TcpListener::bind((
                    link.socket_addresses().map_err(|e| e.to_string())?.0.ip(),
                    0,
                ))
                .map_err(|e| e.to_string())?;
                let listener = if link.encrypted_media() {
                    let media = link
                        .open_stream(
                            &route,
                            binding.stream_id,
                            capyio_control_link::media::Delivery::OrderedReliable,
                            now_ms,
                        )
                        .map_err(|e| e.to_string())?;
                    capyio_control_tls::touchpad::TouchpadTlsListener::from_cdp(
                        socket,
                        media,
                        binding,
                        Duration::from_secs(5),
                    )
                } else {
                    capyio_control_tls::touchpad::TouchpadTlsListener::from_signer(
                        socket,
                        owner.key.clone(),
                        owner.issuer.clone(),
                        owner.pin,
                        binding,
                        Duration::from_secs(5),
                    )
                }
                .map_err(|e| e.to_string())?;
                let offer = match secure_touchpad::prepare(runtime_handle, binding, listener) {
                    Ok(offer) => offer,
                    Err(reason) => {
                        return report_data_failure(runtime_handle, link, route.id, reason);
                    }
                };
                link.send_touchpad_data_offer(&route, offer)
                    .map_err(|e| e.to_string())
            } else {
                if haptics {
                    secure_haptics::stop_runtime(runtime_handle, Some(route.id));
                }
                if touchpad {
                    secure_touchpad::stop_runtime(runtime_handle, Some(route.id));
                }
                link.send_route_status(&route)
                    .map_err(|error| error.to_string())
            }
        }
        Ok(ReceivedControlMessage::PortLeaseResponse(_)) => {
            Err("dialing peer sent an unsolicited Port lease response".to_owned())
        }
        Ok(ReceivedControlMessage::Heartbeat(heartbeat))
            if owner.dialed
                && heartbeat.acknowledgement
                && owner
                    .pending_heartbeat
                    .is_some_and(|(sequence, _)| sequence == heartbeat.sequence) =>
        {
            owner.control_rtt = owner
                .pending_heartbeat
                .take()
                .map(|(_, sent)| sent.elapsed());
            Ok(())
        }
        Ok(ReceivedControlMessage::Heartbeat(_)) => {
            Err("peer sent an unexpected heartbeat acknowledgement".to_owned())
        }
        Err(error) => Err(error.to_string()),
    }
}

fn workstation(
    owner: &mut PeerConnection,
    link: &mut CatalogControlLink,
    handle: u64,
    store: &mesh::Store,
    now: u64,
) -> Result<(), String> {
    use capyio_control_link::media::workstation::WorkstationMessage;
    use capyio_runtime::{PersonalPolicy, PreemptOutcome};
    let session = link.session_id();
    let policy =
        |link: &CatalogControlLink, host: &AndroidCatalogRuntimeV1, port: capyio_core::PortRef| {
            let local = host.runtime.snapshot().local_node;
            let published = local
                .capabilities
                .get(&port.capability_id)
                .is_some_and(|c| {
                    #[cfg(target_os = "android")]
                    if host.edge.owns(port, &local) {
                        return true;
                    }
                    c.ports.contains_key(&port.port_id)
                        && matches!(
                            c.class,
                            capyio_core::CapabilityClass::Microphone
                                | capyio_core::CapabilityClass::Speaker
                                | capyio_core::CapabilityClass::Camera
                                | capyio_core::CapabilityClass::Touchpad
                                | capyio_core::CapabilityClass::Display
                        )
                });
            let restore = store.restore(owner.pin, port);
            #[cfg(target_os = "android")]
            let restore = {
                use capyio_core::workstation::RestorePolicy;
                use capyio_edge_kvm::catalog::Kind;
                if published
                    && [Kind::Pointer, Kind::Keyboard]
                        .into_iter()
                        .any(|kind| (port.capability_id, port.port_id) == kind.ids(false))
                {
                    RestorePolicy::OnTrustedReconnect
                } else {
                    restore
                }
            };
            PersonalPolicy {
                trusted_personal: store.personal(owner.peer, owner.pin),
                published: published && link.published_port(port),
                restore,
            }
        };
    let mut responses = Vec::new();
    {
        let mut host = lock_catalog_runtime(handle)?;
        host.media_fences.observe(link);
        for (id, port, _) in host.runtime.personal_routes(session) {
            let p = policy(link, &host, port);
            if host.runtime.maintain_personal(session, id, p, now).is_err() {
                host.media_fences
                    .revoke(session, id)
                    .map_err(|e| e.to_string())?;
                host.runtime
                    .cancel_personal_route(id)
                    .map_err(|e| e.to_string())?;
                secure_touchpad::stop_runtime(handle, Some(id));
                host.audio_status_pending.insert(id);
            }
        }
        let mut drains = host.runtime.drains_for(session);
        drains.extend(host.runtime.disconnected_drains_for(session));
        for (port, id, fence) in drains {
            let old_session = host
                .runtime
                .route(id)
                .map_err(|e| e.to_string())?
                .session_id;
            host.media_fences
                .revoke(old_session, id)
                .map_err(|e| e.to_string())?;
            if old_session == session {
                link.fence_route_media(id);
            }
            host.media_streams.retain(|_, m| m.route != id);
            let route = host.runtime.route(id).map_err(|e| e.to_string())?.clone();
            #[cfg(target_os = "android")]
            if host.edge.draining(id) {
                continue;
            }
            if host.touchpad_requires_confirmation(&route) {
                secure_touchpad::stop_runtime(handle, Some(id));
                if secure_touchpad::drained(handle, id) {
                    host.runtime
                        .acknowledge_drain(port, id, fence, true)
                        .map_err(|e| e.to_string())?;
                }
            } else if !host.office.holds_renderer(id)
                && !host.audio_uses.contains_key(&id)
                && !host.camera_use.as_ref().is_some_and(|c| c.route_id == id)
            {
                host.runtime
                    .acknowledge_drain(port, id, fence, true)
                    .map_err(|e| e.to_string())?;
            }
            if old_session == session && owner.last_status.get(&id) != Some(&route) {
                owner.last_status.insert(id, route);
                host.audio_status_pending.insert(id);
            }
        }
        while let Some(msg) = link.take_workstation_message() {
            if let WorkstationMessage::Request(r, i) = msg {
                let p = policy(link, &host, r.owner_port);
                let result = host.runtime.prepare_personal_offer(session, r, &i, p, now);
                if result.outcome == PreemptOutcome::Prepared {
                    if let Some((id, old_session)) = host.runtime.displaced_owner(r.owner_port) {
                        host.media_fences
                            .revoke(old_session, id)
                            .map_err(|e| e.to_string())?;
                    }
                } else {
                    responses.push(result);
                }
            }
        }
        for r in host.runtime.pending_preempts(session) {
            let p = policy(link, &host, r.owner_port);
            responses.push(host.runtime.commit_preempt(session, r, p, now));
        }
    }
    for r in responses {
        link.send_preempt_result(r).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn report_data_failure(
    runtime_handle: u64,
    link: &mut CatalogControlLink,
    id: capyio_core::RouteId,
    reason: String,
) -> Result<(), String> {
    let route = {
        let mut runtime = lock_catalog_runtime(runtime_handle)?;
        runtime
            .runtime
            .report_route_offline(
                id,
                capyio_core::Problem {
                    id: capyio_core::ProblemId::new(),
                    code: "CAPY.ANDROID.ROUTE_DATA_UNAVAILABLE".into(),
                    category: capyio_core::ProblemCategory::Adapter,
                    severity: capyio_core::ProblemSeverity::Error,
                    retryable: true,
                    related_node: Some(link.peer_node_id()),
                    related_adapter: None,
                    related_route: Some(id),
                    human_message: reason,
                    technical_detail: None,
                },
            )
            .map_err(|e| e.to_string())?;
        runtime
            .runtime
            .route(id)
            .map_err(|e| e.to_string())?
            .clone()
    };
    link.send_route_status(&route).map_err(|e| e.to_string())
}

#[cfg(test)]
mod personal_resource_tests {
    use super::*;

    #[test]
    fn controller_companions_need_a_personal_encrypted_port_and_current_intent() {
        for profile in [
            ProfileId::imu_samples_v1(),
            ProfileId::haptics_feedback_v1(),
        ] {
            assert!(personal_resource_allowed(
                &profile, true, false, true, false
            ));
            assert!(personal_resource_allowed(
                &profile, true, false, false, true
            ));
            assert!(!personal_resource_allowed(
                &profile, true, false, false, false
            ));
            assert!(!personal_resource_allowed(
                &profile, false, false, true, true
            ));
        }
        assert!(!personal_resource_allowed(
            &ProfileId::touchpad_frames_v1(),
            true,
            false,
            true,
            true
        ));
        assert!(!personal_resource_allowed(
            &ProfileId::video_frames_v1(),
            true,
            false,
            true,
            false
        ));
        assert!(personal_resource_allowed(
            &ProfileId::video_frames_v1(),
            true,
            true,
            false,
            false
        ));
        assert!(!personal_resource_allowed(
            &ProfileId::video_frames_v1(),
            false,
            true,
            true,
            true
        ));
    }
}
