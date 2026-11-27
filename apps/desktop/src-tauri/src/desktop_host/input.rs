//! Existing controller and IMU commands executed by the process host.
use super::*;

impl DesktopHost {
    #[cfg(windows)]
    pub(crate) fn sync_clipboard(&self, peer: NodeId) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.control_links
            .lock()
            .map_err(|_| "connection lock poisoned")?
            .get(&peer)
            .filter(|l| l.is_active())
            .ok_or("设备未连接")?
            .commands
            .try_send(ControlLinkCommand::SyncClipboard(tx))
            .map_err(|_| "连接忙")?;
        rx.recv_timeout(Duration::from_secs(30))
            .map_err(|_| "同步请求超时")?
    }
    pub fn get_controller_use(
        &self,
    ) -> Result<Option<controller_workflow::UiControllerUse>, String> {
        let receiver = self
            .controller_receiver
            .lock()
            .map_err(|_| "gamepad lock poisoned")?;
        let Some(mut view) = receiver.workflow.snapshot() else {
            return Ok(None);
        };
        if let Some(input) = &receiver.android_listener {
            let snapshot = input.snapshot();
            if let Some(frame) = snapshot.latest.filter(|_| snapshot.peer_connected) {
                let controls = frame.controls.controls;
                view.telemetry = Some(serde_json::json!({
                    "sequence": frame.remote_sequence, "ageMs": snapshot.packet_age_millis,
                    "buttons": controls.buttons.bits(), "left": [controls.left_stick.x, controls.left_stick.y],
                    "right": [controls.right_stick.x, controls.right_stick.y],
                    "triggers": [controls.left_trigger, controls.right_trigger],
                    "gyro": frame.motion_available.then_some(frame.motion.payload.angular_velocity),
                    "accel": frame.motion_available.then_some(frame.motion.payload.acceleration),
                    "motors": receiver.feedback_motors()
                }));
            }
        }
        Ok(Some(view))
    }

    pub fn start_audio_hub(
        &self,
        peer: NodeId,
        capability: CapabilityId,
        source: audio_hub::Source,
    ) -> Result<(), String> {
        let (reply, rx) = mpsc::channel();
        self.control_links
            .lock()
            .map_err(|_| "connection lock poisoned")?
            .get(&peer)
            .filter(|link| link.is_active())
            .ok_or("节点未连接")?
            .commands
            .try_send(ControlLinkCommand::StartAudioHub {
                capability,
                source,
                reply,
            })
            .map_err(|_| "连接忙")?;
        rx.recv_timeout(Duration::from_secs(10))
            .map_err(|_| "音频启动请求超时")?
    }
    pub fn stop_audio_hub(&self, id: RouteId) -> Result<(), String> {
        let route = self
            .node
            .lock()
            .map_err(|_| "node lock poisoned")?
            .runtime
            .route(id)
            .map_err(|e| e.to_string())?
            .clone();
        if route.profile != capyio_core::ProfileId::audio_frames_v1() {
            return Err("not an audio route".into());
        }
        self.stop_bound_route(&route)
    }
    pub fn start_controller_use(
        &self,
        peer_node_id: String,
        mode: controller_workflow::ControllerMode,
    ) -> Result<(), String> {
        let peer = NodeId::from_str(&peer_node_id).map_err(|e| e.to_string())?;
        let (reply, receive) = mpsc::channel();
        {
            let links = self
                .control_links
                .lock()
                .map_err(|_| "control links lock poisoned")?;
            let link = links
                .get(&peer)
                .filter(|link| link.active.load(Ordering::Acquire))
                .ok_or("请先连接已信任节点")?;
            link.commands
                .try_send(ControlLinkCommand::StartController { mode, reply })
                .map_err(|_| "控制连接正忙，请稍后重试")?;
        }
        receive
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| "手柄启动请求超时")?
    }

    pub fn stop_controller_use(&self) -> Result<(), String> {
        let peer = self
            .controller_receiver
            .lock()
            .map_err(|_| "gamepad lock poisoned")?
            .workflow
            .peer();
        let Some(peer) = peer else { return Ok(()) };
        let (reply, receive) = mpsc::channel();
        {
            let links = self
                .control_links
                .lock()
                .map_err(|_| "control links lock poisoned")?;
            let link = links
                .get(&peer)
                .filter(|link| link.active.load(Ordering::Acquire))
                .ok_or("节点已断开，后台会清理手柄")?;
            link.commands
                .try_send(ControlLinkCommand::StopController { reply })
                .map_err(|_| "控制连接正忙，请稍后重试")?;
        }
        receive
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| "手柄停止请求超时")?
    }
}
