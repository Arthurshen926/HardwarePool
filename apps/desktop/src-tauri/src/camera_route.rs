//! One real CAVC receiver/projection owner; protocol readiness is not a frame.
use super::route_readiness::{FrameProgress, MediaRequirement, RouteMediaSnapshot, RouteReadiness};
use super::*;

use capyio_core::*;
use capyio_protocol::{CameraDataOffer, ValidatedRouteStatus};
use std::net::Ipv4Addr;
type Receivers = Arc<Mutex<android_receivers::AndroidReceiverActions>>;
pub(super) fn sink() -> (CapabilityId, PortId) {
    (
        "d41251b3-63ed-4e83-807e-4c4ab9b20e21".parse().unwrap(),
        "d41251b3-63ed-4e83-807e-4c4ab9b20e31".parse().unwrap(),
    )
}
fn format() -> FormatDescriptor {
    FormatDescriptor::new("cavc-avc-access-unit-v1")
}
fn negotiated_format(route: &Route) -> FormatDescriptor {
    let multi_codec = FormatDescriptor::new("cavc-access-unit-v2");
    if route.compatible_formats.contains(&multi_codec) {
        multi_codec
    } else {
        format()
    }
}

pub(super) fn install_catalog(runtime: &mut capyio_runtime::NodeRuntime) -> Result<(), String> {
    let adapter: AdapterInstanceId = "d41251b3-63ed-4e83-807e-4c4ab9b20e01".parse().unwrap();
    if runtime
        .snapshot()
        .local_node
        .adapter_instances
        .contains_key(&adapter)
    {
        return Ok(());
    }
    let (id, port) = sink();
    runtime
        .register_adapter_catalog(
            runtime.snapshot().local_node.id,
            AdapterInstanceDescriptor {
                id: adapter,
                adapter_type: "dev.capyio.windows.cavc-camera".into(),
                display_name: "Windows system camera projection".into(),
                deployment_mode: AdapterDeploymentMode::ExternalService,
                version: env!("CARGO_PKG_VERSION").into(),
                state: AdapterState::Ready,
                health: AdapterHealth::Unknown,
                owned_capabilities: BTreeSet::new(),
                supported_route_modes: BTreeSet::from([RouteBackend::AdapterManaged]),
            },
            vec![CapabilityDescriptor {
                id,
                adapter_instance_id: adapter,
                display_name: "Windows 系统摄像头接收".into(),
                class: CapabilityClass::Camera,
                availability: Availability::Available,
                permission_requirement: PermissionRequirement::UserConfirmation,
                metadata: BTreeMap::from([("transport".into(), "cdp1-cavc".into())]),
                ports: BTreeMap::from([(
                    port,
                    PortDescriptor {
                        id: port,
                        capability_id: id,
                        display_name: "系统摄像头".into(),
                        direction: PortDirection::Sink,
                        profile: ProfileId::video_frames_v1(),
                        schema_id: None,
                        formats: vec![FormatDescriptor::new("cavc-access-unit-v2"), format()],
                        qos_modes: BTreeSet::from([QosMode::Interactive]),
                        clock_domain: None,
                        availability: Availability::Available,
                        permission_requirement: PermissionRequirement::UserConfirmation,
                        interoperability_mode: InteroperabilityMode::AdapterManaged,
                    },
                )]),
            }],
        )
        .map_err(|e| e.to_string())
}
#[derive(Debug, PartialEq)]
pub(super) struct AuthorizedRouteRequired;
impl From<AuthorizedRouteRequired> for String {
    fn from(_: AuthorizedRouteRequired) -> Self {
        "CAPY.CAMERA.AUTHORIZED_ROUTE_REQUIRED".into()
    }
}
pub(super) fn is_camera_action(id: &str) -> bool {
    matches!(
        id,
        android_receivers::CAMERA_RECEIVER_ACTION_ID | android_receivers::SYSTEM_CAMERA_ACTION_ID
    )
}
pub(super) fn admit_quick_action(
    id: &str,
    operation: quick_actions::QuickActionOperation,
) -> Result<(), AuthorizedRouteRequired> {
    if is_camera_action(id) && !matches!(operation, quick_actions::QuickActionOperation::Stop) {
        return Err(AuthorizedRouteRequired);
    }
    Ok(())
}
pub(super) fn is_workstation_sink(port: PortRef) -> bool {
    (port.capability_id, port.port_id) == sink()
}
fn secure_endpoints(link: &CatalogControlLink) -> Result<(Ipv4Addr, Ipv4Addr), String> {
    if !link.encrypted_media() {
        return Err("camera requires a committed v2 control Session".into());
    }
    let (local, peer) = link.socket_addresses().map_err(|e| e.to_string())?;
    match (local.ip(), peer.ip()) {
        (std::net::IpAddr::V4(a), std::net::IpAddr::V4(b)) => Ok((a, b)),
        _ => Err("camera requires an IPv4 carrier".into()),
    }
}
#[derive(Default)]
pub(super) struct Coordinator {
    control: Option<controls::Owner>,
    route: Option<RouteId>,
    initiated: bool,
    started: bool,
    worker: Option<JoinHandle<Result<(), String>>>,
    observation: Option<RouteMediaSnapshot>,
    deadline: Option<Instant>,
    renew: Option<Instant>,
}
static INBOX: super::route_status_inbox::RouteStatusInbox =
    super::route_status_inbox::RouteStatusInbox::new();
pub(super) fn defer(status: &ValidatedRouteStatus) -> bool {
    (status.route.sink.capability_id, status.route.sink.port_id) == sink() && INBOX.defer(status)
}
impl Coordinator {
    pub(super) fn adopt(&mut self, id: RouteId, initiated: bool) -> Result<(), String> {
        if self.route.is_some_and(|r| r != id) {
            return Err("camera projection busy".into());
        }
        if self.route.is_none() {
            self.route = Some(id);
            self.initiated = initiated;
            self.deadline = Some(Instant::now() + Duration::from_secs(60));
        }
        Ok(())
    }
    pub fn observation(&self) -> Option<RouteMediaSnapshot> {
        self.observation
    }

    pub fn owns(&self, id: RouteId) -> bool {
        self.route == Some(id)
    }
    pub fn handles(
        &self,
        node: &Arc<Mutex<DesktopNodeState>>,
        peer: NodeId,
        cap: CapabilityId,
    ) -> bool {
        node.lock().ok().is_some_and(|state| {
            state
                .runtime
                .snapshot()
                .peers
                .iter()
                .filter(|p| p.id == peer)
                .filter_map(|p| p.capabilities.get(&cap))
                .any(|c| {
                    remote_resource_contract::kind(c)
                        == Some(remote_resource_contract::Kind::Camera)
                })
        })
    }
    pub fn begin(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        _dial: &ResolvedControlDial,
        cap: CapabilityId,
    ) -> Result<(), String> {
        secure_endpoints(link)?;
        if self.route.is_some() {
            return Err("请先停止当前相机 Route".into());
        }
        let mut node = node.lock().map_err(|_| "Node lock poisoned")?;
        install_catalog(&mut node.runtime)?;
        let snapshot = node.runtime.snapshot();
        let capability = snapshot
            .peers
            .iter()
            .find(|p| p.id == link.peer_node_id())
            .and_then(|p| p.capabilities.get(&cap))
            .ok_or("相机资源已离线")?;
        let sources: Vec<_> = capability
            .ports
            .values()
            .filter(|p| {
                p.direction == PortDirection::Source
                    && p.profile == ProfileId::video_frames_v1()
                    && p.interoperability_mode == InteroperabilityMode::AdapterManaged
                    && p.formats.contains(&format())
            })
            .collect();
        if sources.len() != 1 {
            return Err("需要唯一 CAVC 相机 Source".into());
        }
        let (capability_id, port_id) = sink();
        let id = node
            .runtime
            .create_route(
                link.session_id(),
                PortRef {
                    node_id: link.peer_node_id(),
                    capability_id: cap,
                    port_id: sources[0].id,
                },
                PortRef {
                    node_id: snapshot.local_node.id,
                    capability_id,
                    port_id,
                },
                RouteBackend::AdapterManaged,
            )
            .map_err(|e| e.to_string())?;
        self.route = Some(id);
        self.initiated = true;
        self.deadline = Some(Instant::now() + Duration::from_secs(60));
        link.send_manual_route_proposal(node.runtime.route(id).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())
    }
    pub fn receive(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        receivers: &Receivers,
        dial: &ResolvedControlDial,
        status: &ValidatedRouteStatus,
    ) -> Result<bool, String> {
        if (status.route.sink.capability_id, status.route.sink.port_id) != sink() {
            return Ok(false);
        }
        if secure_endpoints(link).is_err() {
            // A peer with an older catalog may still propose CAVC on a healthy session.
            return Ok(true);
        }
        let mut state = node.lock().map_err(|_| "Node lock poisoned")?;
        if status.route.source.node_id != link.peer_node_id()
            || status.route.sink.node_id != state.runtime.snapshot().local_node.id
        {
            return Err("相机节点绑定不匹配".into());
        }
        let incoming = !self.owns(status.route.id);
        if incoming
            && (state.runtime.route(status.route.id).is_ok()
                || status.route.state != RouteState::Draft
                || status.route.authorization != AuthorizationState::Pending)
        {
            return Ok(true);
        }
        link.apply_route_status(&mut state.runtime, status, false)
            .map_err(|e| e.to_string())?;
        if incoming {
            if self.route.is_some() {
                state
                    .runtime
                    .deny_pending_route(status.route.id)
                    .map_err(|e| e.to_string())?;
                link.send_route_status(state.runtime.route(status.route.id).unwrap())
                    .map_err(|e| e.to_string())?;
                return Ok(true);
            }
            self.route = Some(status.route.id);
            self.deadline = Some(Instant::now() + Duration::from_secs(60));
            if status.manual_user_intent
                && link.encrypted_media()
                && link.published_port(status.route.sink)
                && (controller_permission::allows(dial, sink().0)
                    || controller_permission::personal(dial))
            {
                state
                    .runtime
                    .authorize_route(status.route.id, Some(unix_now_ms()? + 3_600_000))
                    .map_err(|e| e.to_string())?;
            } else {
                controller_control::requests()
                    .lock()
                    .map_err(|_| "request lock poisoned")?
                    .insert(
                        status.route.id,
                        controller_control::ResourceRequest {
                            route_id: status.route.id,
                            peer_node_id: link.peer_node_id(),
                            peer_name: "已认证相机节点".into(),
                            capability_name: "系统摄像头（CDP1 加密）".into(),
                            resource_kind: "camera",
                            capability_id: sink().0,
                            expires_at_ms: unix_now_ms()? + 60_000,
                        },
                    );
            }
            link.send_route_status(state.runtime.route(status.route.id).unwrap())
                .map_err(|e| e.to_string())?;
        } else if self.initiated
            && state.runtime.route(status.route.id).unwrap().authorization
                == AuthorizationState::Pending
            && let AuthorizationState::Authorized {
                expires_at_ms: Some(expiry),
            } = status.route.authorization
            && expiry > unix_now_ms()?
        {
            state
                .runtime
                .authorize_route(status.route.id, Some(expiry))
                .map_err(|e| e.to_string())?;
        }
        drop(state);
        if matches!(
            status.route.state,
            RouteState::Stopped | RouteState::Failed | RouteState::Offline
        ) || matches!(
            status.route.authorization,
            AuthorizationState::Denied | AuthorizationState::Revoked
        ) {
            self.stop(link, node, receivers, false)?;
        }
        Ok(true)
    }
    pub fn resolve(
        &mut self,
        node: &Arc<Mutex<DesktopNodeState>>,
        dial: &ResolvedControlDial,
        id: RouteId,
        allow: bool,
        remember: bool,
    ) -> Result<(), String> {
        if !self.owns(id) || self.initiated {
            return Err("相机授权请求已结束".into());
        }
        let request = controller_control::requests()
            .lock()
            .map_err(|_| "request lock poisoned")?
            .remove(&id)
            .ok_or("相机请求已处理")?;
        let now = unix_now_ms()?;
        let mut node = node.lock().map_err(|_| "Node lock poisoned")?;
        if allow && request.expires_at_ms > now {
            if remember {
                controller_permission::remember(dial, sink().0)?;
            }
            node.runtime
                .authorize_route(id, Some(now + 3_600_000))
                .map_err(|e| e.to_string())
        } else {
            node.runtime
                .deny_pending_route(id)
                .map_err(|e| e.to_string())
        }
    }
    pub fn tick(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        receivers: &Receivers,
        dial: &ResolvedControlDial,
    ) {
        let queued = INBOX.drain(link.session_id());
        for status in queued {
            if let Err(error) = self.receive(link, node, receivers, dial, &status) {
                self.fail(link, node, receivers, error);
            }
        }
        if let Err(error) = self.advance(link, node, receivers) {
            self.fail(link, node, receivers, error);
        }
    }
    fn fail(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        receivers: &Receivers,
        error: String,
    ) {
        let id = self.route;
        let cleanup = self.stop(link, node, receivers, true);
        if let Some(id) = id
            && let Ok(mut state) = node.lock()
        {
            let detail = match cleanup {
                Ok(()) => error,
                Err(reason) => format!("{error}. Cleanup: {reason}"),
            };
            let _ = state.runtime.report_route_offline(
                id,
                Problem {
                    id: ProblemId::new(),
                    code: "CAPY.CAMERA.ROUTE_FAILED".into(),
                    category: ProblemCategory::Adapter,
                    severity: ProblemSeverity::Warning,
                    retryable: true,
                    related_node: None,
                    related_adapter: None,
                    related_route: Some(id),
                    human_message: "相机共享已停止".into(),
                    technical_detail: Some(detail.chars().take(1000).collect()),
                },
            );
        }
    }
    fn advance(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        receivers: &Receivers,
    ) -> Result<(), String> {
        let Some(id) = self.route else {
            return Ok(());
        };
        let now = unix_now_ms()?;
        let mut route = node
            .lock()
            .map_err(|_| "Node lock poisoned")?
            .runtime
            .route(id)
            .map_err(|e| e.to_string())?
            .clone();
        if matches!(
            route.state,
            RouteState::Stopped | RouteState::Failed | RouteState::Offline
        ) || matches!(
            route.authorization,
            AuthorizationState::Denied | AuthorizationState::Revoked
        ) {
            return Err("相机已停止或授权已失效".into());
        }
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Err("相机实际画面就绪超时".into());
        }
        if route.authorization == AuthorizationState::Pending {
            return Ok(());
        }
        let ttl = touchpad_lease::ttl(&route.authorization, now)?;
        let leases = super::route_port_leases::RoutePortLeases {
            route: id,
            local: route.sink,
            remote: route.source,
        };
        if route.state == RouteState::Active {
            let node = node.lock().map_err(|_| "Node lock poisoned")?;
            if node
                .runtime
                .route_port_lease_claim(id, route.sink)
                .is_some_and(|l| l.expires_at_ms > now)
            {
                if self.control.is_none() {
                    let snapshot = node.runtime.snapshot();
                    if let Some(port) = snapshot
                        .peers
                        .iter()
                        .find(|p| p.id == route.source.node_id)
                        .and_then(|p| p.capabilities.get(&route.source.capability_id))
                        .and_then(|c| {
                            c.ports.values().find(|p| {
                                p.direction == PortDirection::Control
                                    && p.profile.name == "capyio.control.commands"
                                    && p.profile.major == 1
                            })
                        })
                    {
                        self.control = Some(controls::Owner::new(id, route.epoch, port.id)?);
                    }
                }
            } else {
                self.control = None;
            }
            drop(node);
            if let Some(owner) = &mut self.control {
                owner.tick(link)?;
            }
        }

        if !self.started {
            let (bind, peer) = secure_endpoints(link)?;
            link.send_route_status(&route).map_err(|e| e.to_string())?;
            leases.acquire_remote(link, node, ttl, "远端摄像头端口占用或授权被拒绝")?;
            let mut state = node.lock().map_err(|_| "Node lock poisoned")?;
            leases.acquire_local(&mut state.runtime, now, ttl)?;
            if route.state != RouteState::Starting {
                state
                    .runtime
                    .prepare_route(
                        id,
                        Some(negotiated_format(&route)),
                        QosMode::Interactive,
                        now,
                    )
                    .map_err(|e| e.to_string())?;
                state
                    .runtime
                    .begin_route_start(id, now)
                    .map_err(|e| e.to_string())?;
            }
            route = state.runtime.route(id).unwrap().clone();
            let AuthorizationState::Authorized {
                expires_at_ms: Some(expiry),
            } = route.authorization
            else {
                return Err("相机需要有限授权".into());
            };
            #[cfg(windows)]
            let hevc = route
                .selected_format
                .as_ref()
                .is_some_and(|f| f.id == "cavc-access-unit-v2")
                && capyio_vcamdroid_adapter::MfAvcDecoder::hevc_available();
            #[cfg(not(windows))]
            let hevc = false;
            let offer = CameraDataOffer {
                hevc,
                port: 38173,
                stream_id: StreamId::new(),
            };
            offer.validate(&route).map_err(|e| e.to_string())?;
            drop(state);
            let media = link
                .open_stream(
                    &route,
                    offer.stream_id,
                    capyio_control_link::media::Delivery::OrderedReliable,
                    now,
                )
                .map_err(|e| e.to_string())?;
            receivers
                .lock()
                .map_err(|_| "camera receiver lock poisoned")?
                .start_camera_route(id, offer.stream_id, route.epoch, expiry, bind, peer)?;
            let input = receivers
                .lock()
                .map_err(|_| "camera receiver lock poisoned")?
                .camera_input(id)?;
            let owner = Arc::downgrade(node);
            let session = route.session_id;
            let epoch = route.epoch;
            let live = move || {
                let node = owner.upgrade()?;
                let state = node.lock().ok()?;
                let r = state.runtime.route(id).ok()?;
                let AuthorizationState::Authorized {
                    expires_at_ms: Some(grant),
                } = r.authorization
                else {
                    return None;
                };
                let expiry = grant.min(
                    state
                        .runtime
                        .route_port_lease_claim(id, r.sink)?
                        .expires_at_ms,
                );
                (r.session_id == session
                    && r.epoch == epoch
                    && matches!(r.state, RouteState::Starting | RouteState::Active)
                    && expiry > unix_now_ms().ok()?)
                .then_some(expiry)
            };
            self.worker = Some(
                thread::Builder::new()
                    .name("capyio-cdp-camera".into())
                    .spawn(move || camera_worker(media, input, live))
                    .map_err(|e| e.to_string())?,
            );
            self.started = true;
            self.renew = Some(Instant::now() + Duration::from_secs(60));
            link.send_camera_data_offer(&route, offer, now)
                .map_err(|e| e.to_string())?;
            link.send_route_command(id, RouteCommandAction::Start)
                .map_err(|e| e.to_string())?;
            return Ok(());
        }
        // Preserve a decoder exit reason before reporting the resulting broken stdin.
        let frames = receivers
            .lock()
            .map_err(|_| "camera receiver lock poisoned")?
            .camera_route_progress(id)?;
        if self.worker.as_ref().is_some_and(|w| w.is_finished()) {
            self.worker
                .take()
                .unwrap()
                .join()
                .map_err(|_| "camera worker failed")??;
            return Err("camera carrier closed".into());
        }
        let readiness = RouteReadiness {
            worker_ready: self.started,
            local_frames: Some(FrameProgress {
                baseline: 0,
                observed: frames,
            }),
            ..Default::default()
        };
        self.observation = Some(RouteMediaSnapshot {
            session_id: route.session_id,
            route_id: id,
            epoch: route.epoch,
            sampled_at_ms: now,
            readiness,
            peer_frames: None,
        });
        if readiness.media_ready(MediaRequirement::LocalFrames)
            && route.state == RouteState::Starting
        {
            let mut node = node.lock().map_err(|_| "Node lock poisoned")?;
            node.runtime.activate_route(id).map_err(|e| e.to_string())?;
            self.deadline = None;
        }
        let state = node.lock().map_err(|_| "Node lock poisoned")?;
        if !state
            .runtime
            .session(link.session_id())
            .is_ok_and(|s| s.state == SessionState::Ready)
            || state
                .runtime
                .route_port_lease_claim(id, route.sink)
                .is_none_or(|claim| claim.expires_at_ms <= now)
        {
            return Err("相机连接或本机租约失效".into());
        }
        drop(state);
        if self
            .renew
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            leases.renew(link, node, now, ttl, "相机远端租约失效")?;
            self.renew = Some(Instant::now() + Duration::from_secs(60));
        }
        Ok(())
    }
    pub fn stop_capability(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        receivers: &Receivers,
        cap: CapabilityId,
    ) -> Result<bool, String> {
        let matches = self.route.is_some_and(|id| {
            node.lock().ok().is_some_and(|state| {
                state
                    .runtime
                    .route(id)
                    .is_ok_and(|route| route.source.capability_id == cap)
            })
        });
        if !matches {
            return Ok(false);
        }
        self.stop(link, node, receivers, true)?;
        Ok(true)
    }
    pub fn stop(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        receivers: &Receivers,
        notify: bool,
    ) -> Result<(), String> {
        let Some(id) = self.route.take() else {
            return Ok(());
        };
        let local = receivers
            .lock()
            .map_err(|_| "camera receiver lock poisoned")?
            .stop_camera_route(id);
        let _ = controller_control::requests()
            .lock()
            .map(|mut requests| requests.remove(&id));
        if let Ok(mut state) = node.lock()
            && let Ok(route) = state.runtime.route(id).cloned()
        {
            let _ = state
                .runtime
                .release_route_port_lease(id, route.sink, route.session_id);
            if route.state == RouteState::Draft
                && route.authorization == AuthorizationState::Pending
            {
                let _ = state.runtime.deny_pending_route(id);
            } else {
                if route.state == RouteState::Draft {
                    let _ = state.runtime.prepare_route(
                        id,
                        Some(negotiated_format(&route)),
                        QosMode::Interactive,
                        unix_now_ms()?,
                    );
                }
                let _ = state.runtime.set_route_active(id, false, unix_now_ms()?);
            }
            if notify {
                // Before Start the Android sender remains Draft; terminal
                // status also cancels that preparation without an invalid
                // Stop command closing the authenticated control connection.
                if let Ok(route) = state.runtime.route(id) {
                    let _ = link.send_route_status(route);
                }
            }
        }
        INBOX.remove(link.session_id(), id);
        *self = Self::default();
        local
    }
}

fn camera_worker(
    media: capyio_control_link::media::PreparedMedia,
    mut input: std::process::ChildStdin,
    live: impl Fn() -> Option<u64>,
) -> Result<(), String> {
    use std::io::Write;
    let mut media = media
        .activate(Duration::from_secs(10))
        .map_err(|e| e.to_string())?;
    while live().is_some() {
        let unit = media
            .network_receive(Instant::now() + Duration::from_secs(10))
            .map_err(|e| e.to_string())?;
        let Some(expiry) = live() else { break };
        let len = u32::try_from(unit.len()).map_err(|_| "camera unit too large")?;
        let mut header = [0u8; 12];
        header[..4].copy_from_slice(&len.to_le_bytes());
        header[4..].copy_from_slice(&expiry.to_le_bytes());
        input.write_all(&header).map_err(|e| e.to_string())?;
        input.write_all(&unit).map_err(|e| e.to_string())?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retired_camera_actions_reject_start_and_retry_but_allow_cleanup() {
        use quick_actions::QuickActionOperation::{Retry, Start, Stop};
        for id in [
            android_receivers::CAMERA_RECEIVER_ACTION_ID,
            android_receivers::SYSTEM_CAMERA_ACTION_ID,
        ] {
            assert_eq!(admit_quick_action(id, Start), Err(AuthorizedRouteRequired));
            assert_eq!(admit_quick_action(id, Retry), Err(AuthorizedRouteRequired));
            assert_eq!(admit_quick_action(id, Stop), Ok(()));
        }
        assert_eq!(
            admit_quick_action(android_receivers::TOUCHPAD_RECEIVER_ACTION_ID, Start),
            Ok(())
        );
    }
}

pub(super) mod controls;
#[cfg(windows)]
pub(super) mod preview;
