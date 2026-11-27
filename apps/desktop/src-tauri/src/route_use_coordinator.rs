//! Connection-owned Route lifecycle dispatch. Adapter coordinators retain their
//! readiness and data-plane contracts; Runtime remains the authorization authority.
use super::*;
use capyio_protocol::ValidatedRouteStatus;

type Receivers = Arc<Mutex<android_receivers::AndroidReceiverActions>>;

pub(super) struct RouteUseCoordinator<'a> {
    node: &'a Arc<Mutex<DesktopNodeState>>,
    dial: &'a ResolvedControlDial,
    receivers: &'a Receivers,
    selected: &'a Arc<Mutex<BTreeSet<CapabilityId>>>,
    gamepad: &'a Arc<Mutex<ControllerReceiver>>,
    controller: controller_control::Coordinator,
    feedback: Option<(RouteId, CapabilityId)>,
    motion: Option<(RouteId, CapabilityId)>,
    input: input_routes::InputRoutes<'a>,
    audio: native_audio_route::Coordinator,
    camera: camera_route::Coordinator,
    #[cfg(windows)]
    display: display_routes::Coordinator,
    #[cfg(windows)]
    edge: edge_routes::Coordinator,
}

impl<'a> RouteUseCoordinator<'a> {
    pub fn new(
        node: &'a Arc<Mutex<DesktopNodeState>>,
        dial: &'a ResolvedControlDial,
        receivers: &'a Receivers,
        selected: &'a Arc<Mutex<BTreeSet<CapabilityId>>>,
        gamepad: &'a Arc<Mutex<ControllerReceiver>>,
    ) -> Self {
        Self {
            node,
            dial,
            receivers,
            selected,
            gamepad,
            controller: Default::default(),
            feedback: None,
            motion: None,
            input: input_routes::InputRoutes::new(node, dial, gamepad, selected),
            audio: Default::default(),
            camera: Default::default(),
            #[cfg(windows)]
            display: Default::default(),
            #[cfg(windows)]
            edge: Default::default(),
        }
    }

    #[cfg(windows)]
    pub(super) fn sync_clipboard(&self, reply: mpsc::Sender<Result<(), String>>) {
        self.edge.sync_clipboard(reply)
    }
    pub(super) fn clipboard_return_ready(&self) -> bool {
        #[cfg(windows)]
        {
            self.edge.clipboard_return_ready()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
    pub fn tick_input(&mut self, link: &mut CatalogControlLink) -> Result<(), String> {
        self.input.tick(link)
    }

    fn tick_controller(&mut self, link: &mut CatalogControlLink) {
        if let Err(error) = self
            .controller
            .tick(link, self.node, self.gamepad, self.dial)
        {
            let _ = self.controller.stop(link, self.node, self.gamepad);
            if let Ok(mut lab) = self.gamepad.lock() {
                lab.workflow.fail(error);
            }
        }
    }

    pub fn begin_audio_hub(
        &mut self,
        link: &mut CatalogControlLink,
        cap: CapabilityId,
        source: audio_hub::Source,
    ) -> Result<(), String> {
        self.audio
            .begin_with(link, self.node, self.selected, cap, Some(source))
    }
    pub fn begin_controller(
        &mut self,
        link: &mut CatalogControlLink,
        mode: controller_workflow::ControllerMode,
    ) -> Result<(), String> {
        let result = self.controller.begin(link, self.node, self.gamepad, mode);
        if let Err(error) = &result {
            let _ = self.controller.stop(link, self.node, self.gamepad);
            if let Ok(mut lab) = self.gamepad.lock() {
                lab.workflow.fail(error.clone());
            }
        }
        result
    }

    pub fn stop_controller(&mut self, link: &mut CatalogControlLink) -> Result<(), String> {
        self.controller.stop(link, self.node, self.gamepad)
    }

    pub fn observations(&self) -> Vec<route_readiness::RouteMediaSnapshot> {
        self.audio
            .observations()
            .chain(self.camera.observation())
            .take(32)
            .collect()
    }

    pub fn tick(&mut self, link: &mut CatalogControlLink) {
        #[cfg(windows)]
        self.display.tick(link, self.node, self.dial);
        #[cfg(windows)]
        self.edge.tick(link, self.node, self.dial, self.selected);
        self.audio.tick(link, self.node, self.dial);
        self.camera.tick(link, self.node, self.receivers, self.dial);
        self.tick_controller(link);
        let (rumble, motion) = self
            .gamepad
            .lock()
            .ok()
            .filter(|lab| lab.workflow.peer() == Some(link.peer_node_id()))
            .map_or((None, None), |lab| {
                let route = lab.workflow.route().filter(|_| lab.controller_input_live());
                (
                    route.filter(|_| lab.feedback_motors().is_some()),
                    route.filter(|_| {
                        matches!(
                            lab.workflow.mode(),
                            Some(
                                controller_workflow::ControllerMode::Ds4
                                    | controller_workflow::ControllerMode::Dsu
                            )
                        )
                    }),
                )
            });
        for (active, slot, profile, direction) in [
            (
                rumble,
                &mut self.feedback,
                capyio_core::ProfileId::haptics_feedback_v1(),
                PortDirection::Sink,
            ),
            (
                motion,
                &mut self.motion,
                capyio_core::ProfileId::imu_samples_v1(),
                PortDirection::Source,
            ),
        ] {
            if let Some((previous, cap)) = *slot
                && Some(previous) != active
            {
                let _ = self.input.stop(link, cap);
                *slot = None;
            }
            if let Some(route) = active
                && slot.is_none()
            {
                let cap = self.node.lock().ok().and_then(|node| {
                    node.runtime
                        .snapshot()
                        .peers
                        .iter()
                        .find(|p| p.id == link.peer_node_id())
                        .and_then(|p| {
                            p.capabilities.values().find(|cap| {
                                cap.ports.values().any(|port| {
                                    port.direction == direction && port.profile == profile
                                })
                            })
                        })
                        .map(|cap| cap.id)
                });
                if let Some(cap) = cap
                    && self.input.begin(link, cap).is_ok()
                {
                    *slot = Some((route, cap));
                }
            }
        }
    }

    pub fn begin_capability(
        &mut self,
        link: &mut CatalogControlLink,
        cap: CapabilityId,
    ) -> Result<(), String> {
        if self.audio.handles(self.node, link.peer_node_id(), cap) {
            self.audio.begin(link, self.node, self.selected, cap)
        } else if self.camera.handles(self.node, link.peer_node_id(), cap) {
            self.camera.begin(link, self.node, self.dial, cap)
        } else {
            self.input.begin(link, cap)
        }
    }

    pub fn stop_capability(
        &mut self,
        link: &mut CatalogControlLink,
        cap: CapabilityId,
    ) -> Result<(), String> {
        if self.audio.stop_capability(link, self.node, cap)?
            || self
                .camera
                .stop_capability(link, self.node, self.receivers, cap)?
        {
            return Ok(());
        }
        self.input.stop(link, cap)
    }

    pub fn resolve(&mut self, route: RouteId, allow: bool, remember: bool) -> Result<(), String> {
        if self.camera.owns(route) {
            self.camera
                .resolve(self.node, self.dial, route, allow, remember)
        } else if self.audio.owns(route) {
            self.audio
                .resolve(self.node, self.dial, route, allow, remember)
        } else {
            self.controller
                .resolve(self.node, self.gamepad, self.dial, route, allow, remember)
        }
    }

    pub fn receive_status(
        &mut self,
        link: &mut CatalogControlLink,
        status: &ValidatedRouteStatus,
    ) -> Result<bool, String> {
        if display_workflow::retired_route(&status.route) {
            return Ok(true);
        }
        if self
            .camera
            .receive(link, self.node, self.receivers, self.dial, status)?
        {
            return Ok(true);
        }
        if self.audio.receive(link, self.node, self.dial, status)? {
            return Ok(true);
        }
        self.controller
            .receive(link, self.node, self.gamepad, self.dial, status)
    }

    pub(super) fn adopt(
        &mut self,
        link: &mut CatalogControlLink,
        route: &Route,
        initiated: bool,
    ) -> Result<(), String> {
        #[cfg(windows)]
        if self
            .edge
            .adopt(route, route.sink.node_id == link.peer_node_id())?
        {
            return Ok(());
        }
        #[cfg(windows)]
        if route.profile == capyio_core::ProfileId::display_frames_v1() {
            return self.display.adopt(route);
        }
        if route.profile == capyio_core::ProfileId::audio_frames_v1() {
            self.audio.adopt(route, link.peer_node_id(), initiated)
        } else if route.profile == capyio_core::ProfileId::video_frames_v1() {
            self.camera.adopt(route.id, initiated)
        } else if route.profile == capyio_core::ProfileId::touchpad_frames_v1() {
            self.input.adopt(link, route)
        } else {
            Err("workstation adapter unavailable".into())
        }
    }
    pub(super) fn drain(
        &mut self,
        link: &mut CatalogControlLink,
        id: RouteId,
    ) -> Result<(), String> {
        link.fence_route_media(id);
        #[cfg(windows)]
        self.display.drain(id, self.node)?;
        #[cfg(windows)]
        self.edge.drain(link, id)?;
        self.input.drain(id)?;
        if self.audio.owns(id) {
            self.audio.stop_id(link, self.node, id, false)?;
        }
        if self.camera.owns(id) {
            self.camera.stop(link, self.node, self.receivers, false)?;
        }
        if self.controller.owns(id) {
            self.controller.local_stop(self.node, self.gamepad)?;
        }
        Ok(())
    }
    pub fn remote_stop(&mut self, link: &mut CatalogControlLink, route: RouteId) {
        #[cfg(windows)]
        let _ = self.edge.drain(link, route);
        #[cfg(windows)]
        if self.display.owns(route) {
            link.fence_route_media(route);
            let _ = self.display.drain(route, self.node);
        }
        if self.camera.owns(route) {
            let _ = self.camera.stop(link, self.node, self.receivers, false);
        }
        if self.audio.owns(route) {
            let _ = self.audio.stop_id(link, self.node, route, false);
        }
        if self.controller.owns(route) {
            let _ = self.controller.local_stop(self.node, self.gamepad);
        }
    }

    pub fn shutdown(&mut self, link: &mut CatalogControlLink, outcome: &Result<(), String>) {
        #[cfg(windows)]
        self.display.shutdown(link, self.node);
        #[cfg(windows)]
        self.edge.shutdown(link);
        self.audio.shutdown(link, self.node);
        let _ = self.camera.stop(link, self.node, self.receivers, true);
        let interrupted = self.gamepad.lock().is_ok_and(|lab| {
            lab.workflow.peer() == Some(link.peer_node_id()) && lab.workflow.route().is_some()
        });
        controller_control::remove_session(link.session_id());
        let _ = self.controller.local_stop(self.node, self.gamepad);
        if interrupted
            && let Err(error) = outcome
            && let Ok(mut lab) = self.gamepad.lock()
        {
            lab.workflow.fail(format!("控制连接中断：{error}"));
        }
    }
}
