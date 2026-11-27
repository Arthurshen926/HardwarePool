//! Authenticated connection worker: command scheduling, control messages and Route cleanup.
//! UI commands reach this worker through DesktopHost; no window owns its lifetime.
use super::*;

impl ControlLinkController {
    pub(super) fn spawn(
        mut link: CatalogControlLink,
        node: Arc<Mutex<DesktopNodeState>>,
        control_plane: Arc<Mutex<DesktopControlPlaneState>>,
        local_shared_capabilities: Arc<Mutex<BTreeSet<CapabilityId>>>,
        dial: ResolvedControlDial,
        controller_receiver: Arc<Mutex<ControllerReceiver>>,
        android_receivers: Arc<Mutex<android_receivers::AndroidReceiverActions>>,
    ) -> Result<Self, String> {
        let active = Arc::new(AtomicBool::new(true));
        let worker_active = Arc::clone(&active);
        let transport = Arc::new(Mutex::new(link.transport_observation(None)));
        let worker_transport = transport.clone();
        let (commands, receiver) = mpsc::sync_channel(1);
        #[cfg(windows)]
        let power_generation = desktop_host::workstation::power::generation();
        let worker = thread::Builder::new()
            .name("capyio-control-link".to_owned())
            .spawn(move || {
                control_plane
                    .lock()
                    .unwrap()
                    .ready_sessions
                    .insert(link.session_id());
                let mut sequence = 1_u64;
                let mut outcome = Ok(());
                let mut advertised_controller = None;
                let mut controller_endpoint_announced = false;
                let mut routes = route_use_coordinator::RouteUseCoordinator::new(
                    &node,
                    &dial,
                    &android_receivers,
                    &local_shared_capabilities,
                    &controller_receiver,
                );
                let mut workstation = workstation_control::WorkstationLink::default();
                let mut restore =
                    desktop_host::workstation::selected_intents(&dial.store, link.peer_node_id())
                        .into_iter();
                #[cfg(windows)]
                let mut edge_restore = edge_routes::RestoreAttempt::default();
                let settings_node = link.peer_node_id().to_string();
                let settings_session = link.session_id().to_string();
                controller_settings::connected(&settings_node, &settings_session);
                loop {
                    #[cfg(windows)]
                    if power_generation == u64::MAX
                        || desktop_host::workstation::power::generation() != power_generation
                    {
                        outcome = Err(
                            "workstation power transition requires a fresh authenticated session"
                                .into(),
                        );
                        break;
                    }
                    if let Err(e) = workstation.tick(
                        &mut link,
                        &node,
                        &dial,
                        &local_shared_capabilities,
                        &mut routes,
                    ) {
                        outcome = Err(e);
                        break;
                    }
                    if let Some(intent) = restore.next() {
                        let (reply, _) = mpsc::channel();
                        let _ = workstation.start(
                            &mut link,
                            &node,
                            &dial,
                            &local_shared_capabilities,
                            intent,
                            None,
                            MessageId::new(),
                            capyio_core::workstation::IntentTrigger::Reconnect,
                            reply,
                        );
                    }
                    routes.tick(&mut link);
                    #[cfg(windows)]
                    if link.encrypted_media() && !edge_restore.attempted() {
                        let peer = link.peer_node_id();
                        let session = link.session_id();
                        let candidate = node.lock().ok().and_then(|state| {
                            let host = state.display_host.upgrade()?;
                            let lanes = host.workstation.desired_edge_lanes(peer);
                            if !lanes.any() {
                                return None;
                            }
                            let ready = state.runtime.snapshot().peers.iter().any(|n| {
                                n.id == peer
                                    && edge_routes::input_sinks_ready(
                                        n,
                                        lanes.pointer,
                                        lanes.keyboard,
                                    )
                            });
                            Some((host, ready))
                        });
                        if let Some((host, ready)) = candidate
                            && host.edge_link_ready(peer)
                            && edge_restore
                                .claim(ready && controller_permission::personal(&dial), ready)
                        {
                            // A separate operation can wait for commands that this link must service.
                            let spawn = thread::Builder::new()
                                .name("capyio-edge-restore".into())
                                .spawn(move || {
                                    if let Err(error) = host.restore_edge_flow(peer, session) {
                                        eprintln!(
                                            "Edge Flow restore for {peer}: {}",
                                            edge_routes::summarize_edge_error(&error)
                                        );
                                    }
                                });
                            if let Err(error) = spawn {
                                eprintln!("Edge Flow restore worker for {peer}: {error}");
                            }
                        }
                    }
                    let endpoint_result = (|| -> Result<(), String> {
                        if let Some(request) =
                            controller_settings::outgoing(&settings_node, &settings_session)
                        {
                            link.send_controller_settings_request(request)
                                .map_err(|error| error.to_string())?;
                        }
                        let controller_endpoint = if link.encrypted_media() {
                            None
                        } else {
                            let lab = controller_receiver
                                .lock()
                                .map_err(|_| "gamepad state lock poisoned")?;
                            if lab
                                .workflow
                                .peer()
                                .is_none_or(|peer| peer == link.peer_node_id())
                            {
                                lab.controller_receiver_endpoint()
                            } else {
                                None
                            }
                        };
                        if !controller_endpoint_announced
                            || controller_endpoint != advertised_controller
                        {
                            let socket = std::net::UdpSocket::bind("0.0.0.0:0")
                                .map_err(|error| error.to_string())?;
                            socket
                                .connect(dial.candidate.endpoint)
                                .map_err(|error| error.to_string())?;
                            let host = socket
                                .local_addr()
                                .map_err(|error| error.to_string())?
                                .ip()
                                .to_string();
                            if !controller_endpoint_announced
                                && let (Ok(bind), std::net::IpAddr::V4(peer)) =
                                    (host.parse(), dial.candidate.endpoint.ip())
                            {
                                android_receivers
                                    .lock()
                                    .map_err(|_| "Android receiver lock poisoned")?
                                    .configure_camera_peer(bind, peer)?;
                            }
                            let offer = if let Some((port, token)) = &controller_endpoint {
                                capyio_protocol::v1::ControllerReceiverOffer {
                                    host,
                                    port: u32::from(*port),
                                    token: token.clone(),
                                }
                            } else {
                                capyio_protocol::v1::ControllerReceiverOffer {
                                    host,
                                    port: 0,
                                    token: String::new(),
                                }
                            };
                            link.send_controller_receiver_offer(offer)
                                .map_err(|error| error.to_string())?;
                            advertised_controller = controller_endpoint;
                            controller_endpoint_announced = true;
                        }
                        Ok(())
                    })();
                    if let Err(error) = endpoint_result {
                        outcome = Err(error);
                        break;
                    }
                    if let Err(error) = routes.tick_input(&mut link) {
                        outcome = Err(error);
                        break;
                    }
                    match receiver.recv_timeout(Duration::from_millis(500)) {
                        #[cfg(windows)]
                        Ok(ControlLinkCommand::InputHelperTarget(reply)) => {
                            let target = if controller_permission::personal(&dial) {
                                link.input_helper_usb_target().map_err(|e| e.to_string())
                            } else {
                                Err("个人设备授权已结束".into())
                            };
                            let _ = reply.send(target);
                        }
                        #[cfg(windows)]
                        Ok(ControlLinkCommand::SyncClipboard(reply)) => {
                            routes.sync_clipboard(reply);
                        }
                        Ok(ControlLinkCommand::Workstation {
                            session,
                            intent,
                            fence,
                            operation,
                            trigger,
                            reply,
                        }) => {
                            if session.is_some_and(|s| s != link.session_id()) {
                                let _ = reply.send(Err("requesting session ended".into()));
                                continue;
                            }
                            if let Err(e) = workstation.start(
                                &mut link,
                                &node,
                                &dial,
                                &local_shared_capabilities,
                                intent,
                                fence,
                                operation,
                                trigger,
                                reply.clone(),
                            ) {
                                let _ = reply.send(Err(e));
                            }
                            continue;
                        }
                        Ok(ControlLinkCommand::StopBoundRoute { route, reply }) => {
                            let result = (|| -> Result<(), String> {
                                {
                                    let mut state =
                                        node.lock().map_err(|_| "node lock poisoned")?;
                                    if state
                                        .runtime
                                        .route(route)
                                        .map_err(|e| e.to_string())?
                                        .session_id
                                        != link.session_id()
                                    {
                                        return Err("stale route session".into());
                                    }
                                    state
                                        .runtime
                                        .cancel_personal_route(route)
                                        .map_err(|e| e.to_string())?;
                                }
                                let cleanup = routes.drain(&mut link, route);
                                link.send_route_command(route, RouteCommandAction::Stop)
                                    .map_err(|e| e.to_string())?;
                                cleanup
                            })();
                            let _ = reply.send(result);
                            continue;
                        }
                        Ok(ControlLinkCommand::ObserveMedia { reply }) => {
                            let _ = reply.send(routes.observations());
                            continue;
                        }

                        Ok(ControlLinkCommand::StartAudioHub {
                            capability,
                            source,
                            reply,
                        }) => {
                            let _ =
                                reply.send(routes.begin_audio_hub(&mut link, capability, source));
                            continue;
                        }
                        Ok(ControlLinkCommand::StartController { mode, reply }) => {
                            let result = routes.begin_controller(&mut link, mode);
                            let _ = reply.send(result);
                            continue;
                        }
                        Ok(ControlLinkCommand::StopController { reply }) => {
                            let result = routes.stop_controller(&mut link);
                            let _ = reply.send(result);
                            continue;
                        }
                        Ok(ControlLinkCommand::ResolveController {
                            route,
                            allow,
                            remember,
                            reply,
                        }) => {
                            let result = routes.resolve(route, allow, remember);
                            let _ = reply.send(result);
                            continue;
                        }
                        Ok(ControlLinkCommand::Publish) => {
                            let selected = match local_shared_capabilities.lock() {
                                Ok(selected) => selected.clone(),
                                Err(_) => {
                                    outcome =
                                        Err("local Capability selection lock poisoned".to_owned());
                                    break;
                                }
                            };
                            let prepared = match node.lock() {
                                Ok(node) => link.prepare_catalog(&node.runtime, &selected),
                                Err(_) => {
                                    outcome = Err("Node state lock poisoned".to_owned());
                                    break;
                                }
                            };
                            if let Err(error) =
                                prepared.and_then(|catalog| link.send_catalog(catalog))
                            {
                                outcome = Err(format!("catalog publication failed: {error}"));
                                break;
                            }
                            continue;
                        }
                        Ok(ControlLinkCommand::StartRemoteCapability {
                            capability_id,
                            reply,
                        }) => {
                            let result = routes.begin_capability(&mut link, capability_id);
                            let _ = reply.send(result);
                            continue;
                        }
                        Ok(ControlLinkCommand::StopRemoteCapability {
                            capability_id,
                            reply,
                        }) => {
                            let result = routes.stop_capability(&mut link, capability_id);
                            let _ = reply.send(result);
                            continue;
                        }
                        Ok(ControlLinkCommand::Stop)
                        | Err(mpsc::RecvTimeoutError::Disconnected) => {
                            break;
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    let heartbeat_sent = Instant::now();
                    if let Err(error) = link.send_heartbeat(sequence, false) {
                        outcome = Err(format!("control heartbeat send failed: {error}"));
                        break;
                    }
                    if let Ok(mut node) = node.lock() {
                        node.runtime
                            .expire_port_leases(unix_now_ms().unwrap_or(u64::MAX));
                    }
                    loop {
                        match link.receive_control_message() {
                            Ok(ReceivedControlMessage::Heartbeat(heartbeat))
                                if heartbeat.acknowledgement && heartbeat.sequence == sequence =>
                            {
                                *worker_transport.lock().unwrap() =
                                    link.transport_observation(Some(heartbeat_sent.elapsed()));
                                break;
                            }
                            Ok(ReceivedControlMessage::Heartbeat(heartbeat))
                                if !heartbeat.acknowledgement =>
                            {
                                if let Err(error) = link.send_heartbeat(heartbeat.sequence, true) {
                                    outcome =
                                        Err(format!("control heartbeat reply failed: {error}"));
                                    break;
                                }
                            }
                            Ok(ReceivedControlMessage::Catalog(catalog)) => {
                                let applied = node
                                    .lock()
                                    .map_err(|_| "Node state lock poisoned".to_owned())
                                    .and_then(|mut node| {
                                        link.apply_catalog(&mut node.runtime, catalog)
                                            .map(|_| ())
                                            .map_err(|error| error.to_string())
                                    });
                                if let Err(error) = applied {
                                    outcome = Err(format!("peer catalog update failed: {error}"));
                                    break;
                                }
                            }
                            Ok(ReceivedControlMessage::Heartbeat(_)) => {
                                outcome =
                                    Err("peer returned a mismatched control heartbeat".to_owned());
                                break;
                            }
                            Ok(ReceivedControlMessage::PortLeaseRequest(request)) => {
                                let answered = node
                                    .lock()
                                    .map_err(|_| "Node state lock poisoned".to_owned())
                                    .and_then(|mut node| {
                                        link.answer_port_lease_request(
                                            &mut node.runtime,
                                            request,
                                            unix_now_ms()?,
                                        )
                                        .map_err(|error| error.to_string())
                                    });
                                if let Err(error) = answered {
                                    outcome = Err(format!("Port lease response failed: {error}"));
                                    break;
                                }
                            }
                            Ok(ReceivedControlMessage::RouteStatus(status)) => {
                                if status.route.state == RouteState::Stopped
                                    && status.route.authorization == AuthorizationState::Revoked
                                {
                                    let prior = node
                                        .lock()
                                        .unwrap()
                                        .runtime
                                        .route(status.route.id)
                                        .ok()
                                        .cloned();
                                    if let Some(old) = prior.filter(|r| {
                                        r.session_id == link.session_id()
                                            && r.source == status.route.source
                                            && r.sink == status.route.sink
                                            && r.epoch.checked_add(1) == Some(status.route.epoch)
                                    }) {
                                        let port = if old.source.node_id == link.peer_node_id() {
                                            old.source
                                        } else {
                                            old.sink
                                        };
                                        link.fence_route_media(old.id);
                                        let revoked = node
                                            .lock()
                                            .unwrap()
                                            .runtime
                                            .cancel_personal_route(old.id)
                                            .map_err(|e| e.to_string());
                                        let stopped = dial
                                            .store
                                            .record_displacement(
                                                dial.candidate.peer_certificate_sha256,
                                                port,
                                                true,
                                            )
                                            .map_err(|e| e.to_string())
                                            .and(revoked)
                                            .and(routes.drain(&mut link, old.id));
                                        if let Err(e) = stopped {
                                            outcome = Err(e);
                                            break;
                                        }
                                        continue;
                                    }
                                }
                                match routes.receive_status(&mut link, &status) {
                                    Ok(true) => continue,
                                    Ok(false) => {}
                                    Err(error) => {
                                        outcome = Err(error);
                                        break;
                                    }
                                }
                                let applied = node
                                    .lock()
                                    .map_err(|_| "Node state lock poisoned".to_owned())
                                    .and_then(|mut node| {
                                        link.apply_route_status(&mut node.runtime, &status, true)
                                            .map(|_| ())
                                            .map_err(|error| error.to_string())
                                    });
                                if let Err(error) = applied {
                                    outcome = Err(format!("peer Route status failed: {error}"));
                                    break;
                                }
                            }
                            Ok(ReceivedControlMessage::RouteCommand(command)) => {
                                if command.action == RouteCommandAction::Stop {
                                    routes.remote_stop(&mut link, command.route_id);
                                }
                                let route = node
                                    .lock()
                                    .map_err(|_| "Node state lock poisoned".to_owned())
                                    .and_then(|mut node| {
                                        link.apply_route_command(
                                            &mut node.runtime,
                                            &command,
                                            unix_now_ms()?,
                                        )
                                        .map_err(|error| error.to_string())
                                    });
                                match route {
                                    Ok(route) => {
                                        if let Err(error) = link.send_route_status(&route) {
                                            outcome =
                                                Err(format!("Route status send failed: {error}"));
                                            break;
                                        }
                                    }
                                    Err(error) => {
                                        outcome =
                                            Err(format!("peer Route command failed: {error}"));
                                        break;
                                    }
                                }
                            }
                            Ok(ReceivedControlMessage::PortLeaseResponse(_)) => {
                                outcome =
                                    Err("peer returned an unsolicited Port lease response"
                                        .to_owned());
                                break;
                            }
                            Ok(ReceivedControlMessage::ControllerReceiverOffer(_)) => {
                                // This host has no Android controller Source to configure.
                            }
                            Ok(ReceivedControlMessage::DisplaySessionControl(_)) => {}
                            Ok(ReceivedControlMessage::ControllerSettingsState(value)) => {
                                controller_settings::received(
                                    &settings_node,
                                    &settings_session,
                                    value,
                                );
                            }
                            Ok(ReceivedControlMessage::ControllerSettingsRequest(_)) => {
                                // This node has no Android controller preferences to own.
                            }
                            Err(error) => {
                                outcome = Err(format!("control heartbeat receive failed: {error}"));
                                break;
                            }
                        }
                    }
                    if outcome.is_err() {
                        break;
                    }
                    sequence = sequence.checked_add(1).unwrap_or(1);
                }
                controller_settings::disconnected(&settings_node, &settings_session);
                let drains = node.lock().unwrap().runtime.drains_for(link.session_id());
                for (port, id, fence) in drains {
                    let clean = routes.drain(&mut link, id).is_ok();
                    let _ = node
                        .lock()
                        .unwrap()
                        .runtime
                        .acknowledge_drain(port, id, fence, clean);
                }
                routes.shutdown(&mut link, &outcome);
                let cleanup = node
                    .lock()
                    .map_err(|_| "Node state lock poisoned".to_owned())
                    .and_then(|mut node| {
                        link.close_and_reconcile(&mut node.runtime)
                            .map_err(|error| error.to_string())
                    });
                if outcome.is_ok() {
                    outcome = cleanup;
                }
                worker_active.store(false, Ordering::Release);
                if let Ok(mut control) = control_plane.lock() {
                    control.ready_sessions.remove(&link.session_id());
                }
                outcome
            })
            .map_err(|error| format!("control-link worker could not start: {error}"))?;
        Ok(Self {
            active,
            transport,
            commands,
            worker: Some(worker),
        })
    }

    pub(super) fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub(super) fn publish_latest(&self) {
        match self.commands.try_send(ControlLinkCommand::Publish) {
            Ok(()) | Err(mpsc::TrySendError::Full(ControlLinkCommand::Publish)) => {}
            Err(mpsc::TrySendError::Disconnected(_)) | Err(mpsc::TrySendError::Full(_)) => {}
        }
    }

    pub(super) fn set_remote_capability_use(
        &self,
        capability_id: CapabilityId,
        active: bool,
    ) -> Result<(), String> {
        let (reply, result) = mpsc::channel();
        let command = if active {
            ControlLinkCommand::StartRemoteCapability {
                capability_id,
                reply,
            }
        } else {
            ControlLinkCommand::StopRemoteCapability {
                capability_id,
                reply,
            }
        };
        self.commands
            .send(command)
            .map_err(|_| "authenticated control connection is closed".to_owned())?;
        result
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| "remote Route request timed out".to_owned())?
    }

    pub(super) fn stop_and_join(mut self) -> Result<(), String> {
        let _ = self.commands.send(ControlLinkCommand::Stop);
        match self.worker.take() {
            Some(worker) => worker
                .join()
                .map_err(|_| "control-link worker panicked".to_owned())?,
            None => Ok(()),
        }
    }
}
