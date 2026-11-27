//! DSU projection for one explicitly authorized controller Route.
use crate::android_gamepad::AndroidGamepadListener;
use crate::controller_workflow::{ControllerMode, ControllerWorkflow, sink};
use capyio_core::RouteState;
use capyio_dsu_adapter::{DsuImuWorker, DsuImuWorkerConfig, DsuLoopbackConfig};
use capyio_runtime::NodeRuntime;

#[derive(Default)]
pub(crate) struct ControllerReceiver {
    pub(crate) workflow: ControllerWorkflow,
    pub(super) android_listener: Option<AndroidGamepadListener>,
    dsu_worker: Option<DsuImuWorker>,
}
impl ControllerReceiver {
    pub(crate) fn feedback_motors(&self) -> Option<[u8; 2]> {
        self.android_listener.as_ref()?.feedback_motors()
    }

    pub(crate) fn controller_receiver_endpoint(&self) -> Option<(u16, String)> {
        self.android_listener
            .as_ref()
            .filter(|listener| listener.local_address().port() != 0)
            .map(|listener| (listener.local_address().port(), listener.token().to_owned()))
    }

    #[cfg(test)]
    pub(crate) fn prepare_controller_receiver(
        &mut self,
        port: u16,
    ) -> Result<(u16, String), String> {
        if self.android_listener.is_some() || self.dsu_worker.is_some() {
            return Err("请先停止已有手柄或高级诊断接收器".into());
        }
        self.android_listener = Some(AndroidGamepadListener::start(
            port,
            generate_pairing_token(),
        )?);
        self.controller_receiver_endpoint()
            .ok_or("手柄接收器没有就绪".into())
    }

    pub(crate) fn controller_input_live(&self) -> bool {
        self.android_listener
            .as_ref()
            .is_some_and(|l| l.snapshot().peer_connected)
    }

    pub(crate) fn controller_projection_ready(&self) -> bool {
        self.android_listener.as_ref().is_some_and(|listener| {
            let snapshot = listener.snapshot();
            snapshot.peer_connected
                && (self.workflow.mode() != Some(ControllerMode::Dsu)
                    || snapshot
                        .latest
                        .as_ref()
                        .is_some_and(|frame| frame.motion_available))
        })
    }

    pub(crate) fn controller_projection_live(&self, mode: ControllerMode) -> bool {
        if mode != ControllerMode::Dsu {
            return self
                .android_listener
                .as_ref()
                .is_some_and(|l| l.native_active());
        }
        self.dsu_worker
            .as_ref()
            .is_some_and(|worker| !worker.stats().stopped)
    }
    pub(crate) fn activate_authorized_controller(
        &mut self,
        runtime: &mut NodeRuntime,
        route: capyio_core::RouteId,
        mode: crate::controller_workflow::ControllerMode,
        now_ms: u64,
    ) -> Result<(), String> {
        let descriptor = runtime.route(route).map_err(|e| e.to_string())?;
        let session = runtime
            .session(descriptor.session_id)
            .map_err(|e| e.to_string())?;
        if session.state != capyio_core::SessionState::Ready
            || session.remote_node_id != descriptor.source.node_id
            || descriptor.profile != capyio_core::ProfileId::gamepad_state_v1()
            || descriptor.backend != capyio_core::RouteBackend::AdapterManaged
            || !matches!(descriptor.authorization, capyio_core::AuthorizationState::Authorized { expires_at_ms: Some(expiry) } if expiry > now_ms)
        {
            return Err(
                "controller requires a ready peer and a finite authorized input Route".into(),
            );
        }
        let (capability_id, port_id) = sink(mode);
        if descriptor.sink.node_id != runtime.snapshot().local_node.id
            || descriptor.sink.capability_id != capability_id
            || descriptor.sink.port_id != port_id
        {
            return Err("controller Route does not select this projection".into());
        }
        if self.workflow.route() != Some(route)
            || self.workflow.peer() != Some(descriptor.source.node_id)
        {
            return Err("controller Route does not belong to current operation".into());
        }
        let listener = self
            .android_listener
            .as_ref()
            .ok_or("controller receiver is not prepared")?;

        if descriptor.state != RouteState::Starting {
            return Err("controller Route is not starting".into());
        }

        if mode != ControllerMode::Dsu {
            #[cfg(windows)]
            {
                use capyio_windows_input::vigem::TargetKind;
                let kind = if mode == ControllerMode::Xbox360 {
                    TargetKind::Xbox360
                } else {
                    TargetKind::DualShock4
                };
                listener.attach_native(kind)?;
                return runtime.activate_route(route).map_err(|e| e.to_string());
            }
            #[cfg(not(windows))]
            return Err("ViGEmBus requires Windows".into());
        }
        let (motion, _) = listener.anchors()?;
        let permutation = capyio_dsu_adapter::AxisPermutation::new(
            capyio_dsu_adapter::SignedSourceAxis::positive(capyio_dsu_adapter::SourceAxis::X),
            capyio_dsu_adapter::SignedSourceAxis::positive(capyio_dsu_adapter::SourceAxis::Z),
            capyio_dsu_adapter::SignedSourceAxis::negative(capyio_dsu_adapter::SourceAxis::Y),
        )
        .map_err(|error| error.to_string())?;
        let mut config = DsuImuWorkerConfig::new(DsuLoopbackConfig::local_lab(26760, 0x4341_5059));
        config.motion_mapping = capyio_dsu_adapter::DsuMotionMapping::new(permutation, permutation);
        let mut worker = DsuImuWorker::start(config, &motion).map_err(|e| e.to_string())?;
        if let Err(error) = listener.set_projection(Some(worker.sender()), None) {
            let _ = worker.stop();
            return Err(error);
        }
        self.dsu_worker = Some(worker);
        runtime.activate_route(route).map_err(|e| e.to_string())
    }
    pub(crate) fn stop_authorized_controller(
        &mut self,
        runtime: &mut NodeRuntime,
    ) -> Result<(), String> {
        let receiver = self
            .android_listener
            .take()
            .map(|mut l| l.stop())
            .transpose();
        let worker = self.dsu_worker.take().map(|mut w| w.stop()).transpose();
        if let Some(route) = self.workflow.route() {
            use capyio_core::RouteState;
            if let Ok(descriptor) = runtime.route(route)
                && matches!(
                    descriptor.state,
                    RouteState::Prepared
                        | RouteState::Starting
                        | RouteState::Active
                        | RouteState::Offline
                )
            {
                let _ = runtime.begin_route_stop(route);
                let _ = runtime.stop_route(route);
            }
        }
        receiver?;
        worker.map(|_| ()).map_err(|e| e.to_string())
    }
}
#[cfg(test)]
fn generate_pairing_token() -> String {
    capyio_core::StreamId::new()
        .to_string()
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(12)
        .collect()
}
