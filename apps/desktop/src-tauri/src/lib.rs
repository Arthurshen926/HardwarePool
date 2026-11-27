use std::{
    collections::{BTreeMap, BTreeSet},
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

use capyio_core::{
    AdapterDeploymentMode, AuthorizationState, Availability, CapabilityClass, CapabilityId,
    MessageId, NodeDescriptor, NodeId, OnlineState, PermissionRequirement, PortDirection, PortRef,
    QosMode, Route, RouteBackend, RouteId, RouteState,
};
use capyio_discovery::DiscoveryIngress;

use capyio_pairing::{
    CandidateTrust, LegacyPairedPeerDirectory, PairedControlCandidate, PairingState,
};
use capyio_protocol::{PortLeaseAction, PortLeaseOutcome, RouteCommandAction};
use capyio_runtime::NodeRuntime;
use capyio_windows_pairing_store::WindowsPairingStore;
use serde::{Deserialize, Serialize};

mod android_gamepad;
mod android_receivers;
mod audio_hub;
mod audio_self_check;
#[cfg(windows)]
mod background_host;
mod camera_route;
mod camera_session;
mod control_exchange;
mod control_worker;
mod controller_control;
mod controller_motion;
mod controller_permission;
mod controller_receiver;
mod controller_settings;
mod controller_workflow;
#[cfg(windows)]
mod delegated_touchpad;
mod desktop_host;
mod desktop_identity;
mod device_readiness;
mod diagnostics;
#[cfg(windows)]
mod display_routes;
mod display_workflow;
mod edge_preferences;
#[cfg(windows)]
mod edge_routes;
mod fileless_pairing;
mod haptics_data;
mod host_commands;
#[cfg(windows)]
mod hub_media;
mod input_routes;
#[cfg(windows)]
mod login_autostart;
mod native_audio_route;
mod network_interfaces;
#[cfg(windows)]
mod node_process;
mod paired_control_listener;
mod pairing_enrollment;
mod quick_actions;
mod remote_resource_contract;
mod route_port_leases;
mod route_readiness;
mod route_status_inbox;
mod route_use_coordinator;
mod touchpad_data;
mod touchpad_lease;
mod workstation_control;
use controller_receiver::ControllerReceiver;
use quick_actions::{InvokeQuickActionRequest, UiQuickAction};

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
    control.attach_default_pairing_store();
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
    control.attach_default_pairing_store();
    let plan = control.resolve_manual_control_dial(peer_id, address)?;
    let _owner = plan.store.claim_daemon().map_err(|e| e.to_string())?;
    let mut link = connect_mesh_probe(&mut node.runtime, &plan)?;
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
    receive_probe_heartbeat(|| {
        link.receive_control_message()
            .map_err(|error| error.to_string())
    })?;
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
    control.attach_default_pairing_store();
    let plan = control.resolve_manual_control_dial(peer_id, address)?;
    let _owner = plan.store.claim_daemon().map_err(|e| e.to_string())?;
    let mut link = connect_mesh_probe(&mut node.runtime, &plan)?;
    let node = Arc::new(Mutex::new(node));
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

struct HostState(Arc<desktop_host::DesktopHost>);

struct DesktopNodeState {
    #[cfg(windows)]
    display_host: std::sync::Weak<desktop_host::DesktopHost>,
    #[cfg(windows)]
    mirror_picks: BTreeMap<RouteId, capyio_windows_display::wgc::PickerSelectedTarget>,
    #[cfg(windows)]
    secondary_display: Option<String>,
    #[cfg(windows)]
    display_targets: desktop_host::workstation::monitors::DisplayTargets,
    media_fences: capyio_control_link::media::workstation::MediaFenceDirectory,
    runtime: NodeRuntime,
}

/// Host-owned control-plane inventory. Socket listeners, OS credential loading
/// and authenticated connections will update this owner in later slices; the
/// UI only receives its bounded observation snapshot.
struct DesktopControlPlaneState {
    process_user_sid: Option<String>,
    clock: Instant,
    discovery_ingress: DiscoveryIngress,
    paired_peers: LegacyPairedPeerDirectory,
    discovery_listening: bool,
    credential_store_ready: bool,
    credential_store_failed: bool,
    ready_sessions: BTreeSet<capyio_core::SessionId>,
    listen_port: Option<u16>,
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
            process_user_sid: current_process_sid_for_ui(),
            clock: Instant::now(),
            discovery_ingress: DiscoveryIngress::new(local_node_id)
                .map_err(|error| error.to_string())?,
            paired_peers: LegacyPairedPeerDirectory::new(local_node_id)
                .map_err(|error| error.to_string())?,
            discovery_listening: false,
            credential_store_ready: false,
            credential_store_failed: false,
            ready_sessions: Default::default(),
            listen_port: None,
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

    fn attach_default_pairing_store(&mut self) {
        let result = WindowsPairingStore::open_v2_for_user()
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
        let mut state = Self::with_local_identity(desktop_identity::for_current_user()?)?;
        #[cfg(windows)]
        desktop_host::display::receiver_catalog(&mut state.runtime)?;
        Ok(state)
    }

    fn with_local_identity(local_node_id: NodeId) -> Result<Self, String> {
        if local_node_id.as_uuid().is_nil() {
            return Err("desktop Node identity cannot be nil".into());
        }
        let local = NodeDescriptor::new(
            local_node_id,
            std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows".into()),
            capyio_core::Platform::Windows,
            device_readiness::platform_version(),
            device_readiness::runtime_version(),
            (0..=capyio_protocol::PROTOCOL_MINOR as u16).map(|minor| {
                capyio_core::ProtocolVersion::new(capyio_protocol::PROTOCOL_MAJOR as u16, minor)
            }),
        );
        let mut runtime = NodeRuntime::new(local).map_err(|error| error.to_string())?;
        desktop_host::install_local_catalogs(&mut runtime)?;
        Ok(Self {
            runtime,
            media_fences: Default::default(),
            #[cfg(windows)]
            display_host: Default::default(),
            #[cfg(windows)]
            mirror_picks: Default::default(),
            #[cfg(windows)]
            secondary_display: None,
            #[cfg(windows)]
            display_targets: Default::default(),
        })
    }
    #[cfg(test)]
    fn with_test_microphone_route() -> (Self, RouteId) {
        let local_id = NodeId::new();
        let mut node = Self::with_local_identity(local_id).unwrap();
        let peer = capyio_android_host::decode_android_catalog_json(include_str!(
            "../../../../platform/android/fixtures/android-core-catalog-v1.json"
        ))
        .unwrap();
        let peer_id = peer.id;
        let mic = peer
            .capabilities
            .values()
            .find(|c| c.class == CapabilityClass::Microphone)
            .unwrap();
        let source = PortRef {
            node_id: peer_id,
            capability_id: mic.id,
            port_id: *mic.ports.keys().next().unwrap(),
        };
        let (capability_id, port_id) =
            native_audio_route::endpoint(capyio_windows_service::AudioRouteDirection::Microphone);
        let sink = PortRef {
            node_id: local_id,
            capability_id,
            port_id,
        };
        node.runtime.register_peer(peer, true).unwrap();
        let session = node.runtime.open_session(peer_id).unwrap();
        let route = node
            .runtime
            .create_route(session, source, sink, RouteBackend::AdapterManaged)
            .unwrap();
        (node, route)
    }

    #[cfg(test)]
    fn fixture() -> Result<Self, String> {
        Ok(Self {
            media_fences: Default::default(),
            #[cfg(windows)]
            display_host: Default::default(),
            #[cfg(windows)]
            mirror_picks: Default::default(),
            #[cfg(windows)]
            secondary_display: None,
            #[cfg(windows)]
            display_targets: Default::default(),
            runtime: capyio_testkit::DemoLab::new()
                .map_err(|e| e.to_string())?
                .runtime,
        })
    }
}
struct MeshHostContext {
    controller_receiver: Arc<Mutex<ControllerReceiver>>,
    android_receivers: Arc<Mutex<android_receivers::AndroidReceiverActions>>,
    node: Arc<Mutex<DesktopNodeState>>,
    control_plane: Arc<Mutex<DesktopControlPlaneState>>,
    links: Arc<Mutex<BTreeMap<NodeId, ControlLinkController>>>,
    selected: Arc<Mutex<BTreeSet<CapabilityId>>>,
}

enum ControlLinkCommand {
    #[cfg(windows)]
    InputHelperTarget(mpsc::Sender<Result<Option<capyio_transport::usb::UsbDevice>, String>>),
    #[cfg(windows)]
    SyncClipboard(mpsc::Sender<Result<(), String>>),
    Workstation {
        session: Option<capyio_core::SessionId>,
        intent: capyio_core::workstation::RouteIntent,
        fence: Option<u64>,
        operation: MessageId,
        trigger: capyio_core::workstation::IntentTrigger,
        reply: mpsc::Sender<Result<capyio_runtime::PreemptResult, String>>,
    },
    ObserveMedia {
        reply: mpsc::Sender<Vec<route_readiness::RouteMediaSnapshot>>,
    },
    StartAudioHub {
        capability: CapabilityId,
        source: audio_hub::Source,
        reply: mpsc::Sender<Result<(), String>>,
    },
    StartController {
        mode: controller_workflow::ControllerMode,
        reply: mpsc::Sender<Result<(), String>>,
    },
    StopBoundRoute {
        route: RouteId,
        reply: mpsc::Sender<Result<(), String>>,
    },
    StopController {
        reply: mpsc::Sender<Result<(), String>>,
    },
    ResolveController {
        route: RouteId,
        allow: bool,
        remember: bool,
        reply: mpsc::Sender<Result<(), String>>,
    },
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
    transport: Arc<Mutex<Option<capyio_control_link::media::TransportObservation>>>,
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
    for _ in 0..control_exchange::MAX_EXCHANGE_MESSAGES {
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
                return Ok(*status);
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
                controller_settings::received(
                    &link.peer_node_id().to_string(),
                    &link.session_id().to_string(),
                    value,
                );
            }
            ReceivedControlMessage::RouteStatus(status) => {
                control_exchange::apply_intervening_route(link, node, &status)?;
            }
            ReceivedControlMessage::DisplaySessionControl(_) => {}
            _ => return Err("peer returned an unexpected Route control message".to_owned()),
        }
    }
    Err("peer Route response limit exceeded".to_owned())
}

enum ResourceDataWorker {
    Motion(controller_motion::Worker),
    Haptics(haptics_data::HapticsDataWorker),
    Touchpad(touchpad_data::TouchpadDataWorker),
}
impl ResourceDataWorker {
    fn is_finished(&self) -> bool {
        match self {
            Self::Touchpad(worker) => worker.is_finished(),
            Self::Haptics(worker) => worker.is_finished(),
            Self::Motion(worker) => worker.is_finished(),
        }
    }
}
type ControllerContext<'a> = (
    &'a Arc<Mutex<ControllerReceiver>>,
    &'a Arc<Mutex<BTreeSet<CapabilityId>>>,
);
type StartedRemoteRoute = (RouteId, PortRef, Option<ResourceDataWorker>);

fn start_remote_capability_route_with_data(
    link: &mut CatalogControlLink,
    node: &Arc<Mutex<DesktopNodeState>>,
    capability_id: CapabilityId,
    dial: Option<&ResolvedControlDial>,
    feedback: Option<ControllerContext<'_>>,
) -> Result<Option<StartedRemoteRoute>, String> {
    let request_time = unix_now_ms()?;
    let reverse_haptics = node
        .lock()
        .map_err(|_| "Node lock poisoned")?
        .runtime
        .snapshot()
        .peers
        .iter()
        .find(|peer| peer.id == link.peer_node_id())
        .and_then(|peer| peer.capabilities.get(&capability_id))
        .is_some_and(|cap| {
            cap.class == CapabilityClass::Haptics
                && cap.ports.values().any(|port| {
                    port.direction == PortDirection::Sink
                        && port.profile == capyio_core::ProfileId::haptics_feedback_v1()
                })
        });
    let is_motion = node
        .lock()
        .map_err(|_| "node lock poisoned")?
        .runtime
        .snapshot()
        .peers
        .iter()
        .find(|peer| peer.id == link.peer_node_id())
        .and_then(|peer| peer.capabilities.get(&capability_id))
        .is_some_and(|cap| cap.class == CapabilityClass::Imu);
    if is_motion {
        let (controller, _) = feedback.ok_or("select a controller projection first")?;
        if !controller.lock().is_ok_and(|lab| {
            lab.workflow.peer() == Some(link.peer_node_id()) && lab.controller_input_live()
        }) {
            return Err("controller must already be active".into());
        }
    }
    if reverse_haptics {
        let (gamepad, selected) = feedback.ok_or("振动需要桌面手柄宿主")?;
        if !gamepad.lock().is_ok_and(|lab| {
            lab.workflow.peer() == Some(link.peer_node_id()) && lab.feedback_motors().is_some()
        }) {
            return Err("请先启动 DS4 或 Xbox 手柄，再申请游戏振动".into());
        }
        let outgoing = {
            let mut node = node.lock().map_err(|_| "Node lock poisoned")?;
            haptics_data::install_catalog(&mut node.runtime)?;
            let mut selected = selected.lock().map_err(|_| "publication lock poisoned")?;
            selected.insert(
                CapabilityId::from_str(haptics_data::CAPABILITY).map_err(|e| e.to_string())?,
            );
            link.prepare_catalog(&node.runtime, &selected)
                .map_err(|e| e.to_string())?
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
            .find(|port| {
                port.direction
                    == if reverse_haptics {
                        PortDirection::Sink
                    } else {
                        PortDirection::Source
                    }
            })
            .ok_or_else(|| "selected remote Capability has no Source Port".to_owned())?;
        if source.profile == capyio_core::ProfileId::video_frames_v1() {
            return Err(camera_route::AuthorizedRouteRequired.into());
        }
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
                port.direction == if reverse_haptics {PortDirection::Source} else {PortDirection::Sink}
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
        let (route_source, route_sink) = if reverse_haptics {
            (local_port, remote_port)
        } else {
            (remote_port, local_port)
        };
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
    if route.profile == capyio_core::ProfileId::imu_samples_v1() {
        let result = controller_motion::start(
            link,
            node,
            feedback.ok_or("controller host unavailable")?.0,
            route.id,
            lease_ttl,
        );
        return match result {
            Ok(worker) => Ok(Some((
                route.id,
                remote_port,
                Some(ResourceDataWorker::Motion(worker)),
            ))),
            Err(error) => {
                let _ = stop_remote_capability_route(link, node, route.id, remote_port);
                Err(error)
            }
        };
    }
    link.send_route_command(route.id, RouteCommandAction::Start)
        .map_err(|error| error.to_string())?;
    let status = receive_route_status_details_for(link, node, route.id)?;
    let remote = status.route;
    if reverse_haptics {
        let worker = status
            .haptics_data
            .ok_or("Android vibrator offer missing".to_string())
            .and_then(|offer| {
                haptics_data::start(
                    node.clone(),
                    feedback.ok_or("gamepad host unavailable")?.0.clone(),
                    dial.ok_or("haptics endpoint unavailable")?,
                    link,
                    remote,
                    offer,
                )
            });
        return match worker {
            Ok(worker) => Ok(Some((
                route.id,
                remote_port,
                Some(ResourceDataWorker::Haptics(worker)),
            ))),
            Err(e) => {
                let _ = stop_remote_capability_route(link, node, route.id, remote_port);
                Err(e)
            }
        };
    }
    if let Some(offer) = status.touchpad_data {
        let dial = dial.ok_or("触控板返回真实数据端口；当前诊断模式不会打开输入设备")?;
        let worker = touchpad_data::start(node.clone(), dial, link, remote, offer);
        return match worker {
            Ok(worker) => Ok(Some((
                route.id,
                remote_port,
                Some(ResourceDataWorker::Touchpad(worker)),
            ))),
            Err(error) => {
                let _ = stop_remote_capability_route(link, node, route.id, remote_port);
                Err(error)
            }
        };
    }
    if route.profile == capyio_core::ProfileId::touchpad_frames_v1() {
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
    // Record local intent before the peer closes its data channel. Otherwise
    // the data worker can report a transport failure during a normal Stop.
    {
        let mut node = node.lock().map_err(|_| "Node state lock poisoned")?;
        if matches!(
            node.runtime
                .route(route_id)
                .map_err(|e| e.to_string())?
                .state,
            RouteState::Prepared | RouteState::Starting | RouteState::Active | RouteState::Offline
        ) {
            node.runtime
                .begin_route_stop(route_id)
                .map_err(|e| e.to_string())?;
        }
    }
    let remote_result = (|| {
        link.send_route_command(route_id, RouteCommandAction::Stop)
            .map_err(|error| error.to_string())?;
        let stopped = receive_route_status_for(link, node, route_id)?;
        let request_id = link
            .send_port_lease_request(route_id, remote_port, PortLeaseAction::Release, 0)
            .map_err(|error| error.to_string())?;
        let response =
            control_exchange::receive_lease(link, node, request_id, route_id, remote_port)?;
        if response.outcome != PortLeaseOutcome::Released
            && !(response.outcome == PortLeaseOutcome::Denied
                && stopped.state == RouteState::Stopped)
        {
            return Err("remote node did not release the hardware lease".to_owned());
        }
        Ok(())
    })();
    // A failed exchange must still release this node's hardware lease.
    let local_result = node
        .lock()
        .map_err(|_| "Node state lock poisoned".to_owned())?
        .runtime
        .set_route_active(route_id, false, unix_now_ms()?)
        .map_err(|error| error.to_string());
    remote_result.and(local_result)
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

fn get_controller_use(
    state: &HostState,
) -> Result<Option<controller_workflow::UiControllerUse>, String> {
    state.0.get_controller_use()
}

fn start_controller_use(
    state: &HostState,
    peer_node_id: String,
    mode: controller_workflow::ControllerMode,
) -> Result<(), String> {
    state.0.start_controller_use(peer_node_id, mode)
}

fn stop_controller_use(state: &HostState) -> Result<(), String> {
    state.0.stop_controller_use()
}

fn get_resource_requests() -> Result<Vec<controller_control::ResourceRequest>, String> {
    controller_control::pending()
}

fn resolve_resource_request(
    state: &HostState,
    route_id: String,
    allow: bool,
    remember: bool,
) -> Result<(), String> {
    state.0.resolve_resource_request(route_id, allow, remember)
}

fn unix_now_ms() -> Result<u64, String> {
    let value = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "system clock is before Unix epoch".to_owned())?
        .as_millis();
    u64::try_from(value).map_err(|_| "system clock exceeds Runtime range".to_owned())
}

fn receive_probe_heartbeat(
    mut receive: impl FnMut() -> Result<ReceivedControlMessage, String>,
) -> Result<(), String> {
    // Settings may precede the heartbeat response, but a probe must remain
    // bounded and must not silently consume unrelated commands or bad sequences.
    for _ in 0..8 {
        match receive()? {
            ReceivedControlMessage::Heartbeat(value)
                if value.acknowledgement && value.sequence == 1 =>
            {
                return Ok(());
            }
            ReceivedControlMessage::ControllerSettingsState(_) => {}
            _ => return Err("peer heartbeat acknowledgement is invalid".to_owned()),
        }
    }
    Err("peer heartbeat acknowledgement did not arrive within probe message bound".to_owned())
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
    peer_node_id: NodeId,
    capability_id: String,
    active: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiSnapshot {
    runtime_revision: u64,
    observation_revision: String,
    audio_levels: Vec<native_audio_route::AudioLevelView>,
    audio_checks: Vec<serde_json::Value>,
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
    runtime_version: String,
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
    node_id: NodeId,
    port_id: capyio_core::PortId,
    node_name: String,
    capability_name: String,
    capability_class: String,
    port_name: String,
    direction: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct UiAdapter {
    node_id: NodeId,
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

fn get_snapshot(state: &HostState) -> Result<UiSnapshot, String> {
    state.0.snapshot()
}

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

fn get_paired_peers(state: &HostState) -> Result<Vec<UiPairedPeer>, String> {
    state.0.get_paired_peers()
}

fn check_paired_credential(request: PeerControlRequest, state: &HostState) -> Result<(), String> {
    state.0.check_paired_credential(request)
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

fn get_discovery_candidates(state: &HostState) -> Result<Vec<UiDiscoveryCandidate>, String> {
    state.0.get_discovery_candidates()
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PeerControlRequest {
    node_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManualPeerControlRequest {
    node_id: String,
    host: String,
    port: u16,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UiPairedListenerStatus {
    node_id: String,
    bind_host: String,
    port: u16,
}

fn get_paired_listener_status(state: &HostState) -> Result<Option<UiPairedListenerStatus>, String> {
    state.0.get_paired_listener_status()
}

fn connect_discovered_peer(request: PeerControlRequest, state: &HostState) -> Result<(), String> {
    state.0.connect_discovered_peer_blocking(request)
}

fn connect_paired_peer_at(
    request: ManualPeerControlRequest,
    state: &HostState,
) -> Result<(), String> {
    state.0.connect_paired_peer_at_blocking(request)
}

fn connect_mesh_probe(
    runtime: &mut NodeRuntime,
    plan: &ResolvedControlDial,
) -> Result<CatalogControlLink, String> {
    let endpoint = desktop_host::mesh_endpoint(&plan.store)?;
    let candidate = capyio_control_tls::MultiPeerControlClient::connect(
        &endpoint,
        plan.candidate.node_id,
        plan.candidate.endpoint,
    )
    .map_err(|e| e.to_string())?;
    capyio_control_link::MeshSessions::new(endpoint.local)
        .arbitrate(candidate)
        .and_then(|s| s.admit(runtime, plan.display_name.clone()))
        .map_err(|e| e.to_string())
}
fn disconnect_peer(request: PeerControlRequest, state: &HostState) -> Result<(), String> {
    let peer_id = NodeId::from_str(&request.node_id)
        .map_err(|_| "peer Node ID must be a canonical UUID".to_owned())?;
    state.0.disconnect_peer(peer_id)
}

fn set_local_capability_shared(
    request: SetLocalCapabilitySharedRequest,
    state: &HostState,
) -> Result<UiSnapshot, String> {
    let capability_id = CapabilityId::from_str(&request.capability_id)
        .map_err(|_| "invalid Capability ID".to_owned())?;
    state
        .0
        .set_local_capability_shared(capability_id, request.selected)
}

fn set_remote_capability_use(
    request: SetRemoteCapabilityUseRequest,
    state: &HostState,
) -> Result<UiSnapshot, String> {
    let capability_id = CapabilityId::from_str(&request.capability_id)
        .map_err(|_| "invalid Capability ID".to_owned())?;
    state
        .0
        .set_remote_capability_use(request.peer_node_id, capability_id, request.active)
}

fn get_quick_actions(state: &HostState) -> Result<Vec<UiQuickAction>, String> {
    state.0.get_quick_actions()
}

fn invoke_quick_action(
    request: InvokeQuickActionRequest,
    state: &HostState,
) -> Result<UiQuickAction, String> {
    state.0.invoke_quick_action(request)
}

pub fn run() {
    #[cfg(windows)]
    node_process::run_shell(false);
    #[cfg(not(windows))]
    {
        let state = Arc::new(HostState(
            desktop_host::DesktopHost::start().expect("open local node"),
        ));
        tauri::Builder::default()
            .invoke_handler(move |invoke| {
                let command = invoke.message.command().to_owned();
                let tauri::ipc::InvokeBody::Json(args) = invoke.message.payload() else {
                    return false;
                };
                let result = host_commands::dispatch(&state, &command, args);
                invoke
                    .resolver
                    .respond(result.map_err(tauri::ipc::InvokeError::from));
                true
            })
            .run(tauri::generate_context!())
            .expect("run CapyIO");
    }
}

#[cfg(windows)]
pub fn run_node_host() -> Result<(), String> {
    node_process::run_host()
}

#[cfg(windows)]
pub fn run_tray() {
    node_process::run_shell(true);
}

fn to_ui_snapshot(
    node: &DesktopNodeState,
    selected: &BTreeSet<CapabilityId>,
    control_plane: &DesktopControlPlaneState,
) -> UiSnapshot {
    let snapshot = node.runtime.snapshot();
    let local_node_id = snapshot.local_node.id;
    let all_nodes = std::iter::once(&snapshot.local_node).chain(snapshot.peers.iter());
    let nodes = all_nodes
        .clone()
        .map(|node| UiNode {
            id: node.id.to_string(),
            display_name: node.display_name.clone(),
            platform: platform_label(&node.platform),
            platform_version: node.platform_version.clone(),
            runtime_version: node.runtime_version.clone(),
            online: node.online_state == OnlineState::Online,
            local: node.id == local_node_id,
            capability_count: node.capabilities.len(),
        })
        .collect();
    let mut capabilities: Vec<_> = all_nodes
        .clone()
        .flat_map(|node| {
            let local = node.id == local_node_id;
            node.capabilities.values().map(move |capability| {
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
                    inventory_source: if local {
                        "host_adapter_catalog"
                    } else {
                        "authenticated_peer_catalog"
                    },
                    simulated: false,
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
    capabilities.sort_by(|a, b| (&a.node_id, &a.id).cmp(&(&b.node_id, &b.id)));
    let adapters = all_nodes
        .clone()
        .flat_map(|node| {
            node.adapter_instances
                .values()
                .map(move |adapter| UiAdapter {
                    node_id: node.id,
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
            ui.error = snapshot
                .problems
                .iter()
                .rev()
                .find(|problem| route.diagnostic_ids.contains(&problem.id))
                .map(|problem| {
                    format!(
                        "{}：{}",
                        problem.human_message,
                        problem.technical_detail.as_deref().unwrap_or(&problem.code)
                    )
                });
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

    let connectivity = UiControlPlaneStatus {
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
        transport_state: if !control_plane.ready_sessions.is_empty() {
            "connected"
        } else {
            "not_connected"
        },
        catalog_exchange_state: if !control_plane.ready_sessions.is_empty() {
            "active"
        } else {
            "not_connected"
        },
        discovered_candidate_count: control_plane.discovery_ingress.candidates().len(),
        paired_peer_count: control_plane.paired_peers.peers().len(),
        authenticated_connection_count: control_plane.ready_sessions.len(),
        listen_port: control_plane.listen_port,
        pairing_store_path: control_plane
            .pairing_store
            .as_ref()
            .map(|store| store.directory_path().display().to_string()),
        process_user_sid: control_plane.process_user_sid.clone(),
    };
    let audio_levels = native_audio_route::levels(&node.runtime);
    let audio_checks = audio_self_check::view(&node.runtime);
    // Equality token for the bounded observations sampled alongside this committed Runtime.
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut token = DefaultHasher::new();
    serde_json::to_vec(&(&connectivity, &audio_levels, &audio_checks, selected))
        .expect("observation DTOs are JSON values")
        .hash(&mut token);
    UiSnapshot {
        runtime_revision: snapshot.events.last().map_or(0, |event| event.sequence),
        observation_revision: format!("{:016x}", token.finish()),
        audio_levels,
        audio_checks,
        backend_mode: "node_runtime",
        schema_version: 6,
        project_version: env!("CARGO_PKG_VERSION"),
        control_plane: connectivity,
        nodes,
        capabilities,
        routes,
        port_leases,
        adapters,
        events,
        warnings: vec![],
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

fn route_to_ui(route: &Route, local: &NodeDescriptor, peers: &[NodeDescriptor]) -> UiRoute {
    let source = resolve_port(route.source, local, peers, PortDirection::Source);
    let sink = resolve_port(route.sink, local, peers, PortDirection::Sink);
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
        projection_note: "就绪状态见 Route，媒体观测见诊断".into(),
        metrics: UiMetricSet {
            estimated_latency_ms: None,
            packet_loss_percent: None,
            buffer_fill_ms: None,
            simulated: false,
        },
    }
}

fn resolve_port(
    reference: PortRef,
    local: &NodeDescriptor,
    peers: &[NodeDescriptor],
    direction: PortDirection,
) -> UiPort {
    let node = std::iter::once(local)
        .chain(peers)
        .find(|node| node.id == reference.node_id);
    let capability = node.and_then(|n| n.capabilities.get(&reference.capability_id));
    let port = capability.and_then(|c| c.ports.get(&reference.port_id));
    UiPort {
        node_id: reference.node_id,
        port_id: reference.port_id,
        node_name: node
            .map(|n| n.display_name.clone())
            .unwrap_or_else(|| reference.node_id.to_string()),
        capability_name: capability
            .map(|c| c.display_name.clone())
            .unwrap_or_else(|| reference.capability_id.to_string()),
        capability_class: capability
            .map(|c| capability_class_label(&c.class))
            .unwrap_or_else(|| "unknown".into()),
        port_name: port
            .map(|p| p.display_name.clone())
            .unwrap_or_else(|| reference.port_id.to_string()),
        direction: port_direction_label(direction).into(),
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

#[cfg(test)]
mod tests {
    use std::{fs, net::Ipv4Addr, path::PathBuf};

    use super::*;

    #[test]
    fn probe_heartbeat_accepts_bounded_settings_interleave_only() {
        let settings = || {
            ReceivedControlMessage::ControllerSettingsState(
                capyio_protocol::v1::ControllerSettingsState {
                    touchpad_options: None,
                    revision: 1,
                    motion_enabled: true,
                    haptics_strength: 70,
                    request_id: 0,
                    error: String::new(),
                },
            )
        };
        let heartbeat = |sequence| {
            ReceivedControlMessage::Heartbeat(capyio_protocol::ValidatedControlHeartbeat {
                message_id: capyio_core::MessageId::new(),
                session_id: capyio_core::SessionId::new(),
                sequence,
                acknowledgement: true,
            })
        };
        let mut messages = vec![settings(), heartbeat(1)].into_iter();
        assert!(receive_probe_heartbeat(|| Ok(messages.next().unwrap())).is_ok());
        assert!(receive_probe_heartbeat(|| Ok(settings())).is_err());
        assert!(receive_probe_heartbeat(|| Ok(heartbeat(2))).is_err());
        assert!(
            receive_probe_heartbeat(|| Ok(ReceivedControlMessage::ControllerSettingsRequest(
                capyio_protocol::v1::ControllerSettingsRequest {
                    touchpad_options: None,
                    request_id: 1,
                    expected_revision: 1,
                    motion_enabled: true,
                    haptics_strength: 70,
                }
            )))
            .is_err()
        );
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

    #[test]
    fn capability_catalog_separates_local_sharing_from_peer_inventory() {
        let node = DesktopNodeState::fixture().expect("demo Runtime bootstrap");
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
        assert_eq!(dto.schema_version, 6);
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
        let (mut node, route_id) = DesktopNodeState::with_test_microphone_route();
        let template = node.runtime.route(route_id).unwrap().clone();
        let id = RouteId::new();
        node.runtime
            .create_route_with_id(
                id,
                template.session_id,
                template.source,
                template.sink,
                template.backend,
            )
            .unwrap();

        let control = DesktopControlPlaneState::new(node.runtime.snapshot().local_node.id).unwrap();
        let dto = to_ui_snapshot(&node, &BTreeSet::new(), &control);
        let pending = dto
            .routes
            .iter()
            .find(|route| route.id == id.to_string())
            .expect("real pending Route must reach resource UI");
        assert_eq!(pending.state, "draft");
        assert_eq!(pending.authorization, "pending");
        assert!(!pending.active);
        assert!(!pending.metrics.simulated);
        let snapshot = node.runtime.snapshot();
        let mut active = node.runtime.route(id).unwrap().clone();
        active.state = RouteState::Active;
        let real = route_to_ui(&active, &snapshot.local_node, &snapshot.peers);
        assert!(real.metrics.estimated_latency_ms.is_none());
        assert!(real.metrics.packet_loss_percent.is_none());
        assert!(real.metrics.buffer_fill_ms.is_none());
        assert!(!real.projection_note.contains("模拟"));
        assert_eq!(
            pending.source_capability_id.as_deref(),
            Some(template.source.capability_id.to_string()).as_deref()
        );
        assert_eq!(
            pending.sink_capability_id.as_deref(),
            Some(template.sink.capability_id.to_string()).as_deref()
        );
        node.runtime
            .report_route_offline(
                id,
                capyio_core::Problem {
                    id: capyio_core::ProblemId::new(),
                    code: "CAPY.AUDIO_ROUTE.FAILED".into(),
                    category: capyio_core::ProblemCategory::Transport,
                    severity: capyio_core::ProblemSeverity::Warning,
                    retryable: true,
                    related_node: None,
                    related_adapter: None,
                    related_route: Some(id),
                    human_message: "音频启动失败".into(),
                    technical_detail: Some("phase=worker; exact failure".into()),
                },
            )
            .unwrap();
        let dto = to_ui_snapshot(&node, &BTreeSet::new(), &control);
        let failed = dto
            .routes
            .iter()
            .find(|route| route.id == id.to_string())
            .unwrap();
        assert_eq!(failed.state, "offline");
        assert!(
            failed
                .error
                .as_deref()
                .unwrap()
                .contains("phase=worker; exact failure")
        );
    }

    #[test]
    fn desktop_control_plane_snapshot_comes_from_host_owned_state() {
        use capyio_discovery::DiscoveryAnnouncement;
        use capyio_pairing::{CertificateFingerprint, CredentialHandle, PairedPeerRecord};

        let node = DesktopNodeState::fixture().expect("demo Runtime bootstrap");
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
        control_plane
            .ready_sessions
            .insert(capyio_core::SessionId::new());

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
        let mut node = DesktopNodeState::fixture().expect("demo Runtime bootstrap");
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
        let mut directory = LegacyPairedPeerDirectory::new(local).expect("directory");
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
            let mut directory = LegacyPairedPeerDirectory::new(local).unwrap();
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
            .commit_directory(&LegacyPairedPeerDirectory::new(local).unwrap())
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
        assert!(control.ready_sessions.is_empty());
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
        assert!(control.ready_sessions.is_empty());
    }

    #[test]
    fn desktop_can_remove_stale_publication_intent_after_source_goes_offline() {
        let mut node = DesktopNodeState::fixture().expect("demo Runtime bootstrap");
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
}
