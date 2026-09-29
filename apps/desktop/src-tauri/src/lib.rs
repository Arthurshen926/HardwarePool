use std::{
    collections::{BTreeMap, BTreeSet},
    io::ErrorKind,
    net::{IpAddr, SocketAddr, TcpListener},
    str::FromStr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use capyio_control_host::project_publication_catalog;
use capyio_control_link::{CatalogControlLink, ReceivedControlMessage};
use capyio_control_tls::{
    AuthenticatedControlClientChannel, AuthenticatedControlServer,
    AuthenticatedControlServerChannel, ControlTlsClientIdentity, ControlTlsEndpoint,
    ControlTlsError, ControlTlsNodeBinding, ControlTlsServerIdentity,
};
use capyio_core::{
    AdapterDeploymentMode, AuthorizationState, Availability, CapabilityClass, CapabilityId,
    MessageId, NodeDescriptor, NodeId, OnlineState, PermissionRequirement, PortDirection, PortRef,
    QosMode, Route, RouteBackend, RouteId, RouteState, SessionId,
};
use capyio_data_plane::{
    BoundedFanout, BoundedJsonlRecorder, ImuSampleV1, NumericImuPanel, RecorderOutcome,
    parse_imu_fixture_jsonl,
};
use capyio_discovery::DiscoveryIngress;
use capyio_discovery_udp::{DiscoveryReceive, DiscoveryUdpSocket};
use capyio_pairing::{CandidateTrust, PairedControlCandidate, PairedPeerDirectory, PairingState};
use capyio_protocol::{PortLeaseAction, PortLeaseOutcome, RouteCommandAction};
use capyio_runtime::NodeRuntime;
use capyio_sensor_server_adapter::{
    AssembleOutcome, SensorKind, SensorServerConnectionConfig, SensorServerEndpoint,
    SensorServerImuAssembler, SensorServerReadOutcome, SensorServerReading,
    SensorServerWebSocketClient,
};
use capyio_testkit::{DemoLab, DemoRoutes};
use capyio_windows_pairing_store::WindowsPairingStore;
use serde::{Deserialize, Serialize};
use tauri::{Manager, State};

mod android_gamepad;
mod android_receivers;
pub mod audio_share_runtime;
mod camera_session;
mod control_exchange;
mod desktop_identity;
mod diagnostics;
mod display_control;
mod display_workflow;
mod gamepad_lab;
mod haptics_data;
mod controller_settings;
mod controller_workflow;
mod controller_permission;
mod controller_control;
mod microphone_quick_action;
pub mod micyou_runtime;
mod native_audio_route;
mod camera_route;
mod remote_resource_contract;
mod network_interfaces;
mod paired_control_listener;
mod pairing_enrollment;
mod physical_imu_runtime;
mod quick_actions;
mod touchpad_data;
mod touchpad_lease;
mod windows_gamepad_host;

use gamepad_lab::{GamepadLab, UiGamepadState, UpdateGamepadRequest};
use microphone_quick_action::{MICYOU_ACTION_ID, MicrophoneQuickAction};
use physical_imu_runtime::PhysicalImuRoute;
use quick_actions::{
    AudioShareQuickAction, InvokeQuickActionRequest, SelectAudioEndpointRequest,
    UiAudioEndpointCatalog, UiQuickAction,
};
use windows_gamepad_host::WindowsGamepadHost;

#[cfg(windows)]
pub fn run_camera_broker_host(requesting_user_sid: &str) -> Result<(), String> {
    use capyio_windows_service::{
        CameraBrokerRuntime, camera_control_server_loop_until_stopped_for_user,
    };

    if !camera_session::process_is_elevated()? {
        return Err("camera Broker host requires an elevated process token".to_owned());
    }
    let runtime = Arc::new(Mutex::new(CameraBrokerRuntime::new(
        android_receivers::LocalSystemCameraProcess::new(),
    )));
    camera_control_server_loop_until_stopped_for_user(
        runtime,
        Arc::new(AtomicBool::new(false)),
        requesting_user_sid,
    )
}

/// Headless counterpart of the Settings action for lab automation and
/// accessibility tooling. It prints/returns only the invitation path.
pub fn create_pairing_invitation_cli(
    target_node_id: &str,
    target_display_name: &str,
) -> Result<std::path::PathBuf, String> {
    pairing_invitation_cli(target_node_id, target_display_name, false)
}

/// Explicit owner-requested recovery. Uses the same old-credential DPAPI check
/// as Settings; it never adopts a certificate observed on the network.
pub fn renew_pairing_invitation_cli(
    target_node_id: &str,
    target_display_name: &str,
) -> Result<std::path::PathBuf, String> {
    pairing_invitation_cli(target_node_id, target_display_name, true)
}

fn pairing_invitation_cli(
    target_node_id: &str,
    target_display_name: &str,
    renew: bool,
) -> Result<std::path::PathBuf, String> {
    let node = DesktopNodeState::production()?;
    let snapshot = node.runtime.snapshot();
    let local_node_id = snapshot.local_node.id;
    let mut control = DesktopControlPlaneState::new(local_node_id)?;
    control.attach_default_pairing_store(local_node_id);
    pairing_enrollment::create_invitation(
        &mut control,
        local_node_id,
        &snapshot.local_node.display_name,
        NodeId::from_str(target_node_id)
            .map_err(|_| "target Node ID must be a canonical UUID".to_owned())?,
        target_display_name,
        renew,
    )
}

/// Performs one bounded authenticated catalog exchange and heartbeat without
/// starting any hardware Route. Intended for installer/lab diagnostics.
pub fn verify_paired_control_endpoint_cli(
    target_node_id: &str,
    host: &str,
    port: u16,
) -> Result<usize, String> {
    let peer_id = NodeId::from_str(target_node_id)
        .map_err(|_| "target Node ID must be a canonical UUID".to_owned())?;
    let address = SocketAddr::new(
        IpAddr::from_str(host).map_err(|_| "control host must be a numeric IP".to_owned())?,
        port,
    );
    if port == 0 || address.ip().is_unspecified() || address.ip().is_multicast() {
        return Err("control endpoint is invalid".to_owned());
    }
    let mut node = DesktopNodeState::production()?;
    let local_node_id = node.runtime.snapshot().local_node.id;
    let mut control = DesktopControlPlaneState::new(local_node_id)?;
    control.attach_default_pairing_store(local_node_id);
    let plan = control.resolve_manual_control_dial(peer_id, address)?;
    let channel = connect_authenticated_control_channel(peer_id, local_node_id, &plan)?;
    let mut link =
        CatalogControlLink::admit_dialed_peer(&mut node.runtime, channel, plan.display_name)
            .map_err(|error| error.to_string())?;
    let prepared = link
        .prepare_catalog(&node.runtime, &BTreeSet::new())
        .map_err(|error| error.to_string())?;
    link.send_catalog(prepared)
        .map_err(|error| error.to_string())?;
    let catalog = link.receive_catalog().map_err(|error| error.to_string())?;
    link.apply_catalog(&mut node.runtime, catalog)
        .map_err(|error| error.to_string())?;
    link.send_heartbeat(1, false)
        .map_err(|error| error.to_string())?;
    receive_probe_heartbeat(|| link.receive_control_message().map_err(|error| error.to_string()))?;
    let count = node
        .runtime
        .snapshot()
        .peers
        .iter()
        .find(|peer| peer.id == peer_id)
        .map(|peer| peer.capabilities.len())
        .ok_or_else(|| "authenticated peer catalog is absent".to_owned())?;
    link.close_and_reconcile(&mut node.runtime)
        .map_err(|error| error.to_string())?;
    Ok(count)
}

/// One bounded inbound control diagnostic for a specifically paired peer.
/// It never starts a hardware Route and does not own the desktop app lifecycle.
pub fn verify_paired_control_listener_cli(
    target_node_id: &str,
    bind_host: &str,
    port: u16,
    on_listening: impl FnOnce(SocketAddr),
) -> Result<usize, String> {
    paired_control_listener::verify_once(target_node_id, bind_host, port, on_listening)
}

/// Physical alpha gate for the unified remote-resource action. It performs the
/// same authenticated catalog, Route proposal, owner lease, Start, Stop and
/// release sequence as the desktop UI, but never configures a feature data
/// endpoint or installs a driver.
pub fn verify_paired_route_endpoint_cli(
    target_node_id: &str,
    host: &str,
    port: u16,
    capability_id: &str,
) -> Result<RouteId, String> {
    verify_paired_route_endpoint(target_node_id, host, port, capability_id, false, 0)
}

/// Bounded consent gate; waits for the real owner UI and never starts a data Adapter.
pub fn verify_paired_touchpad_consent_cli(
    target_node_id: &str,
    host: &str,
    port: u16,
) -> Result<RouteId, String> {
    verify_paired_route_endpoint(target_node_id, host, port, "touchpad", true, 0)
}

/// Explicit physical gate; real input opens only after local preflight and
/// the tablet owner's visible consent. No driver deployment is performed.
pub fn verify_paired_touchpad_data_cli(
    node: &str,
    host: &str,
    port: u16,
) -> Result<RouteId, String> {
    verify_paired_route_endpoint(node, host, port, "touchpad", true, 15)
}

/// Fixed-duration physical renewal gate, longer than the original five-minute lease.
pub fn verify_paired_touchpad_soak_cli(
    node: &str,
    host: &str,
    port: u16,
) -> Result<RouteId, String> {
    verify_paired_route_endpoint(node, host, port, "touchpad", true, 370)
}

fn verify_paired_route_endpoint(
    target_node_id: &str,
    host: &str,
    port: u16,
    capability_id: &str,
    wait_for_consent: bool,
    data_seconds: u64,
) -> Result<RouteId, String> {
    let real_data = data_seconds != 0;
    let peer_id = NodeId::from_str(target_node_id)
        .map_err(|_| "target Node ID must be a canonical UUID".to_owned())?;
    let capability_selector = capability_id.to_owned();
    let address = SocketAddr::new(
        IpAddr::from_str(host).map_err(|_| "control host must be a numeric IP".to_owned())?,
        port,
    );
    if port == 0 || address.ip().is_unspecified() || address.ip().is_multicast() {
        return Err("control endpoint is invalid".to_owned());
    }
    let mut node = DesktopNodeState::production()?;
    if real_data {
        touchpad_data::preflight_projection()?;
        touchpad_data::install_catalog(&mut node.runtime)?;
    }
    if wait_for_consent && !real_data {
        // Diagnostic-only simulated Sink; never changes ordinary desktop inventory.
        let mut catalog = node.runtime.snapshot().local_node;
        let capability = catalog
            .capabilities
            .values_mut()
            .find(|c| c.class == CapabilityClass::Touchpad)
            .ok_or("touchpad consent fixture missing")?;
        for port in capability.ports.values_mut() {
            port.interoperability_mode = capyio_core::InteroperabilityMode::AdapterManaged;
        }
        catalog
            .adapter_instances
            .get_mut(&capability.adapter_instance_id)
            .ok_or("fixture adapter missing")?
            .supported_route_modes
            .insert(RouteBackend::AdapterManaged);
        node.runtime
            .replace_local_catalog(catalog)
            .map_err(|e| e.to_string())?;
        println!("CAPYIO_CONSENT_FIXTURE sink=simulated input_injected=false");
    }
    let local_node_id = node.runtime.snapshot().local_node.id;
    let mut control = DesktopControlPlaneState::new(local_node_id)?;
    control.attach_default_pairing_store(local_node_id);
    let plan = control.resolve_manual_control_dial(peer_id, address)?;
    let bundle = plan
        .store
        .load_control_credential(&plan.candidate.credential_handle)
        .map_err(|error| error.to_string())?;
    let identity =
        ControlTlsClientIdentity::from_bundle(plan.candidate.peer_certificate_sha256, bundle);
    let channel = AuthenticatedControlClientChannel::connect_fresh_session(
        ControlTlsEndpoint {
            address,
            io_timeout: Duration::from_secs(5),
        },
        &plan.candidate.server_name,
        identity,
        ControlTlsNodeBinding::new(peer_id, local_node_id).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let node = Arc::new(Mutex::new(node));
    let mut link = {
        let mut node_guard = node
            .lock()
            .map_err(|_| "Node state lock poisoned".to_owned())?;
        CatalogControlLink::admit_dialed_peer(
            &mut node_guard.runtime,
            channel,
            plan.display_name.clone(),
        )
        .map_err(|error| error.to_string())?
    };
    let prepared = {
        let node_guard = node
            .lock()
            .map_err(|_| "Node state lock poisoned".to_owned())?;
        link.prepare_catalog(&node_guard.runtime, &BTreeSet::new())
            .map_err(|error| error.to_string())?
    };
    link.send_catalog(prepared)
        .map_err(|error| error.to_string())?;
    let catalog = link.receive_catalog().map_err(|error| error.to_string())?;
    {
        let mut node_guard = node
            .lock()
            .map_err(|_| "Node state lock poisoned".to_owned())?;
        link.apply_catalog(&mut node_guard.runtime, catalog)
            .map_err(|error| error.to_string())?;
    }
    let capability_id = {
        let node_guard = node
            .lock()
            .map_err(|_| "Node state lock poisoned".to_owned())?;
        let peer = node_guard
            .runtime
            .snapshot()
            .peers
            .into_iter()
            .find(|peer| peer.id == peer_id)
            .ok_or_else(|| "authenticated peer catalog is absent".to_owned())?;
        CapabilityId::from_str(&capability_selector)
            .ok()
            .or_else(|| {
                peer.capabilities.values().find_map(|capability| {
                    (capability_class_label(&capability.class)
                        .eq_ignore_ascii_case(&capability_selector)
                        || capability
                            .display_name
                            .eq_ignore_ascii_case(&capability_selector))
                    .then_some(capability.id)
                })
            })
            .ok_or_else(|| "Capability selector is absent from the peer catalog".to_owned())?
    };
    let deadline = Instant::now() + Duration::from_secs(45);
    let (route_id, remote_port, worker) = loop {
        match start_remote_capability_route_with_data(
            &mut link,
            &node,
            capability_id,
            real_data.then_some(&plan),
            None,
            None,
        ) {
            Ok(Some(started)) => break started,
            Ok(None) => {
                if !wait_for_consent || Instant::now() >= deadline {
                    return Err("等待本机资源所有者确认超时；未启动输入".into());
                }
                let pending_route = node
                    .lock()
                    .map_err(|_| "Node state lock poisoned".to_owned())?
                    .runtime
                    .snapshot()
                    .routes
                    .into_iter()
                    .find(|route| {
                        route.session_id == link.session_id()
                            && route.source.capability_id == capability_id
                            && route.state == RouteState::Draft
                            && route.authorization == AuthorizationState::Pending
                    })
                    .ok_or("pending resource request disappeared")?;
                println!(
                    "CAPYIO_RESOURCE_CONSENT_PENDING route={} input_injected=false",
                    pending_route.id
                );
                {
                    let mut stdout = std::io::stdout();
                    let _ = std::io::Write::flush(&mut stdout);
                }
                thread::sleep(Duration::from_secs(1));
            }
            Err(error) => return Err(error),
        }
    };
    if real_data {
        if worker.is_none() {
            return Err("peer did not negotiate a real touchpad data connection".into());
        }
        println!("CAPYIO_TOUCHPAD_DATA_READY transport=mtls driver_installed=false");
        for sequence in 1..=data_seconds {
            thread::sleep(Duration::from_secs(1));
            if worker.as_ref().is_none_or(|worker| worker.is_finished()) {
                return Err("触控板数据接收器提前退出；不能判定实机验证通过".into());
            }
            if sequence % touchpad_lease::RENEW_INTERVAL.as_secs() == 0 {
                touchpad_lease::renew(&mut link, &node, route_id, remote_port)?;
                println!("CAPYIO_TOUCHPAD_LEASE_RENEWED elapsed_seconds={sequence}");
            }
            link.send_heartbeat(sequence, false)
                .map_err(|e| e.to_string())?;
            loop {
                match link.receive_control_message().map_err(|e| e.to_string())? {
                    ReceivedControlMessage::Heartbeat(heartbeat)
                        if heartbeat.acknowledgement && heartbeat.sequence == sequence =>
                    {
                        break;
                    }
                    ReceivedControlMessage::Catalog(catalog) => {
                        let mut node = node.lock().map_err(|_| "Node lock poisoned")?;
                        link.apply_catalog(&mut node.runtime, catalog)
                            .map_err(|e| e.to_string())?;
                    }
                    ReceivedControlMessage::Heartbeat(heartbeat) if !heartbeat.acknowledgement => {
                        link.send_heartbeat(heartbeat.sequence, true)
                            .map_err(|e| e.to_string())?;
                    }
                    _ => return Err("unexpected physical gate control response".into()),
                }
            }
        }
    }
    stop_remote_capability_route(&mut link, &node, route_id, remote_port)?;
    drop(worker);
    {
        let mut node_guard = node
            .lock()
            .map_err(|_| "Node state lock poisoned".to_owned())?;
        link.close_and_reconcile(&mut node_guard.runtime)
            .map_err(|error| error.to_string())?;
    }
    Ok(route_id)
}

#[cfg(not(windows))]
pub fn run_camera_broker_host(_requesting_user_sid: &str) -> Result<(), String> {
    Err("camera Broker host requires Windows".to_owned())
}

struct AppState {
    node: Arc<Mutex<DesktopNodeState>>,
    control_plane: Arc<Mutex<DesktopControlPlaneState>>,
    control_links: Arc<Mutex<BTreeMap<capyio_core::NodeId, ControlLinkController>>>,
    paired_listener: Mutex<Option<PairedListenerController>>,
    discovery_controller: Mutex<Option<DiscoveryController>>,
    local_shared_capabilities: Arc<Mutex<BTreeSet<CapabilityId>>>,
    physical_imu: PhysicalImuRoute,
    live_imu: Arc<Mutex<UiLiveImu>>,
    live_imu_controller: Mutex<Option<LiveImuController>>,
    gamepad_lab: Arc<Mutex<GamepadLab>>,
    gamepad_worker: GamepadProjectionWorker,
    windows_gamepad_preflight_running: AtomicBool,
    audio_share: Arc<Mutex<AudioShareQuickAction>>,
    microphone: Arc<Mutex<MicrophoneQuickAction>>,
    audio_worker: AudioQuickActionWorker,
    android_receivers: Arc<Mutex<android_receivers::AndroidReceiverActions>>,
}

/// Process-owned Node state. `DemoLab` is only a deterministic bootstrap source;
/// long-lived platform workers and future authenticated control connections share
/// this Runtime directly instead of depending on the test fixture wrapper.
struct DesktopNodeState {
    runtime: NodeRuntime,
    bootstrap_session_id: SessionId,
    demo_routes: DemoRoutes,
}

/// Host-owned control-plane inventory. Socket listeners, OS credential loading
/// and authenticated connections will update this owner in later slices; the
/// UI only receives its bounded observation snapshot.
struct DesktopControlPlaneState {
    clock: Instant,
    discovery_ingress: DiscoveryIngress,
    paired_peers: PairedPeerDirectory,
    discovery_listening: bool,
    credential_store_ready: bool,
    credential_store_failed: bool,
    authenticated_connection_count: usize,
    catalog_exchange_active: bool,
    pairing_store: Option<WindowsPairingStore>,
}

struct ResolvedControlDial {
    candidate: PairedControlCandidate,
    display_name: String,
    store: WindowsPairingStore,
}

impl DesktopControlPlaneState {
    fn new(local_node_id: capyio_core::NodeId) -> Result<Self, String> {
        Ok(Self {
            clock: Instant::now(),
            discovery_ingress: DiscoveryIngress::new(local_node_id)
                .map_err(|error| error.to_string())?,
            paired_peers: PairedPeerDirectory::new(local_node_id)
                .map_err(|error| error.to_string())?,
            discovery_listening: false,
            credential_store_ready: false,
            credential_store_failed: false,
            authenticated_connection_count: 0,
            catalog_exchange_active: false,
            pairing_store: None,
        })
    }

    fn attach_pairing_store(&mut self, store: WindowsPairingStore) -> Result<(), String> {
        let directory = store.load_directory().map_err(|error| error.to_string())?;
        self.paired_peers = directory;
        self.pairing_store = Some(store);
        self.credential_store_ready = true;
        self.credential_store_failed = false;
        Ok(())
    }

    fn attach_default_pairing_store(&mut self, local_node_id: capyio_core::NodeId) {
        let result = WindowsPairingStore::default_for_user(local_node_id)
            .map_err(|error| error.to_string())
            .and_then(|store| self.attach_pairing_store(store));
        if result.is_err() {
            self.credential_store_ready = false;
            self.credential_store_failed = true;
            self.pairing_store = None;
        }
    }

    fn refresh_pairing_directory(&mut self) -> Result<(), String> {
        let store = self
            .pairing_store
            .clone()
            .ok_or_else(|| "pairing credential store is unavailable".to_owned())?;
        match store.load_directory() {
            Ok(directory) => {
                self.paired_peers = directory;
                self.credential_store_ready = true;
                self.credential_store_failed = false;
                Ok(())
            }
            Err(error) => {
                self.credential_store_ready = false;
                self.credential_store_failed = true;
                // Never dial with cached trust after a failed refresh.
                Err(format!("pairing directory refresh failed: {error}"))
            }
        }
    }

    fn resolve_control_dial(
        &mut self,
        peer_id: NodeId,
        now_ms: u64,
    ) -> Result<ResolvedControlDial, String> {
        self.refresh_pairing_directory()?;
        self.discovery_ingress.expire(now_ms);
        let candidate = self
            .discovery_ingress
            .candidates()
            .find(|candidate| candidate.node_id == peer_id)
            .copied()
            .ok_or_else(|| "selected discovery candidate is absent or expired".to_owned())?;
        let CandidateTrust::Paired(candidate) = self.paired_peers.classify(candidate, now_ms)
        else {
            return Err("selected discovery candidate is not actively paired".to_owned());
        };
        let display_name = self
            .paired_peers
            .peers()
            .find(|peer| peer.node_id == peer_id)
            .map(|peer| peer.display_name.clone())
            .ok_or_else(|| "paired peer metadata is unavailable".to_owned())?;
        let store = self
            .pairing_store
            .clone()
            .ok_or_else(|| "pairing credential store is unavailable".to_owned())?;
        Ok(ResolvedControlDial {
            candidate,
            display_name,
            store,
        })
    }

    fn resolve_manual_control_dial(
        &mut self,
        peer_id: NodeId,
        endpoint: SocketAddr,
    ) -> Result<ResolvedControlDial, String> {
        self.refresh_pairing_directory()?;
        let peer = self
            .paired_peers
            .peers()
            .find(|peer| peer.node_id == peer_id)
            .ok_or_else(|| "manual endpoint belongs to an unpaired Node".to_owned())?;
        if !matches!(peer.state, PairingState::Active) {
            return Err("manual endpoint belongs to a revoked Node".to_owned());
        }
        let store = self
            .pairing_store
            .clone()
            .ok_or_else(|| "pairing credential store is unavailable".to_owned())?;
        Ok(ResolvedControlDial {
            candidate: PairedControlCandidate {
                node_id: peer_id,
                endpoint,
                server_name: peer.server_name.clone(),
                credential_handle: peer.credential_handle.clone(),
                peer_certificate_sha256: peer.peer_certificate_sha256,
                instance_nonce: 0,
            },
            display_name: peer.display_name.clone(),
            store,
        })
    }
}

impl DesktopNodeState {
    fn production() -> Result<Self, String> {
        Self::with_local_identity(desktop_identity::for_current_user()?)
    }

    /// Keep the compatibility fixture catalogs, but bind their local endpoints
    /// to the account's persisted Node before installing any real Adapter.
    fn with_local_identity(local_node_id: NodeId) -> Result<Self, String> {
        if local_node_id.as_uuid().is_nil() {
            return Err("desktop Node identity cannot be nil".into());
        }
        let lab = DemoLab::new().map_err(|error| error.to_string())?;
        let snapshot = lab.runtime.snapshot();
        let previous_id = snapshot.local_node.id;
        let mut local = snapshot.local_node;
        local.id = local_node_id;
        if snapshot.peers.iter().any(|peer| peer.id == local_node_id) {
            return Err("desktop Node identity conflicts with the compatibility peer".into());
        }
        let mut runtime = NodeRuntime::new(local).map_err(|error| error.to_string())?;
        for peer in snapshot.peers {
            let online = peer.online_state == OnlineState::Online;
            runtime
                .register_peer(peer, online)
                .map_err(|error| error.to_string())?;
        }
        for session in snapshot.sessions {
            runtime
                .open_session_with_id(session.id, session.remote_node_id)
                .map_err(|error| error.to_string())?;
        }
        for mut route in snapshot.routes {
            if route.source.node_id == previous_id {
                route.source.node_id = local_node_id;
            }
            if route.sink.node_id == previous_id {
                route.sink.node_id = local_node_id;
            }
            runtime
                .create_route_with_id(
                    route.id,
                    route.session_id,
                    route.source,
                    route.sink,
                    route.backend,
                )
                .map_err(|error| error.to_string())?;
        }
        Ok(Self {
            runtime,
            bootstrap_session_id: lab.session_id,
            demo_routes: lab.routes,
        })
    }

    #[cfg(test)]
    fn demo() -> Result<Self, String> {
        let lab = DemoLab::new().map_err(|error| error.to_string())?;
        Ok(Self {
            runtime: lab.runtime,
            bootstrap_session_id: lab.session_id,
            demo_routes: lab.routes,
        })
    }

    fn set_demo_route_active(
        &mut self,
        route_id: RouteId,
        active: bool,
        now_ms: u64,
    ) -> Result<(), String> {
        if !self.demo_routes.all().contains(&route_id) {
            return Err("Route is not controlled by the deterministic demo".to_owned());
        }
        self.runtime
            .set_route_active(route_id, active, now_ms)
            .map_err(|error| error.to_string())
    }
}

struct AtomicSingleFlight<'a> {
    flag: &'a AtomicBool,
}

impl<'a> AtomicSingleFlight<'a> {
    fn acquire(flag: &'a AtomicBool, busy_message: &'static str) -> Result<Self, String> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| busy_message.to_owned())?;
        Ok(Self { flag })
    }
}

impl Drop for AtomicSingleFlight<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        if let Ok(listener) = self.paired_listener.get_mut()
            && let Some(listener) = listener.take()
        {
            listener.stop_and_join();
        }
        if let Ok(controller) = self.discovery_controller.get_mut()
            && let Some(controller) = controller.take()
        {
            controller.stop.store(true, Ordering::Release);
            let _ = controller.worker.join();
        }
        if let Ok(controller) = self.live_imu_controller.get_mut()
            && let Some(controller) = controller.take()
        {
            controller.stop.store(true, Ordering::Release);
            let _ = controller.worker.join();
        }
        self.audio_worker.stop.store(true, Ordering::Release);
        if let Some(worker) = self.audio_worker.worker.take() {
            let _ = worker.join();
        }
        self.gamepad_worker.stop.store(true, Ordering::Release);
        if let Some(worker) = self.gamepad_worker.worker.take() {
            let _ = worker.join();
        }
        if let Ok(mut links) = self.control_links.lock() {
            for (_, controller) in std::mem::take(&mut *links) {
                let _ = controller.stop_and_join();
            }
        }
        if let (Ok(mut node), Ok(mut gamepad)) = (self.node.lock(), self.gamepad_lab.lock()) {
            let _ = gamepad.stop_windows_projection(&mut node.runtime);
        }
        if let Ok(mut audio_share) = self.audio_share.lock()
            && let Ok(mut node) = self.node.lock()
        {
            audio_share.shutdown(&mut node.runtime);
        }
        if let Ok(mut microphone) = self.microphone.lock()
            && let Ok(mut node) = self.node.lock()
        {
            microphone.shutdown(&mut node.runtime);
        }
        if let Ok(mut receivers) = self.android_receivers.lock() {
            receivers.shutdown();
        }
    }
}

struct LiveImuController {
    stop: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

struct DiscoveryController {
    stop: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

struct PairedListenerController {
    stop: Arc<AtomicBool>,
    worker: JoinHandle<()>,
    peer_id: NodeId,
    local_addr: SocketAddr,
}

struct PairedListenerContext {
    gamepad_lab: Arc<Mutex<GamepadLab>>,
    android_receivers: Arc<Mutex<android_receivers::AndroidReceiverActions>>,
    node: Arc<Mutex<DesktopNodeState>>,
    control_plane: Arc<Mutex<DesktopControlPlaneState>>,
    links: Arc<Mutex<BTreeMap<NodeId, ControlLinkController>>>,
    selected: Arc<Mutex<BTreeSet<CapabilityId>>>,
}

impl PairedListenerController {
    fn stop_and_join(self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.worker.join();
    }
}

enum ControlLinkCommand {
    StartDisplay { selection: capyio_protocol::v1::DisplayStreamSelection, automatic: bool, reply: mpsc::Sender<Result<(), String>> },
    StopDisplay { reply: mpsc::Sender<Result<(), String>> },
    StartController { mode: controller_workflow::ControllerMode, reply: mpsc::Sender<Result<(), String>> },
    StopController { reply: mpsc::Sender<Result<(), String>> },
    ResolveController { route: RouteId, allow: bool, remember: bool, reply: mpsc::Sender<Result<(), String>> },
    Publish,
    StartRemoteCapability {
        capability_id: CapabilityId,
        reply: mpsc::Sender<Result<(), String>>,
    },
    StopRemoteCapability {
        capability_id: CapabilityId,
        reply: mpsc::Sender<Result<(), String>>,
    },
    Stop,
}

/// Owns one authenticated control transport after the initial catalog exchange.
/// The socket never enters a Tauri command or snapshot path.
struct ControlLinkController {
    active: Arc<AtomicBool>,
    commands: SyncSender<ControlLinkCommand>,
    worker: Option<JoinHandle<Result<(), String>>>,
}

fn receive_route_status_for(
    link: &mut CatalogControlLink,
    node: &Arc<Mutex<DesktopNodeState>>,
    route_id: RouteId,
) -> Result<Route, String> {
    receive_route_status_details_for(link, node, route_id).map(|status| status.route)
}

fn receive_route_status_details_for(
    link: &mut CatalogControlLink,
    node: &Arc<Mutex<DesktopNodeState>>,
    route_id: RouteId,
) -> Result<capyio_protocol::ValidatedRouteStatus, String> {
    for _ in 0..8 {
        match link
            .receive_control_message()
            .map_err(|error| error.to_string())?
        {
            ReceivedControlMessage::RouteStatus(status) if status.route.id == route_id => {
                let peer_route = status.route.clone();
                let mut node = node
                    .lock()
                    .map_err(|_| "Node state lock poisoned".to_owned())?;
                link.apply_route_status(&mut node.runtime, &status, false)
                    .map_err(|error| error.to_string())?;
                if let AuthorizationState::Authorized { expires_at_ms } = peer_route.authorization {
                    if node
                        .runtime
                        .route(peer_route.id)
                        .map_err(|e| e.to_string())?
                        .authorization
                        == AuthorizationState::Pending
                    {
                        node.runtime
                            .authorize_route(peer_route.id, expires_at_ms)
                            .map_err(|e| e.to_string())?;
                    }
                    link.apply_route_status(&mut node.runtime, &status, true)
                        .map_err(|e| e.to_string())?;
                }
                if peer_route.authorization == AuthorizationState::Denied {
                    node.runtime
                        .deny_pending_route(peer_route.id)
                        .map_err(|e| e.to_string())?;
                }
                return Ok(status);
            }
            ReceivedControlMessage::Catalog(catalog) => {
                let mut node = node
                    .lock()
                    .map_err(|_| "Node state lock poisoned".to_owned())?;
                link.apply_catalog(&mut node.runtime, catalog)
                    .map_err(|error| error.to_string())?;
            }
            ReceivedControlMessage::Heartbeat(heartbeat) if !heartbeat.acknowledgement => {
                link.send_heartbeat(heartbeat.sequence, true)
                    .map_err(|error| error.to_string())?;
            }
            ReceivedControlMessage::ControllerSettingsState(value) => {
                controller_settings::received(&link.peer_node_id().to_string(), &link.session_id().to_string(), value);
            }
            ReceivedControlMessage::RouteStatus(status) => {
                control_exchange::apply_intervening_route(link, node, &status)?;
            }
            ReceivedControlMessage::DisplaySessionControl(value) => {
                display_workflow::defer_message(link.session_id(), value)?;
            }
            _ => return Err("peer returned an unexpected Route control message".to_owned()),
        }
    }
    Err("peer Route response limit exceeded".to_owned())
}

enum ResourceDataWorker {
    Touchpad(touchpad_data::TouchpadDataWorker),
    Haptics(haptics_data::HapticsDataWorker),
}
impl ResourceDataWorker {
    fn is_finished(&self) -> bool { match self {
        Self::Touchpad(worker) => worker.is_finished(), Self::Haptics(worker) => worker.is_finished(),
    } }
}
type StartedRemoteRoute = (RouteId, PortRef, Option<ResourceDataWorker>);

fn start_remote_capability_route_with_data(
    link: &mut CatalogControlLink,
    node: &Arc<Mutex<DesktopNodeState>>,
    capability_id: CapabilityId,
    dial: Option<&ResolvedControlDial>,
    gamepad: Option<&Arc<Mutex<GamepadLab>>>,
    selected: Option<&Arc<Mutex<BTreeSet<CapabilityId>>>>,
) -> Result<Option<StartedRemoteRoute>, String> {
    let request_time = unix_now_ms()?;
    let reverse_haptics = node.lock().map_err(|_| "Node lock poisoned")?.runtime.snapshot().peers.iter()
        .find(|peer| peer.id == link.peer_node_id()).and_then(|peer| peer.capabilities.get(&capability_id))
        .is_some_and(|cap| cap.class == CapabilityClass::Haptics && cap.ports.values().any(|port|
            port.direction == PortDirection::Sink && port.profile == capyio_core::ProfileId::haptics_feedback_v1()));
    if reverse_haptics {
        if gamepad.ok_or("振动需要桌面手柄宿主")?.lock().map_err(|_| "gamepad lock poisoned")?.feedback_motors().is_none() {
            return Err("请先启动 DS4 或 Xbox 手柄，再申请游戏振动".into());
        }
        let outgoing = {
            let mut node = node.lock().map_err(|_| "Node lock poisoned")?;
            haptics_data::install_catalog(&mut node.runtime)?;
            let mut selected = selected.ok_or("振动 Source 发布上下文缺失")?.lock().map_err(|_| "publication lock poisoned")?;
            selected.insert(CapabilityId::from_str(haptics_data::CAPABILITY).map_err(|e| e.to_string())?);
            link.prepare_catalog(&node.runtime, &selected).map_err(|e| e.to_string())?
        };
        link.send_catalog(outgoing).map_err(|e| e.to_string())?;
    }
    let (route, remote_port) = {
        let mut node = node
            .lock()
            .map_err(|_| "Node state lock poisoned".to_owned())?;
        let snapshot = node.runtime.snapshot();
        let peer = snapshot
            .peers
            .iter()
            .find(|peer| peer.id == link.peer_node_id())
            .ok_or_else(|| "authenticated peer catalog is unavailable".to_owned())?;
        let capability = peer
            .capabilities
            .get(&capability_id)
            .ok_or_else(|| "selected remote Capability is no longer published".to_owned())?;
        let source = capability
            .ports
            .values()
            .find(|port| port.direction == if reverse_haptics { PortDirection::Sink } else { PortDirection::Source })
            .ok_or_else(|| "selected remote Capability has no Source Port".to_owned())?;
        native_audio_route::require_product_data_path(&source.profile)?;
        if source.profile == capyio_core::ProfileId::touchpad_frames_v1() && dial.is_some() {
            touchpad_data::preflight_projection()?;
        }
        let remote_port = PortRef {
            node_id: peer.id,
            capability_id,
            port_id: source.id,
        };
        let local_port = snapshot
            .local_node
            .capabilities
            .values()
            .flat_map(|capability| {
                capability
                    .ports
                    .values()
                    .map(move |port| (capability.id, port))
            })
            .find(|(_, port)| {
                port.direction == if reverse_haptics { PortDirection::Source } else { PortDirection::Sink }
                    && port.profile == source.profile
                    && port.interoperability_mode == source.interoperability_mode
                    && port
                        .formats
                        .iter()
                        .any(|format| source.formats.contains(format))
                    && port
                        .qos_modes
                        .iter()
                        .any(|mode| source.qos_modes.contains(mode))
            })
            .map(|(capability_id, port)| PortRef {
                node_id: snapshot.local_node.id,
                capability_id,
                port_id: port.id,
            })
            .ok_or_else(|| {
                if capability.class == CapabilityClass::Touchpad {
                    return "Windows 触控板接收器尚未接入此远程资源协议；当前演示 Sink 不能代替真实接收器。请勿将目录已连接当作触控板已就绪。".to_owned();
                }
                format!(
                    "Windows has no compatible Sink for {}/{}",
                    source.profile.name, source.profile.major
                )
            })?;
        let (route_source, route_sink) = if reverse_haptics { (local_port, remote_port) } else { (remote_port, local_port) };
        let mut last_error = None;
        let mut route_id = snapshot.routes.iter().find(|route| {
            route.session_id == link.session_id() && route.source == route_source && route.sink == route_sink
                && route.state == RouteState::Draft
                && matches!(route.authorization, AuthorizationState::Pending | AuthorizationState::Authorized { .. })
                && !matches!(route.authorization, AuthorizationState::Authorized { expires_at_ms: Some(expiry) } if expiry <= request_time.saturating_add(1_000))
        }).map(|route| route.id);
        for backend in [
            RouteBackend::CapyDataPlane,
            RouteBackend::AdapterManaged,
            RouteBackend::ExternalProtocol,
        ] {
            if route_id.is_some() {
                break;
            }
            match node
                .runtime
                .create_route(link.session_id(), route_source, route_sink, backend)
            {
                Ok(created) => {
                    route_id = Some(created);
                    break;
                }
                Err(error) => last_error = Some(error.to_string()),
            }
        }
        let route_id = route_id.ok_or_else(|| {
            last_error.unwrap_or_else(|| "no compatible Route backend".to_owned())
        })?;
        (
            node.runtime
                .route(route_id)
                .map_err(|error| error.to_string())?
                .clone(),
            remote_port,
        )
    };
    link.send_route_status(&route)
        .map_err(|error| error.to_string())?;
    let accepted = receive_route_status_for(link, node, route.id)?;
    if accepted.authorization == AuthorizationState::Pending {
        return Ok(None);
    }
    if !matches!(
        accepted.authorization,
        AuthorizationState::Authorized { .. }
    ) {
        return Err("平板已拒绝或请求已过期，未申请占用、未启动硬件。".to_owned());
    }
    let lease_ttl = touchpad_lease::ttl(&accepted.authorization, unix_now_ms()?)?;
    let request_id = link
        .send_port_lease_request(route.id, remote_port, PortLeaseAction::Acquire, lease_ttl)
        .map_err(|error| error.to_string())?;
    let response = control_exchange::receive_lease(link, node, request_id, route.id, remote_port)?;
    if !matches!(
        response.outcome,
        PortLeaseOutcome::Acquired | PortLeaseOutcome::Renewed
    ) {
        return Err(match response.outcome {
            PortLeaseOutcome::Conflict => "remote hardware is already occupied".to_owned(),
            _ => "remote node denied the hardware lease".to_owned(),
        });
    }
    if route.profile == capyio_core::ProfileId::touchpad_frames_v1() && dial.is_none() {
        // Consent-only diagnostic: do not request or open a real data endpoint.
        return Ok(Some((route.id, remote_port, None)));
    }
    link.send_route_command(route.id, RouteCommandAction::Start)
        .map_err(|error| error.to_string())?;
    let status = receive_route_status_details_for(link, node, route.id)?;
    let remote = status.route;
    if let Some(offer) = status.haptics_data {
        let worker = haptics_data::start(node.clone(), gamepad.ok_or("gamepad host missing")?.clone(),
            dial.ok_or("haptics data requires a paired endpoint")?, link.tls_binding(), remote, offer);
        return match worker {
            Ok(worker) => Ok(Some((route.id, remote_port, Some(ResourceDataWorker::Haptics(worker))))),
            Err(error) => { let _ = stop_remote_capability_route(link, node, route.id, remote_port); Err(error) }
        };
    }
    if let Some(offer) = status.touchpad_data {
        let dial = dial.ok_or("触控板返回真实数据端口；当前诊断模式不会打开输入设备")?;
        let worker = touchpad_data::start(node.clone(), dial, link.tls_binding(), remote, offer);
        return match worker {
            Ok(worker) => Ok(Some((route.id, remote_port, Some(ResourceDataWorker::Touchpad(worker))))),
            Err(error) => {
                let _ = stop_remote_capability_route(link, node, route.id, remote_port);
                Err(error)
            }
        };
    }
    if route.profile == capyio_core::ProfileId::touchpad_frames_v1() || reverse_haptics {
        let _ = stop_remote_capability_route(link, node, route.id, remote_port);
        return Err(
            "对端没有返回加密触控数据端点，请更新两端软件；未将逻辑连接当作输入就绪。".into(),
        );
    }
    if remote.state != RouteState::Active {
        return Err("remote Route did not become active".to_owned());
    }
    let now_ms = unix_now_ms()?;
    node.lock()
        .map_err(|_| "Node state lock poisoned".to_owned())?
        .runtime
        .set_route_active(route.id, true, now_ms)
        .map_err(|error| error.to_string())?;
    Ok(Some((route.id, remote_port, None)))
}

fn stop_remote_capability_route(
    link: &mut CatalogControlLink,
    node: &Arc<Mutex<DesktopNodeState>>,
    route_id: RouteId,
    remote_port: PortRef,
) -> Result<(), String> {
    // Tell the Source why its channel is closing before interrupting data I/O.
    link.send_route_command(route_id, RouteCommandAction::Stop)
        .map_err(|error| error.to_string())?;
    let stopped = receive_route_status_for(link, node, route_id)?;
    let request_id = link
        .send_port_lease_request(route_id, remote_port, PortLeaseAction::Release, 0)
        .map_err(|error| error.to_string())?;
    let response = control_exchange::receive_lease(link, node, request_id, route_id, remote_port)?;
    if response.outcome != PortLeaseOutcome::Released
        && !(response.outcome == PortLeaseOutcome::Denied && stopped.state == RouteState::Stopped)
    {
        return Err("remote node did not release the hardware lease".to_owned());
    }
    node.lock()
        .map_err(|_| "Node state lock poisoned".to_owned())?
        .runtime
        .set_route_active(route_id, false, unix_now_ms()?)
        .map_err(|error| error.to_string())
}

fn cancel_pending_remote_route(
    link: &mut CatalogControlLink,
    node: &Arc<Mutex<DesktopNodeState>>,
    route_id: RouteId,
) -> Result<(), String> {
    link.send_route_command(route_id, RouteCommandAction::Stop)
        .map_err(|e| e.to_string())?;
    receive_route_status_for(link, node, route_id)?;
    let mut node = node.lock().map_err(|_| "Node state lock poisoned")?;
    if node
        .runtime
        .route(route_id)
        .map_err(|e| e.to_string())?
        .authorization
        == AuthorizationState::Pending
    {
        node.runtime
            .deny_pending_route(route_id)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn get_controller_use(state: State<'_, AppState>) -> Result<Option<controller_workflow::UiControllerUse>, String> {
    Ok(state.gamepad_lab.lock().map_err(|_| "gamepad lock poisoned")?.workflow.snapshot())
}

#[tauri::command]
fn start_controller_use(state: State<'_, AppState>, peer_node_id: String, mode: controller_workflow::ControllerMode) -> Result<(), String> {
    let peer = NodeId::from_str(&peer_node_id).map_err(|e| e.to_string())?;
    let (reply, receive) = mpsc::channel();
    {
        let links = state.control_links.lock().map_err(|_| "control links lock poisoned")?;
        let link = links.get(&peer).filter(|link| link.active.load(Ordering::Acquire)).ok_or("请先连接已信任节点")?;
        link.commands.try_send(ControlLinkCommand::StartController { mode, reply }).map_err(|_| "控制连接正忙，请稍后重试")?;
    }
    receive.recv_timeout(Duration::from_secs(20)).map_err(|_| "手柄启动请求超时")?
}

#[tauri::command]
fn stop_controller_use(state: State<'_, AppState>) -> Result<(), String> {
    let peer = state.gamepad_lab.lock().map_err(|_| "gamepad lock poisoned")?.workflow.peer();
    let Some(peer) = peer else { return Ok(()) };
    let (reply, receive) = mpsc::channel();
    {
        let links = state.control_links.lock().map_err(|_| "control links lock poisoned")?;
        let link = links.get(&peer).filter(|link| link.active.load(Ordering::Acquire)).ok_or("节点已断开，后台会清理手柄")?;
        link.commands.try_send(ControlLinkCommand::StopController { reply }).map_err(|_| "控制连接正忙，请稍后重试")?;
    }
    receive.recv_timeout(Duration::from_secs(20)).map_err(|_| "手柄停止请求超时")?
}

#[tauri::command]
fn get_resource_requests() -> Result<Vec<controller_control::ResourceRequest>, String> { controller_control::pending() }

#[tauri::command]
fn resolve_resource_request(state: State<'_, AppState>, route_id: String, allow: bool, remember: bool) -> Result<(), String> {
    let route = RouteId::from_str(&route_id).map_err(|e| e.to_string())?;
    let request = controller_control::pending()?.into_iter().find(|r| r.route_id == route).ok_or("资源请求已结束")?;
    let (reply, receive) = mpsc::channel();
    {
        let links = state.control_links.lock().map_err(|_| "control links lock poisoned")?;
        let link = links.get(&request.peer_node_id).ok_or("节点已断开")?;
        link.commands.try_send(ControlLinkCommand::ResolveController { route, allow, remember, reply }).map_err(|_| "控制连接正忙，请稍后重试")?;
    }
    receive.recv_timeout(Duration::from_secs(20)).map_err(|_| "资源授权请求超时")?
}

fn unix_now_ms() -> Result<u64, String> {
    let value = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before Unix epoch".to_owned())?
        .as_millis();
    u64::try_from(value).map_err(|_| "system clock exceeds Runtime range".to_owned())
}

impl ControlLinkController {
    fn spawn(
        mut link: CatalogControlLink,
        node: Arc<Mutex<DesktopNodeState>>,
        control_plane: Arc<Mutex<DesktopControlPlaneState>>,
        local_shared_capabilities: Arc<Mutex<BTreeSet<CapabilityId>>>,
        dial: ResolvedControlDial,
        gamepad_lab: Arc<Mutex<GamepadLab>>,
        android_receivers: Arc<Mutex<android_receivers::AndroidReceiverActions>>,
    ) -> Result<Self, String> {
        let active = Arc::new(AtomicBool::new(true));
        let worker_active = Arc::clone(&active);
        let (commands, receiver) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("capyio-control-link".to_owned())
            .spawn(move || {
                let mut sequence = 1_u64;
                let mut outcome = Ok(());
                let mut managed_routes = BTreeMap::<CapabilityId, (RouteId, PortRef)>::new();
                let mut data_workers =
                    BTreeMap::<CapabilityId, ResourceDataWorker>::new();
                let mut pending_routes = BTreeMap::<CapabilityId, (RouteId, Instant)>::new();
                let mut next_renewal = Instant::now() + touchpad_lease::RENEW_INTERVAL;
                let mut advertised_controller = None;
                let mut controller_endpoint_announced = false;
                let mut controller = controller_control::Coordinator::default();
                let mut audio = native_audio_route::Coordinator::default();
                let mut camera = camera_route::Coordinator::default();
                let mut display = display_workflow::Coordinator::default();
                let mut controller_feedback = None::<CapabilityId>;
                let settings_node = link.peer_node_id().to_string();
                let settings_session = link.session_id().to_string();
                controller_settings::connected(&settings_node, &settings_session);
                loop {
                    audio.tick(&mut link, &node, &dial);
                    camera.tick(&mut link, &node, &android_receivers, &dial);
                    display.tick(&mut link, &node, &dial);
                    if controller_feedback.is_some() && gamepad_lab.lock().is_ok_and(|lab| lab.workflow.peer() != Some(link.peer_node_id()) || lab.workflow.snapshot().is_none_or(|s| matches!(s.status, "idle" | "failed" | "stopping"))) {
                        if let Some(capability) = controller_feedback.take() {
                            if let Some((route, _)) = pending_routes.remove(&capability) { let _ = cancel_pending_remote_route(&mut link, &node, route); }
                            data_workers.remove(&capability);
                            if let Some((route, port)) = managed_routes.remove(&capability) { let _ = stop_remote_capability_route(&mut link, &node, route, port); }
                        }
                    }
                    if let Err(error) = controller.tick(&mut link, &node, &gamepad_lab, &dial) {
                        let _ = controller.stop(&mut link, &node, &gamepad_lab);
                        if let Ok(mut lab) = gamepad_lab.lock() { lab.workflow.fail(error); }
                    }
                    if !controller.feedback_requested && gamepad_lab.lock().is_ok_and(|lab| lab.workflow.peer() == Some(link.peer_node_id()) && lab.workflow.snapshot().is_some_and(|s| s.status == "active" && s.mode != controller_workflow::ControllerMode::Dsu)) {
                        controller.feedback_requested = true;
                        let capability = node.lock().ok().and_then(|state| {
                            let snapshot = state.runtime.snapshot();
                            let candidates: Vec<_> = snapshot.peers.iter().filter(|p| p.id == link.peer_node_id()).flat_map(|p| p.capabilities.values()).filter(|c| c.class == CapabilityClass::Haptics && c.ports.values().any(|p| p.direction == PortDirection::Sink && p.profile == capyio_core::ProfileId::haptics_feedback_v1())).map(|c| c.id).collect();
                            (candidates.len() == 1).then(|| candidates[0])
                        });
                        if let Some(capability) = capability.filter(|capability| !managed_routes.contains_key(capability) && !pending_routes.contains_key(capability)) {
                            match start_remote_capability_route_with_data(&mut link, &node, capability, Some(&dial), Some(&gamepad_lab), Some(&local_shared_capabilities)) {
                                Ok(Some((route, port, worker))) => { controller_feedback = Some(capability); managed_routes.insert(capability, (route, port)); if let Some(worker) = worker { data_workers.insert(capability, worker); } }
                                Ok(None) => {
                                    if let Some(route) = node.lock().ok().and_then(|state| state.runtime.snapshot().routes.into_iter().find(|r| r.session_id == link.session_id() && r.sink.capability_id == capability && r.authorization == AuthorizationState::Pending && r.state == RouteState::Draft)) {
                                        pending_routes.insert(capability, (route.id, Instant::now() + Duration::from_secs(60)));
                                        controller_feedback = Some(capability);
                                    }
                                }
                                Err(_) => {} // Optional feedback never grants itself or breaks working input.
                            }
                        }
                    }
                    let endpoint_result = (|| -> Result<(), String> {
                        if let Some(request) = controller_settings::outgoing(&settings_node, &settings_session) {
                            link.send_controller_settings_request(request).map_err(|error| error.to_string())?;
                        }
                        let controller_endpoint = {
                            let lab = gamepad_lab.lock().map_err(|_| "gamepad state lock poisoned")?;
                            if lab.workflow.peer().is_none_or(|peer| peer == link.peer_node_id()) { lab.controller_receiver_endpoint() } else { None }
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
                    let finished: Vec<_> = data_workers
                        .iter()
                        .filter(|(_, worker)| worker.is_finished())
                        .map(|(capability, _)| *capability)
                        .collect();
                    for capability in finished {
                        data_workers.remove(&capability);
                        if let Some((route, port)) = managed_routes.remove(&capability) {
                            let _ = stop_remote_capability_route(&mut link, &node, route, port);
                        }
                    }
                    if Instant::now() >= next_renewal {
                        for capability in data_workers.keys().copied().collect::<Vec<_>>() {
                            if let Some((route, port)) = managed_routes.get(&capability).copied()
                                && let Err(error) =
                                    touchpad_lease::renew(&mut link, &node, route, port)
                            {
                                data_workers.remove(&capability);
                                managed_routes.remove(&capability);
                                match error {
                                    touchpad_lease::RenewError::Link(error) => {
                                        outcome = Err(error);
                                        break;
                                    }
                                    touchpad_lease::RenewError::Lease(error) => {
                                        if let Err(stop_error) = stop_remote_capability_route(
                                            &mut link, &node, route, port,
                                        ) {
                                            outcome = Err(stop_error);
                                            break;
                                        }
                                        touchpad_data::report_lease_failure(
                                            &node, route, port, error,
                                        );
                                    }
                                }
                            }
                        }
                        if outcome.is_err() {
                            break;
                        }
                        next_renewal = Instant::now() + touchpad_lease::RENEW_INTERVAL;
                    }
                    // Consent polling runs on the existing control owner, not the UI
                    // thread. Reuse the exact proposal; denial never creates a retry.
                    let pending: Vec<_> = pending_routes
                        .iter()
                        .map(|(capability, value)| (*capability, *value))
                        .collect();
                    for (capability, (route, deadline)) in pending {
                        // Pending feedback belongs to the projection, not the WebView.
                        // A late consent must not revive feedback after projection stop.
                        let is_gamepad_feedback = node.lock().is_ok_and(|node| {
                            node.runtime.route(route).is_ok_and(|route| {
                                route.source.capability_id.to_string() == haptics_data::CAPABILITY
                            })
                        });
                        let projection_stopped = is_gamepad_feedback
                            && gamepad_lab.lock().map_or(true, |lab| lab.feedback_motors().is_none());
                        if Instant::now() >= deadline || projection_stopped {
                            pending_routes.remove(&capability);
                            let _ = cancel_pending_remote_route(&mut link, &node, route);
                            continue;
                        }
                        match start_remote_capability_route_with_data(
                            &mut link,
                            &node,
                            capability,
                            Some(&dial),
                            Some(&gamepad_lab),
                            Some(&local_shared_capabilities),
                        ) {
                            Ok(None) => {}
                            Ok(Some((route, port, worker))) => {
                                pending_routes.remove(&capability);
                                managed_routes.insert(capability, (route, port));
                                if let Some(worker) = worker {
                                    data_workers.insert(capability, worker);
                                }
                            }
                            Err(_) => {
                                pending_routes.remove(&capability);
                                let _ = cancel_pending_remote_route(&mut link, &node, route);
                            }
                        }
                    }
                    match receiver.recv_timeout(Duration::from_millis(500)) {
                        Ok(ControlLinkCommand::StartDisplay { selection, automatic, reply }) => {
                            let result = (|| -> Result<(), String> {
                                // This explicit local Start publishes only this additionally
                                // selected resource for this connection; it does not overwrite
                                // the user's persisted publication selection.
                                let mut selected = local_shared_capabilities.lock().map_err(|_| "publication lock poisoned")?.clone();
                                selected.insert(display_workflow::source().0);
                                let prepared = link.prepare_catalog(&node.lock().map_err(|_| "node lock poisoned")?.runtime, &selected).map_err(|e|e.to_string())?;
                                link.send_catalog(prepared).map_err(|e|e.to_string())?;
                                display.begin(&mut link, &node, &dial, selection, automatic, None)
                            })();
                            let _ = reply.send(result); continue;
                        }
                        Ok(ControlLinkCommand::StopDisplay { reply }) => {
                            let result = display.stop(&mut link, &node, true);
                            let _ = reply.send(result); continue;
                        }
                        Ok(ControlLinkCommand::StartController { mode, reply }) => {
                            let result = controller.begin(&mut link, &node, &gamepad_lab, mode);
                            if let Err(error) = &result { let _ = controller.stop(&mut link, &node, &gamepad_lab); if let Ok(mut lab) = gamepad_lab.lock() { lab.workflow.fail(error.clone()); } }
                            let _ = reply.send(result); continue;
                        }
                        Ok(ControlLinkCommand::StopController { reply }) => {
                            let result = controller.stop(&mut link, &node, &gamepad_lab);
                            let _ = reply.send(result); continue;
                        }
                        Ok(ControlLinkCommand::ResolveController { route, allow, remember, reply }) => {
                            let result = if display.owns(route) { display.resolve(&node, &dial, route, allow, remember) } else if camera.owns(route) { camera.resolve(&node, &dial, route, allow, remember) } else if audio.owns(route) { audio.resolve(&node, &dial, route, allow, remember) } else { controller.resolve(&node, &gamepad_lab, &dial, route, allow, remember) };
                            let _ = reply.send(result); continue;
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
                            if audio.handles(&node, link.peer_node_id(), capability_id) {
                                let result = audio.begin(&mut link, &node, &dial, &local_shared_capabilities, capability_id);
                                let _ = reply.send(result);
                                continue;
                            }
                            if camera.handles(&node, link.peer_node_id(), capability_id) {
                                let result = camera.begin(&mut link, &node, &dial, capability_id);
                                let _ = reply.send(result); continue;
                            }
                            let result =
                                if let std::collections::btree_map::Entry::Vacant(pending_entry) =
                                    pending_routes.entry(capability_id)
                                    && let std::collections::btree_map::Entry::Vacant(entry) =
                                        managed_routes.entry(capability_id)
                                {
                                    start_remote_capability_route_with_data(
                                        &mut link,
                                        &node,
                                        capability_id,
                                        Some(&dial),
                                        Some(&gamepad_lab),
                                        Some(&local_shared_capabilities),
                                    )
                                    .and_then(|started| {
                                        if let Some((route, port, worker)) = started {
                                            entry.insert((route, port));
                                            if let Some(worker) = worker {
                                                data_workers.insert(capability_id, worker);
                                            }
                                        } else {
                                            let route = node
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
                                                        && route.authorization
                                                            == AuthorizationState::Pending
                                                })
                                                .ok_or("pending resource request disappeared")?;
                                            pending_entry.insert((
                                                route.id,
                                                Instant::now() + Duration::from_secs(60),
                                            ));
                                        }
                                        Ok(())
                                    })
                                } else {
                                    Ok(())
                                };
                            let failed = result.is_err();
                            let _ = reply.send(result);
                            if failed {
                                continue;
                            }
                            continue;
                        }
                        Ok(ControlLinkCommand::StopRemoteCapability {
                            capability_id,
                            reply,
                        }) => {
                            match audio.stop_capability(&mut link, &node, capability_id) {
                                Ok(true) => { let _ = reply.send(Ok(())); continue; }
                                Err(error) => { let _ = reply.send(Err(error)); continue; }
                                Ok(false) => {},
                            }
                            match camera.stop_capability(&mut link, &node, &android_receivers, capability_id) {
                                Ok(true) => { let _ = reply.send(Ok(())); continue; }
                                Err(error) => { let _ = reply.send(Err(error)); continue; }
                                Ok(false) => {},
                            }
                            let result =
                                if let Some((route, _)) = pending_routes.remove(&capability_id) {
                                    cancel_pending_remote_route(&mut link, &node, route)
                                } else {
                                    match managed_routes.get(&capability_id).copied() {
                                        Some((route_id, port)) => stop_remote_capability_route(
                                            &mut link, &node, route_id, port,
                                        ),
                                        None => Ok(()),
                                    }
                                };
                            // Even a failed control exchange must terminate local input.
                            data_workers.remove(&capability_id);
                            if result.is_ok() {
                                managed_routes.remove(&capability_id);
                            }
                            let _ = reply.send(result);
                            continue;
                        }
                        Ok(ControlLinkCommand::Stop)
                        | Err(mpsc::RecvTimeoutError::Disconnected) => {
                            break;
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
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
                                match display.receive_status(&mut link, &node, &status) {
                                    Ok(true) => continue,
                                    Ok(false) => {},
                                    Err(error) => { display.fail(&mut link, &node, error); continue; }
                                }
                                match camera.receive(&mut link, &node, &android_receivers, &dial, &status) {
                                    Ok(true) => continue,
                                    Ok(false) => {},
                                    Err(error) => { outcome = Err(error); break; }
                                }
                                match audio.receive(&mut link, &node, &dial, &status) {
                                    Ok(true) => continue,
                                    Ok(false) => {},
                                    Err(error) => { outcome = Err(error); break; }
                                }
                                match controller.receive(&mut link, &node, &gamepad_lab, &dial, &status) {
                                    Ok(true) => continue,
                                    Ok(false) => {},
                                    Err(error) => { outcome = Err(error); break; }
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
                                if camera.owns(command.route_id) && command.action == RouteCommandAction::Stop {
                                    let _ = camera.stop(&mut link, &node, &android_receivers, false);
                                }
                                if audio.owns(command.route_id) && command.action == RouteCommandAction::Stop {
                                    let _ = audio.stop_id(&mut link, &node, command.route_id, false);
                                }
                                if controller.owns(command.route_id) && command.action == RouteCommandAction::Stop {
                                    let _ = controller.local_stop(&node, &gamepad_lab);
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
                            Ok(ReceivedControlMessage::DisplaySessionControl(value)) => {
                                if let Err(error) = display.receive(&mut link, &node, &dial, value) {
                                    display.fail(&mut link, &node, error);
                                }
                            }
                            Ok(ReceivedControlMessage::ControllerSettingsState(value)) => {
                                controller_settings::received(&settings_node, &settings_session, value);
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
                audio.shutdown(&mut link, &node);
                display.shutdown(&mut link, &node, &dial);
                let _ = camera.stop(&mut link, &node, &android_receivers, true);
                let interrupted_controller = gamepad_lab.lock().is_ok_and(|lab|
                    lab.workflow.peer() == Some(link.peer_node_id())
                    && lab.workflow.route().is_some());
                let _ = controller.local_stop(&node, &gamepad_lab);
                if interrupted_controller && let Err(error) = &outcome {
                    if let Ok(mut lab) = gamepad_lab.lock() {
                        lab.workflow.fail(format!("控制连接中断：{error}"));
                    }
                }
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
                    control.authenticated_connection_count =
                        control.authenticated_connection_count.saturating_sub(1);
                    control.catalog_exchange_active = control.authenticated_connection_count > 0;
                }
                outcome
            })
            .map_err(|error| format!("control-link worker could not start: {error}"))?;
        Ok(Self {
            active,
            commands,
            worker: Some(worker),
        })
    }

    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    fn publish_latest(&self) {
        match self.commands.try_send(ControlLinkCommand::Publish) {
            Ok(()) | Err(mpsc::TrySendError::Full(ControlLinkCommand::Publish)) => {}
            Err(mpsc::TrySendError::Disconnected(_)) | Err(mpsc::TrySendError::Full(_)) => {}
        }
    }

    fn set_remote_capability_use(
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

    fn stop_and_join(mut self) -> Result<(), String> {
        let _ = self.commands.send(ControlLinkCommand::Stop);
        match self.worker.take() {
            Some(worker) => worker
                .join()
                .map_err(|_| "control-link worker panicked".to_owned())?,
            None => Ok(()),
        }
    }
}

struct AudioQuickActionWorker {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

struct GamepadProjectionWorker {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

fn receive_probe_heartbeat(
    mut receive: impl FnMut() -> Result<ReceivedControlMessage, String>,
) -> Result<(), String> {
    // Settings may precede the heartbeat response, but a probe must remain
    // bounded and must not silently consume unrelated commands or bad sequences.
    for _ in 0..8 {
        match receive()? {
            ReceivedControlMessage::Heartbeat(value)
                if value.acknowledgement && value.sequence == 1 => return Ok(()),
            ReceivedControlMessage::ControllerSettingsState(_) => {}
            _ => return Err("peer heartbeat acknowledgement is invalid".to_owned()),
        }
    }
    Err("peer heartbeat acknowledgement did not arrive within probe message bound".to_owned())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartLiveImuRequest {
    ip: String,
    port: u16,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartGamepadDsuRequest {
    port: u16,
    mode: gamepad_lab::UiDsuMode,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartAndroidGamepadRequest {
    port: u16,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RefreshWindowsGamepadPreflightRequest {
    controller_kind: windows_gamepad_host::UiWindowsControllerKind,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartWindowsGamepadProjectionRequest {
    controller_kind: windows_gamepad_host::UiWindowsControllerKind,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartControllerHostRequest {
    controller_kind: windows_gamepad_host::UiWindowsControllerKind,
    port: u16,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiLiveImu {
    status: &'static str,
    simulated: bool,
    route_id: String,
    route_state: &'static str,
    endpoint: Option<String>,
    profile: &'static str,
    stream_epoch: u64,
    sequence: Option<u64>,
    source_timestamp_nanos: Option<u64>,
    clock_domain_id: Option<String>,
    acceleration: Option<UiVector3>,
    angular_velocity: Option<UiVector3>,
    received_samples: u64,
    problem_code: Option<String>,
    problem: Option<String>,
}

impl UiLiveImu {
    fn idle(
        route: PhysicalImuRoute,
        runtime: &capyio_runtime::NodeRuntime,
    ) -> Result<Self, String> {
        Ok(Self {
            status: "idle",
            simulated: false,
            route_id: route.route_id().to_string(),
            route_state: route_state_label(route.route_state(runtime)?),
            endpoint: None,
            profile: "capyio.motion.imu-samples/1",
            stream_epoch: 0,
            sequence: None,
            source_timestamp_nanos: None,
            clock_domain_id: None,
            acceleration: None,
            angular_velocity: None,
            received_samples: 0,
            problem_code: None,
            problem: None,
        })
    }
}

#[derive(Debug)]
enum LiveWorkerEvent {
    Connected(SensorKind),
    Reading(SensorServerReading),
    Failed { kind: SensorKind, detail: String },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetRouteRequest {
    route_id: String,
    active: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetLocalCapabilitySharedRequest {
    capability_id: String,
    selected: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SetRemoteCapabilityUseRequest {
    capability_id: String,
    active: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartDiscoveryRequest {
    interface_ipv4: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiSnapshot {
    backend_mode: &'static str,
    schema_version: u8,
    project_version: &'static str,
    control_plane: UiControlPlaneStatus,
    nodes: Vec<UiNode>,
    capabilities: Vec<UiCapability>,
    routes: Vec<UiRoute>,
    port_leases: Vec<UiPortLease>,
    adapters: Vec<UiAdapter>,
    events: Vec<UiEvent>,
    warnings: Vec<String>,
    imu_fixture: UiImuFixture,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiControlPlaneStatus {
    schema_version: u8,
    simulated: bool,
    discovery_state: &'static str,
    pairing_state: &'static str,
    transport_state: &'static str,
    catalog_exchange_state: &'static str,
    discovered_candidate_count: usize,
    paired_peer_count: usize,
    authenticated_connection_count: usize,
    listen_port: Option<u16>,
    pairing_store_path: Option<String>,
    process_user_sid: Option<String>,
}

#[cfg(windows)]
fn current_process_sid_for_ui() -> Option<String> {
    capyio_windows_service::current_process_user_sid().ok()
}

#[cfg(not(windows))]
fn current_process_sid_for_ui() -> Option<String> {
    None
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiPortLease {
    node_id: String,
    capability_id: String,
    port_id: String,
    route_id: String,
    session_id: String,
    expires_at_ms: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiNode {
    id: String,
    display_name: String,
    platform: String,
    platform_version: String,
    online: bool,
    local: bool,
    capability_count: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiCapability {
    id: String,
    node_id: String,
    node_name: String,
    display_name: String,
    capability_class: String,
    local: bool,
    availability: &'static str,
    permission_requirement: &'static str,
    inventory_source: &'static str,
    simulated: bool,
    selectable_for_sharing: bool,
    selected_for_sharing: bool,
    ports: Vec<UiCapabilityPort>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiCapabilityPort {
    id: String,
    display_name: String,
    direction: &'static str,
    profile: String,
    formats: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiRoute {
    id: String,
    error: Option<String>,
    source_capability_id: Option<String>,
    sink_capability_id: Option<String>,
    title: String,
    summary: String,
    profile: String,
    backend: String,
    state: String,
    active: bool,
    authorization: &'static str,
    authorization_expires_at_ms: Option<u64>,
    source: UiPort,
    sink: UiPort,
    format_summary: Option<String>,
    qos_modes: Vec<String>,
    projection_note: String,
    metrics: UiMetricSet,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiPort {
    node_name: String,
    capability_name: String,
    capability_class: String,
    port_name: String,
    direction: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiAdapter {
    id: String,
    node_name: String,
    display_name: String,
    adapter_type: String,
    deployment_mode: String,
    state: String,
    health: String,
    capability_count: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiMetricSet {
    estimated_latency_ms: Option<f64>,
    packet_loss_percent: Option<f64>,
    buffer_fill_ms: Option<f64>,
    simulated: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiEvent {
    sequence: u64,
    summary: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiImuFixture {
    mode: &'static str,
    simulated: bool,
    profile: &'static str,
    sequence: u64,
    source_timestamp_nanos: u64,
    clock_domain_id: String,
    acceleration: UiVector3,
    angular_velocity: UiVector3,
    panel_received: u64,
    panel_missing_sequences: u64,
    recorder_records: usize,
    panel_route_state: &'static str,
    recorder_route_state: &'static str,
}

#[derive(Clone, Debug, Serialize)]
struct UiVector3 {
    x: f64,
    y: f64,
    z: f64,
}

#[tauri::command]
fn get_snapshot(state: State<'_, AppState>) -> Result<UiSnapshot, String> {
    let node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
    let selected = state
        .local_shared_capabilities
        .lock()
        .map_err(|_| "local Capability selection lock poisoned")?;
    let control_plane = state
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned")?;
    Ok(to_ui_snapshot(&node, &selected, &control_plane))
}

#[tauri::command]
fn get_discovery_interfaces() -> Result<Vec<network_interfaces::DiscoveryInterface>, String> {
    network_interfaces::enumerate()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UiPairedPeer {
    node_id: String,
    display_name: String,
    revoked: bool,
    paired_at_ms: u64,
}

fn paired_peer_metadata(control: &DesktopControlPlaneState) -> Vec<UiPairedPeer> {
    control
        .paired_peers
        .peers()
        .map(|peer| UiPairedPeer {
            node_id: peer.node_id.to_string(),
            display_name: peer.display_name.clone(),
            revoked: !matches!(peer.state, PairingState::Active),
            paired_at_ms: peer.paired_at_ms,
        })
        .collect()
}

#[tauri::command]
fn get_paired_peers(state: State<'_, AppState>) -> Result<Vec<UiPairedPeer>, String> {
    let mut control = state
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned")?;
    control.refresh_pairing_directory()?;
    Ok(paired_peer_metadata(&control))
}

#[tauri::command]
fn check_paired_credential(
    request: PeerControlRequest,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let peer_id = NodeId::from_str(&request.node_id)
        .map_err(|_| "peer Node ID must be a canonical UUID".to_owned())?;
    let (store, handle) = {
        let mut control = state
            .control_plane
            .lock()
            .map_err(|_| "control-plane state lock poisoned".to_owned())?;
        control.refresh_pairing_directory()?;
        let peer = control
            .paired_peers
            .peers()
            .find(|peer| peer.node_id == peer_id && matches!(peer.state, PairingState::Active))
            .ok_or("selected peer is not actively paired")?;
        (
            control
                .pairing_store
                .clone()
                .ok_or("pairing store is unavailable")?,
            peer.credential_handle.clone(),
        )
    };
    verify_credential_readable(&store, &handle)
}

fn verify_credential_readable(
    store: &WindowsPairingStore,
    handle: &capyio_pairing::CredentialHandle,
) -> Result<(), String> {
    store.load_control_credential(handle)
        .map(|_| ())
        .map_err(|_| "当前进程账号无法读取该设备的配对凭据；请使用原配对账号运行 CapyIO，或在当前账号重新配对。".to_owned())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UiDiscoveryCandidate {
    node_id: String,
    host: String,
    control_port: u16,
    last_seen_age_ms: u64,
    pairing_state: &'static str,
}

fn discovery_candidates(
    control: &mut DesktopControlPlaneState,
    now_ms: u64,
) -> Vec<UiDiscoveryCandidate> {
    control.discovery_ingress.expire(now_ms);
    control
        .discovery_ingress
        .candidates()
        .filter_map(|candidate| {
            let pairing_state = match control.paired_peers.classify(*candidate, now_ms) {
                CandidateTrust::Paired(_) => "paired",
                CandidateTrust::Unpaired => "unpaired",
                CandidateTrust::Revoked => "revoked",
                CandidateTrust::Expired => return None,
            };
            Some(UiDiscoveryCandidate {
                node_id: candidate.node_id.to_string(),
                host: candidate.endpoint.ip().to_string(),
                control_port: candidate.endpoint.port(),
                last_seen_age_ms: now_ms.saturating_sub(candidate.last_seen_ms),
                pairing_state,
            })
        })
        .collect()
}

#[tauri::command]
fn get_discovery_candidates(
    state: State<'_, AppState>,
) -> Result<Vec<UiDiscoveryCandidate>, String> {
    let mut control = state
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned")?;
    let now_ms = u64::try_from(control.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(discovery_candidates(&mut control, now_ms))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PeerControlRequest {
    node_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PairingInvitationRequest {
    node_id: String,
    display_name: String,
    #[serde(default)]
    renew_existing: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManualPeerControlRequest {
    node_id: String,
    host: String,
    port: u16,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PairedListenerRequest {
    node_id: String,
    bind_host: String,
    port: u16,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UiPairedListenerStatus {
    node_id: String,
    bind_host: String,
    port: u16,
}

#[tauri::command]
fn get_paired_listener_status(
    state: State<'_, AppState>,
) -> Result<Option<UiPairedListenerStatus>, String> {
    let listener = state
        .paired_listener
        .lock()
        .map_err(|_| "paired listener owner lock poisoned".to_owned())?;
    Ok(listener.as_ref().map(|current| UiPairedListenerStatus {
        node_id: current.peer_id.to_string(),
        bind_host: current.local_addr.ip().to_string(),
        port: current.local_addr.port(),
    }))
}

#[tauri::command]
fn start_paired_listener(
    request: PairedListenerRequest,
    app: tauri::AppHandle,
) -> Result<u16, String> {
    let peer_id = NodeId::from_str(&request.node_id)
        .map_err(|_| "peer Node ID must be a canonical UUID".to_owned())?;
    let host = IpAddr::from_str(&request.bind_host)
        .map_err(|_| "listen host must be a numeric local IP".to_owned())?;
    if request.port == 0 || host.is_unspecified() || host.is_multicast() {
        return Err("listen endpoint is invalid".to_owned());
    }
    let state = app.state::<AppState>();
    let mut controller = state
        .paired_listener
        .lock()
        .map_err(|_| "paired listener owner lock poisoned".to_owned())?;
    if let Some(current) = controller.as_ref() {
        if current.peer_id == peer_id && current.local_addr == SocketAddr::new(host, request.port) {
            return Ok(current.local_addr.port());
        }
        return Err("stop the existing paired listener before changing its endpoint".to_owned());
    }
    if state
        .control_links
        .lock()
        .map_err(|_| "control-link owner lock poisoned".to_owned())?
        .get(&peer_id)
        .is_some_and(ControlLinkController::is_active)
    {
        return Err("disconnect the existing peer link before starting its listener".to_owned());
    }
    let local_id = state
        .node
        .lock()
        .map_err(|_| "Node state lock poisoned".to_owned())?
        .runtime
        .snapshot()
        .local_node
        .id;
    let (store, fingerprint, handle) = {
        let mut control = state
            .control_plane
            .lock()
            .map_err(|_| "control-plane state lock poisoned".to_owned())?;
        control.refresh_pairing_directory()?;
        let peer = control
            .paired_peers
            .peers()
            .find(|peer| peer.node_id == peer_id && matches!(peer.state, PairingState::Active))
            .ok_or("peer is not actively paired")?;
        (
            control
                .pairing_store
                .clone()
                .ok_or("pairing store is unavailable")?,
            peer.peer_certificate_sha256,
            peer.credential_handle.clone(),
        )
    };
    let credential = store
        .load_control_credential(&handle)
        .map_err(|error| format!("paired control credential unavailable: {error}"))?;
    let identity = ControlTlsServerIdentity::from_bundle(fingerprint, credential);
    let expected =
        ControlTlsNodeBinding::new(local_id, peer_id).map_err(|error| error.to_string())?;
    let socket = TcpListener::bind(SocketAddr::new(host, request.port))
        .map_err(|error| format!("paired control bind failed: {error}"))?;
    socket
        .set_nonblocking(true)
        .map_err(|error| error.to_string())?;
    let server = AuthenticatedControlServer::from_listener_fresh_session(
        socket,
        identity,
        expected,
        Duration::from_secs(5),
    )
    .map_err(|error| error.to_string())?;
    let local_addr = server.local_addr().map_err(|error| error.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let context = PairedListenerContext {
        gamepad_lab: Arc::clone(&state.gamepad_lab),
        android_receivers: Arc::clone(&state.android_receivers),
        node: Arc::clone(&state.node),
        control_plane: Arc::clone(&state.control_plane),
        links: Arc::clone(&state.control_links),
        selected: Arc::clone(&state.local_shared_capabilities),
    };
    let worker = thread::Builder::new()
        .name("capyio-paired-listener".to_owned())
        .spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                match server.accept() {
                    Ok(channel) => {
                        let _ = attach_accepted_control_channel(channel, peer_id, &context);
                    }
                    Err(ControlTlsError::Io(error)) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(25)),
                }
            }
        })
        .map_err(|error| format!("paired listener worker start failed: {error}"))?;
    *controller = Some(PairedListenerController {
        stop,
        worker,
        peer_id,
        local_addr,
    });
    Ok(local_addr.port())
}

#[tauri::command]
fn stop_paired_listener(state: State<'_, AppState>) -> Result<(), String> {
    let current = state
        .paired_listener
        .lock()
        .map_err(|_| "paired listener owner lock poisoned".to_owned())?
        .take();
    if let Some(current) = current {
        current.stop_and_join();
    }
    Ok(())
}

fn attach_accepted_control_channel(
    channel: AuthenticatedControlServerChannel,
    peer_id: NodeId,
    context: &PairedListenerContext,
) -> Result<(), String> {
    let endpoint = channel.peer_addr().map_err(|error| error.to_string())?;
    let mut links = context
        .links
        .lock()
        .map_err(|_| "control-link owner lock poisoned".to_owned())?;
    if let Some(existing) = links.get(&peer_id) {
        if existing.is_active() {
            return Err("peer already connected".to_owned());
        }
        let old = links
            .remove(&peer_id)
            .ok_or("stale control link disappeared")?;
        let _ = old.stop_and_join();
    }
    let plan = context
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned".to_owned())?
        .resolve_manual_control_dial(peer_id, endpoint)?;
    let mut link = {
        let mut node = context
            .node
            .lock()
            .map_err(|_| "Node state lock poisoned".to_owned())?;
        CatalogControlLink::admit_accepted_peer(
            &mut node.runtime,
            channel,
            plan.display_name.clone(),
        )
        .map_err(|error| error.to_string())?
    };
    let exchanged = (|| -> Result<(), String> {
        let catalog = link.receive_catalog().map_err(|error| error.to_string())?;
        let selected = context
            .selected
            .lock()
            .map_err(|_| "local Capability selection lock poisoned".to_owned())?
            .clone();
        let prepared = {
            let mut node = context
                .node
                .lock()
                .map_err(|_| "Node state lock poisoned".to_owned())?;
            touchpad_data::install_catalog(&mut node.runtime)?;
            controller_workflow::install_catalog(&mut node.runtime)?;
            native_audio_route::install_catalog(&mut node.runtime)?;
            camera_route::install_catalog(&mut node.runtime)?;
            display_workflow::install_catalog(&mut node.runtime)?;
            link.apply_catalog(&mut node.runtime, catalog)
                .map_err(|error| error.to_string())?;
            link.prepare_catalog(&node.runtime, &selected)
                .map_err(|error| error.to_string())?
        };
        link.send_catalog(prepared)
            .map_err(|error| error.to_string())
    })();
    if let Err(error) = exchanged {
        if let Ok(mut node) = context.node.lock() {
            let _ = link.close_and_reconcile(&mut node.runtime);
        } else {
            link.close();
        }
        return Err(error);
    }
    let controller = ControlLinkController::spawn(
        link,
        Arc::clone(&context.node),
        Arc::clone(&context.control_plane),
        Arc::clone(&context.selected),
        plan,
        Arc::clone(&context.gamepad_lab),
        Arc::clone(&context.android_receivers),
    )?;
    links.insert(peer_id, controller);
    let count = links
        .values()
        .filter(|controller| controller.is_active())
        .count();
    drop(links);
    let mut control = context
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned".to_owned())?;
    control.authenticated_connection_count = count;
    control.catalog_exchange_active = count > 0;
    Ok(())
}

#[tauri::command]
fn create_pairing_invitation(
    request: PairingInvitationRequest,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let target_node_id = NodeId::from_str(&request.node_id)
        .map_err(|_| "target Node ID must be a canonical UUID".to_owned())?;
    if request.renew_existing {
        if state
            .control_links
            .lock()
            .map_err(|_| "control-link lock poisoned")?
            .get(&target_node_id)
            .is_some_and(ControlLinkController::is_active)
        {
            return Err("更新配对前请先断开该设备的现有控制连接".to_owned());
        }
        if state
            .paired_listener
            .lock()
            .map_err(|_| "listener lock poisoned")?
            .as_ref()
            .is_some_and(|listener| listener.peer_id == target_node_id)
        {
            return Err("更新配对前请先停止该设备的入站监听".to_owned());
        }
    }
    let (local_node_id, local_display_name) = {
        let node = state
            .node
            .lock()
            .map_err(|_| "Node state lock poisoned".to_owned())?;
        let snapshot = node.runtime.snapshot();
        (
            snapshot.local_node.id,
            snapshot.local_node.display_name.clone(),
        )
    };
    let mut control = state
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned".to_owned())?;
    pairing_enrollment::create_invitation(
        &mut control,
        local_node_id,
        &local_display_name,
        target_node_id,
        &request.display_name,
        request.renew_existing,
    )
    .map(|path| path.to_string_lossy().into_owned())
}

fn reconcile_control_link_failure(state: &AppState, link: &mut CatalogControlLink) {
    if let Ok(mut node) = state.node.lock() {
        let _ = link.close_and_reconcile(&mut node.runtime);
    } else {
        link.close();
    }
}

#[tauri::command]
async fn connect_discovered_peer(
    request: PeerControlRequest,
    app: tauri::AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        connect_discovered_peer_blocking(request, app.state::<AppState>())
    })
    .await
    .map_err(|_| "control connection worker failed".to_owned())?
}

fn connect_discovered_peer_blocking(
    request: PeerControlRequest,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let peer_id = NodeId::from_str(&request.node_id)
        .map_err(|_| "peer Node ID must be a canonical UUID".to_owned())?;
    if peer_id.as_uuid().is_nil() {
        return Err("peer Node ID must not be nil".to_owned());
    }
    let plan = {
        let mut control = state
            .control_plane
            .lock()
            .map_err(|_| "control-plane state lock poisoned".to_owned())?;
        let now_ms = u64::try_from(control.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
        control.resolve_control_dial(peer_id, now_ms)?
    };
    connect_control_plan(peer_id, plan, &state)
}

#[tauri::command]
async fn connect_paired_peer_at(
    request: ManualPeerControlRequest,
    app: tauri::AppHandle,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        connect_paired_peer_at_blocking(request, app.state::<AppState>())
    })
    .await
    .map_err(|_| "control connection worker failed".to_owned())?
}

fn connect_paired_peer_at_blocking(
    request: ManualPeerControlRequest,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let peer_id = NodeId::from_str(&request.node_id)
        .map_err(|_| "peer Node ID must be a canonical UUID".to_owned())?;
    let host = IpAddr::from_str(&request.host)
        .map_err(|_| "manual control host must be a numeric IP address".to_owned())?;
    if request.port == 0 || host.is_unspecified() || host.is_multicast() {
        return Err("manual control endpoint is invalid".to_owned());
    }
    let plan = state
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned".to_owned())?
        .resolve_manual_control_dial(peer_id, SocketAddr::new(host, request.port))?;
    connect_control_plan(peer_id, plan, &state)
}

fn connect_control_plan(
    peer_id: NodeId,
    plan: ResolvedControlDial,
    state: &AppState,
) -> Result<(), String> {
    // This lock also arbitrates listener startup while an outbound handshake
    // is in flight. A Node may use either direction, but not race both for the
    // same one-per-peer live control slot.
    let _listener_arbiter = state
        .paired_listener
        .lock()
        .map_err(|_| "paired listener owner lock poisoned".to_owned())?;
    if _listener_arbiter
        .as_ref()
        .is_some_and(|listener| listener.peer_id == peer_id)
    {
        return Err("stop the paired listener before dialing this peer".to_owned());
    }
    let mut links = state
        .control_links
        .lock()
        .map_err(|_| "control-link owner lock poisoned".to_owned())?;
    if let Some(existing) = links.get(&peer_id) {
        if existing.is_active() {
            return Err("peer already has an authenticated control connection".to_owned());
        }
        let stale = links
            .remove(&peer_id)
            .expect("observed control-link controller must remain present");
        let _ = stale.stop_and_join();
    }
    let local_node_id = state
        .node
        .lock()
        .map_err(|_| "Node state lock poisoned".to_owned())?
        .runtime
        .snapshot()
        .local_node
        .id;
    let channel = connect_authenticated_control_channel(peer_id, local_node_id, &plan)?;
    // Authenticate the remote endpoint before probing the local VHF-backed
    // projection. Besides minimizing failed-connection side effects, this keeps
    // platform driver discovery outside the TLS credential/signature path.
    {
        let mut node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
        touchpad_data::install_catalog(&mut node.runtime)?;
        controller_workflow::install_catalog(&mut node.runtime)?;
        native_audio_route::install_catalog(&mut node.runtime)?;
        camera_route::install_catalog(&mut node.runtime)?;
        display_workflow::install_catalog(&mut node.runtime)?;
    }
    let selected = state
        .local_shared_capabilities
        .lock()
        .map_err(|_| "local Capability selection lock poisoned".to_owned())?
        .clone();
    let (mut link, prepared) = {
        let mut node = state
            .node
            .lock()
            .map_err(|_| "Node state lock poisoned".to_owned())?;
        let mut link = CatalogControlLink::admit_dialed_peer(
            &mut node.runtime,
            channel,
            plan.display_name.clone(),
        )
        .map_err(|error| format!("authenticated Session admission failed: {error}"))?;
        let prepared = match link.prepare_catalog(&node.runtime, &selected) {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = link.close_and_reconcile(&mut node.runtime);
                return Err(format!("local catalog preparation failed: {error}"));
            }
        };
        (link, prepared)
    };
    if let Err(error) = link.send_catalog(prepared) {
        reconcile_control_link_failure(state, &mut link);
        return Err(format!("local catalog send failed: {error}"));
    }
    let received = match link.receive_catalog() {
        Ok(received) => received,
        Err(error) => {
            reconcile_control_link_failure(state, &mut link);
            return Err(format!("peer catalog receive failed: {error}"));
        }
    };
    let apply_result = {
        let mut node = state
            .node
            .lock()
            .map_err(|_| "Node state lock poisoned".to_owned())?;
        link.apply_catalog(&mut node.runtime, received)
    };
    if let Err(error) = apply_result {
        reconcile_control_link_failure(state, &mut link);
        return Err(format!("peer catalog admission failed: {error}"));
    }
    let controller = ControlLinkController::spawn(
        link,
        Arc::clone(&state.node),
        Arc::clone(&state.control_plane),
        Arc::clone(&state.local_shared_capabilities),
        plan,
        Arc::clone(&state.gamepad_lab),
        Arc::clone(&state.android_receivers),
    )?;
    links.insert(peer_id, controller);
    let connection_count = links
        .values()
        .filter(|controller| controller.is_active())
        .count();
    drop(links);
    let mut control = state
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned".to_owned())?;
    control.authenticated_connection_count = connection_count;
    control.catalog_exchange_active = connection_count > 0;
    Ok(())
}

fn connect_authenticated_control_channel(
    peer_id: NodeId,
    local_node_id: NodeId,
    plan: &ResolvedControlDial,
) -> Result<AuthenticatedControlClientChannel, String> {
    let fingerprint = plan.candidate.peer_certificate_sha256.as_bytes();
    let public_context = format!(
        "endpoint={}, paired_name={:?}, peer_cert_sha256_prefix={:02x}{:02x}{:02x}{:02x}",
        plan.candidate.endpoint,
        plan.display_name,
        fingerprint[0],
        fingerprint[1],
        fingerprint[2],
        fingerprint[3]
    );
    let bundle = plan
        .store
        .load_control_credential(&plan.candidate.credential_handle)
        .map_err(|error| {
            format!("paired control credential could not be loaded ({public_context}): {error}")
        })?;
    let identity =
        ControlTlsClientIdentity::from_bundle(plan.candidate.peer_certificate_sha256, bundle);
    let expected_nodes =
        ControlTlsNodeBinding::new(peer_id, local_node_id).map_err(|error| error.to_string())?;
    AuthenticatedControlClientChannel::connect_fresh_session(
        ControlTlsEndpoint {
            address: plan.candidate.endpoint,
            io_timeout: Duration::from_secs(5),
        },
        &plan.candidate.server_name,
        identity,
        expected_nodes,
    )
    .map_err(|error| format!("authenticated control connection failed ({public_context}): {error}"))
}

#[tauri::command]
fn disconnect_peer(request: PeerControlRequest, state: State<'_, AppState>) -> Result<(), String> {
    let peer_id = NodeId::from_str(&request.node_id)
        .map_err(|_| "peer Node ID must be a canonical UUID".to_owned())?;
    let mut links = state
        .control_links
        .lock()
        .map_err(|_| "control-link owner lock poisoned".to_owned())?;
    let controller = links
        .remove(&peer_id)
        .ok_or_else(|| "peer has no authenticated control connection".to_owned())?;
    drop(links);
    controller.stop_and_join()
}

#[tauri::command]
fn start_discovery(
    request: StartDiscoveryRequest,
    state: State<'_, AppState>,
) -> Result<UiSnapshot, String> {
    let interface = request
        .interface_ipv4
        .parse::<std::net::Ipv4Addr>()
        .map_err(|_| "discovery interface must be a canonical IPv4 address".to_owned())?;
    if !network_interfaces::enumerate()?
        .iter()
        .any(|item| item.ipv4 == request.interface_ipv4)
    {
        return Err("selected interface is no longer available; refresh the interface list".into());
    }
    let mut controller = state
        .discovery_controller
        .lock()
        .map_err(|_| "discovery controller lock poisoned")?;
    if controller
        .as_ref()
        .is_some_and(|item| item.worker.is_finished())
        && let Some(finished) = controller.take()
    {
        let _ = finished.worker.join();
    }
    if controller.is_some() {
        return Err("discovery listener is already running".to_owned());
    }
    let socket = DiscoveryUdpSocket::bind(interface).map_err(|error| error.to_string())?;
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let worker_control_plane = Arc::clone(&state.control_plane);
    {
        let mut control_plane = worker_control_plane
            .lock()
            .map_err(|_| "control-plane state lock poisoned")?;
        control_plane.discovery_listening = true;
    }
    let worker_result = thread::Builder::new()
        .name("capyio-discovery".to_owned())
        .spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                let received = socket.receive();
                let Ok(mut control_plane) = worker_control_plane.lock() else {
                    break;
                };
                let now_ms =
                    u64::try_from(control_plane.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
                control_plane.discovery_ingress.expire(now_ms);
                match received {
                    Ok(DiscoveryReceive::Idle) => {}
                    Ok(DiscoveryReceive::Datagram(datagram)) => {
                        let _ = control_plane.discovery_ingress.ingest(
                            datagram.source.ip(),
                            datagram.payload(),
                            now_ms,
                        );
                    }
                    Err(_) => break,
                }
            }
            if let Ok(mut control_plane) = worker_control_plane.lock() {
                control_plane.discovery_listening = false;
            }
        });
    let worker = match worker_result {
        Ok(worker) => worker,
        Err(error) => {
            if let Ok(mut control_plane) = state.control_plane.lock() {
                control_plane.discovery_listening = false;
            }
            return Err(format!("failed to start discovery worker: {error}"));
        }
    };
    *controller = Some(DiscoveryController { stop, worker });
    drop(controller);
    get_snapshot(state)
}

#[tauri::command]
fn stop_discovery(state: State<'_, AppState>) -> Result<UiSnapshot, String> {
    let controller = state
        .discovery_controller
        .lock()
        .map_err(|_| "discovery controller lock poisoned")?
        .take();
    if let Some(controller) = controller {
        controller.stop.store(true, Ordering::Release);
        controller
            .worker
            .join()
            .map_err(|_| "discovery worker panicked".to_owned())?;
    }
    get_snapshot(state)
}

#[tauri::command]
fn set_route(request: SetRouteRequest, state: State<'_, AppState>) -> Result<UiSnapshot, String> {
    let route_id = RouteId::from_str(&request.route_id).map_err(|_| "invalid Route ID")?;
    if state
        .audio_share
        .lock()
        .map_err(|_| "Audio Share state lock poisoned")?
        .owns_route(route_id)
    {
        return Err(
            "use the versioned Quick Action to control the physical speaker Route".to_owned(),
        );
    }
    if state
        .microphone
        .lock()
        .map_err(|_| "MicYou state lock poisoned")?
        .owns_route(route_id)
    {
        return Err(
            "use the versioned Quick Action to control the physical microphone Route".to_owned(),
        );
    }
    let mut node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
    node.set_demo_route_active(route_id, request.active, unix_time_ms()?)?;
    let selected = state
        .local_shared_capabilities
        .lock()
        .map_err(|_| "local Capability selection lock poisoned")?;
    let control_plane = state
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned")?;
    Ok(to_ui_snapshot(&node, &selected, &control_plane))
}

#[tauri::command]
fn set_local_capability_shared(
    request: SetLocalCapabilitySharedRequest,
    state: State<'_, AppState>,
) -> Result<UiSnapshot, String> {
    let capability_id = CapabilityId::from_str(&request.capability_id)
        .map_err(|_| "invalid Capability ID".to_owned())?;
    let node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
    let mut selected = state
        .local_shared_capabilities
        .lock()
        .map_err(|_| "local Capability selection lock poisoned")?;
    update_local_capability_selection(
        &node.runtime,
        &mut selected,
        capability_id,
        request.selected,
    )?;
    drop(selected);
    drop(node);
    if let Ok(links) = state.control_links.lock() {
        for controller in links.values().filter(|controller| controller.is_active()) {
            controller.publish_latest();
        }
    }
    get_snapshot(state)
}

#[tauri::command]
fn set_remote_capability_use(
    request: SetRemoteCapabilityUseRequest,
    state: State<'_, AppState>,
) -> Result<UiSnapshot, String> {
    let capability_id = CapabilityId::from_str(&request.capability_id)
        .map_err(|_| "invalid Capability ID".to_owned())?;
    let peer_id = {
        let node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
        let snapshot = node.runtime.snapshot();
        let peer = snapshot
            .peers
            .iter()
            .find(|peer| peer.capabilities.contains_key(&capability_id))
            .ok_or("remote Capability is absent from the authenticated catalog")?;
        let capability = &peer.capabilities[&capability_id];
        if request.active && remote_resource_contract::kind(capability).is_none()
        {
            return Err(
                "此资源尚未接入自动使用流程，请通过对应的实验功能入口配置；未启动硬件。".into(),
            );
        }
        peer.id
    };
    let links = state
        .control_links
        .lock()
        .map_err(|_| "control-link owner lock poisoned".to_owned())?;
    let controller = links
        .get(&peer_id)
        .filter(|controller| controller.is_active())
        .ok_or_else(|| "remote Node has no active authenticated control connection".to_owned())?;
    controller.set_remote_capability_use(capability_id, request.active)?;
    drop(links);
    get_snapshot(state)
}

#[tauri::command]
fn reset_demo(state: State<'_, AppState>) -> Result<UiSnapshot, String> {
    if state
        .discovery_controller
        .lock()
        .map_err(|_| "discovery controller lock poisoned")?
        .is_some()
    {
        return Err("stop discovery before resetting the demo".to_owned());
    }
    if state
        .audio_share
        .lock()
        .map_err(|_| "Audio Share state lock poisoned")?
        .is_configured()
    {
        return Err(
            "restart the desktop host to reset a configured physical speaker Route".to_owned(),
        );
    }
    if state
        .microphone
        .lock()
        .map_err(|_| "MicYou state lock poisoned")?
        .is_configured()
    {
        return Err(
            "restart the desktop host to reset a configured physical microphone Route".to_owned(),
        );
    }
    if state
        .live_imu_controller
        .lock()
        .map_err(|_| "live IMU controller lock poisoned")?
        .is_some()
    {
        return Err("stop the physical IMU Route before resetting the demo".to_owned());
    }
    let mut node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
    let local_node_id = node.runtime.snapshot().local_node.id;
    *node = DesktopNodeState::with_local_identity(local_node_id)?;
    let mut control_plane = DesktopControlPlaneState::new(local_node_id)?;
    control_plane.attach_default_pairing_store(local_node_id);
    *state
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned")? = control_plane;
    let session_id = node.bootstrap_session_id;
    PhysicalImuRoute::install(&mut node.runtime, session_id)?;
    *state
        .gamepad_lab
        .lock()
        .map_err(|_| "gamepad lab state lock poisoned".to_owned())? = GamepadLab::new()?;
    let mut selected = state
        .local_shared_capabilities
        .lock()
        .map_err(|_| "local Capability selection lock poisoned")?;
    selected.clear();
    let control_plane = state
        .control_plane
        .lock()
        .map_err(|_| "control-plane state lock poisoned")?;
    Ok(to_ui_snapshot(&node, &selected, &control_plane))
}

#[tauri::command]
fn get_quick_actions(state: State<'_, AppState>) -> Result<Vec<UiQuickAction>, String> {
    let speaker = {
        let audio_share = state
            .audio_share
            .lock()
            .map_err(|_| "Audio Share state lock poisoned")?;
        let node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
        audio_share.dto(&node.runtime)?
    };
    let microphone = {
        let microphone = state
            .microphone
            .lock()
            .map_err(|_| "MicYou state lock poisoned")?;
        let node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
        microphone.dto(&node.runtime)?
    };
    let mut actions = vec![speaker, microphone];
    actions.extend(
        state
            .android_receivers
            .lock()
            .map_err(|_| "Android receiver state lock poisoned")?
            .actions(),
    );
    Ok(actions)
}

#[tauri::command]
fn invoke_quick_action(
    request: InvokeQuickActionRequest,
    state: State<'_, AppState>,
) -> Result<UiQuickAction, String> {
    if android_receivers::AndroidReceiverActions::owns(&request.action_id) {
        return state
            .android_receivers
            .lock()
            .map_err(|_| "Android receiver state lock poisoned".to_owned())?
            .invoke(&request.action_id, request.operation);
    }
    if request.action_id == MICYOU_ACTION_ID {
        let mut microphone = state
            .microphone
            .lock()
            .map_err(|_| "MicYou state lock poisoned")?;
        let mut node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
        microphone.invoke(&mut node.runtime, request, unix_time_ms()?)
    } else {
        let mut audio_share = state
            .audio_share
            .lock()
            .map_err(|_| "Audio Share state lock poisoned")?;
        let mut node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
        audio_share.invoke(&mut node.runtime, request, unix_time_ms()?)
    }
}

#[tauri::command]
fn get_audio_endpoints(state: State<'_, AppState>) -> Result<UiAudioEndpointCatalog, String> {
    let mut audio_share = state
        .audio_share
        .lock()
        .map_err(|_| "Audio Share state lock poisoned")?;
    let can_select = {
        let node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
        audio_share.endpoint_selection_available(&node.runtime)
    };
    Ok(audio_share.endpoint_catalog(can_select))
}

#[tauri::command]
fn select_audio_endpoint(
    request: SelectAudioEndpointRequest,
    state: State<'_, AppState>,
) -> Result<UiQuickAction, String> {
    let mut audio_share = state
        .audio_share
        .lock()
        .map_err(|_| "Audio Share state lock poisoned")?;
    let node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
    audio_share.select_endpoint(&node.runtime, request)
}

#[tauri::command]
fn get_live_imu(state: State<'_, AppState>) -> Result<UiLiveImu, String> {
    state
        .live_imu
        .lock()
        .map_err(|_| "live IMU state lock poisoned".to_owned())
        .map(|snapshot| snapshot.clone())
}

#[tauri::command]
fn get_gamepad_state(state: State<'_, AppState>) -> Result<UiGamepadState, String> {
    state
        .gamepad_lab
        .lock()
        .map_err(|_| "gamepad lab state lock poisoned".to_owned())
        .map(|lab| lab.snapshot())
}

#[tauri::command]
async fn refresh_windows_gamepad_preflight(
    request: RefreshWindowsGamepadPreflightRequest,
    state: State<'_, AppState>,
) -> Result<UiGamepadState, String> {
    let _single_flight = AtomicSingleFlight::acquire(
        &state.windows_gamepad_preflight_running,
        "Windows gamepad preflight is already running",
    )?;
    let projection = tauri::async_runtime::spawn_blocking(move || {
        windows_gamepad_host::probe_read_only(request.controller_kind)
    })
    .await
    .map_err(|_| "Windows gamepad preflight worker panicked".to_owned())?;
    Ok(state
        .gamepad_lab
        .lock()
        .map_err(|_| "gamepad lab state lock poisoned".to_owned())?
        .apply_windows_preflight(projection))
}

#[tauri::command]
fn update_gamepad_state(
    request: UpdateGamepadRequest,
    state: State<'_, AppState>,
) -> Result<UiGamepadState, String> {
    state
        .gamepad_lab
        .lock()
        .map_err(|_| "gamepad lab state lock poisoned".to_owned())?
        .apply(request)
}

#[tauri::command]
fn start_gamepad_dsu(
    request: StartGamepadDsuRequest,
    state: State<'_, AppState>,
) -> Result<UiGamepadState, String> {
    if request.port == 0 {
        return Err("DSU port must be non-zero".to_owned());
    }
    state
        .gamepad_lab
        .lock()
        .map_err(|_| "gamepad lab state lock poisoned".to_owned())?
        .start_dsu_mode(request.port, request.mode)
}

#[tauri::command]
fn stop_gamepad_dsu(state: State<'_, AppState>) -> Result<UiGamepadState, String> {
    state
        .gamepad_lab
        .lock()
        .map_err(|_| "gamepad lab state lock poisoned".to_owned())?
        .stop_dsu()
}

#[tauri::command]
fn start_android_gamepad(
    request: StartAndroidGamepadRequest,
    state: State<'_, AppState>,
) -> Result<UiGamepadState, String> {
    state
        .gamepad_lab
        .lock()
        .map_err(|_| "gamepad lab state lock poisoned".to_owned())?
        .start_android(request.port)
}

#[tauri::command]
fn stop_android_gamepad(state: State<'_, AppState>) -> Result<UiGamepadState, String> {
    state
        .gamepad_lab
        .lock()
        .map_err(|_| "gamepad lab state lock poisoned".to_owned())?
        .stop_android()
}

#[tauri::command]
fn start_windows_gamepad_projection(
    request: StartWindowsGamepadProjectionRequest,
    state: State<'_, AppState>,
) -> Result<UiGamepadState, String> {
    let mut node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
    state
        .gamepad_lab
        .lock()
        .map_err(|_| "gamepad lab state lock poisoned".to_owned())?
        .select_windows_projection(&mut node.runtime, request.controller_kind)
}

#[tauri::command]
fn stop_windows_gamepad_projection(state: State<'_, AppState>) -> Result<UiGamepadState, String> {
    let mut node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
    state
        .gamepad_lab
        .lock()
        .map_err(|_| "gamepad lab state lock poisoned".to_owned())?
        .stop_windows_projection(&mut node.runtime)
}

#[tauri::command]
fn start_controller_host(
    request: StartControllerHostRequest,
    state: State<'_, AppState>,
) -> Result<UiGamepadState, String> {
    let mut node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
    state.gamepad_lab.lock().map_err(|_| "gamepad lab state lock poisoned")?
        .start_controller_host(&mut node.runtime, request.port, request.controller_kind)
}

#[tauri::command]
fn stop_controller_host(state: State<'_, AppState>) -> Result<UiGamepadState, String> {
    let mut node = state.node.lock().map_err(|_| "Node state lock poisoned")?;
    state.gamepad_lab.lock().map_err(|_| "gamepad lab state lock poisoned")?
        .stop_controller_host(&mut node.runtime)
}

#[tauri::command]
fn start_live_imu(
    request: StartLiveImuRequest,
    state: State<'_, AppState>,
) -> Result<UiLiveImu, String> {
    let ip = request
        .ip
        .parse::<IpAddr>()
        .map_err(|_| "live IMU endpoint must be an IP literal".to_owned())?;
    let endpoint =
        SensorServerEndpoint::new(ip, request.port).map_err(|error| error.to_string())?;
    let mut controller = state
        .live_imu_controller
        .lock()
        .map_err(|_| "live IMU controller lock poisoned".to_owned())?;
    if controller
        .as_ref()
        .is_some_and(|controller| controller.worker.is_finished())
    {
        let finished = controller.take().expect("checked as present");
        finished
            .worker
            .join()
            .map_err(|_| "live IMU worker panicked".to_owned())?;
    }
    if controller.is_some() {
        return Err("live IMU lab is already running".to_owned());
    }
    let (epoch, route_id) = {
        let mut node = state
            .node
            .lock()
            .map_err(|_| "physical IMU Runtime lock poisoned".to_owned())?;
        let epoch = state
            .physical_imu
            .begin_start(&mut node.runtime, unix_time_ms()?)?;
        (epoch, state.physical_imu.route_id().to_string())
    };
    {
        let mut snapshot = state
            .live_imu
            .lock()
            .map_err(|_| "live IMU state lock poisoned".to_owned())?;
        *snapshot = UiLiveImu {
            status: "connecting",
            simulated: false,
            route_id,
            route_state: "starting",
            endpoint: Some(endpoint.address().to_string()),
            profile: "capyio.motion.imu-samples/1",
            stream_epoch: epoch,
            sequence: None,
            source_timestamp_nanos: None,
            clock_domain_id: None,
            acceleration: None,
            angular_velocity: None,
            received_samples: 0,
            problem_code: None,
            problem: None,
        };
    }
    let stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&stop);
    let shared = Arc::clone(&state.live_imu);
    let runtime = Arc::clone(&state.node);
    let route = state.physical_imu;
    let worker = thread::spawn(move || {
        run_live_imu(endpoint, epoch, &worker_stop, &shared, &runtime, route)
    });
    *controller = Some(LiveImuController { stop, worker });
    state
        .live_imu
        .lock()
        .map_err(|_| "live IMU state lock poisoned".to_owned())
        .map(|snapshot| snapshot.clone())
}

#[tauri::command]
fn stop_live_imu(state: State<'_, AppState>) -> Result<UiLiveImu, String> {
    let controller = state
        .live_imu_controller
        .lock()
        .map_err(|_| "live IMU controller lock poisoned".to_owned())?
        .take();
    if let Some(controller) = controller {
        controller.stop.store(true, Ordering::Release);
        controller
            .worker
            .join()
            .map_err(|_| "live IMU worker panicked".to_owned())?;
    }
    let (route_state, route_epoch) = {
        let mut node = state
            .node
            .lock()
            .map_err(|_| "physical IMU Runtime lock poisoned".to_owned())?;
        state.physical_imu.stop(&mut node.runtime)?;
        (
            state.physical_imu.route_state(&node.runtime)?,
            state.physical_imu.route_epoch(&node.runtime)?,
        )
    };
    let mut snapshot = state
        .live_imu
        .lock()
        .map_err(|_| "live IMU state lock poisoned".to_owned())?;
    snapshot.status = "stopped";
    snapshot.route_state = route_state_label(route_state);
    snapshot.stream_epoch = route_epoch;
    Ok(snapshot.clone())
}

fn run_live_imu(
    endpoint: SensorServerEndpoint,
    epoch: u64,
    stop: &Arc<AtomicBool>,
    shared: &Arc<Mutex<UiLiveImu>>,
    runtime: &Arc<Mutex<DesktopNodeState>>,
    route: PhysicalImuRoute,
) {
    if let Err(problem) = run_live_imu_inner(endpoint, epoch, stop, shared, runtime, route) {
        stop.store(true, Ordering::Release);
        let runtime_update = runtime
            .lock()
            .map_err(|_| "physical IMU Runtime lock poisoned".to_owned())
            .and_then(|mut node| {
                route.report_offline(&mut node.runtime, problem.clone())?;
                let retained = route.latest_problem(&node.runtime);
                Ok((
                    route.route_state(&node.runtime)?,
                    route.route_epoch(&node.runtime)?,
                    retained,
                ))
            });
        if let Ok(mut snapshot) = shared.lock() {
            match runtime_update {
                Ok((route_state, route_epoch, retained)) => {
                    snapshot.status = "offline";
                    snapshot.route_state = route_state_label(route_state);
                    snapshot.stream_epoch = route_epoch;
                    snapshot.problem_code = retained.as_ref().map(|item| item.code.clone());
                    snapshot.problem = retained
                        .and_then(|item| item.technical_detail)
                        .or(Some(problem));
                }
                Err(runtime_error) => {
                    snapshot.status = "failed";
                    snapshot.route_state = "failed";
                    snapshot.problem_code = Some("CAPY.RUNTIME.IMU_LIFECYCLE".to_owned());
                    snapshot.problem = Some(runtime_error);
                }
            }
        }
    }
}

fn run_live_imu_inner(
    endpoint: SensorServerEndpoint,
    epoch: u64,
    stop: &Arc<AtomicBool>,
    shared: &Arc<Mutex<UiLiveImu>>,
    runtime: &Arc<Mutex<DesktopNodeState>>,
    route: PhysicalImuRoute,
) -> Result<(), String> {
    let config =
        SensorServerConnectionConfig::new(Duration::from_secs(5), Duration::from_millis(500))
            .map_err(|error| error.to_string())?;
    let (sender, receiver) = mpsc::sync_channel(256);
    let accelerometer = spawn_live_reader(
        endpoint,
        SensorKind::Accelerometer,
        config,
        sender.clone(),
        Arc::clone(stop),
    );
    match receiver
        .recv_timeout(Duration::from_secs(10))
        .map_err(|error| format!("accelerometer connection timed out: {error}"))?
    {
        LiveWorkerEvent::Connected(SensorKind::Accelerometer) => {}
        LiveWorkerEvent::Failed { kind, detail } => {
            return Err(format!("{kind:?} reader failed: {detail}"));
        }
        event => return Err(format!("unexpected initial live IMU event: {event:?}")),
    }
    let gyroscope = spawn_live_reader(
        endpoint,
        SensorKind::Gyroscope,
        config,
        sender,
        Arc::clone(stop),
    );
    let mut assembler =
        SensorServerImuAssembler::new(capyio_core::StreamId::new(), epoch, 1_000_000_000, 0)
            .map_err(|error| error.to_string())?;
    let started = Instant::now();
    while !stop.load(Ordering::Acquire) {
        let event = match receiver.recv_timeout(Duration::from_secs(1)) {
            Ok(event) => event,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(error) => return Err(format!("live IMU event channel failed: {error}")),
        };
        match event {
            LiveWorkerEvent::Connected(SensorKind::Gyroscope) => {
                let (route_state, route_epoch) = {
                    let mut node = runtime
                        .lock()
                        .map_err(|_| "physical IMU Runtime lock poisoned".to_owned())?;
                    route.activate(&mut node.runtime)?;
                    (
                        route.route_state(&node.runtime)?,
                        route.route_epoch(&node.runtime)?,
                    )
                };
                let mut snapshot = shared
                    .lock()
                    .map_err(|_| "live IMU state lock poisoned".to_owned())?;
                snapshot.status = "active";
                snapshot.route_state = route_state_label(route_state);
                snapshot.stream_epoch = route_epoch;
            }
            LiveWorkerEvent::Connected(_) => {}
            LiveWorkerEvent::Reading(reading) => {
                let receive_timestamp_nanos = u64::try_from(started.elapsed().as_nanos())
                    .unwrap_or(u64::MAX)
                    .saturating_add(1);
                if let AssembleOutcome::Emitted { envelope, .. } = assembler
                    .ingest(reading, receive_timestamp_nanos)
                    .map_err(|error| error.to_string())?
                {
                    let mut snapshot = shared
                        .lock()
                        .map_err(|_| "live IMU state lock poisoned".to_owned())?;
                    snapshot.sequence = Some(envelope.sequence);
                    snapshot.source_timestamp_nanos = Some(envelope.source_timestamp_nanos);
                    snapshot.clock_domain_id = Some(envelope.clock_domain_id.clone());
                    snapshot.acceleration = Some(vector3(envelope.payload.acceleration));
                    snapshot.angular_velocity = Some(vector3(envelope.payload.angular_velocity));
                    snapshot.received_samples = snapshot.received_samples.saturating_add(1);
                }
            }
            LiveWorkerEvent::Failed { kind, detail } => {
                return Err(format!("{kind:?} reader failed: {detail}"));
            }
        }
    }
    stop.store(true, Ordering::Release);
    accelerometer
        .join()
        .map_err(|_| "accelerometer reader thread panicked".to_owned())?;
    gyroscope
        .join()
        .map_err(|_| "gyroscope reader thread panicked".to_owned())?;
    Ok(())
}

fn spawn_live_reader(
    endpoint: SensorServerEndpoint,
    kind: SensorKind,
    config: SensorServerConnectionConfig,
    sender: SyncSender<LiveWorkerEvent>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        if let Err(detail) = read_live_sensor(endpoint, kind, config, &sender, &stop) {
            let _ = sender.try_send(LiveWorkerEvent::Failed { kind, detail });
        }
    })
}

fn read_live_sensor(
    endpoint: SensorServerEndpoint,
    kind: SensorKind,
    config: SensorServerConnectionConfig,
    sender: &SyncSender<LiveWorkerEvent>,
    stop: &AtomicBool,
) -> Result<(), String> {
    let mut client = SensorServerWebSocketClient::connect(endpoint, kind, config)
        .map_err(|error| error.to_string())?;
    sender
        .try_send(LiveWorkerEvent::Connected(kind))
        .map_err(|error| error.to_string())?;
    while !stop.load(Ordering::Acquire) {
        match client.read().map_err(|error| error.to_string())? {
            SensorServerReadOutcome::Reading(reading) => sender
                .try_send(LiveWorkerEvent::Reading(reading))
                .map_err(|error| error.to_string())?,
            SensorServerReadOutcome::TimedOut | SensorServerReadOutcome::ControlHandled(_) => {}
            SensorServerReadOutcome::Closed { code } => {
                return Err(format!("connection closed with code {code:?}"));
            }
        }
    }
    client.close().map_err(|error| error.to_string())
}

/// Debug-only operator-assisted physical Android -> DSU gate.
#[cfg(debug_assertions)]
pub fn run_gamepad_physical_gate(android_port: u16, dsu_port: u16) -> Result<(), String> {
    gamepad_lab::run_physical_gamepad_gate(android_port, dsu_port)
}

/// Debug-only Runtime-owned physical Android -> Windows DS4 Gate.
#[cfg(debug_assertions)]
pub fn run_windows_ds4_runtime_gate(android_port: u16, hold_seconds: u64) -> Result<(), String> {
    gamepad_lab::run_windows_ds4_runtime_gate(android_port, hold_seconds)
}

/// Debug-only Runtime-owned physical Android -> Windows DS4-only Gate.
#[cfg(debug_assertions)]
pub fn run_windows_ds4_only_runtime_gate(
    android_port: u16,
    hold_seconds: u64,
) -> Result<(), String> {
    gamepad_lab::run_windows_ds4_only_runtime_gate(android_port, hold_seconds)
}

/// Debug-only operator-assisted physical Android -> DSU + VIIPER gate.
#[cfg(debug_assertions)]
pub fn run_gamepad_viiper_physical_gate(
    android_port: u16,
    dsu_port: u16,
    viiper_port: u16,
    hold_seconds: u64,
) -> Result<(), String> {
    gamepad_lab::run_physical_viiper_gamepad_gate(android_port, dsu_port, viiper_port, hold_seconds)
}

/// Debug-only operator-assisted physical Android touch+IMU -> native DS4 gate.
#[cfg(debug_assertions)]
pub fn run_gamepad_ds4_physical_gate(
    android_port: u16,
    viiper_port: u16,
    hold_seconds: u64,
) -> Result<(), String> {
    gamepad_lab::run_physical_ds4_gamepad_gate(android_port, viiper_port, hold_seconds)
}

/// Debug-only fixed-config read-only Windows gamepad host preflight.
#[cfg(debug_assertions)]
pub fn run_windows_gamepad_read_only_preflight() -> Result<(), String> {
    windows_gamepad_host::run_read_only_preflight_gate()
}

pub fn run() {
    let mut node = DesktopNodeState::production().unwrap_or_else(|error| {
        eprintln!("CAPYIO_NODE_IDENTITY_STARTUP_FAILED: {error}");
        std::process::exit(2);
    });
    let session_id = node.bootstrap_session_id;
    let physical_imu = PhysicalImuRoute::install(&mut node.runtime, session_id)
        .expect("valid physical IMU Runtime catalog");
    let live_imu = UiLiveImu::idle(physical_imu, &node.runtime).expect("valid physical IMU Route");
    let audio_share = Arc::new(Mutex::new(AudioShareQuickAction::install(
        &mut node.runtime,
        session_id,
    )));
    let microphone = Arc::new(Mutex::new(MicrophoneQuickAction::install(
        &mut node.runtime,
        session_id,
    )));
    let windows_host = WindowsGamepadHost::install(&mut node.runtime, session_id)
        .expect("valid fixed Windows gamepad host configuration");
    let gamepad_lab = Arc::new(Mutex::new(
        GamepadLab::new_with_windows_host(windows_host).expect("valid gamepad simulator"),
    ));
    let local_node_id = node.runtime.snapshot().local_node.id;
    let mut desktop_control_plane =
        DesktopControlPlaneState::new(local_node_id).expect("valid desktop control-plane owner");
    desktop_control_plane.attach_default_pairing_store(local_node_id);
    let control_plane = Arc::new(Mutex::new(desktop_control_plane));
    let node = Arc::new(Mutex::new(node));
    let audio_stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&audio_stop);
    let worker_audio_share = Arc::clone(&audio_share);
    let worker_microphone = Arc::clone(&microphone);
    let worker_node = Arc::clone(&node);
    let audio_worker = thread::spawn(move || {
        while !worker_stop.load(Ordering::Acquire) {
            if let (Ok(mut audio_share), Ok(mut node)) =
                (worker_audio_share.lock(), worker_node.lock())
            {
                audio_share.poll(&mut node.runtime);
            }
            if let (Ok(mut microphone), Ok(mut node)) =
                (worker_microphone.lock(), worker_node.lock())
            {
                microphone.poll(&mut node.runtime);
            }
            thread::sleep(Duration::from_millis(250));
        }
    });
    let gamepad_stop = Arc::new(AtomicBool::new(false));
    let worker_stop = Arc::clone(&gamepad_stop);
    let worker_gamepad = Arc::clone(&gamepad_lab);
    let worker_node = Arc::clone(&node);
    let gamepad_worker = thread::Builder::new()
        .name("capyio-windows-gamepad".to_owned())
        .spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                if let (Ok(mut node), Ok(mut gamepad)) = (worker_node.lock(), worker_gamepad.lock())
                {
                    gamepad.poll_windows_projection(&mut node.runtime);
                }
                thread::sleep(Duration::from_millis(4));
            }
        })
        .expect("start Windows gamepad projection worker");
    tauri::Builder::default()
        .manage(AppState {
            node,
            control_plane,
            control_links: Arc::new(Mutex::new(BTreeMap::new())),
            paired_listener: Mutex::new(None),
            discovery_controller: Mutex::new(None),
            local_shared_capabilities: Arc::new(Mutex::new(BTreeSet::new())),
            physical_imu,
            live_imu: Arc::new(Mutex::new(live_imu)),
            live_imu_controller: Mutex::new(None),
            gamepad_lab,
            gamepad_worker: GamepadProjectionWorker {
                stop: gamepad_stop,
                worker: Some(gamepad_worker),
            },
            windows_gamepad_preflight_running: AtomicBool::new(false),
            audio_share,
            microphone,
            audio_worker: AudioQuickActionWorker {
                stop: audio_stop,
                worker: Some(audio_worker),
            },
            android_receivers: Arc::new(Mutex::new(
                android_receivers::AndroidReceiverActions::new(),
            )),
        })
        .invoke_handler(tauri::generate_handler![
            get_controller_use,
            start_controller_use,
            stop_controller_use,
            get_resource_requests,
            resolve_resource_request,
            controller_settings::get_remote_controller_settings,
            controller_settings::set_remote_controller_settings,
            diagnostics::get_diagnostics,
            display_control::get_display_sender_state,
            display_workflow::get_display_peers,
            display_workflow::get_display_use_state,
            display_workflow::start_display_use,
            display_workflow::stop_display_use,
            display_control::start_display_sender,
            display_control::stop_display_sender,
            get_snapshot,
            start_discovery,
            get_discovery_interfaces,
            get_discovery_candidates,
            create_pairing_invitation,
            connect_discovered_peer,
            connect_paired_peer_at,
            start_paired_listener,
            stop_paired_listener,
            get_paired_listener_status,
            get_paired_peers,
            check_paired_credential,
            disconnect_peer,
            stop_discovery,
            set_route,
            set_local_capability_shared,
            set_remote_capability_use,
            reset_demo,
            get_live_imu,
            start_live_imu,
            stop_live_imu,
            get_gamepad_state,
            refresh_windows_gamepad_preflight,
            update_gamepad_state,
            start_gamepad_dsu,
            stop_gamepad_dsu,
            start_android_gamepad,
            stop_android_gamepad,
            start_windows_gamepad_projection,
            stop_windows_gamepad_projection,
            start_controller_host,
            stop_controller_host,
            get_quick_actions,
            invoke_quick_action,
            get_audio_endpoints,
            select_audio_endpoint
        ])
        .run(tauri::generate_context!())
        .expect("run CapyIO Tauri application");
}

fn to_ui_snapshot(
    node: &DesktopNodeState,
    selected: &BTreeSet<CapabilityId>,
    control_plane: &DesktopControlPlaneState,
) -> UiSnapshot {
    let snapshot = node.runtime.snapshot();
    let local_node_id = snapshot.local_node.id;
    let bootstrap_peer_id = node
        .runtime
        .session(node.bootstrap_session_id)
        .ok()
        .map(|session| session.remote_node_id);
    let all_nodes = std::iter::once(&snapshot.local_node).chain(snapshot.peers.iter());
    let nodes = all_nodes
        .clone()
        .map(|node| UiNode {
            id: node.id.to_string(),
            display_name: node.display_name.clone(),
            platform: platform_label(&node.platform),
            platform_version: node.platform_version.clone(),
            online: node.online_state == OnlineState::Online,
            local: node.id == local_node_id,
            capability_count: node.capabilities.len(),
        })
        .collect();
    let capabilities = all_nodes
        .clone()
        .flat_map(|node| {
            let local = node.id == local_node_id;
            node.capabilities.values().map(move |capability| {
                let adapter_type = node
                    .adapter_instances
                    .get(&capability.adapter_instance_id)
                    .map(|adapter| adapter.adapter_type.as_str())
                    .unwrap_or("unknown");
                let simulated = Some(node.id) == bootstrap_peer_id
                    || (local
                        && matches!(
                            adapter_type,
                            "capyio.windows.audio" | "capyio.windows.projection"
                        ));
                let selectable_for_sharing = local
                    && capability.availability != Availability::Offline
                    && capability
                        .ports
                        .values()
                        .any(|port| port.direction == PortDirection::Source);
                UiCapability {
                    id: capability.id.to_string(),
                    node_id: node.id.to_string(),
                    node_name: node.display_name.clone(),
                    display_name: capability.display_name.clone(),
                    capability_class: capability_class_label(&capability.class),
                    local,
                    availability: availability_label(capability.availability),
                    permission_requirement: permission_requirement_label(
                        capability.permission_requirement,
                    ),
                    inventory_source: if simulated {
                        "runtime_catalog"
                    } else if local {
                        "host_adapter_catalog"
                    } else {
                        "authenticated_peer_catalog"
                    },
                    simulated,
                    selectable_for_sharing,
                    selected_for_sharing: selectable_for_sharing
                        && selected.contains(&capability.id),
                    ports: capability
                        .ports
                        .values()
                        .map(|port| UiCapabilityPort {
                            id: port.id.to_string(),
                            display_name: port.display_name.clone(),
                            direction: port_direction_label(port.direction),
                            profile: format!("{}/{}", port.profile.name, port.profile.major),
                            formats: port
                                .formats
                                .iter()
                                .map(|format| format.id.clone())
                                .collect(),
                        })
                        .collect(),
                }
            })
        })
        .collect();
    let adapters = all_nodes
        .clone()
        .flat_map(|node| {
            node.adapter_instances
                .values()
                .map(move |adapter| UiAdapter {
                    id: adapter.id.to_string(),
                    node_name: node.display_name.clone(),
                    display_name: adapter.display_name.clone(),
                    adapter_type: adapter.adapter_type.clone(),
                    deployment_mode: deployment_label(adapter.deployment_mode).to_owned(),
                    state: format!("{:?}", adapter.state).to_lowercase(),
                    health: format!("{:?}", adapter.health).to_lowercase(),
                    capability_count: adapter.owned_capabilities.len(),
                })
        })
        .collect();
    let routes = snapshot
        .routes
        .iter()
        // Real pending/starting Routes must be visible too: the resource UI
        // derives waiting/Cancel/Stop from this authoritative runtime list.
        .map(|route| {
            let mut ui = route_to_ui(route, &snapshot.local_node, &snapshot.peers);
            ui.error = snapshot.problems.iter().rev()
                .find(|problem| route.diagnostic_ids.contains(&problem.id))
                .map(|problem| format!("{}：{}", problem.human_message, problem.technical_detail.as_deref().unwrap_or(&problem.code)));
            ui
        })
        .collect();
    let events = snapshot
        .events
        .iter()
        .map(|event| UiEvent {
            sequence: event.sequence,
            summary: format!("{:?}", event.kind),
        })
        .collect();
    let port_leases = snapshot
        .port_leases
        .iter()
        .map(|lease| UiPortLease {
            node_id: lease.port.node_id.to_string(),
            capability_id: lease.port.capability_id.to_string(),
            port_id: lease.port.port_id.to_string(),
            route_id: lease.route_id.to_string(),
            session_id: lease.session_id.to_string(),
            expires_at_ms: lease.expires_at_ms,
        })
        .collect();

    UiSnapshot {
        backend_mode: "tauri_demo",
        schema_version: 5,
        project_version: env!("CARGO_PKG_VERSION"),
        control_plane: UiControlPlaneStatus {
            schema_version: 1,
            simulated: false,
            discovery_state: if control_plane.discovery_listening {
                "listening"
            } else {
                "not_started"
            },
            pairing_state: if control_plane.credential_store_failed {
                "failed"
            } else if control_plane.credential_store_ready {
                "ready"
            } else {
                "not_configured"
            },
            transport_state: if control_plane.authenticated_connection_count > 0 {
                "connected"
            } else {
                "not_connected"
            },
            catalog_exchange_state: if control_plane.catalog_exchange_active {
                "active"
            } else {
                "not_connected"
            },
            discovered_candidate_count: control_plane.discovery_ingress.candidates().len(),
            paired_peer_count: control_plane.paired_peers.peers().len(),
            authenticated_connection_count: control_plane.authenticated_connection_count,
            listen_port: None,
            pairing_store_path: control_plane.pairing_store.as_ref().map(|store| store.directory_path().display().to_string()),
            process_user_sid: current_process_sid_for_ui(),
        },
        nodes,
        capabilities,
        routes,
        port_leases,
        adapters,
        events,
        warnings: vec![
            "Tauri Demo 的 Route/授权/指标仍为确定性数据；只有显式启动的 Physical IMU Lab 会访问一个经校验的 IP 端点。".to_owned(),
            "能力目录当前由确定性 bootstrap 初始化；选择仅保存在当前进程，不代表真实硬件枚举、授权或网络发布。".to_owned(),
        ],
        imu_fixture: build_imu_fixture(),
    }
}

fn update_local_capability_selection(
    runtime: &NodeRuntime,
    selected: &mut BTreeSet<CapabilityId>,
    capability_id: CapabilityId,
    enabled: bool,
) -> Result<(), String> {
    let snapshot = runtime.snapshot();
    snapshot
        .local_node
        .capabilities
        .get(&capability_id)
        .ok_or_else(|| "Capability is not advertised by the local Node".to_owned())?;
    let mut candidate = selected.clone();
    if enabled {
        candidate.insert(capability_id);
    } else {
        candidate.remove(&capability_id);
    }
    project_publication_catalog(&snapshot.local_node, &candidate)
        .map_err(|error| error.to_string())?;
    *selected = candidate;
    Ok(())
}

fn build_imu_fixture() -> UiImuFixture {
    const FIXTURE: &str = include_str!("../../../../fixtures/imu/imu_samples_v1.jsonl");
    let envelopes = parse_imu_fixture_jsonl(FIXTURE, 64).expect("valid compiled IMU fixture");
    let first = envelopes.first().expect("non-empty compiled IMU fixture");
    let mut fanout =
        BoundedFanout::new(ImuSampleV1::profile(), first.stream_id, first.stream_epoch);
    fanout
        .register_consumer("numeric-panel", 64)
        .expect("valid Panel queue");
    fanout
        .register_consumer("jsonl-recorder", 64)
        .expect("valid Recorder queue");
    for envelope in envelopes.iter().cloned() {
        let outcomes = fanout.publish(envelope);
        assert!(outcomes.values().all(Result::is_ok));
    }
    let mut panel = NumericImuPanel::default();
    let mut recorder = BoundedJsonlRecorder::new(64, 4096).expect("valid Recorder bounds");
    while let Some(delivery) = fanout.pop("numeric-panel").expect("registered Panel") {
        panel.consume(delivery);
    }
    while let Some(delivery) = fanout.pop("jsonl-recorder").expect("registered Recorder") {
        assert_eq!(
            recorder.record(&delivery).expect("serializable delivery"),
            RecorderOutcome::Recorded
        );
    }
    let last_envelope = envelopes.last().expect("non-empty compiled IMU fixture");
    let sample = panel
        .last_sample
        .expect("numeric Panel consumed compiled IMU fixture");
    UiImuFixture {
        mode: "deterministic_fixture",
        simulated: true,
        profile: "capyio.motion.imu-samples/1",
        sequence: last_envelope.sequence,
        source_timestamp_nanos: last_envelope.source_timestamp_nanos,
        clock_domain_id: last_envelope.clock_domain_id.clone(),
        acceleration: vector3(sample.acceleration),
        angular_velocity: vector3(sample.angular_velocity),
        panel_received: panel.received,
        panel_missing_sequences: panel.missing_sequences,
        recorder_records: recorder.len(),
        panel_route_state: "active",
        recorder_route_state: "active",
    }
}

fn vector3(value: [f64; 3]) -> UiVector3 {
    UiVector3 {
        x: value[0],
        y: value[1],
        z: value[2],
    }
}

fn route_to_ui(route: &Route, local: &NodeDescriptor, peers: &[NodeDescriptor]) -> UiRoute {
    let source = resolve_port(route.source, local, peers);
    let sink = resolve_port(route.sink, local, peers);
    let active = route.state == RouteState::Active;
    let title = format!("{} → {}", source.capability_name, sink.capability_name);
    let summary = format!("{} → {}", source.node_name, sink.node_name);
    let format_summary = route
        .selected_format
        .as_ref()
        .or_else(|| route.compatible_formats.first())
        .map(|format| format.id.clone());
    let qos_modes = route
        .compatible_qos_modes
        .iter()
        .map(qos_label)
        .map(str::to_owned)
        .collect();
    let projection_note = match sink.capability_class.as_str() {
        "panel" => "CapyIO 应用内 Panel（模拟）",
        "gamepad" => "本地游戏手柄投影（best-effort，模拟）",
        "microphone" => "Windows 系统端点投影（驱动尚未实现）",
        "speaker" => "Android 应用内播放端（模拟）",
        _ => "标准 Port Sink",
    }
    .to_owned();

    UiRoute {
        id: route.id.to_string(),
        error: None,
        source_capability_id: Some(route.source.capability_id.to_string()),
        sink_capability_id: Some(route.sink.capability_id.to_string()),
        title,
        summary,
        profile: format!("{}/{}", route.profile.name, route.profile.major),
        backend: format!("{:?}", route.backend).to_lowercase(),
        state: route_state_label(route.state).to_owned(),
        active,
        authorization: match route.authorization {
            AuthorizationState::Pending => "pending",
            AuthorizationState::Authorized { .. } => "authorized",
            AuthorizationState::Denied => "denied",
            AuthorizationState::Revoked => "revoked",
        },
        authorization_expires_at_ms: match route.authorization {
            AuthorizationState::Authorized { expires_at_ms } => expires_at_ms,
            _ => None,
        },
        source,
        sink,
        format_summary,
        qos_modes,
        projection_note,
        metrics: demo_metrics(&route.profile.name, active),
    }
}

fn resolve_port(reference: PortRef, local: &NodeDescriptor, peers: &[NodeDescriptor]) -> UiPort {
    let node = std::iter::once(local)
        .chain(peers.iter())
        .find(|node| node.id == reference.node_id)
        .expect("demo Route references advertised Node");
    let capability = node
        .capabilities
        .get(&reference.capability_id)
        .expect("demo Route references advertised Capability");
    let port = capability
        .ports
        .get(&reference.port_id)
        .expect("demo Route references advertised Port");
    UiPort {
        node_name: node.display_name.clone(),
        capability_name: capability.display_name.clone(),
        capability_class: capability_class_label(&capability.class),
        port_name: port.display_name.clone(),
        direction: port_direction_label(port.direction).to_owned(),
    }
}

fn capability_class_label(value: &CapabilityClass) -> String {
    match value {
        CapabilityClass::Custom(custom) => custom.clone(),
        other => format!("{other:?}").to_lowercase(),
    }
}

fn platform_label(value: &capyio_core::Platform) -> String {
    match value {
        capyio_core::Platform::Unknown(detail) => detail.clone(),
        other => format!("{other:?}").to_lowercase(),
    }
}

const fn deployment_label(value: AdapterDeploymentMode) -> &'static str {
    match value {
        AdapterDeploymentMode::InProcess => "in_process",
        AdapterDeploymentMode::Sidecar => "sidecar",
        AdapterDeploymentMode::ExternalService => "external_service",
        AdapterDeploymentMode::DriverBacked => "driver_backed",
    }
}

const fn port_direction_label(value: PortDirection) -> &'static str {
    match value {
        PortDirection::Source => "source",
        PortDirection::Sink => "sink",
        PortDirection::Control => "control",
    }
}

const fn availability_label(value: Availability) -> &'static str {
    match value {
        Availability::Available => "available",
        Availability::Busy => "busy",
        Availability::PermissionRequired => "permission_required",
        Availability::Offline => "offline",
    }
}

const fn permission_requirement_label(value: PermissionRequirement) -> &'static str {
    match value {
        PermissionRequirement::None => "none",
        PermissionRequirement::UserConfirmation => "user_confirmation",
        PermissionRequirement::ForegroundService => "foreground_service",
        PermissionRequirement::Privileged => "privileged",
    }
}

fn qos_label(value: &QosMode) -> &str {
    match value {
        QosMode::Basic => "basic",
        QosMode::Interactive => "interactive",
        QosMode::Measurement => "measurement",
        QosMode::Custom(custom) => custom,
    }
}

const fn route_state_label(value: RouteState) -> &'static str {
    match value {
        RouteState::Draft => "draft",
        RouteState::Prepared => "prepared",
        RouteState::Starting => "starting",
        RouteState::Active => "active",
        RouteState::Stopping => "stopping",
        RouteState::Stopped => "stopped",
        RouteState::Failed => "failed",
        RouteState::Offline => "offline",
    }
}

fn demo_metrics(profile: &str, active: bool) -> UiMetricSet {
    if !active {
        return UiMetricSet {
            estimated_latency_ms: None,
            packet_loss_percent: None,
            buffer_fill_ms: None,
            simulated: true,
        };
    }
    let (latency, loss, buffer) = if profile.contains("audio") {
        (47.3, 0.03, 30.0)
    } else if profile.contains("video") {
        (81.2, 0.07, 66.0)
    } else {
        (18.6, 0.01, 12.0)
    };
    UiMetricSet {
        estimated_latency_ms: Some(latency),
        packet_loss_percent: Some(loss),
        buffer_fill_ms: Some(buffer),
        simulated: true,
    }
}

fn unix_time_ms() -> Result<u64, String> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before UNIX epoch".to_owned())?;
    u64::try_from(elapsed.as_millis()).map_err(|_| "system time is out of range".to_owned())
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        net::{Ipv4Addr, TcpListener},
        path::PathBuf,
    };

    use tungstenite::{Message, accept};

    use super::*;

    #[test]
    fn probe_heartbeat_accepts_bounded_settings_interleave_only() {
        let settings = || ReceivedControlMessage::ControllerSettingsState(capyio_protocol::v1::ControllerSettingsState {
            revision: 1, motion_enabled: true, haptics_strength: 70, request_id: 0, error: String::new(),
        });
        let heartbeat = |sequence| ReceivedControlMessage::Heartbeat(capyio_protocol::ValidatedControlHeartbeat {
            message_id: capyio_core::MessageId::new(), session_id: capyio_core::SessionId::new(), sequence, acknowledgement: true,
        });
        let mut messages = vec![settings(), heartbeat(1)].into_iter();
        assert!(receive_probe_heartbeat(|| Ok(messages.next().unwrap())).is_ok());
        assert!(receive_probe_heartbeat(|| Ok(settings())).is_err());
        assert!(receive_probe_heartbeat(|| Ok(heartbeat(2))).is_err());
        assert!(receive_probe_heartbeat(|| Ok(ReceivedControlMessage::ControllerSettingsRequest(capyio_protocol::v1::ControllerSettingsRequest {
            request_id: 1, expected_revision: 1, motion_enabled: true, haptics_strength: 70,
        }))).is_err());
    }

    struct TemporaryDirectory(PathBuf);

    impl TemporaryDirectory {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("capyio-desktop-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir(&path).expect("create temporary desktop test directory");
            Self(path)
        }
    }

    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn physical_node() -> (DesktopNodeState, PhysicalImuRoute) {
        let mut node = DesktopNodeState::demo().expect("demo Runtime bootstrap");
        let session_id = node.bootstrap_session_id;
        let route = PhysicalImuRoute::install(&mut node.runtime, session_id)
            .expect("physical Route fixture");
        (node, route)
    }

    #[test]
    fn idle_live_imu_dto_is_explicitly_real_but_inactive() {
        let (node, route) = physical_node();
        let snapshot = UiLiveImu::idle(route, &node.runtime).expect("idle DTO");
        assert_eq!(snapshot.status, "idle");
        assert!(!snapshot.simulated);
        assert_eq!(snapshot.route_state, "draft");
        assert_eq!(snapshot.stream_epoch, 0);
        assert!(snapshot.acceleration.is_none());
        assert!(snapshot.problem.is_none());
    }

    #[test]
    fn capability_catalog_separates_local_sharing_from_peer_inventory() {
        let node = DesktopNodeState::demo().expect("demo Runtime bootstrap");
        let runtime = node.runtime.snapshot();
        let local_source = runtime
            .local_node
            .capabilities
            .values()
            .find(|capability| {
                capability
                    .ports
                    .values()
                    .any(|port| port.direction == PortDirection::Source)
            })
            .expect("local Source Capability")
            .id;
        let local_sink = runtime
            .local_node
            .capabilities
            .values()
            .find(|capability| {
                capability
                    .ports
                    .values()
                    .all(|port| port.direction == PortDirection::Sink)
            })
            .expect("local Sink-only Capability")
            .id;
        let peer_source = runtime
            .peers
            .first()
            .expect("peer Node")
            .capabilities
            .values()
            .find(|capability| {
                capability
                    .ports
                    .values()
                    .any(|port| port.direction == PortDirection::Source)
            })
            .expect("peer Source Capability")
            .id;
        let mut selected = BTreeSet::new();

        update_local_capability_selection(&node.runtime, &mut selected, local_source, true)
            .expect("select local Source");
        assert!(
            update_local_capability_selection(&node.runtime, &mut selected, local_sink, true)
                .is_err()
        );
        assert!(
            update_local_capability_selection(&node.runtime, &mut selected, peer_source, true)
                .is_err()
        );

        let control_plane =
            DesktopControlPlaneState::new(runtime.local_node.id).expect("control plane");
        let dto = to_ui_snapshot(&node, &selected, &control_plane);
        assert_eq!(dto.schema_version, 5);
        assert_eq!(dto.control_plane.schema_version, 1);
        assert!(!dto.control_plane.simulated);
        assert_eq!(dto.control_plane.discovery_state, "not_started");
        assert_eq!(dto.control_plane.pairing_state, "not_configured");
        assert_eq!(dto.control_plane.transport_state, "not_connected");
        assert_eq!(dto.control_plane.catalog_exchange_state, "not_connected");
        assert_eq!(dto.control_plane.discovered_candidate_count, 0);
        assert_eq!(dto.control_plane.paired_peer_count, 0);
        assert_eq!(dto.control_plane.authenticated_connection_count, 0);
        assert!(dto.capabilities.iter().any(|capability| {
            capability.local
                && capability.id == local_source.to_string()
                && capability.selectable_for_sharing
                && capability.selected_for_sharing
        }));
        assert!(dto.capabilities.iter().any(|capability| {
            !capability.local
                && capability.id == peer_source.to_string()
                && !capability.selectable_for_sharing
                && !capability.selected_for_sharing
        }));
        assert_eq!(
            dto.capabilities
                .iter()
                .filter(|capability| capability.capability_class == "touchpad")
                .count(),
            2
        );
        for route in &dto.routes {
            let source = runtime
                .routes
                .iter()
                .find(|candidate| candidate.id.to_string() == route.id)
                .expect("UI Route remains Runtime-owned");
            assert_eq!(
                route.source_capability_id.as_deref(),
                Some(source.source.capability_id.to_string()).as_deref()
            );
            assert_eq!(
                route.sink_capability_id.as_deref(),
                Some(source.sink.capability_id.to_string()).as_deref()
            );
            assert_ne!(route.authorization, "unknown");
        }
    }

    #[test]
    fn pending_non_demo_route_is_visible_for_resource_cancel() {
        let mut node = DesktopNodeState::demo().unwrap();
        let template = node.runtime.route(node.demo_routes.phone_microphone_to_windows).unwrap().clone();
        let id = RouteId::new();
        node.runtime.create_route_with_id(id, template.session_id, template.source, template.sink, template.backend).unwrap();
        assert!(!node.demo_routes.all().contains(&id));
        let control = DesktopControlPlaneState::new(node.runtime.snapshot().local_node.id).unwrap();
        let dto = to_ui_snapshot(&node, &BTreeSet::new(), &control);
        let pending = dto.routes.iter().find(|route| route.id == id.to_string()).expect("real pending Route must reach resource UI");
        assert_eq!(pending.state, "draft");
        assert_eq!(pending.authorization, "pending");
        assert!(!pending.active);
        assert_eq!(pending.source_capability_id.as_deref(), Some(template.source.capability_id.to_string()).as_deref());
        assert_eq!(pending.sink_capability_id.as_deref(), Some(template.sink.capability_id.to_string()).as_deref());
        node.runtime.report_route_offline(id, capyio_core::Problem {
            id: capyio_core::ProblemId::new(), code: "CAPY.AUDIO_ROUTE.FAILED".into(),
            category: capyio_core::ProblemCategory::Transport,
            severity: capyio_core::ProblemSeverity::Warning, retryable: true,
            related_node: None, related_adapter: None, related_route: Some(id),
            human_message: "音频启动失败".into(), technical_detail: Some("phase=worker; exact failure".into()),
        }).unwrap();
        let dto = to_ui_snapshot(&node, &BTreeSet::new(), &control);
        let failed = dto.routes.iter().find(|route| route.id == id.to_string()).unwrap();
        assert_eq!(failed.state, "offline");
        assert!(failed.error.as_deref().unwrap().contains("phase=worker; exact failure"));
    }

    #[test]
    fn desktop_control_plane_snapshot_comes_from_host_owned_state() {
        use capyio_discovery::DiscoveryAnnouncement;
        use capyio_pairing::{CertificateFingerprint, CredentialHandle, PairedPeerRecord};

        let node = DesktopNodeState::demo().expect("demo Runtime bootstrap");
        let mut control_plane =
            DesktopControlPlaneState::new(node.runtime.snapshot().local_node.id)
                .expect("control plane");
        let peer_id = capyio_core::NodeId::new();
        control_plane
            .discovery_ingress
            .ingest(
                Ipv4Addr::new(192, 168, 1, 20).into(),
                &DiscoveryAnnouncement::new(peer_id, 42_420, 7)
                    .expect("announcement")
                    .encode(),
                100,
            )
            .expect("candidate");
        control_plane
            .paired_peers
            .add(
                PairedPeerRecord::new(
                    peer_id,
                    "Test peer",
                    "peer.capyio.test",
                    CredentialHandle::new("os-keystore:test-peer").expect("handle"),
                    CertificateFingerprint::from_certificate_der(b"test certificate")
                        .expect("fingerprint"),
                    90,
                )
                .expect("peer record"),
            )
            .expect("paired peer");
        control_plane.discovery_listening = true;
        control_plane.credential_store_ready = true;
        control_plane.authenticated_connection_count = 1;
        control_plane.catalog_exchange_active = true;

        let dto = to_ui_snapshot(&node, &BTreeSet::new(), &control_plane);
        assert_eq!(dto.control_plane.discovery_state, "listening");
        assert_eq!(dto.control_plane.pairing_state, "ready");
        assert_eq!(dto.control_plane.transport_state, "connected");
        assert_eq!(dto.control_plane.catalog_exchange_state, "active");
        assert_eq!(dto.control_plane.discovered_candidate_count, 1);
        assert_eq!(dto.control_plane.paired_peer_count, 1);
        assert_eq!(dto.control_plane.authenticated_connection_count, 1);

        control_plane.credential_store_ready = false;
        control_plane.credential_store_failed = true;
        let failed = to_ui_snapshot(&node, &BTreeSet::new(), &control_plane);
        assert_eq!(failed.control_plane.pairing_state, "failed");
    }

    #[test]
    fn authenticated_peer_catalog_is_not_labeled_as_demo_inventory() {
        let mut node = DesktopNodeState::demo().expect("demo Runtime bootstrap");
        let mut peer = capyio_testkit::android_node();
        peer.id = NodeId::new();
        peer.display_name = "Authenticated tablet".to_owned();
        let peer_id = peer.id;
        node.runtime.register_peer(peer, true).expect("real peer");
        node.runtime.open_session(peer_id).expect("peer Session");
        let control = DesktopControlPlaneState::new(node.runtime.snapshot().local_node.id)
            .expect("control plane");

        let dto = to_ui_snapshot(&node, &BTreeSet::new(), &control);
        let capabilities = dto
            .capabilities
            .iter()
            .filter(|capability| capability.node_id == peer_id.to_string())
            .collect::<Vec<_>>();
        assert!(!capabilities.is_empty());
        assert!(capabilities.iter().all(|capability| !capability.simulated));
        assert!(
            capabilities
                .iter()
                .all(|capability| capability.inventory_source == "authenticated_peer_catalog")
        );
    }

    #[test]
    fn desktop_control_plane_recovers_paired_peer_metadata_from_store() {
        use capyio_pairing::{CertificateFingerprint, CredentialHandle, PairedPeerRecord};

        let temp = TemporaryDirectory::new("pairing-store");
        let local = capyio_core::NodeId::new();
        let peer = capyio_core::NodeId::new();
        let store = WindowsPairingStore::from_local_app_data(&temp.0, local).expect("store");
        let mut directory = PairedPeerDirectory::new(local).expect("directory");
        directory
            .add(
                PairedPeerRecord::new(
                    peer,
                    "Recovered tablet",
                    "tablet.capyio.test",
                    CredentialHandle::new(format!("windows-dpapi:{}", "a".repeat(64)))
                        .expect("handle"),
                    CertificateFingerprint::new([9; 32]).expect("fingerprint"),
                    100,
                )
                .expect("record"),
            )
            .expect("add record");
        store
            .commit_directory(&directory)
            .expect("commit directory");

        let mut control = DesktopControlPlaneState::new(local).expect("control plane");
        control
            .attach_pairing_store(store.clone())
            .expect("load store");
        assert!(control.credential_store_ready);
        assert!(!control.credential_store_failed);
        assert_eq!(control.paired_peers.peers().count(), 1);
        assert_eq!(control.paired_peers.peers().next().unwrap().node_id, peer);
        assert_eq!(
            control.pairing_store.as_ref().unwrap().directory_path(),
            store.directory_path()
        );
        let metadata = serde_json::to_value(paired_peer_metadata(&control)).unwrap();
        assert_eq!(
            metadata,
            serde_json::json!([{
                "nodeId": peer.to_string(), "displayName": "Recovered tablet", "revoked": false,
                "pairedAtMs": 100
            }])
        );
        control
            .discovery_ingress
            .ingest(
                Ipv4Addr::new(192, 168, 1, 50).into(),
                &capyio_discovery::DiscoveryAnnouncement::new(peer, 42420, 9)
                    .unwrap()
                    .encode(),
                100,
            )
            .unwrap();
        let plan = control
            .resolve_control_dial(peer, 101)
            .expect("paired fresh dial plan");
        assert_eq!(plan.candidate.node_id, peer);
        assert_eq!(plan.candidate.endpoint.to_string(), "192.168.1.50:42420");
        assert_eq!(plan.display_name, "Recovered tablet");
        assert_eq!(
            plan.candidate.credential_handle.as_str(),
            format!("windows-dpapi:{}", "a".repeat(64))
        );
        let manual = control
            .resolve_manual_control_dial(
                peer,
                "100.110.59.35:42095".parse().expect("manual endpoint"),
            )
            .expect("active paired manual dial plan");
        assert_eq!(manual.candidate.endpoint.to_string(), "100.110.59.35:42095");
        assert!(
            verify_credential_readable(&store, &manual.candidate.credential_handle)
                .unwrap_err()
                .contains("当前进程账号无法读取")
        );
        assert_eq!(manual.candidate.instance_nonce, 0);
        assert!(
            control
                .resolve_manual_control_dial(
                    NodeId::new(),
                    "192.168.1.9:42420".parse().expect("unpaired endpoint")
                )
                .is_err()
        );
        control.paired_peers.revoke(peer, 200).unwrap();
        store.commit_directory(&control.paired_peers).unwrap();
        assert!(paired_peer_metadata(&control)[0].revoked);
        assert!(
            control
                .resolve_manual_control_dial(peer, "192.168.1.50:42420".parse().unwrap())
                .is_err()
        );
    }

    #[test]
    fn pairing_dials_refresh_replaced_revoked_and_corrupt_records() {
        use capyio_pairing::{CertificateFingerprint, CredentialHandle, PairedPeerRecord};

        let temp = TemporaryDirectory::new("pairing-refresh");
        let local = NodeId::new();
        let peer = NodeId::new();
        let store = WindowsPairingStore::from_local_app_data(&temp.0, local).unwrap();
        let directory = |name: &str, byte: u8| {
            let mut directory = PairedPeerDirectory::new(local).unwrap();
            directory
                .add(
                    PairedPeerRecord::new(
                        peer,
                        name,
                        "tablet.capyio.test",
                        CredentialHandle::new(format!(
                            "windows-dpapi:{}",
                            format!("{byte:02x}").repeat(32)
                        ))
                        .unwrap(),
                        CertificateFingerprint::new([byte; 32]).unwrap(),
                        100,
                    )
                    .unwrap(),
                )
                .unwrap();
            directory
        };
        store
            .commit_directory(&directory("Old pairing", 1))
            .unwrap();
        let mut control = DesktopControlPlaneState::new(local).unwrap();
        control.attach_pairing_store(store.clone()).unwrap();
        let endpoint = "192.168.1.50:42420".parse().unwrap();
        control
            .discovery_ingress
            .ingest(
                Ipv4Addr::new(192, 168, 1, 50).into(),
                &capyio_discovery::DiscoveryAnnouncement::new(peer, 42420, 9)
                    .unwrap()
                    .encode(),
                100,
            )
            .unwrap();

        // Simulate a pairing update by another local process while the UI lives.
        store
            .commit_directory(&directory("Current pairing", 2))
            .unwrap();
        let manual = control.resolve_manual_control_dial(peer, endpoint).unwrap();
        assert_eq!(manual.display_name, "Current pairing");
        assert_eq!(
            manual.candidate.peer_certificate_sha256,
            CertificateFingerprint::new([2; 32]).unwrap()
        );
        assert_eq!(
            manual.candidate.credential_handle.as_str(),
            format!("windows-dpapi:{}", "02".repeat(32))
        );
        store
            .commit_directory(&directory("Discovery pairing", 3))
            .unwrap();
        assert_eq!(
            control
                .resolve_control_dial(peer, 101)
                .unwrap()
                .display_name,
            "Discovery pairing"
        );
        assert_eq!(
            paired_peer_metadata(&control)[0].display_name,
            "Discovery pairing"
        );

        let mut revoked = directory("Revoked pairing", 3);
        revoked.revoke(peer, 200).unwrap();
        store.commit_directory(&revoked).unwrap();
        assert!(control.resolve_manual_control_dial(peer, endpoint).is_err());
        assert!(control.resolve_control_dial(peer, 201).is_err());
        assert!(paired_peer_metadata(&control)[0].revoked);

        store
            .commit_directory(&directory("Restored pairing", 4))
            .unwrap();
        control.refresh_pairing_directory().unwrap();
        fs::write(temp.0.join("CapyIO/Control/Pairing/peers-v1.json"), b"{}").unwrap();
        assert!(
            control
                .resolve_manual_control_dial(peer, endpoint)
                .err()
                .expect("corrupt store must fail")
                .contains("pairing directory refresh failed")
        );
        assert!(control.resolve_control_dial(peer, 202).is_err());
        assert!(!control.credential_store_ready);
        assert!(control.credential_store_failed);

        // A missing directory is empty trust, never permission to use old keys.
        store
            .commit_directory(&PairedPeerDirectory::new(local).unwrap())
            .unwrap();
        assert!(control.resolve_manual_control_dial(peer, endpoint).is_err());
        assert_eq!(control.paired_peers.peers().count(), 0);
    }

    #[test]
    fn desktop_control_plane_rejects_corrupt_pairing_directory_without_partial_load() {
        let temp = TemporaryDirectory::new("corrupt-pairing-store");
        let local = capyio_core::NodeId::new();
        let store = WindowsPairingStore::from_local_app_data(&temp.0, local).expect("store");
        let root = temp.0.join("CapyIO/Control/Pairing");
        fs::create_dir_all(&root).expect("pairing root");
        fs::write(root.join("peers-v1.json"), b"{}").expect("corrupt directory");

        let mut control = DesktopControlPlaneState::new(local).expect("control plane");
        assert!(control.attach_pairing_store(store).is_err());
        assert!(!control.credential_store_ready);
        assert_eq!(control.paired_peers.peers().count(), 0);
    }

    #[test]
    fn discovered_device_observer_expires_candidates_even_after_listener_stop() {
        use capyio_discovery::{DISCOVERY_CANDIDATE_TTL_MS, DiscoveryAnnouncement};
        let local = capyio_core::NodeId::new();
        let peer = capyio_core::NodeId::new();
        let mut control = DesktopControlPlaneState::new(local).unwrap();
        control
            .discovery_ingress
            .ingest(
                Ipv4Addr::new(192, 168, 1, 20).into(),
                &DiscoveryAnnouncement::new(peer, 42420, 7).unwrap().encode(),
                100,
            )
            .unwrap();
        let observed = discovery_candidates(&mut control, 200);
        assert_eq!(observed.len(), 1);
        assert_eq!(observed[0].node_id, peer.to_string());
        assert_eq!(observed[0].host, "192.168.1.20");
        assert_eq!(observed[0].control_port, 42420);
        assert_eq!(observed[0].last_seen_age_ms, 100);
        assert_eq!(observed[0].pairing_state, "unpaired");
        assert!(!control.discovery_listening);
        assert_eq!(control.paired_peers.peers().len(), 0);
        assert_eq!(control.authenticated_connection_count, 0);
        assert!(discovery_candidates(&mut control, 101 + DISCOVERY_CANDIDATE_TTL_MS).is_empty());
        assert_eq!(control.discovery_ingress.candidates().len(), 0);
    }

    #[test]
    fn discovered_device_observer_projects_pairing_state_without_authentication() {
        use capyio_discovery::DiscoveryAnnouncement;
        use capyio_pairing::{CertificateFingerprint, CredentialHandle, PairedPeerRecord};

        let local = capyio_core::NodeId::new();
        let active_peer = capyio_core::NodeId::new();
        let revoked_peer = capyio_core::NodeId::new();
        let mut control = DesktopControlPlaneState::new(local).unwrap();
        for (peer, nonce) in [(active_peer, 7), (revoked_peer, 8)] {
            control
                .discovery_ingress
                .ingest(
                    Ipv4Addr::new(192, 168, 1, nonce as u8).into(),
                    &DiscoveryAnnouncement::new(peer, 42420, nonce)
                        .unwrap()
                        .encode(),
                    100,
                )
                .unwrap();
            control
                .paired_peers
                .add(
                    PairedPeerRecord::new(
                        peer,
                        format!("Peer {nonce}"),
                        format!("peer-{nonce}.capyio.test"),
                        CredentialHandle::new(format!("test:{nonce}")).unwrap(),
                        CertificateFingerprint::new([nonce as u8; 32]).unwrap(),
                        90,
                    )
                    .unwrap(),
                )
                .unwrap();
        }
        control.paired_peers.revoke(revoked_peer, 110).unwrap();

        let observed = discovery_candidates(&mut control, 200);
        assert_eq!(observed.len(), 2);
        assert_eq!(
            observed
                .iter()
                .find(|candidate| candidate.node_id == active_peer.to_string())
                .unwrap()
                .pairing_state,
            "paired"
        );
        assert_eq!(
            observed
                .iter()
                .find(|candidate| candidate.node_id == revoked_peer.to_string())
                .unwrap()
                .pairing_state,
            "revoked"
        );
        assert_eq!(control.authenticated_connection_count, 0);
        assert!(!control.catalog_exchange_active);
    }

    #[test]
    fn desktop_node_only_exposes_fixture_routes_to_demo_mutation() {
        let (mut node, physical_imu) = physical_node();
        let before = node.runtime.snapshot();

        let error = node
            .set_demo_route_active(physical_imu.route_id(), true, 1)
            .expect_err("physical Route must use its own lifecycle boundary");

        assert_eq!(error, "Route is not controlled by the deterministic demo");
        assert_eq!(node.runtime.snapshot(), before);
    }

    #[test]
    fn desktop_can_remove_stale_publication_intent_after_source_goes_offline() {
        let mut node = DesktopNodeState::demo().expect("demo Runtime bootstrap");
        let snapshot = node.runtime.snapshot();
        let source = snapshot
            .local_node
            .capabilities
            .values()
            .find(|capability| {
                capability.availability != Availability::Offline
                    && capability
                        .ports
                        .values()
                        .any(|port| port.direction == PortDirection::Source)
            })
            .expect("available Source Capability");
        let capability_id = source.id;
        let adapter_id = source.adapter_instance_id;
        let mut selected = BTreeSet::new();
        update_local_capability_selection(&node.runtime, &mut selected, capability_id, true)
            .expect("select Source");

        let mut replacement: Vec<_> = snapshot
            .local_node
            .capabilities
            .values()
            .filter(|capability| capability.adapter_instance_id == adapter_id)
            .cloned()
            .collect();
        replacement
            .iter_mut()
            .find(|capability| capability.id == capability_id)
            .expect("selected Source in Adapter catalog")
            .availability = Availability::Offline;
        node.runtime
            .replace_adapter_catalog(snapshot.local_node.id, adapter_id, replacement)
            .expect("replace local Adapter catalog");

        update_local_capability_selection(&node.runtime, &mut selected, capability_id, false)
            .expect("remove stale selection");
        assert!(selected.is_empty());
    }

    #[test]
    fn windows_preflight_single_flight_is_bounded_and_released_by_drop() {
        let flag = AtomicBool::new(false);
        let first = AtomicSingleFlight::acquire(&flag, "busy").expect("first permit");
        assert!(AtomicSingleFlight::acquire(&flag, "busy").is_err());
        drop(first);
        assert!(AtomicSingleFlight::acquire(&flag, "busy").is_ok());
    }

    #[test]
    fn loopback_worker_drives_runtime_active_and_stopped_states() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("loopback listener");
        let address = listener.local_addr().expect("loopback address");
        let server = thread::spawn(move || {
            let (accelerometer_stream, _) = listener.accept().expect("accelerometer connection");
            let mut accelerometer = accept(accelerometer_stream).expect("accelerometer handshake");
            let (gyroscope_stream, _) = listener.accept().expect("gyroscope connection");
            let mut gyroscope = accept(gyroscope_stream).expect("gyroscope handshake");
            for index in 0..12_u64 {
                let timestamp = 1_000_000_000 + index * 10_000_000;
                if accelerometer
                    .send(Message::Text(
                        serde_json::json!({
                            "accuracy": 3,
                            "timestamp": timestamp,
                            "values": [0.1 + index as f64, 0.2, 9.8]
                        })
                        .to_string()
                        .into(),
                    ))
                    .is_err()
                {
                    break;
                }
                if gyroscope
                    .send(Message::Text(
                        serde_json::json!({
                            "accuracy": 3,
                            "timestamp": timestamp + 1_000,
                            "values": [0.01, 0.02 + index as f64, 0.03]
                        })
                        .to_string()
                        .into(),
                    ))
                    .is_err()
                {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
        let endpoint = SensorServerEndpoint::new(address.ip(), address.port()).expect("endpoint");
        let (mut node, route) = physical_node();
        let epoch = route
            .begin_start(&mut node.runtime, 1)
            .expect("begin physical Route");
        let route_runtime = Arc::new(Mutex::new(node));
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(
            UiLiveImu::idle(route, &route_runtime.lock().expect("Runtime lock").runtime)
                .expect("idle DTO"),
        ));
        let worker_stop = Arc::clone(&stop);
        let worker_shared = Arc::clone(&shared);
        let worker_runtime = Arc::clone(&route_runtime);
        let worker = thread::spawn(move || {
            run_live_imu(
                endpoint,
                epoch,
                &worker_stop,
                &worker_shared,
                &worker_runtime,
                route,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let received = shared.lock().expect("state lock").received_samples;
            if received >= 4 {
                break;
            }
            assert!(Instant::now() < deadline, "loopback worker timed out");
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            route.route_state(&route_runtime.lock().expect("Runtime lock").runtime),
            Ok(RouteState::Active)
        );
        stop.store(true, Ordering::Release);
        worker.join().expect("worker joins");
        route
            .stop(&mut route_runtime.lock().expect("Runtime lock").runtime)
            .expect("stop Route");
        assert_eq!(
            route.route_state(&route_runtime.lock().expect("Runtime lock").runtime),
            Ok(RouteState::Stopped)
        );
        server.join().expect("server joins");
    }

    #[test]
    fn loopback_connect_failure_offlines_route_and_retry_advances_epoch() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("loopback listener");
        let address = listener.local_addr().expect("loopback address");
        drop(listener);
        let endpoint = SensorServerEndpoint::new(address.ip(), address.port()).expect("endpoint");
        let (mut node, route) = physical_node();
        let first_epoch = route
            .begin_start(&mut node.runtime, 1)
            .expect("begin physical Route");
        let route_runtime = Arc::new(Mutex::new(node));
        let shared = Arc::new(Mutex::new(
            UiLiveImu::idle(route, &route_runtime.lock().expect("Runtime lock").runtime)
                .expect("idle DTO"),
        ));
        run_live_imu(
            endpoint,
            first_epoch,
            &Arc::new(AtomicBool::new(false)),
            &shared,
            &route_runtime,
            route,
        );
        let snapshot = shared.lock().expect("state lock").clone();
        assert_eq!(snapshot.status, "offline");
        assert_eq!(snapshot.route_state, "offline");
        assert_eq!(
            snapshot.problem_code.as_deref(),
            Some("CAPY.IMU.SENSORSERVER_DISCONNECTED")
        );
        let offline_epoch = route
            .route_epoch(&route_runtime.lock().expect("Runtime lock").runtime)
            .expect("offline epoch");
        assert!(offline_epoch > first_epoch);
        let retry_epoch = route
            .begin_start(&mut route_runtime.lock().expect("Runtime lock").runtime, 2)
            .expect("retry Route");
        assert!(retry_epoch > offline_epoch);
    }

    #[test]
    #[ignore = "requires explicitly configured physical SensorServer lab"]
    fn physical_live_imu_worker_updates_the_tauri_dto_and_stops_cleanly() {
        let ip = std::env::var("CAPYIO_LIVE_IMU_IP")
            .expect("CAPYIO_LIVE_IMU_IP must name the authorized physical lab")
            .parse::<IpAddr>()
            .expect("CAPYIO_LIVE_IMU_IP must be an IP literal");
        let port = std::env::var("CAPYIO_LIVE_IMU_PORT")
            .expect("CAPYIO_LIVE_IMU_PORT must name the authorized physical lab")
            .parse::<u16>()
            .expect("CAPYIO_LIVE_IMU_PORT must be a valid port");
        let endpoint = SensorServerEndpoint::new(ip, port).expect("valid physical endpoint");
        let (mut node, route) = physical_node();
        let epoch = route
            .begin_start(&mut node.runtime, 1)
            .expect("begin physical Route");
        let route_runtime = Arc::new(Mutex::new(node));
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Mutex::new(
            UiLiveImu::idle(route, &route_runtime.lock().expect("Runtime lock").runtime)
                .expect("idle DTO"),
        ));
        shared.lock().expect("state lock").stream_epoch = epoch;
        let worker_stop = Arc::clone(&stop);
        let worker_shared = Arc::clone(&shared);
        let worker_runtime = Arc::clone(&route_runtime);
        let worker = thread::spawn(move || {
            run_live_imu(
                endpoint,
                epoch,
                &worker_stop,
                &worker_shared,
                &worker_runtime,
                route,
            )
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let snapshot = shared.lock().expect("state lock").clone();
            if snapshot.received_samples >= 4 {
                assert_eq!(snapshot.status, "active");
                assert!(snapshot.acceleration.is_some());
                assert!(snapshot.angular_velocity.is_some());
                assert!(snapshot.problem.is_none());
                break;
            }
            assert_ne!(snapshot.status, "offline", "{:?}", snapshot.problem);
            assert!(
                Instant::now() < deadline,
                "physical DTO did not receive four samples"
            );
            thread::sleep(Duration::from_millis(100));
        }
        stop.store(true, Ordering::Release);
        worker.join().expect("live worker joins");
        route
            .stop(&mut route_runtime.lock().expect("Runtime lock").runtime)
            .expect("stop physical Route");
        assert_eq!(
            route.route_state(&route_runtime.lock().expect("Runtime lock").runtime),
            Ok(RouteState::Stopped)
        );
    }
}
