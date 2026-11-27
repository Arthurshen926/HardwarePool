//! Connection-owned touchpad/haptics Routes, pending consent, leases and data workers.
use super::*;

pub(super) struct InputRoutes<'a> {
    node: &'a Arc<Mutex<DesktopNodeState>>,
    dial: &'a ResolvedControlDial,
    gamepad: &'a Arc<Mutex<ControllerReceiver>>,
    selected: &'a Arc<Mutex<BTreeSet<CapabilityId>>>,
    managed_routes: BTreeMap<CapabilityId, (RouteId, PortRef)>,
    data_workers: BTreeMap<CapabilityId, ResourceDataWorker>,
    pending_routes: BTreeMap<CapabilityId, (RouteId, Instant)>,
    tablet_request: Option<(Vec<u8>, CapabilityId)>,
    deferred_tablet_start: Option<(Vec<u8>, Instant)>,
    next_renewal: Instant,
}

const DEFERRED_TABLET_START_TIMEOUT: Duration = Duration::from_secs(4);

fn find_touchpad_in_snapshot(
    snapshot: &capyio_runtime::RuntimeSnapshot,
    peer: NodeId,
) -> Option<CapabilityId> {
    snapshot
        .peers
        .iter()
        .find(|p| p.id == peer)
        .and_then(|p| {
            p.capabilities.values().find(|c| {
                c.class == CapabilityClass::Touchpad
                    && c.availability == Availability::Available
                    && c.ports.values().any(|port| {
                        port.direction == PortDirection::Source
                            && port.profile == capyio_core::ProfileId::touchpad_frames_v1()
                    })
            })
        })
        .map(|c| c.id)
}

impl<'a> InputRoutes<'a> {
    pub fn new(
        node: &'a Arc<Mutex<DesktopNodeState>>,
        dial: &'a ResolvedControlDial,
        gamepad: &'a Arc<Mutex<ControllerReceiver>>,
        selected: &'a Arc<Mutex<BTreeSet<CapabilityId>>>,
    ) -> Self {
        Self {
            node,
            dial,
            gamepad,
            selected,
            managed_routes: BTreeMap::new(),
            data_workers: BTreeMap::new(),
            pending_routes: BTreeMap::new(),
            tablet_request: None,
            deferred_tablet_start: None,
            next_renewal: Instant::now() + touchpad_lease::RENEW_INTERVAL,
        }
    }

    pub fn tick(&mut self, link: &mut CatalogControlLink) -> Result<(), String> {
        self.tablet_intents(link)?;
        self.resolve_deferred_tablet_start(link)?;
        let finished: Vec<_> = self
            .data_workers
            .iter()
            .filter(|(_, worker)| worker.is_finished())
            .map(|(capability, _)| *capability)
            .collect();
        for capability in finished {
            self.tablet_failed(link, capability, "Windows 触控板投影已结束")?;
            self.data_workers.remove(&capability);
            if let Some((route, port)) = self.managed_routes.remove(&capability) {
                let _ = stop_remote_capability_route(link, self.node, route, port);
            }
        }
        if Instant::now() >= self.next_renewal {
            for capability in self.data_workers.keys().copied().collect::<Vec<_>>() {
                if let Some((route, port)) = self.managed_routes.get(&capability).copied()
                    && let Err(error) = touchpad_lease::renew(link, self.node, route, port)
                {
                    self.data_workers.remove(&capability);
                    self.managed_routes.remove(&capability);
                    match error {
                        touchpad_lease::RenewError::Link(error) => {
                            return Err(error);
                        }
                        touchpad_lease::RenewError::Lease(error) => {
                            stop_remote_capability_route(link, self.node, route, port)?;
                            self.tablet_failed(link, capability, &error)?;
                            touchpad_data::report_lease_failure(self.node, route, port, error);
                        }
                    }
                }
            }
            self.next_renewal = Instant::now() + touchpad_lease::RENEW_INTERVAL;
        }
        // Consent polling runs on the existing control owner, not the UI
        // thread. Reuse the exact proposal; denial never creates a retry.
        let pending: Vec<_> = self
            .pending_routes
            .iter()
            .map(|(capability, value)| (*capability, *value))
            .collect();
        for (capability, (route, deadline)) in pending {
            if Instant::now() >= deadline {
                self.pending_routes.remove(&capability);
                self.tablet_failed(link, capability, "电脑等待触控板授权超时")?;
                let _ = cancel_pending_remote_route(link, self.node, route);
                continue;
            }
            match start_remote_capability_route_with_data(
                link,
                self.node,
                capability,
                Some(self.dial),
                Some((self.gamepad, self.selected)),
            ) {
                Ok(None) => {}
                Ok(Some((route, port, worker))) => {
                    self.pending_routes.remove(&capability);
                    self.managed_routes.insert(capability, (route, port));
                    if let Some(worker) = worker {
                        self.data_workers.insert(capability, worker);
                    }
                }
                Err(error) => {
                    self.tablet_failed(link, capability, &error)?;
                    self.pending_routes.remove(&capability);
                    let _ = cancel_pending_remote_route(link, self.node, route);
                }
            }
        }

        Ok(())
    }

    fn tablet_failed(
        &mut self,
        link: &mut CatalogControlLink,
        capability: CapabilityId,
        detail: &str,
    ) -> Result<(), String> {
        if self
            .tablet_request
            .as_ref()
            .is_some_and(|(_, cap)| *cap == capability)
            && let Some((operation, _)) = self.tablet_request.take()
        {
            link.send_touchpad_use(capyio_protocol::v2::TouchpadUse {
                operation,
                action: capyio_protocol::v2::touchpad_use::Action::Failed as i32,
                detail: detail.chars().take(240).collect(),
            })
            .map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn tablet_intents(&mut self, link: &mut CatalogControlLink) -> Result<(), String> {
        use capyio_protocol::v2::touchpad_use::Action;
        // A downgraded pairing can still stop its own Route.
        if let Some((_, cap)) = &self.tablet_request
            && !controller_permission::personal(self.dial)
        {
            let cap = *cap;
            self.tablet_failed(link, cap, "电脑已撤销个人设备授权")?;
            self.stop(link, cap)?;
        }
        while let Some(mut request) = link.take_touchpad_use() {
            let result = match request.action() {
                Action::Start => self
                    .start_from_tablet(link, &request.operation)
                    .map(|_| Action::Accepted),
                Action::Stop => {
                    if self
                        .deferred_tablet_start
                        .as_ref()
                        .is_some_and(|(op, _)| *op == request.operation)
                    {
                        self.deferred_tablet_start = None;
                        Ok(Action::Stopped)
                    } else if self
                        .tablet_request
                        .as_ref()
                        .is_some_and(|(op, _)| *op == request.operation)
                        && let Some((_, cap)) = self.tablet_request.take()
                    {
                        self.stop(link, cap).map(|_| Action::Stopped)
                    } else {
                        Ok(Action::Stopped)
                    }
                }
                _ => continue,
            };
            request.action = match result {
                Ok(action) => {
                    request.detail.clear();
                    action as i32
                }
                Err(error) => {
                    request.detail = error.chars().take(240).collect();
                    Action::Failed as i32
                }
            };
            link.send_touchpad_use(request).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn find_peer_touchpad(&self, peer: NodeId) -> Result<Option<CapabilityId>, String> {
        let snapshot = self
            .node
            .lock()
            .map_err(|_| "node lock poisoned")?
            .runtime
            .snapshot();
        Ok(find_touchpad_in_snapshot(&snapshot, peer))
    }

    fn send_tablet_failure(
        &self,
        link: &mut CatalogControlLink,
        operation: Vec<u8>,
        detail: &str,
    ) -> Result<(), String> {
        link.send_touchpad_use(capyio_protocol::v2::TouchpadUse {
            operation,
            action: capyio_protocol::v2::touchpad_use::Action::Failed as i32,
            detail: detail.chars().take(240).collect(),
        })
        .map_err(|e| e.to_string())
    }

    fn resolve_deferred_tablet_start(
        &mut self,
        link: &mut CatalogControlLink,
    ) -> Result<(), String> {
        let Some((operation, deadline)) = self.deferred_tablet_start.clone() else {
            return Ok(());
        };
        if !link.encrypted_media() || !controller_permission::personal(self.dial) {
            self.deferred_tablet_start = None;
            return self.send_tablet_failure(link, operation, "电脑尚未将这台平板设为个人设备");
        }
        if let Some(cap) = self.find_peer_touchpad(link.peer_node_id())? {
            self.deferred_tablet_start = None;
            if self.managed_routes.contains_key(&cap) || self.pending_routes.contains_key(&cap) {
                return self.send_tablet_failure(link, operation, "触控板已有使用请求");
            }
            match self.begin(link, cap) {
                Ok(()) => {
                    self.tablet_request = Some((operation, cap));
                }
                Err(error) => {
                    self.send_tablet_failure(link, operation, &error)?;
                }
            }
        } else if Instant::now() >= deadline {
            self.deferred_tablet_start = None;
            self.send_tablet_failure(link, operation, "平板尚未发布可用的触控板")?;
        }
        Ok(())
    }

    fn start_from_tablet(
        &mut self,
        link: &mut CatalogControlLink,
        operation: &[u8],
    ) -> Result<(), String> {
        if !link.encrypted_media() || !controller_permission::personal(self.dial) {
            return Err("电脑尚未将这台平板设为个人设备".into());
        }
        if self
            .tablet_request
            .as_ref()
            .is_some_and(|(op, _)| op == operation)
            || self
                .deferred_tablet_start
                .as_ref()
                .is_some_and(|(op, _)| op == operation)
        {
            return Ok(());
        }
        let Some(cap) = self.find_peer_touchpad(link.peer_node_id())? else {
            // The peer's first-open CatalogSnapshot sharing android.touchpad may still
            // sit ahead of/behind the v2 control packet; wait briefly for catalog sync.
            self.deferred_tablet_start = Some((
                operation.to_vec(),
                Instant::now() + DEFERRED_TABLET_START_TIMEOUT,
            ));
            return Ok(());
        };
        self.deferred_tablet_start = None;
        if self.managed_routes.contains_key(&cap) || self.pending_routes.contains_key(&cap) {
            return Err("触控板已有使用请求".into());
        }
        self.begin(link, cap)?;
        self.tablet_request = Some((operation.to_vec(), cap));
        Ok(())
    }

    pub fn begin(
        &mut self,
        link: &mut CatalogControlLink,
        capability_id: CapabilityId,
    ) -> Result<(), String> {
        if let std::collections::btree_map::Entry::Vacant(pending_entry) =
            self.pending_routes.entry(capability_id)
            && let std::collections::btree_map::Entry::Vacant(entry) =
                self.managed_routes.entry(capability_id)
        {
            start_remote_capability_route_with_data(
                link,
                self.node,
                capability_id,
                Some(self.dial),
                Some((self.gamepad, self.selected)),
            )
            .and_then(|started| {
                if let Some((route, port, worker)) = started {
                    entry.insert((route, port));
                    if let Some(worker) = worker {
                        self.data_workers.insert(capability_id, worker);
                    }
                } else {
                    let route = self
                        .node
                        .lock()
                        .map_err(|_| "Node state lock poisoned")?
                        .runtime
                        .snapshot()
                        .routes
                        .into_iter()
                        .find(|route| {
                            route.session_id == link.session_id()
                                && (route.source.capability_id == capability_id
                                    || route.sink.capability_id == capability_id)
                                && route.state == RouteState::Draft
                                && route.authorization == AuthorizationState::Pending
                        })
                        .ok_or("pending resource request disappeared")?;
                    pending_entry.insert((route.id, Instant::now() + Duration::from_secs(60)));
                }
                Ok(())
            })
        } else {
            Ok(())
        }
    }

    pub(super) fn adopt(
        &mut self,
        link: &mut CatalogControlLink,
        route: &Route,
    ) -> Result<(), String> {
        link.send_route_command(route.id, RouteCommandAction::Start)
            .map_err(|e| e.to_string())?;
        let status = receive_route_status_details_for(link, self.node, route.id)?;
        let offer = status.touchpad_data.ok_or("touchpad endpoint not ready")?;
        let worker = touchpad_data::start(self.node.clone(), self.dial, link, status.route, offer)?;
        self.managed_routes
            .insert(route.source.capability_id, (route.id, route.source));
        self.data_workers.insert(
            route.source.capability_id,
            ResourceDataWorker::Touchpad(worker),
        );
        Ok(())
    }
    pub(super) fn drain(&mut self, route: RouteId) -> Result<(), String> {
        if let Some(cap) = self
            .managed_routes
            .iter()
            .find_map(|(cap, (id, _))| (*id == route).then_some(*cap))
        {
            self.managed_routes.remove(&cap);
            if let Some(ResourceDataWorker::Touchpad(worker)) = self.data_workers.remove(&cap) {
                worker.drain()?;
            }
        }
        Ok(())
    }
    pub fn stop(
        &mut self,
        link: &mut CatalogControlLink,
        capability_id: CapabilityId,
    ) -> Result<(), String> {
        let result = if let Some((route, _)) = self.pending_routes.remove(&capability_id) {
            cancel_pending_remote_route(link, self.node, route)
        } else {
            match self.managed_routes.get(&capability_id).copied() {
                Some((route_id, port)) => {
                    stop_remote_capability_route(link, self.node, route_id, port)
                }
                None => Ok(()),
            }
        };
        // Confirm neutral input even when the peer has already disconnected.
        let neutral = match self.data_workers.remove(&capability_id) {
            Some(ResourceDataWorker::Touchpad(worker)) => worker.drain(),
            _ => Ok(()),
        };
        self.managed_routes.remove(&capability_id);
        self.tablet_failed(link, capability_id, "电脑已停止触控板")?;
        neutral.and(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capyio_core::{
        AdapterDeploymentMode, AdapterHealth, AdapterInstanceDescriptor, AdapterInstanceId,
        AdapterState, CapabilityDescriptor, FormatDescriptor, InteroperabilityMode, NodeDescriptor,
        PermissionRequirement, PortDescriptor, PortId, ProfileId, ProtocolVersion, QosMode,
    };

    #[test]
    fn finds_available_source_touchpad_even_after_late_catalog_sync() {
        let mut rt = NodeRuntime::new(NodeDescriptor::new(
            NodeId::new(),
            "PC",
            capyio_core::Platform::Windows,
            "11",
            "2.0",
            [ProtocolVersion::new(2, 0)],
        ))
        .unwrap();
        let peer_id = NodeId::new();
        let adapter_id = AdapterInstanceId::new();
        let cap_id = CapabilityId::new();
        let port_id = PortId::new();

        // Initially peer has no Touchpad capability in snapshot.
        let mut peer_desc = NodeDescriptor::new(
            peer_id,
            "Tablet",
            capyio_core::Platform::Android,
            "16",
            "2.0",
            [ProtocolVersion::new(2, 0)],
        );
        peer_desc
            .add_adapter(AdapterInstanceDescriptor {
                id: adapter_id,
                adapter_type: "dev.capyio.android".into(),
                display_name: "Android".into(),
                deployment_mode: AdapterDeploymentMode::InProcess,
                version: "1".into(),
                state: AdapterState::Ready,
                health: AdapterHealth::Healthy,
                owned_capabilities: BTreeSet::new(),
                supported_route_modes: BTreeSet::from([RouteBackend::AdapterManaged]),
            })
            .unwrap();
        rt.register_peer(peer_desc.clone(), true).unwrap();
        let session_id = rt.open_session(peer_id).unwrap();
        assert_eq!(find_touchpad_in_snapshot(&rt.snapshot(), peer_id), None);

        // After CatalogSnapshot arrives with android.touchpad, lookup immediately resolves it.
        peer_desc
            .add_capability(CapabilityDescriptor {
                id: cap_id,
                adapter_instance_id: adapter_id,
                display_name: "Touchpad".into(),
                class: CapabilityClass::Touchpad,
                availability: Availability::Available,
                permission_requirement: PermissionRequirement::UserConfirmation,
                metadata: BTreeMap::new(),
                ports: BTreeMap::from([(
                    port_id,
                    PortDescriptor {
                        id: port_id,
                        capability_id: cap_id,
                        display_name: "Touch".into(),
                        direction: PortDirection::Source,
                        profile: ProfileId::touchpad_frames_v1(),
                        schema_id: None,
                        formats: vec![FormatDescriptor::new("touchpad-frame-v1")],
                        qos_modes: BTreeSet::from([QosMode::Interactive]),
                        clock_domain: None,
                        availability: Availability::Available,
                        permission_requirement: PermissionRequirement::UserConfirmation,
                        interoperability_mode: InteroperabilityMode::AdapterManaged,
                    },
                )]),
            })
            .unwrap();
        rt.accept_peer_catalog(session_id, peer_desc).unwrap();
        assert_eq!(
            find_touchpad_in_snapshot(&rt.snapshot(), peer_id),
            Some(cap_id)
        );
    }
}
