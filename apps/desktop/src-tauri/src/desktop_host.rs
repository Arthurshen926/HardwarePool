//! Process-owned Runtime and platform workers, independent of the Tauri builder.
//! Windows creates this only in --node-host; the UI uses the versioned local API.
use super::*;

mod connections;
pub(super) mod display;
pub(super) use connections::install_local_catalogs;
mod enrollment;
mod mesh;
pub(super) mod workstation;
pub(crate) use mesh::mesh_endpoint;
mod input;
pub(super) use enrollment::EnrollmentRequest;

pub(super) struct DesktopHost {
    enrollment: Arc<Mutex<capyio_enrollment::EnrollmentManager>>,
    node: Arc<Mutex<DesktopNodeState>>,
    control_plane: Arc<Mutex<DesktopControlPlaneState>>,
    control_links: Arc<Mutex<BTreeMap<capyio_core::NodeId, ControlLinkController>>>,
    pub(crate) mesh: mesh::MeshSupervisor,
    _daemon_owner: std::fs::File,
    pub(super) workstation: workstation::WorkstationStore,
    local_shared_capabilities: Arc<Mutex<BTreeSet<CapabilityId>>>,
    controller_receiver: Arc<Mutex<ControllerReceiver>>,
    android_receivers: Arc<Mutex<android_receivers::AndroidReceiverActions>>,
}

impl DesktopHost {
    #[cfg(windows)]
    pub fn camera_preview(
        &self,
        route: Option<RouteId>,
    ) -> Result<camera_route::preview::Preview, String> {
        let current = || {
            let binding = self
                .android_receivers
                .lock()
                .map_err(|_| "camera receiver lock poisoned")?
                .camera_binding(route);
            let state = self.node.lock().map_err(|_| "node state lock poisoned")?;
            let now = unix_now_ms()?;
            Ok::<_, String>(binding.filter(|(id, _, epoch)| {
                state.runtime.route(*id).is_ok_and(|route| {
                    route.state == RouteState::Active
                        && route.epoch == *epoch
                        && matches!(route.authorization, AuthorizationState::Authorized {expires_at_ms: Some(t)} if t > now)
                        && state.runtime.route_port_lease_claim(*id, route.sink).is_some_and(|claim|claim.expires_at_ms > now)
                })
            }))
        };
        let before = current()?;
        let frame = camera_route::preview::snapshot(before.map(|(_, s, e)| (s, e)));
        if current()? != before {
            return Ok(Default::default());
        }
        frame
    }

    pub fn audio_check(
        &self,
        route_id: RouteId,
        request_id: String,
        cancel: bool,
    ) -> Result<(), String> {
        audio_self_check::request(
            &self.node,
            route_id,
            capyio_protocol::v1::AudioCheck {
                request_id,
                action: if cancel { 2 } else { 1 },
                ..Default::default()
            },
        )
    }
    pub fn media_observations(&self) -> Result<Vec<route_readiness::RouteMediaSnapshot>, String> {
        let links = self
            .control_links
            .lock()
            .map_err(|_| "control links lock poisoned")?;
        let commands: Vec<_> = links
            .values()
            .filter(|link| link.is_active())
            .map(|link| link.commands.clone())
            .collect();
        drop(links);
        if commands.len() > 16 {
            return Err("媒体诊断暂不可用：活动连接超过 16 个".into());
        }
        let mut observations = Vec::new();
        for command in commands {
            let (reply, receive) = mpsc::channel();
            command
                .try_send(ControlLinkCommand::ObserveMedia { reply })
                .map_err(|_| "媒体诊断暂不可用：控制连接正忙")?;
            observations.extend(
                receive
                    .recv_timeout(Duration::from_secs(1))
                    .map_err(|_| "媒体诊断暂不可用：采样超时")?,
            );
        }
        Ok(observations)
    }

    pub fn set_local_capability_shared(
        &self,
        capability_id: CapabilityId,
        is_selected: bool,
    ) -> Result<UiSnapshot, String> {
        let node = self.node.lock().map_err(|_| "Node state lock poisoned")?;
        let mut selected = self
            .local_shared_capabilities
            .lock()
            .map_err(|_| "local Capability selection lock poisoned")?;
        update_local_capability_selection(
            &node.runtime,
            &mut selected,
            capability_id,
            is_selected,
        )?;
        drop(selected);
        drop(node);
        if let Ok(links) = self.control_links.lock() {
            for controller in links.values().filter(|controller| controller.is_active()) {
                controller.publish_latest();
            }
        }
        self.snapshot()
    }

    pub fn set_remote_capability_use(
        &self,
        peer_id: NodeId,
        capability_id: CapabilityId,
        active: bool,
    ) -> Result<UiSnapshot, String> {
        {
            let node = self.node.lock().map_err(|_| "Node state lock poisoned")?;
            let snapshot = node.runtime.snapshot();
            let peer = snapshot
                .peers
                .iter()
                .find(|peer| peer.id == peer_id && peer.capabilities.contains_key(&capability_id))
                .ok_or("remote Capability is absent from the authenticated catalog")?;
            let capability = &peer.capabilities[&capability_id];
            if active && remote_resource_contract::kind(capability).is_none() {
                return Err(
                    "此资源尚未接入自动使用流程，请通过对应的实验功能入口配置；未启动硬件。".into(),
                );
            }
        }
        if active && self.start_personal_capability(peer_id, capability_id)? {
            return self.snapshot();
        }
        let links = self
            .control_links
            .lock()
            .map_err(|_| "control-link owner lock poisoned".to_owned())?;
        let controller = links
            .get(&peer_id)
            .filter(|controller| controller.is_active())
            .ok_or_else(|| {
                "remote Node has no active authenticated control connection".to_owned()
            })?;
        controller.set_remote_capability_use(capability_id, active)?;
        drop(links);
        self.snapshot()
    }

    pub fn get_quick_actions(&self) -> Result<Vec<UiQuickAction>, String> {
        let mut actions = self
            .android_receivers
            .lock()
            .map_err(|_| "Android receiver state lock poisoned")?
            .actions();
        for action in &mut actions {
            if camera_route::is_camera_action(action.id) {
                action
                    .available_operations
                    .retain(|operation| *operation == "stop");
                action.problem_code = Some(camera_route::AuthorizedRouteRequired.into());
                action.problem = Some("请从已配对节点的相机资源页启动共享。".into());
                if action.available_operations.is_empty() {
                    action.status = "blocked";
                }
            }
        }
        Ok(actions)
    }

    pub fn invoke_quick_action(
        &self,
        request: InvokeQuickActionRequest,
    ) -> Result<UiQuickAction, String> {
        camera_route::admit_quick_action(&request.action_id, request.operation)?;
        if android_receivers::AndroidReceiverActions::owns(&request.action_id) {
            return self
                .android_receivers
                .lock()
                .map_err(|_| "Android receiver state lock poisoned".to_owned())?
                .invoke(&request.action_id, request.operation);
        }
        Err("CAPY.QUICK_ACTION.UNAVAILABLE".into())
    }

    pub fn snapshot(&self) -> Result<UiSnapshot, String> {
        let node = self.node.lock().map_err(|_| "Node state lock poisoned")?;
        let selected = self
            .local_shared_capabilities
            .lock()
            .map_err(|_| "local Capability selection lock poisoned")?;
        let control_plane = self
            .control_plane
            .lock()
            .map_err(|_| "control-plane state lock poisoned")?;
        Ok(to_ui_snapshot(&node, &selected, &control_plane))
    }

    pub fn disconnect_peer(&self, peer: NodeId) -> Result<(), String> {
        self.mesh.disconnect(peer)
    }

    pub fn start() -> Result<Arc<Self>, String> {
        let store = WindowsPairingStore::open_v2_for_user().map_err(|e| e.to_string())?;
        let owner = store.claim_daemon().map_err(|e| e.to_string())?;
        let id = store.identity().map_err(|e| e.to_string())?.node_id();
        let mut initial = DesktopNodeState::with_local_identity(id)?;
        #[cfg(windows)]
        display::receiver_catalog(&mut initial.runtime)?;
        let node = Arc::new(Mutex::new(initial));
        let mut plane = DesktopControlPlaneState::new(id)?;
        plane.pairing_store = Some(store.clone());
        let _ = plane.refresh_pairing_directory();
        let control_plane = Arc::new(Mutex::new(plane));
        let enrollment = Arc::new(Mutex::new(capyio_enrollment::EnrollmentManager::default()));
        fileless_pairing::start_store_worker(
            Arc::downgrade(&enrollment),
            control_plane.clone(),
            id,
        );
        let context = Arc::new(MeshHostContext {
            node: node.clone(),
            control_plane: control_plane.clone(),
            links: Default::default(),
            selected: Default::default(),
            controller_receiver: Default::default(),
            android_receivers: Arc::new(Mutex::new(
                android_receivers::AndroidReceiverActions::new(),
            )),
        });
        let workstation = workstation::WorkstationStore::open(store.clone(), &node)?;
        let mesh =
            mesh::MeshSupervisor::start(context.clone(), store, Arc::downgrade(&enrollment))?;
        let host = Arc::new(Self {
            mesh,
            _daemon_owner: owner,
            workstation,
            enrollment,
            node,
            control_plane,
            control_links: context.links.clone(),
            local_shared_capabilities: context.selected.clone(),
            controller_receiver: context.controller_receiver.clone(),
            android_receivers: context.android_receivers.clone(),
        });
        #[cfg(windows)]
        {
            host.node
                .lock()
                .map_err(|_| "node lock poisoned")?
                .display_host = Arc::downgrade(&host);
        }
        Ok(host)
    }
}

impl Drop for DesktopHost {
    fn drop(&mut self) {
        self.mesh.shutdown();
        if let Ok(links) = self
            .control_links
            .lock()
            .map(|mut links| std::mem::take(&mut *links))
        {
            for controller in links.into_values() {
                let _ = controller.stop_and_join();
            }
        }
        if let Ok(mut receivers) = self.android_receivers.lock() {
            receivers.shutdown();
        }
    }
}
