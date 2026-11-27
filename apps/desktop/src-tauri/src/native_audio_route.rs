use super::route_readiness::{FrameProgress, MediaRequirement, RouteMediaSnapshot, RouteReadiness};
use super::*;

use capyio_audio::{AudioMediaStreamBinding, AudioStreamSpec};
use capyio_core::*;
use capyio_protocol::{
    NativeAudioDataOffer, NativeAudioEndpoint, NativeAudioPreset, ValidatedRouteStatus,
};
use capyio_windows_service::{
    AudioRouteDirection as Direction, AudioRouteOperation, AudioRouteServiceClient, AudioRouteStart,
};
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};

pub(crate) fn endpoint(direction: Direction) -> (CapabilityId, PortId) {
    let (cap, port) = match direction {
        Direction::Microphone => ("21", "31"),
        Direction::Speaker => ("22", "32"),
    };
    (
        format!("d41251b3-63ed-4e83-807e-4c4ab9b20d{cap}")
            .parse()
            .unwrap(),
        format!("d41251b3-63ed-4e83-807e-4c4ab9b20d{port}")
            .parse()
            .unwrap(),
    )
}
fn preset(direction: Direction) -> NativeAudioPreset {
    match direction {
        Direction::Microphone => NativeAudioPreset::PcmS16le48000Mono,
        Direction::Speaker => NativeAudioPreset::PcmS16le48000Stereo,
    }
}
fn format(direction: Direction) -> FormatDescriptor {
    FormatDescriptor::new(match direction {
        Direction::Microphone => "pcm-s16le-48000-mono",
        Direction::Speaker => "pcm-s16le-48000-stereo",
    })
}
fn local_port(route: &Route, direction: Direction) -> PortRef {
    match direction {
        Direction::Microphone => route.sink,
        Direction::Speaker => route.source,
    }
}
fn remote_port(route: &Route, direction: Direction) -> PortRef {
    match direction {
        Direction::Microphone => route.source,
        Direction::Speaker => route.sink,
    }
}
fn direction(route: &Route, peer: NodeId) -> Option<Direction> {
    if route.profile != ProfileId::audio_frames_v1() {
        return None;
    }
    if route.sink.node_id == peer && [2, 3, 5].iter().any(|n| audio_hub::is(route.source, *n)) {
        return Some(Direction::Speaker);
    }
    if route.source.node_id == peer && [1, 4].iter().any(|n| audio_hub::is(route.sink, *n)) {
        return Some(Direction::Microphone);
    }
    None
}

pub(crate) fn install_catalog(runtime: &mut capyio_runtime::NodeRuntime) -> Result<(), String> {
    let adapter: AdapterInstanceId = "d41251b3-63ed-4e83-807e-4c4ab9b20d01".parse().unwrap();
    if runtime
        .snapshot()
        .local_node
        .adapter_instances
        .contains_key(&adapter)
    {
        return Ok(());
    }
    let availability = Availability::Available;
    let caps = [1, 2, 3, 4, 5]
        .into_iter()
        .map(|number| {
            let (id, port) = audio_hub::ids(number);
            let direction = if number == 1 {
                Direction::Microphone
            } else {
                Direction::Speaker
            };
            let (name, port_direction, class) = match number {
                1 => (
                    "Windows 系统麦克风接收",
                    PortDirection::Sink,
                    CapabilityClass::Microphone,
                ),
                3 => (
                    "Windows 物理麦克风",
                    PortDirection::Source,
                    CapabilityClass::Microphone,
                ),
                4 => (
                    "Windows 扬声器混音",
                    PortDirection::Sink,
                    CapabilityClass::Speaker,
                ),
                5 => (
                    "Windows 应用声音",
                    PortDirection::Source,
                    CapabilityClass::Speaker,
                ),
                _ => (
                    "Windows 系统扬声器发送",
                    PortDirection::Source,
                    CapabilityClass::Speaker,
                ),
            };
            CapabilityDescriptor {
                id,
                adapter_instance_id: adapter,
                display_name: name.into(),
                class,
                availability,
                permission_requirement: PermissionRequirement::UserConfirmation,
                metadata: BTreeMap::from([("transport".into(), "cdp1-audio".into())]),
                ports: BTreeMap::from([(
                    port,
                    PortDescriptor {
                        id: port,
                        capability_id: id,
                        display_name: name.into(),
                        direction: port_direction,
                        profile: ProfileId::audio_frames_v1(),
                        schema_id: None,
                        formats: if number == 4 {
                            vec![format(Direction::Speaker), format(Direction::Microphone)]
                        } else {
                            vec![format(direction)]
                        },
                        qos_modes: BTreeSet::from([QosMode::Interactive]),
                        clock_domain: None,
                        availability,
                        permission_requirement: PermissionRequirement::UserConfirmation,
                        interoperability_mode: InteroperabilityMode::AdapterManaged,
                    },
                )]),
            }
        })
        .collect();
    runtime
        .register_adapter_catalog(
            runtime.snapshot().local_node.id,
            AdapterInstanceDescriptor {
                id: adapter,
                adapter_type: "dev.capyio.windows.native-audio-route".into(),
                display_name: "Native audio ring service".into(),
                deployment_mode: AdapterDeploymentMode::ExternalService,
                version: env!("CARGO_PKG_VERSION").into(),
                state: AdapterState::Ready,
                health: AdapterHealth::Unknown,
                owned_capabilities: BTreeSet::new(),
                supported_route_modes: BTreeSet::from([RouteBackend::AdapterManaged]),
            },
            caps,
        )
        .map_err(|e| e.to_string())
}
fn audio_endpoints(link: &CatalogControlLink) -> Result<(Ipv4Addr, Ipv4Addr), String> {
    if !link.encrypted_media() {
        return Err("CAPY.AUDIO.SECURE_TRANSPORT_UNAVAILABLE".into());
    }
    link.native_audio_ipv4_endpoints().map_err(|error| {
        format!("此连接无法协商音频地址，请在可信的局域网或 Tailscale IPv4 网络重新连接。{error}")
    })
}

const AUDIO_GRANT_MS: u64 = 8 * 60 * 60 * 1000;
const UDP_PORT_IN_USE: &str = "Windows 音频 UDP 端口在交接时被占用，请重新启动该路音频以协商新端口";

fn audio_start_error(local: SocketAddrV4, error: String) -> String {
    if error.contains("CAPY.AUDIO_ROUTE.START_FAILED")
        && UdpSocket::bind(local).is_err_and(|e| {
            e.kind() == std::io::ErrorKind::AddrInUse || e.raw_os_error() == Some(10013)
        })
    {
        return UDP_PORT_IN_USE.into();
    }
    error
}

struct AudioBridge {
    #[cfg(windows)]
    _controls: Option<audio_hub::virtual_mix::Registration>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<JoinHandle<Result<(), String>>>,
    progress: Arc<std::sync::atomic::AtomicU64>,
}
impl Drop for AudioBridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}
impl AudioBridge {
    fn check_worker(&mut self) -> Result<(), String> {
        if self.thread.as_ref().is_some_and(JoinHandle::is_finished) {
            self.thread
                .take()
                .unwrap()
                .join()
                .map_err(|_| "audio worker panicked")??;
            return Err("audio transport worker ended".into());
        }
        Ok(())
    }
    fn start(
        node: &Arc<Mutex<DesktopNodeState>>,
        launch: &AudioRouteStart,
        socket: UdpSocket,
        prepared: capyio_control_link::media::PreparedMedia,
        source: Option<audio_hub::Source>,
        adaptive: bool,
        hifi: bool,
    ) -> Result<Self, String> {
        use capyio_windows_service::local_pipe::NamedPipe;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopping = stop.clone();
        #[cfg(windows)]
        let controls = if source.is_none_or(audio_hub::Source::is_virtual) {
            Some(audio_hub::virtual_mix::Registration::new(
                launch.media.route_id,
                if launch.direction == Direction::Speaker {
                    launch.route.sink.node_id
                } else {
                    launch.route.source.node_id
                },
                launch.direction,
            )?)
        } else {
            None
        };
        #[cfg(windows)]
        let mix = controls.as_ref().map(|c| c.0.clone());
        let launch = launch.clone();
        let owner = Arc::downgrade(node);
        let (ready, receiver) = mpsc::sync_channel(1);
        let progress = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counter = progress.clone();
        let thread = thread::Builder::new()
            .name("capyio-cdp-audio".into())
            .spawn(move || {
                let mut media = prepared
                    .activate(Duration::from_secs(3))
                    .map_err(|e| e.to_string())?;
                let m = &launch.media;
                #[cfg(windows)]
                let codec = adaptive
                    .then(|| {
                        capyio_windows_audio_hub::MfOpus::open_with_quality(
                            launch.direction == Direction::Speaker,
                            m.selected_spec.format.channels as u8,
                            hifi,
                        )
                    })
                    .flatten()
                    .map(|c| Box::new(c) as Box<dyn capyio_audio::codec::OpusBlockCodec>);
                #[cfg(not(windows))]
                let codec = None;
                if adaptive && codec.is_none() {
                    return Err("negotiated platform codec unavailable".into());
                }
                let mut wire =
                    capyio_native_audio_lan::cdp::AudioWire::with_hifi(m.clone(), codec, hifi)?;
                #[cfg(windows)]
                if let Some(c) = &mix {
                    wire = wire.with_coding_control(c.coding.clone());
                }
                drop(socket);
                let port = local_port(&launch.route, launch.direction);
                let deadline = || {
                    if stopping.load(Ordering::Acquire) {
                        return None;
                    }
                    let node = owner.upgrade()?;
                    let state = node.lock().ok()?;
                    let now = unix_now_ms().ok()?;
                    let route = state.runtime.route(m.route_id).ok()?;
                    let session = state.runtime.session(m.session_id).ok()?;
                    let lease = state.runtime.route_port_lease_claim(m.route_id, port)?;
                    let AuthorizationState::Authorized {
                        expires_at_ms: Some(grant),
                    } = route.authorization
                    else {
                        return None;
                    };
                    let remaining = grant.min(lease.expires_at_ms).checked_sub(now)?;
                    (remaining > 0
                        && session.state == SessionState::Ready
                        && route.session_id == m.session_id
                        && route.epoch == u64::from(m.stream_epoch)
                        && matches!(route.state, RouteState::Starting | RouteState::Active))
                    .then(|| Instant::now() + Duration::from_millis(remaining.min(2000)))
                };
                #[cfg(windows)]
                if let Some(mode) = source {
                    if deadline().is_none() {
                        return Err("audio grant ended".into());
                    }
                    if let Some(capture) = mode.capture() {
                        ready.send(()).map_err(|_| "audio owner cancelled")?;
                        return super::hub_media::capture(
                            &mut media, m, &mut wire, capture, deadline, &counter,
                        );
                    }
                    if matches!(mode, audio_hub::Source::Listen) {
                        let peer = launch.route.source.node_id;
                        let name = owner
                            .upgrade()
                            .and_then(|node| {
                                node.lock()
                                    .ok()?
                                    .runtime
                                    .snapshot()
                                    .peers
                                    .into_iter()
                                    .find(|p| p.id == peer)
                                    .map(|p| {
                                        match p.capabilities.get(&launch.route.source.capability_id)
                                        {
                                            Some(source) => format!(
                                                "{} · {}",
                                                p.display_name, source.display_name
                                            ),
                                            None => p.display_name,
                                        }
                                    })
                            })
                            .unwrap_or_else(|| peer.to_string());
                        ready.send(()).map_err(|_| "audio owner cancelled")?;
                        return super::hub_media::playback(
                            &mut media, m, &mut wire, peer, name, deadline, counter,
                        );
                    }
                }
                let pipe = NamedPipe::create_audio(m.stream_id)?;
                ready.send(()).map_err(|_| "audio owner cancelled")?;
                if !pipe.wait_for_audio_broker(&stopping)? {
                    return Ok(());
                }
                #[cfg(windows)]
                let channels = usize::from(m.selected_spec.format.channels);
                while let Some(until) = deadline() {
                    if launch.direction == Direction::Speaker {
                        if let Some(mut fragment) = pipe.receive_audio()? {
                            if let Some(live_until) = deadline() {
                                #[cfg(windows)]
                                if let Some(c) = &mix {
                                    c.samples(
                                        &mut fragment,
                                        channels,
                                        live_until,
                                        wire.bearer(&media),
                                    )?;
                                }
                                wire.send(
                                    &mut media,
                                    &fragment,
                                    live_until.min(
                                        Instant::now()
                                            + Duration::from_micros(
                                                m.selected_spec.qos.maximum_latency_micros.into(),
                                            ),
                                    ),
                                )?;
                            }
                        } else {
                            thread::sleep(Duration::from_millis(1));
                        }
                    } else {
                        if let Some(mut fragment) = wire.receive(
                            &mut media,
                            until.min(Instant::now() + Duration::from_millis(30)),
                        )? && deadline().is_some()
                        {
                            #[cfg(windows)]
                            if let Some(c) = &mix {
                                c.samples(&mut fragment, channels, until, wire.bearer(&media))?;
                            }
                            pipe.send_audio(&fragment)?;
                        }
                    }
                    #[cfg(windows)]
                    if let Some(c) = &mix {
                        c.quality(
                            wire.last_opus(),
                            if hifi { 128 * channels as u32 } else { 64 },
                        );
                    }
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        let bridge = Self {
            #[cfg(windows)]
            _controls: controls,
            stop,
            thread: Some(thread),
            progress,
        };
        receiver
            .recv_timeout(Duration::from_secs(4))
            .map_err(|_| "CDP1 audio endpoint preparation failed")?;
        Ok(bridge)
    }
}
struct Operation {
    initiated: bool,
    source: Option<audio_hub::Source>,
    wire: Direction,
    authorization_sent: bool,
    direction: Direction,
    remote_capability: CapabilityId,
    deadline: Instant,
    offer: Option<NativeAudioDataOffer>,
    reservation: Option<UdpSocket>,
    media: Option<capyio_control_link::media::PreparedMedia>,
    bridge: Option<AudioBridge>,
    remote_offer: Option<ValidatedRouteStatus>,
    launch: Option<AudioRouteStart>,
    renew: Instant,
    lease_renew: Instant,
    capture_baseline: Option<u64>,
    observation: Option<RouteMediaSnapshot>,
}
static INBOX: super::route_status_inbox::RouteStatusInbox =
    super::route_status_inbox::RouteStatusInbox::new();
static CHECK_INBOX: super::route_status_inbox::RouteStatusInbox =
    super::route_status_inbox::RouteStatusInbox::new();
pub(super) fn defer(status: &ValidatedRouteStatus) -> bool {
    (direction(&status.route, status.route.source.node_id).is_some()
        || direction(&status.route, status.route.sink.node_id).is_some())
        && if status.audio_check.is_some() {
            CHECK_INBOX.defer(status)
        } else {
            INBOX.defer(status)
        }
}
#[derive(Default)]
pub(super) struct Coordinator {
    routes: BTreeMap<RouteId, Operation>,
}
impl Coordinator {
    pub fn observations(&self) -> impl Iterator<Item = RouteMediaSnapshot> + '_ {
        self.routes.values().filter_map(|op| op.observation)
    }

    pub fn owns(&self, id: RouteId) -> bool {
        self.routes.contains_key(&id)
    }
    pub fn handles(
        &self,
        node: &Arc<Mutex<DesktopNodeState>>,
        peer: NodeId,
        cap: CapabilityId,
    ) -> bool {
        node.lock().ok().is_some_and(|node| {
            node.runtime
                .snapshot()
                .peers
                .iter()
                .filter(|p| p.id == peer)
                .filter_map(|p| p.capabilities.get(&cap))
                .any(|c| {
                    matches!(
                        remote_resource_contract::kind(c),
                        Some(
                            remote_resource_contract::Kind::Microphone
                                | remote_resource_contract::Kind::Speaker
                        )
                    )
                })
        })
    }
    pub fn begin(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        selected: &Arc<Mutex<BTreeSet<CapabilityId>>>,
        cap: CapabilityId,
    ) -> Result<(), String> {
        self.begin_with(link, node, selected, cap, None)
    }
    pub fn begin_with(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        selected: &Arc<Mutex<BTreeSet<CapabilityId>>>,
        cap: CapabilityId,
        source: Option<audio_hub::Source>,
    ) -> Result<(), String> {
        audio_endpoints(link)?;
        if self.routes.values().any(|op| op.remote_capability == cap) && source.is_none() {
            return Ok(());
        }
        let mut node = node.lock().map_err(|_| "Node lock poisoned")?;
        install_catalog(&mut node.runtime)?;
        let snapshot = node.runtime.snapshot();
        let remote = snapshot
            .peers
            .iter()
            .find(|p| p.id == link.peer_node_id())
            .and_then(|p| p.capabilities.get(&cap))
            .ok_or("远端音频资源已离线")?;
        let mut compatible = remote.ports.values().filter_map(|p| {
            let d = match p.direction {
                PortDirection::Source => Direction::Microphone,
                PortDirection::Sink => Direction::Speaker,
                _ => return None,
            };
            let mut wire = d;
            if matches!(source, Some(audio_hub::Source::VirtualInput { .. })) {
                if d != Direction::Microphone {
                    return None;
                }
            } else if let Some(mode) = source {
                if matches!(mode, audio_hub::Source::Listen)
                    != (p.direction == PortDirection::Source)
                {
                    return None;
                }
                wire = if p.formats.contains(&format(Direction::Speaker)) {
                    Direction::Speaker
                } else {
                    Direction::Microphone
                };
                if p.direction == PortDirection::Sink && wire != Direction::Speaker {
                    return None;
                }
            }
            (p.profile == ProfileId::audio_frames_v1()
                && p.interoperability_mode == InteroperabilityMode::AdapterManaged
                && p.formats.contains(&format(wire)))
            .then_some((d, p.id, wire))
        });
        let (direction, port, wire) = compatible.next().ok_or("远端未发布兼容音频端口")?;
        if compatible.next().is_some() {
            return Err("请选择唯一音频端口".into());
        }
        let remote = PortRef {
            node_id: link.peer_node_id(),
            capability_id: cap,
            port_id: port,
        };
        let (capability_id, port_id) = match source {
            Some(audio_hub::Source::Listen) => audio_hub::ids(4),
            Some(audio_hub::Source::Microphone) => audio_hub::ids(3),
            Some(audio_hub::Source::Include { .. } | audio_hub::Source::Exclude { .. }) => {
                audio_hub::ids(5)
            }
            _ => endpoint(direction),
        };
        let local = PortRef {
            node_id: snapshot.local_node.id,
            capability_id,
            port_id,
        };
        if self.routes.keys().any(|id| {
            node.runtime.route(*id).is_ok_and(|route| {
                remote_port(route, direction) == remote && local_port(route, direction) == local
            })
        }) {
            return Err("此音源已有发往该端口的通路".into());
        }
        if direction == Direction::Speaker {
            let mut selected = selected.lock().map_err(|_| "publication lock poisoned")?;
            let mut sources = selected.clone();
            sources.insert(capability_id);
            let publication = link
                .prepare_catalog(&node.runtime, &sources)
                .map_err(|e| e.to_string())?;
            link.send_catalog(publication).map_err(|e| e.to_string())?;
            *selected = sources;
        }
        let (source_port, sink) = match direction {
            Direction::Microphone => (remote, local),
            Direction::Speaker => (local, remote),
        };
        let id = node
            .runtime
            .create_route(
                link.session_id(),
                source_port,
                sink,
                RouteBackend::AdapterManaged,
            )
            .map_err(|e| e.to_string())?;
        let route = node.runtime.route(id).map_err(|e| e.to_string())?.clone();
        self.insert(&route, direction);
        let op = self.routes.get_mut(&id).unwrap();
        op.initiated = true;
        op.source = source;
        op.wire = wire;
        drop(node);
        link.send_manual_route_proposal(&route)
            .map_err(|e| e.to_string())
    }
    pub(super) fn adopt(
        &mut self,
        route: &Route,
        peer: NodeId,
        initiated: bool,
    ) -> Result<(), String> {
        let d = direction(route, peer).ok_or("unsupported workstation audio endpoint")?;
        if !self.owns(route.id) {
            if audio_hub::is(route.source, 5) {
                return Err("请在音源电脑上选择要捕获的应用进程".into());
            }
            self.insert(route, d);
            self.routes.get_mut(&route.id).unwrap().initiated = initiated;
        }
        Ok(())
    }
    fn insert(&mut self, route: &Route, direction: Direction) {
        self.routes.insert(
            route.id,
            Operation {
                initiated: false,
                authorization_sent: false,
                wire: if audio_hub::is(local_port(route, direction), 4)
                    && !route
                        .compatible_formats
                        .contains(&format(Direction::Microphone))
                {
                    Direction::Speaker
                } else {
                    direction
                },
                source: if audio_hub::is(local_port(route, direction), 4) {
                    Some(audio_hub::Source::Listen)
                } else if audio_hub::is(local_port(route, direction), 3) {
                    Some(audio_hub::Source::Microphone)
                } else {
                    None
                },
                direction,
                remote_capability: remote_port(route, direction).capability_id,
                deadline: Instant::now() + Duration::from_secs(60),
                offer: None,
                reservation: None,
                media: None,
                bridge: None,
                remote_offer: None,
                launch: None,
                renew: Instant::now(),
                lease_renew: Instant::now() + Duration::from_secs(60),
                capture_baseline: None,
                observation: None,
            },
        );
    }
    pub fn receive(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        dial: &ResolvedControlDial,
        status: &ValidatedRouteStatus,
    ) -> Result<bool, String> {
        let Some(direction) = direction(&status.route, link.peer_node_id()) else {
            return Ok(false);
        };
        if !link.encrypted_media() {
            return Ok(true);
        }
        audio_endpoints(link)?;
        let mut state = node.lock().map_err(|_| "Node lock poisoned")?;
        if local_port(&status.route, direction).node_id != state.runtime.snapshot().local_node.id
            || remote_port(&status.route, direction).node_id != link.peer_node_id()
        {
            return Err("音频节点绑定不匹配".into());
        }
        if let Some(check) = &status.audio_check {
            let existing = state
                .runtime
                .route(status.route.id)
                .map_err(|e| e.to_string())?;
            if existing.session_id != status.session_id
                || existing.epoch != status.route.epoch
                || existing.source != status.route.source
                || existing.sink != status.route.sink
            {
                return Err("自检请求通路不匹配".into());
            }
            drop(state);
            // Self-check failure does not fail or restart the underlying audio.
            let outcome = super::audio_self_check::request(node, status.route.id, check.clone());
            if outcome.is_err() || check.action == 2 {
                let mut reply = check.clone();
                reply.action = if outcome.is_err() { 5 } else { 6 };
                reply.detail = outcome.err().unwrap_or_else(|| "自检已取消".into());
                if reply.detail.len() > 512 {
                    reply.detail = "自检被拒绝，请检查音频状态后重试".into();
                }
                if let Ok(state) = node.lock()
                    && let Ok(route) = state.runtime.route(status.route.id)
                {
                    let _ = link.send_audio_check(route, &reply, unix_now_ms()?);
                }
            }
            return Ok(true);
        }
        if let Some(failure) = &status.audio_failure {
            // Validate the existing binding before cleanup or accepting peer text.
            let existing = state
                .runtime
                .route(status.route.id)
                .map_err(|e| e.to_string())?;
            if existing.session_id != status.session_id
                || existing.source != status.route.source
                || existing.sink != status.route.sink
                || existing.profile != status.route.profile
            {
                return Err("音频失败通知与当前通路不匹配".into());
            }
            drop(state);
            self.stop_id(link, node, status.route.id, false)?;
            let mut state = node.lock().map_err(|_| "Node lock poisoned")?;
            if state
                .runtime
                .route(status.route.id)
                .map_err(|e| e.to_string())?
                .state
                != RouteState::Offline
            {
                state
                    .runtime
                    .report_route_offline(
                        status.route.id,
                        Problem {
                            id: ProblemId::new(),
                            code: failure.code.clone(),
                            category: ProblemCategory::Transport,
                            severity: ProblemSeverity::Warning,
                            retryable: true,
                            related_node: Some(link.peer_node_id()),
                            related_adapter: None,
                            related_route: Some(status.route.id),
                            human_message: failure.message.clone(),
                            technical_detail: None,
                        },
                    )
                    .map_err(|e| e.to_string())?;
            }
            return Ok(true);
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
        if !incoming
            && self
                .routes
                .get(&status.route.id)
                .is_some_and(|op| op.initiated)
            && state
                .runtime
                .route(status.route.id)
                .is_ok_and(|route| route.authorization == AuthorizationState::Pending)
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
        if incoming {
            self.insert(&status.route, direction);
            let port = local_port(&status.route, direction);
            if audio_hub::is(port, 5) {
                return Err("application capture requires local process selection".into());
            }
            state
                .runtime
                .set_local_port_lease_policy(port, super::route_port_leases::policy(port))
                .map_err(|e| e.to_string())?;
            let local_cap = port.capability_id;
            if !audio_hub::is(port, 3)
                && status.manual_user_intent
                && link.encrypted_media()
                && link.published_port(local_port(&status.route, direction))
                && (controller_permission::allows(dial, local_cap)
                    || controller_permission::personal(dial))
            {
                state
                    .runtime
                    .authorize_route(status.route.id, Some(unix_now_ms()? + AUDIO_GRANT_MS))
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
                            peer_name: "已认证音频节点".into(),
                            capability_name: "原生音频（CDP1 加密）".into(),
                            resource_kind: match direction {
                                Direction::Microphone => "microphone",
                                Direction::Speaker => "speaker",
                            },
                            capability_id: local_cap,
                            expires_at_ms: unix_now_ms()? + 60_000,
                        },
                    );
            }
            link.send_route_status(
                state
                    .runtime
                    .route(status.route.id)
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }
        if status.native_audio_data.is_some() {
            self.routes.get_mut(&status.route.id).unwrap().remote_offer = Some(status.clone());
        } else if let Some(previous) = self
            .routes
            .get_mut(&status.route.id)
            .and_then(|op| op.remote_offer.as_mut())
        {
            // Draft consent acknowledgements describe the peer's not-yet-started
            // local lifecycle (epoch 0), not the negotiated media offer. They can
            // arrive after the reciprocal offer; never replace its epoch/format.
            // Actual media readiness still updates the snapshot and is checked
            // against the exact binding before starting/renewing a worker.
            if matches!(
                status.route.state,
                RouteState::Starting | RouteState::Active
            ) {
                previous.route = status.route.clone();
            }
        }
        if let Some(level) = status.audio_level {
            let route = state
                .runtime
                .route(status.route.id)
                .map_err(|e| e.to_string())?;
            let now = unix_now_ms()?;
            if direction == Direction::Microphone
                && route.epoch == status.route.epoch
                && route.source.node_id == link.peer_node_id()
                && matches!(route.state, RouteState::Starting | RouteState::Active)
                && matches!(route.authorization,AuthorizationState::Authorized {expires_at_ms:Some(expiry)} if expiry > now)
                && LEVELS
                    .lock()
                    .unwrap()
                    .get(&route.id)
                    .is_none_or(|old| level.sequence > old.sequence)
            {
                LEVELS.lock().unwrap().insert(
                    route.id,
                    AudioLevelView {
                        route_id: route.id,
                        epoch: route.epoch,
                        peak_permille: level.peak_permille,
                        sequence: level.sequence,
                        sampled_at_ms: now,
                    },
                );
            }
        }
        drop(state);
        if matches!(
            status.route.state,
            RouteState::Stopped | RouteState::Failed | RouteState::Offline
        ) || matches!(
            status.route.authorization,
            AuthorizationState::Denied | AuthorizationState::Revoked
        ) {
            self.stop_id(link, node, status.route.id, false)?;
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
        let request = controller_control::requests()
            .lock()
            .map_err(|_| "request lock poisoned")?
            .remove(&id)
            .ok_or("请求已结束")?;
        let now = unix_now_ms()?;
        let mut node = node.lock().map_err(|_| "Node lock poisoned")?;
        if allow && now < request.expires_at_ms {
            if remember {
                controller_permission::remember(dial, request.capability_id)?;
            }
            node.runtime
                .authorize_route(id, Some(now + AUDIO_GRANT_MS))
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
        dial: &ResolvedControlDial,
    ) {
        let mut queued = INBOX.drain(link.session_id());
        queued.extend(CHECK_INBOX.drain(link.session_id()));
        for status in queued {
            if let Err(error) = self.receive(link, node, dial, &status) {
                eprintln!("audio status rejected: {error}");
                self.fail(link, node, status.route.id, error);
            }
        }
        for id in self.routes.keys().copied().collect::<Vec<_>>() {
            if let Err(error) = self.tick_one(link, node, id) {
                eprintln!("native audio Route stopped: {error}");
                self.fail(link, node, id, error);
            }
        }
        super::audio_self_check::publish(link, node);
    }
    fn fail(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        id: RouteId,
        error: String,
    ) {
        let phase = self
            .routes
            .get(&id)
            .map(|op| {
                if op.launch.is_some() {
                    "service/start/media"
                } else if op.offer.is_some() {
                    "reciprocal-offer/worker-validation"
                } else {
                    "authorization/lease/offer"
                }
            })
            .unwrap_or("remote-status");
        let cleanup = self.stop_id(link, node, id, false).err();
        if let Ok(mut node) = node.lock() {
            let detail = format!(
                "phase={phase}; {error}{}",
                cleanup
                    .as_ref()
                    .map(|e| format!("; cleanup={e}"))
                    .unwrap_or_default()
            );
            let message = if cleanup.is_some() {
                "音频启动或运行失败，服务清理未确认。请在设备就绪页检查 Windows 音频服务后重试。"
            } else if error == UDP_PORT_IN_USE {
                UDP_PORT_IN_USE
            } else {
                "音频启动或运行失败，本次共享已停止。请检查设备连接、系统权限和 Windows 音频设备后重试。"
            };
            let _ = node.runtime.report_route_offline(
                id,
                Problem {
                    id: ProblemId::new(),
                    code: "CAPY.AUDIO_ROUTE.FAILED".into(),
                    category: ProblemCategory::Transport,
                    severity: ProblemSeverity::Warning,
                    retryable: true,
                    related_node: None,
                    related_adapter: None,
                    related_route: Some(id),
                    human_message: message.into(),
                    technical_detail: Some(detail.chars().take(1000).collect()),
                },
            );
            if let Ok(route) = node.runtime.route(id) {
                let _ = link.send_audio_failure(
                    route,
                    &capyio_protocol::AudioFailure {
                        code: "CAPY.AUDIO_ROUTE.FAILED".into(),
                        message: message.into(),
                    },
                );
            }
        }
    }
    fn tick_one(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        id: RouteId,
    ) -> Result<(), String> {
        let (local_ip, peer_ip) = audio_endpoints(link)?;
        let now = unix_now_ms()?;
        let op = self.routes.get_mut(&id).ok_or("audio owner missing")?;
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
            return Err("对端已拒绝或停止音频".into());
        }
        if route.authorization == AuthorizationState::Pending {
            op.deadline = Instant::now() + Duration::from_secs(60);
            return Ok(());
        }
        // Once prepared, a virtual endpoint may await a Windows application.
        // Microphone also requires peer capture evidence, so a stalled Android
        // start still times out. Neither case synthesizes Active or extends a
        // grant; the ordinary lease and worker supervision below still runs.
        let waiting_for_consumer = can_wait_for_consumer(
            op.direction,
            op.launch.is_some(),
            op.remote_offer
                .as_ref()
                .is_some_and(|status| status.route.state == RouteState::Active),
        );
        if route.state != RouteState::Active
            && !waiting_for_consumer
            && Instant::now() >= op.deadline
        {
            return Err(match op.direction {
                Direction::Microphone => "麦克风启动超时，未确认本机新媒体；请在 Windows 录音应用中选择 CapyIO 虚拟麦克风后重试",
                Direction::Speaker => "扬声器启动超时，未确认对端播放；请向 CapyIO 虚拟扬声器播放音频后重试",
            }.into());
        }
        let ttl = touchpad_lease::ttl(&route.authorization, now)?;
        let local = local_port(&route, op.direction);
        let remote = remote_port(&route, op.direction);
        let leases = super::route_port_leases::RoutePortLeases {
            route: id,
            local,
            remote,
        };
        let windows_peer = audio_hub::windows_port(remote);
        let responder = windows_peer && !op.initiated;
        if responder && op.remote_offer.is_none() {
            if !op.authorization_sent {
                link.send_route_status(&route).map_err(|e| e.to_string())?;
                op.authorization_sent = true;
            }
            return Ok(());
        }
        if op.offer.is_none() {
            link.send_route_status(&route).map_err(|e| e.to_string())?;
            if !responder {
                leases.acquire_remote(link, node, ttl, "音频端口被占用或授权拒绝")?;
            }
            if responder
                && let Some(offer) = op
                    .remote_offer
                    .as_ref()
                    .and_then(|r| r.native_audio_data.as_deref())
            {
                op.wire = if offer.preset == NativeAudioPreset::PcmS16le48000Mono {
                    Direction::Microphone
                } else {
                    Direction::Speaker
                };
            }
            let mut state = node.lock().map_err(|_| "Node lock poisoned")?;
            leases.acquire_local(&mut state.runtime, now, ttl)?;
            if route.state == RouteState::Draft {
                state
                    .runtime
                    .prepare_route(id, Some(format(op.wire)), QosMode::Interactive, now)
                    .map_err(|e| e.to_string())?;
            }
            if route.state != RouteState::Starting {
                state
                    .runtime
                    .begin_route_start(id, now)
                    .map_err(|e| e.to_string())?;
            }
            route = state.runtime.route(id).map_err(|e| e.to_string())?.clone();
            drop(state);
            let socket = UdpSocket::bind(SocketAddrV4::new(local_ip, 0)).map_err(|error| {
                format!("无法在当前 Windows 连接地址分配音频端口，请检查连接后重试。{error}")
            })?;
            #[cfg(windows)]
            let adaptive_opus = capyio_windows_audio_hub::MfOpus::open_with_quality(
                op.direction == Direction::Speaker,
                preset(op.wire).channels(),
                op.remote_offer
                    .as_ref()
                    .and_then(|v| v.native_audio_data.as_ref())
                    .is_none_or(|v| v.hifi_opus),
            )
            .is_some();
            #[cfg(not(windows))]
            let adaptive_opus = false;
            let offer = NativeAudioDataOffer {
                adaptive_opus,
                hifi_opus: adaptive_opus,
                port: socket.local_addr().map_err(|e| e.to_string())?.port(),
                stream_id: if responder {
                    op.remote_offer
                        .as_ref()
                        .unwrap()
                        .native_audio_data
                        .as_deref()
                        .unwrap()
                        .stream_id
                } else {
                    StreamId::new()
                },
                endpoint: match op.direction {
                    Direction::Microphone => NativeAudioEndpoint::Sink,
                    Direction::Speaker => NativeAudioEndpoint::Source,
                },
                preset: preset(op.wire),
            };
            let delivery = capyio_control_link::media::Delivery::DeadlineDatagram;
            op.media = Some(
                if responder {
                    link.accept_stream(&route, offer.stream_id, delivery, now)
                } else {
                    link.open_stream(&route, offer.stream_id, delivery, now)
                }
                .map_err(|e| e.to_string())?,
            );
            op.reservation = Some(socket);
            op.offer = Some(offer);
            link.send_native_audio_data_offer(&route, offer, now)
                .map_err(|e| e.to_string())?;
            return Ok(());
        }
        if let Some(bridge) = op.bridge.as_mut() {
            bridge.check_worker()?;
        }
        if op.launch.is_none() {
            let Some(remote_offer) = &op.remote_offer else {
                return Ok(());
            };
            let state = node.lock().map_err(|_| "Node lock poisoned")?;
            let prepared = link
                .prepare_native_audio_worker(
                    &state.runtime,
                    id,
                    op.offer.unwrap(),
                    remote_offer,
                    false,
                    now,
                )
                .map_err(|e| e.to_string())?;
            let launch = AudioRouteStart {
                inherited_media_pipe: true,
                direction: op.direction,
                route: state.runtime.route(id).map_err(|e| e.to_string())?.clone(),
                session: state
                    .runtime
                    .session(link.session_id())
                    .map_err(|e| e.to_string())?
                    .clone(),
                media: AudioMediaStreamBinding {
                    session_id: prepared.session_id,
                    route_id: id,
                    stream_id: prepared.stream_id,
                    stream_epoch: prepared.epoch,
                    selected_spec: match op.wire {
                        Direction::Microphone => AudioStreamSpec::voice_interactive(),
                        Direction::Speaker => AudioStreamSpec::media_balanced(),
                    },
                },
                local: SocketAddrV4::new(local_ip, prepared.local_port),
                peer: SocketAddrV4::new(peer_ip, prepared.peer_port),
            };
            drop(state);
            op.launch = Some(launch.clone());
            // Release the legacy profile port reservation at the local pipe handoff.
            let socket = op.reservation.take().ok_or("missing CDP1 carrier")?;
            let media = op.media.take().ok_or("missing CDP1 binding")?;
            op.bridge = Some(AudioBridge::start(
                node,
                &launch,
                socket,
                media,
                op.source,
                op.offer.unwrap().adaptive_opus
                    && remote_offer
                        .native_audio_data
                        .as_ref()
                        .is_some_and(|v| v.adaptive_opus),
                op.offer.unwrap().hifi_opus
                    && remote_offer
                        .native_audio_data
                        .as_ref()
                        .is_some_and(|v| v.hifi_opus),
            )?);
            let physical = op.source.is_some_and(|s| !s.is_virtual());
            if !physical {
                let local = launch.local;
                let ready = AudioRouteServiceClient::default()
                    .invoke(AudioRouteOperation::Start(Box::new(launch)))
                    .map_err(|error| audio_start_error(local, error))?;
                if !ready.worker_ready {
                    return Err("Windows 音频服务未就绪".into());
                }
                if op.direction == Direction::Microphone {
                    // The Route-owned worker has now attached the same capture ring
                    // observed by this read-only service status. Snapshot after ready,
                    // before Android Start, rather than retaining a missing pre-start
                    // observation forever and timing out despite successful capture.
                    op.capture_baseline = Some(AudioRouteServiceClient::capture_frames(&route)?);
                }
            }
            #[cfg(windows)]
            if let Some(change) = op.source.and_then(audio_hub::Source::start_defaults) {
                audio_hub::virtual_mix::change(id, change)?;
            }
            op.renew = Instant::now() + Duration::from_secs(5);
            if !windows_peer {
                link.send_route_command(id, RouteCommandAction::Start)
                    .map_err(|e| e.to_string())?;
            }
        }
        let mixed = matches!(op.source, Some(audio_hub::Source::Listen));
        let delivered = op
            .bridge
            .as_ref()
            .map_or(0, |b| b.progress.load(Ordering::Relaxed));
        if route.state == RouteState::Starting
            && (mixed && delivered > 0
                || op
                    .remote_offer
                    .as_ref()
                    .is_some_and(|status| status.route.state == RouteState::Active))
        {
            let local_frames = if mixed {
                Some(FrameProgress {
                    baseline: 0,
                    observed: delivered,
                })
            } else if op.direction == Direction::Microphone {
                op.capture_baseline.and_then(|baseline| {
                    AudioRouteServiceClient::capture_frames(&route)
                        .ok()
                        .map(|observed| FrameProgress { baseline, observed })
                })
            } else {
                None
            };
            let readiness = RouteReadiness {
                worker_ready: op.launch.is_some(),
                peer_media_observed: op
                    .remote_offer
                    .as_ref()
                    .is_some_and(|s| s.route.state == RouteState::Active),
                local_frames,
            };
            op.observation = Some(RouteMediaSnapshot {
                session_id: route.session_id,
                route_id: id,
                epoch: route.epoch,
                sampled_at_ms: now,
                readiness,
                peer_frames: None,
            });
            let requirement = if mixed {
                MediaRequirement::LocalFrames
            } else {
                match op.direction {
                    Direction::Speaker => MediaRequirement::PeerMedia,
                    Direction::Microphone => MediaRequirement::PeerAndLocalFrames,
                }
            };
            if readiness.media_ready(requirement) {
                node.lock()
                    .map_err(|_| "Node lock poisoned")?
                    .runtime
                    .activate_route(id)
                    .map_err(|e| e.to_string())?;
                let state = node.lock().map_err(|_| "node lock poisoned")?;
                link.send_route_status(state.runtime.route(id).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            }
        }
        if Instant::now() >= op.lease_renew {
            if !responder {
                leases.renew(link, node, now, ttl, "音频远端租约已失效")?;
            }
            op.lease_renew = Instant::now() + Duration::from_secs(60);
        }
        if Instant::now() >= op.renew {
            let state = node.lock().map_err(|_| "Node lock poisoned")?;
            let launch = op.launch.as_ref().unwrap();
            launch
                .media
                .validate_route_context(
                    state.runtime.route(id).map_err(|e| e.to_string())?,
                    state
                        .runtime
                        .session(link.session_id())
                        .map_err(|e| e.to_string())?,
                    now,
                )
                .map_err(|e| e.to_string())?;
            if state
                .runtime
                .route_port_lease_claim(id, local)
                .is_none_or(|claim| claim.expires_at_ms <= now)
            {
                return Err("本机音频租约失效".into());
            }
            drop(state);
            if op.source.is_none_or(audio_hub::Source::is_virtual)
                && !AudioRouteServiceClient::default()
                    .invoke(AudioRouteOperation::Start(Box::new(launch.clone())))?
                    .worker_ready
            {
                return Err("Windows 音频进程已退出".into());
            }
            op.renew = Instant::now() + Duration::from_secs(5);
        }
        Ok(())
    }
    pub fn stop_capability(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        cap: CapabilityId,
    ) -> Result<bool, String> {
        let Some(id) = self
            .routes
            .iter()
            .find_map(|(id, op)| (op.remote_capability == cap).then_some(*id))
        else {
            return Ok(false);
        };
        self.stop_id(link, node, id, true)?;
        Ok(true)
    }
    pub fn stop_id(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        id: RouteId,
        notify: bool,
    ) -> Result<(), String> {
        if let Ok(mut levels) = LEVELS.lock() {
            levels.remove(&id);
        }
        let Some(op) = self.routes.remove(&id) else {
            return Ok(());
        };
        controller_control::requests()
            .lock()
            .map_err(|_| "request lock poisoned")?
            .remove(&id);
        let stopped = op
            .launch
            .filter(|_| op.source.is_none_or(audio_hub::Source::is_virtual))
            .map(|launch| {
                AudioRouteServiceClient::default().invoke(AudioRouteOperation::Stop(launch.key()))
            })
            .transpose();
        let mut node = node.lock().map_err(|_| "Node lock poisoned")?;
        if let Ok(route) = node.runtime.route(id).cloned() {
            let _ = node.runtime.release_route_port_lease(
                id,
                local_port(&route, op.direction),
                route.session_id,
            );
            if route.state == RouteState::Draft
                && route.authorization == AuthorizationState::Pending
            {
                let _ = node.runtime.deny_pending_route(id);
            } else {
                if route.state == RouteState::Draft {
                    // Closing an authorized proposal must not leave it looking
                    // restartable; prepare/stop does not open hardware.
                    let _ = node.runtime.prepare_route(
                        id,
                        Some(format(op.wire)),
                        QosMode::Interactive,
                        unix_now_ms()?,
                    );
                }
                let _ = node.runtime.set_route_active(id, false, unix_now_ms()?);
            }
        }
        if notify {
            // The peer may only have prepared its socket and still be Draft;
            // Stop commands are invalid there. Terminal status closes both
            // pre-start preparation and an already running audio owner.
            if let Ok(route) = node.runtime.route(id) {
                let _ = link.send_route_status(route);
            }
        }
        stopped.map(|_| ())
    }
    pub fn shutdown(&mut self, link: &mut CatalogControlLink, node: &Arc<Mutex<DesktopNodeState>>) {
        for id in self.routes.keys().copied().collect::<Vec<_>>() {
            let _ = self.stop_id(link, node, id, true);
        }
        INBOX.remove_session(link.session_id());
        CHECK_INBOX.remove_session(link.session_id());
    }
}

fn can_wait_for_consumer(direction: Direction, worker_started: bool, peer_media: bool) -> bool {
    worker_started && (direction == Direction::Speaker || peer_media)
}

/// Do not let the generic control-only path report a usable audio Route before
/// the product owns its negotiated worker and media-readiness evidence.
pub(crate) fn require_product_data_path(profile: &ProfileId) -> Result<(), String> {
    if *profile == ProfileId::audio_frames_v1() {
        return Err(
            "音频必须经过专用 Route 协调器及有限授权，不能走仅控制层的兼容启动入口。".into(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_check_is_not_coalesced_away_by_a_later_level_status() {
        let (node, route_id) = DesktopNodeState::with_test_microphone_route();
        let mut route = node.runtime.route(route_id).unwrap().clone();
        let (cap, port) = endpoint(Direction::Microphone);
        route.sink.capability_id = cap;
        route.sink.port_id = port;
        let mut status = capyio_protocol::decode_route_status(
            &capyio_protocol::encode_route_status(route.session_id, &route).unwrap(),
        )
        .unwrap();
        status.audio_check = Some(capyio_protocol::v1::AudioCheck {
            request_id: MessageId::new().to_string(),
            action: 1,
            ..Default::default()
        });
        assert!(defer(&status));
        status.audio_check = None;
        assert!(defer(&status));
        assert!(CHECK_INBOX.drain(route.session_id)[0].audio_check.is_some());
        assert!(INBOX.drain(route.session_id)[0].audio_check.is_none());
    }

    #[test]
    fn waiting_for_an_application_does_not_hide_a_stalled_worker_or_capture_start() {
        for direction in [Direction::Microphone, Direction::Speaker] {
            assert!(!can_wait_for_consumer(direction, false, false));
            assert!(!can_wait_for_consumer(direction, false, true));
        }
        assert!(!can_wait_for_consumer(Direction::Microphone, true, false));
        assert!(can_wait_for_consumer(Direction::Microphone, true, true));
        assert!(can_wait_for_consumer(Direction::Speaker, true, false));
        // Waiting is independent of readiness: captured peer audio alone must
        // never claim the Windows recording application received any frames.
        assert!(
            !RouteReadiness {
                worker_ready: true,
                peer_media_observed: true,
                local_frames: Some(FrameProgress {
                    baseline: 10,
                    observed: 10
                }),
            }
            .media_ready(MediaRequirement::PeerAndLocalFrames)
        );
    }

    #[test]
    fn audio_cannot_fall_through_to_control_only_success() {
        assert!(require_product_data_path(&ProfileId::audio_frames_v1()).is_err());
        assert!(require_product_data_path(&ProfileId::touchpad_frames_v1()).is_ok());
    }

    #[test]
    fn native_service_catalog_has_two_real_directional_contracts() {
        let mut runtime = capyio_runtime::NodeRuntime::new(capyio_testkit::windows_node()).unwrap();
        install_catalog(&mut runtime).unwrap();
        install_catalog(&mut runtime).unwrap();
        let snapshot = runtime.snapshot();
        for direction in [Direction::Microphone, Direction::Speaker] {
            let (cap, port) = endpoint(direction);
            let capability = &snapshot.local_node.capabilities[&cap];
            let endpoint = &capability.ports[&port];
            assert_eq!(endpoint.profile, ProfileId::audio_frames_v1());
            assert_eq!(
                endpoint.interoperability_mode,
                InteroperabilityMode::AdapterManaged
            );
            assert_eq!(endpoint.formats, vec![format(direction)]);
            assert_eq!(
                endpoint.permission_requirement,
                PermissionRequirement::UserConfirmation
            );
            assert_eq!(
                endpoint.direction,
                match direction {
                    Direction::Microphone => PortDirection::Sink,
                    Direction::Speaker => PortDirection::Source,
                }
            );
            assert_eq!(capability.metadata["transport"], "cdp1-audio");
        }
        assert_ne!(
            endpoint(Direction::Microphone),
            endpoint(Direction::Speaker)
        );
    }

    #[test]
    fn physical_speaker_admits_eight_independent_pc_routes() {
        let local = NodeId::new();
        let mut runtime = DesktopNodeState::with_local_identity(local)
            .unwrap()
            .runtime;
        let (capability_id, port_id) = audio_hub::ids(4);
        let sink = PortRef {
            node_id: local,
            capability_id,
            port_id,
        };
        runtime
            .set_local_port_lease_policy(sink, super::super::route_port_leases::policy(sink))
            .unwrap();
        let mut accepted = Vec::new();
        for i in 0..=capyio_audio::mixer::MIXER_INPUTS {
            let id = NodeId::new();
            let catalog = DesktopNodeState::with_local_identity(id)
                .unwrap()
                .runtime
                .snapshot()
                .local_node;
            runtime.register_peer(catalog, true).unwrap();
            let session = runtime.open_session(id).unwrap();
            let (capability_id, port_id) = audio_hub::ids(if i % 2 == 0 { 2 } else { 3 });
            let src = PortRef {
                node_id: id,
                capability_id,
                port_id,
            };
            let route = runtime
                .create_route(session, src, sink, RouteBackend::AdapterManaged)
                .unwrap();
            runtime.authorize_route(route, Some(10000)).unwrap();
            let claim = runtime.acquire_route_port_lease(route, sink, 4000, 100);
            if i == capyio_audio::mixer::MIXER_INPUTS {
                assert!(claim.is_err());
                let (old, old_session) = accepted[0];
                runtime
                    .release_route_port_lease(old, sink, old_session)
                    .unwrap();
                runtime
                    .acquire_route_port_lease(route, sink, 4000, 101)
                    .unwrap();
            } else {
                claim.unwrap();
                accepted.push((route, session));
            }
            let r = runtime.route(route).unwrap();
            assert_eq!(direction(r, id), Some(Direction::Microphone));
            assert_eq!(direction(r, local), Some(Direction::Speaker));
        }
        for &(route, _) in &accepted[1..] {
            assert!(runtime.route_port_lease_claim(route, sink).is_some());
        }
    }

    #[test]
    fn opposite_directions_keep_independent_operation_owners() {
        let (node, route_id) = DesktopNodeState::with_test_microphone_route();
        let mut route = node.runtime.route(route_id).unwrap().clone();
        let first = route.id;
        let mut owner = Coordinator::default();
        owner.insert(&route, Direction::Microphone);
        route.id = RouteId::new();
        let second = route.id;
        owner.insert(&route, Direction::Speaker);
        assert_eq!(owner.routes.len(), 2);
        owner.routes.remove(&first);
        assert!(owner.owns(second));
        assert_eq!(owner.routes[&second].direction, Direction::Speaker);
        assert!(owner.routes[&second].launch.is_none());
    }

    #[test]
    fn occupied_udp_port_is_skipped_and_handoff_conflict_is_retryable() {
        let occupied = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let std::net::SocketAddr::V4(addr) = occupied.local_addr().unwrap() else {
            panic!("expected IPv4");
        };
        let next = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        assert_ne!(next.local_addr().unwrap().port(), addr.port());
        let failed = "CAPY.AUDIO_ROUTE.START_FAILED".to_owned();
        assert_eq!(audio_start_error(addr, failed.clone()), UDP_PORT_IN_USE);
        drop(occupied);
        assert_eq!(audio_start_error(addr, failed.clone()), failed);
    }
}

#[derive(Clone, Copy, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AudioLevelView {
    pub(super) route_id: RouteId,
    #[serde(skip)]
    epoch: u64,
    peak_permille: u16,
    #[serde(skip)]
    sequence: u64,
    sampled_at_ms: u64,
}
static LEVELS: Mutex<BTreeMap<RouteId, AudioLevelView>> = Mutex::new(BTreeMap::new());
pub(super) fn levels(runtime: &capyio_runtime::NodeRuntime) -> Vec<AudioLevelView> {
    let now = unix_now_ms().unwrap_or(0);
    LEVELS.lock().map(|levels| levels.values().filter(|sample| now >= sample.sampled_at_ms && now - sample.sampled_at_ms <= 2000
        && runtime.route(sample.route_id).is_ok_and(|route| route.epoch == sample.epoch
            && matches!(route.state,RouteState::Starting|RouteState::Active)
            && matches!(route.authorization,AuthorizationState::Authorized {expires_at_ms:Some(expiry)} if expiry > now)))
        .copied().take(16).collect()).unwrap_or_default()
}
