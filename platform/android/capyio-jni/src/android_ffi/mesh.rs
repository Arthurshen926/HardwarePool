use super::*;
use capyio_control_link::MeshSessions;
use capyio_control_tls::{
    ControlTlsError, MeshEndpoint, MeshStop, MeshTrust, MultiPeerControlClient,
    MultiPeerControlServer, VerifiedCandidate,
};
use capyio_core::{NodeId, SessionId};
use capyio_discovery::{DISCOVERY_CANDIDATE_TTL_MS, DiscoveryIngress};
use capyio_discovery_udp::MeshDiscoverySocket;
use capyio_pairing::{CertificateFingerprint, PairedPeerDirectoryV2};
use jni::objects::JObject;
use std::{
    collections::BTreeSet,
    fs,
    io::Read,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
    thread::{self, JoinHandle},
    time::Instant,
};

pub(super) struct Store {
    root: PathBuf,
    local: NodeId,
}
fn read_file(path: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    fs::File::open(path)?
        .take((limit + 1) as u64)
        .read_to_end(&mut out)?;
    if out.len() > limit {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    Ok(out)
}
impl Store {
    fn restore_path(&self, pin: CertificateFingerprint, port: capyio_core::PortRef) -> PathBuf {
        self.root.join(format!(
            "restore-{}-{}-{}",
            pin.hex(),
            port.capability_id,
            port.port_id
        ))
    }
    pub(super) fn personal(&self, id: NodeId, pin: CertificateFingerprint) -> bool {
        self.directory().ok().is_some_and(|d| {
            d.active_by_leaf(pin)
                .is_some_and(|p| p.node_id == id && p.trusted_personal)
        })
    }
    pub(super) fn restore(
        &self,
        pin: CertificateFingerprint,
        port: capyio_core::PortRef,
    ) -> capyio_core::workstation::RestorePolicy {
        use capyio_core::workstation::RestorePolicy;
        if read_file(&self.restore_path(pin, port), 1).is_ok_and(|v| v == b"1") {
            RestorePolicy::OnTrustedReconnect
        } else {
            RestorePolicy::ManualOnly
        }
    }
}
impl MeshTrust for Store {
    fn directory(&self) -> Result<PairedPeerDirectoryV2, ControlTlsError> {
        let data = read_file(&self.root.join("peers-v2.json"), 65536)?;
        PairedPeerDirectoryV2::decode_json(self.local, &data)
            .map_err(|_| ControlTlsError::InvalidCredential)
    }
    fn issuer(&self, pin: CertificateFingerprint) -> Result<Vec<u8>, ControlTlsError> {
        let bytes = read_file(&self.root.join(format!("{}.der", pin.hex())), 4096)?;
        if CertificateFingerprint::from_certificate_der(&bytes) != Some(pin) {
            return Err(ControlTlsError::InvalidCredential);
        }
        Ok(bytes)
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum DialPhase {
    Idle,
    Dialing,
    Authenticating,
}
struct Peer {
    pin: CertificateFingerprint,
    generation: u64,
    paused: bool,
    dial: DialPhase,
    racing: u8,
    ready: Option<(SessionId, MeshStop)>,
    transport: Option<capyio_control_link::media::TransportObservation>,
    failures: u8,
    next: Instant,
    cached: Option<SocketAddr>,
    seen: BTreeMap<SocketAddr, Instant>,
    error: Option<String>,
}
impl Peer {
    fn address(&mut self) -> Option<SocketAddr> {
        self.seen
            .retain(|_, t| t.elapsed() < Duration::from_millis(DISCOVERY_CANDIDATE_TTL_MS));
        let mut addresses: Vec<_> = self.seen.keys().copied().collect();
        if let Some(addr) = self.cached
            && !addresses.contains(&addr)
        {
            addresses.push(addr);
        }
        if addresses.is_empty() {
            None
        } else {
            Some(addresses[usize::from(self.failures) % addresses.len()])
        }
    }
    fn failed(&mut self, error: String) {
        let limit = (250u64 << self.failures.min(7)).min(30000);
        self.next = Instant::now()
            + Duration::from_millis(
                1 + (NodeId::new().as_uuid().as_u128() % u128::from(limit)) as u64,
            );
        self.failures = self.failures.saturating_add(1);
        self.error = Some(error);
    }
    fn cancel(&mut self) {
        self.paused = true;
        self.generation += 1;
        self.racing = 0;
        if let Some((_, stop)) = &self.ready {
            stop.stop();
        }
    }
}
struct Poll {
    server: MultiPeerControlServer,
    udp: Option<MeshDiscoverySocket>,
    ingress: DiscoveryIngress,
    clock: Instant,
    next_schedule: Instant,
}
struct Supervisor {
    runtime: u64,
    port: u16,
    endpoint: MeshEndpoint,
    sessions: MeshSessions,
    interfaces: capyio_control_link::media::InterfaceInventory,
    store: Arc<Store>,
    peers: Mutex<BTreeMap<NodeId, Peer>>,
    workers: Mutex<Vec<JoinHandle<()>>>,
    polling: Mutex<Option<Poll>>,
    stopped: AtomicBool,
    auto: AtomicBool,
    announcing: AtomicBool,
}
type Registry = Mutex<BTreeMap<u64, Arc<Supervisor>>>;
fn registry() -> &'static Registry {
    static REG: OnceLock<Registry> = OnceLock::new();
    REG.get_or_init(Default::default)
}
fn lookup(handle: jlong) -> Result<Arc<Supervisor>, String> {
    registry()
        .lock()
        .unwrap()
        .get(&catalog_handle(handle)?)
        .cloned()
        .ok_or("mesh supervisor unavailable".into())
}

impl Supervisor {
    fn start(
        runtime: u64,
        store: Arc<Store>,
        endpoint: MeshEndpoint,
        socket: std::net::TcpListener,
        auto: bool,
    ) -> Result<Arc<Self>, String> {
        let port = socket.local_addr().map_err(|e| e.to_string())?.port();
        let server =
            MultiPeerControlServer::new(socket, endpoint.clone()).map_err(|e| e.to_string())?;
        let local = endpoint.local;
        let ingress = DiscoveryIngress::new(local).map_err(|e| e.to_string())?;
        let mesh = Arc::new(Self {
            runtime,
            port,
            store,
            endpoint,
            sessions: MeshSessions::new(local),
            interfaces: Default::default(),
            peers: Default::default(),
            workers: Default::default(),
            polling: Mutex::new(Some(Poll {
                server,
                udp: None,
                clock: Instant::now(),
                next_schedule: Instant::now(),
                ingress,
            })),
            stopped: false.into(),
            auto: auto.into(),
            announcing: false.into(),
        });
        mesh.refresh()?;
        Ok(mesh)
    }
    fn refresh(&self) -> Result<(), String> {
        let dir = self.store.directory();
        let mut peers = self.peers.lock().unwrap();
        peers.retain(|id, p| {
            let keep = dir
                .as_ref()
                .ok()
                .and_then(|d| d.peer(*id))
                .is_some_and(|r| r.active() && r.leaf_sha256 == p.pin);
            if !keep {
                p.cancel();
            }
            keep
        });
        for record in dir
            .map_err(|e| e.to_string())?
            .peers()
            .filter(|r| r.active())
        {
            peers.entry(record.node_id).or_insert_with(|| {
                let cached = read_file(
                    &self
                        .store
                        .root
                        .join(format!("{}.endpoint", record.leaf_sha256.hex())),
                    80,
                )
                .ok()
                .and_then(|v| std::str::from_utf8(&v).ok()?.parse().ok());
                Peer {
                    pin: record.leaf_sha256,
                    generation: 0,
                    paused: false,
                    dial: DialPhase::Idle,
                    racing: 0,
                    ready: None,
                    transport: None,
                    failures: 0,
                    next: Instant::now(),
                    cached,
                    seen: Default::default(),
                    error: None,
                }
            });
        }
        Ok(())
    }
    fn attach(
        self: &Arc<Self>,
        candidate: VerifiedCandidate,
        generation: u64,
    ) -> Result<(), String> {
        let id = candidate.peer();
        let pin = candidate.peer_pin();
        {
            let mut peers = self.peers.lock().unwrap();
            let peer = peers
                .get_mut(&id)
                .filter(|p| !p.paused && p.generation == generation && p.pin == pin)
                .ok_or("connection suspended")?;
            peer.racing += 1;
        }
        let result = self.admit_candidate(candidate, generation);
        if let Some(peer) = self.peers.lock().unwrap().get_mut(&id)
            && peer.generation == generation
            && peer.pin == pin
        {
            peer.racing = peer.racing.saturating_sub(1);
        }
        result
    }
    fn admit_candidate(
        self: &Arc<Self>,
        candidate: VerifiedCandidate,
        generation: u64,
    ) -> Result<(), String> {
        let id = candidate.peer();
        let pin = candidate.peer_pin();
        let address = candidate.peer_addr().map_err(|e| e.to_string())?;
        let stop = candidate.stop_handle().map_err(|e| e.to_string())?;
        let selected = self
            .sessions
            .arbitrate(candidate)
            .map_err(|e| e.to_string())?;
        let dir = self.store.directory().map_err(|e| e.to_string())?;
        let record = dir
            .active_by_leaf(pin)
            .filter(|p| p.node_id == id)
            .ok_or("pairing changed")?;
        let issuer = self
            .store
            .issuer(record.issuer_ref)
            .map_err(|e| e.to_string())?;
        let dialed = selected.dialed();
        let mut link = selected
            .admit(
                &mut lock_catalog_runtime(self.runtime)?.runtime,
                record.display_name.clone(),
            )
            .map_err(|e| e.to_string())?;
        link.configure_media_interfaces(false, true, vec![]);
        link.observe_media_interfaces(self.interfaces.clone());
        let exchange = (|| {
            let (catalog, revision) = {
                let r = lock_catalog_runtime(self.runtime)?;
                (
                    link.prepare_catalog(&r.runtime, &r.published_source_capabilities())
                        .map_err(|e| e.to_string())?,
                    r.publication_revision(),
                )
            };
            let remote = if dialed {
                link.send_catalog(catalog).map_err(|e| e.to_string())?;
                link.receive_catalog().map_err(|e| e.to_string())?
            } else {
                let remote = link.receive_catalog().map_err(|e| e.to_string())?;
                link.send_catalog(catalog).map_err(|e| e.to_string())?;
                remote
            };
            link.apply_catalog(&mut lock_catalog_runtime(self.runtime)?.runtime, remote)
                .map_err(|e| e.to_string())?;
            let mut peers = self.peers.lock().unwrap();
            let p = peers
                .get_mut(&id)
                .filter(|p| {
                    !p.paused && p.pin == pin && p.generation == generation && p.ready.is_none()
                })
                .ok_or("connection suspended")?;
            if self.stopped.load(Ordering::Acquire)
                || self
                    .store
                    .directory()
                    .map_err(|e| e.to_string())?
                    .active_by_leaf(pin)
                    .is_none()
            {
                return Err("trust changed during admission".into());
            }
            if dialed {
                p.cached = Some(address);
                let path = self.store.root.join(format!("{}.endpoint", pin.hex()));
                let temp = path.with_extension("endpoint.tmp");
                if fs::write(&temp, address.to_string()).is_ok() {
                    let _ = fs::rename(temp, path);
                }
            }
            p.ready = Some((link.session_id(), stop));
            p.transport = link.transport_observation(None);
            p.error = None;
            Ok::<_, String>(revision)
        })();
        let revision = match exchange {
            Ok(v) => v,
            Err(e) => {
                let _ = link.close_and_reconcile(&mut lock_catalog_runtime(self.runtime)?.runtime);
                return Err(e);
            }
        };
        let mesh = self.clone();
        let worker = thread::spawn(move || {
            let session = link.session_id();
            let since = Instant::now();
            let mut owner = peer::PeerConnection {
                peer: id,
                last_status: Default::default(),
                peer_address: address.ip(),
                key: mesh.endpoint.certificate.clone(),
                issuer,
                pin,
                published_catalog_revision: revision,
                published_controller_settings: None,
                dialed,
                next_heartbeat_sequence: 1,
                pending_heartbeat: None,
                control_rtt: None,
            };
            let mut observed_at = Instant::now();
            let reason = loop {
                if mesh.stopped.load(Ordering::Acquire) {
                    break "mesh stopped".into();
                }
                if let Err(e) = peer::service(&mut owner, &mut link, mesh.runtime, &mesh.store) {
                    break e;
                }
                if observed_at.elapsed() >= Duration::from_millis(500) {
                    if let Some(peer) = mesh.peers.lock().unwrap().get_mut(&id)
                        && peer
                            .ready
                            .as_ref()
                            .is_some_and(|(active, _)| *active == session)
                    {
                        peer.transport = link.transport_observation(owner.control_rtt);
                    }
                    observed_at = Instant::now();
                }
                thread::sleep(Duration::from_millis(40));
            };
            if let Ok(mut r) = lock_catalog_runtime(mesh.runtime) {
                for route in r
                    .snapshot()
                    .routes
                    .iter()
                    .filter(|r| r.session_id == session)
                {
                    secure_haptics::stop_runtime(mesh.runtime, Some(route.id));
                    secure_touchpad::stop_runtime(mesh.runtime, Some(route.id));
                    r.audio_status_pending.remove(&route.id);
                    r.audio_local_intent.remove(&route.id);
                    r.audio_checks.remove(&route.id);
                    if !r
                        .runtime
                        .drains_for(session)
                        .iter()
                        .any(|(_, old, _)| *old == route.id)
                    {
                        r.audio_uses.remove(&route.id);
                    }
                }
                r.media_streams.retain(|_, m| m.session != session);
                r.controller_receivers.remove(&(session, id));
                r.controller_settings_requests.remove(&(session, id));
                r.controller_settings_replies.remove(&(session, id));
                let _ = link.close_and_reconcile(&mut r.runtime);
            }
            let mut peers = mesh.peers.lock().unwrap();
            if let Some(p) = peers.get_mut(&id)
                && p.ready.as_ref().is_some_and(|(s, _)| *s == session)
            {
                p.ready = None;
                if since.elapsed() >= Duration::from_secs(10) {
                    p.failures = 0;
                }
                if !p.paused {
                    p.failed(reason);
                }
            }
        });
        self.workers.lock().unwrap().push(worker);
        Ok(())
    }
    fn dial(
        self: &Arc<Self>,
        id: NodeId,
        address: Option<SocketAddr>,
        manual: bool,
    ) -> Result<(), String> {
        let mut peers = self.peers.lock().unwrap();
        let inflight = peers.values().filter(|p| p.dial != DialPhase::Idle).count();
        let p = peers.get_mut(&id).ok_or("peer is not paired")?;
        if manual {
            p.paused = false;
        }
        if p.paused
            || p.dial != DialPhase::Idle
            || p.ready.is_some()
            || self.stopped.load(Ordering::Acquire)
        {
            return Err("peer busy or suspended".into());
        }
        if inflight >= 8 {
            return Err("dial limit reached".into());
        }
        let addr = address.or_else(|| p.address()).ok_or("no peer endpoint")?;
        let generation = p.generation;
        let pin = p.pin;
        p.dial = DialPhase::Dialing;
        p.error = None;
        let owner = self.clone();
        let worker = thread::spawn(move || {
            {
                let mut peers = owner.peers.lock().unwrap();
                let Some(peer) = peers.get_mut(&id).filter(|p| p.pin == pin) else {
                    return;
                };
                if peer.generation != generation || peer.paused {
                    peer.dial = DialPhase::Idle;
                    return;
                }
                peer.dial = DialPhase::Authenticating;
            }
            let result = MultiPeerControlClient::connect(&owner.endpoint, id, addr)
                .map_err(|e| e.to_string())
                .and_then(|c| owner.attach(c, generation));
            if let Some(p) = owner
                .peers
                .lock()
                .unwrap()
                .get_mut(&id)
                .filter(|p| p.pin == pin)
            {
                p.dial = DialPhase::Idle;
                if let Err(e) = result
                    && p.generation == generation
                    && p.ready.is_none()
                    && !p.paused
                {
                    p.failed(e);
                }
            }
        });
        self.workers.lock().unwrap().push(worker);
        Ok(())
    }
    fn tick(self: &Arc<Self>, interfaces: Option<BTreeSet<Ipv4Addr>>) -> Result<(), String> {
        let mut slot = self.polling.lock().unwrap();
        let poll = slot.as_mut().ok_or("mesh stopped")?;
        for _ in 0..8 {
            let owner = self.clone();
            if !poll
                .server
                .poll(move |c| {
                    let generation = owner
                        .peers
                        .lock()
                        .unwrap()
                        .get(&c.peer())
                        .filter(|p| !p.paused)
                        .map(|p| p.generation);
                    if let Some(generation) = generation {
                        let _ = owner.attach(c, generation);
                    }
                })
                .map_err(|e| e.to_string())?
            {
                break;
            }
        }
        if let Some(interfaces) = interfaces {
            if poll.udp.is_none() {
                poll.udp = MeshDiscoverySocket::bind().ok();
            }
            if let Some(udp) = &mut poll.udp {
                udp.interfaces(&interfaces);
                udp.announce(
                    DiscoveryAnnouncement::new(
                        self.endpoint.local,
                        self.port,
                        (self.endpoint.boot.as_u128() as u64).max(1),
                    )
                    .map_err(|e| e.to_string())?,
                );
            }
            self.announcing.store(
                poll.udp.is_some() && !interfaces.is_empty(),
                Ordering::Release,
            );
        }
        let now = poll.clock.elapsed().as_millis() as u64;
        poll.ingress.expire(now);
        if let Some(udp) = &poll.udp {
            for _ in 0..32 {
                let Ok(Some(packet)) = udp.receive() else {
                    break;
                };
                if poll
                    .ingress
                    .ingest(packet.source.ip(), packet.payload(), now)
                    .is_ok()
                    && let Ok(h) = DiscoveryAnnouncement::decode(packet.payload())
                    && let Some(p) = self.peers.lock().unwrap().get_mut(&h.node_id)
                {
                    let addr = SocketAddr::new(packet.source.ip(), h.control_port);
                    p.seen.retain(|_, t| {
                        t.elapsed() < Duration::from_millis(DISCOVERY_CANDIDATE_TTL_MS)
                    });
                    if p.seen.len() < 8 || p.seen.contains_key(&addr) {
                        p.seen.insert(addr, Instant::now());
                    }
                }
            }
        }
        if Instant::now() >= poll.next_schedule {
            poll.next_schedule = Instant::now() + Duration::from_millis(250);
            self.workers.lock().unwrap().retain(|w| !w.is_finished());
            self.refresh()?;
            let enrollment = enrollment::manager().lock().unwrap().status();
            if enrollment.phase == "complete"
                && let (Some(id), Some(ip), Some(port)) = (
                    enrollment
                        .peer_node_id
                        .as_deref()
                        .and_then(|v| v.parse::<NodeId>().ok()),
                    enrollment
                        .peer_control_host
                        .as_deref()
                        .and_then(|v| v.parse::<IpAddr>().ok()),
                    enrollment.peer_control_port,
                )
                && let Some(peer) = self.peers.lock().unwrap().get_mut(&id)
                && peer.cached.is_none()
            {
                peer.cached = Some(SocketAddr::new(ip, port));
            }
            if self.auto.load(Ordering::Acquire) {
                let ids: Vec<_> = self
                    .peers
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(_, p)| {
                        !p.paused
                            && p.ready.is_none()
                            && p.dial == DialPhase::Idle
                            && Instant::now() >= p.next
                    })
                    .map(|(id, _)| *id)
                    .collect();
                for id in ids {
                    let _ = self.dial(id, None, false);
                }
            }
        }
        Ok(())
    }
    fn close(&self) {
        self.stopped.store(true, Ordering::Release);
        for p in self.peers.lock().unwrap().values_mut() {
            p.cancel();
        }
        drop(self.polling.lock().unwrap().take());
        loop {
            let workers = std::mem::take(&mut *self.workers.lock().unwrap());
            if workers.is_empty() {
                break;
            }
            for worker in workers {
                let _ = worker.join();
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeControlListener_nativeCreate(
    mut raw: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    local: JString<'_>,
    root: JString<'_>,
    signer: JObject<'_>,
    auto: jboolean,
) -> jint {
    raw.with_env(|env| -> jni::errors::Result<_> {
        let result = (|| {
            let runtime = catalog_handle(handle)?;
            let local = NodeId::from_str(&string(env, local)?).map_err(|e| e.to_string())?;
            if lock_catalog_runtime(runtime)?.snapshot().local_node.id != local {
                return Err("local identity mismatch".into());
            }
            let identity = identity::load(env, local, signer)
                .map_err(|e| format!("IdentityUnavailable: {e}"))?;
            let store = Arc::new(Store {
                local,
                root: PathBuf::from(string(env, root)?),
            });
            let endpoint = MeshEndpoint {
                local,
                boot: NodeId::new().as_uuid(),
                trust: store.clone(),
                certificate: identity.certified_key()?,
            };
            let mesh = Supervisor::start(
                runtime,
                store,
                endpoint,
                bind_android_control_listener().map_err(|e| e.to_string())?,
                auto,
            )?;
            let port = i32::from(mesh.port);
            let mut registry = registry().lock().unwrap();
            if registry.contains_key(&runtime) {
                return Err("runtime already has a supervisor".into());
            }
            registry.insert(runtime, mesh);
            Ok::<_, String>(port)
        })();
        Ok(match result {
            Ok(port) => port,
            Err(e) => {
                throw(env, "java/lang/IllegalStateException", e);
                0
            }
        })
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeControlListener_nativePoll(
    mut raw: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    interfaces: JString<'_>,
    media_interfaces: JString<'_>,
) {
    raw.with_env(|env| -> jni::errors::Result<_> {
        let result = (|| {
            let mesh = lookup(handle)?;
            let ips = if interfaces.is_null() {
                None
            } else {
                let text = string(env, interfaces)?;
                Some(serde_json::from_str(&text).map_err(|e| e.to_string())?)
            };
            if !media_interfaces.is_null() {
                use capyio_control_link::media::{Bearer, Interface};
                let fields: Vec<(Ipv4Addr, u8, u32, u8)> =
                    serde_json::from_str(&string(env, media_interfaces)?)
                        .map_err(|e| e.to_string())?;
                *mesh.interfaces.lock().unwrap() = fields
                    .into_iter()
                    .take(32)
                    .filter_map(|(ip, prefix, index, kind)| {
                        Some(Interface {
                            ip,
                            prefix,
                            index,
                            bearer: match kind {
                                2 => Bearer::UsbRndis,
                                3 => Bearer::Lan,
                                4 => Bearer::Tailscale,
                                _ => return None,
                            },
                        })
                    })
                    .collect();
            }
            mesh.tick(ips)
        })();
        if let Err(e) = result {
            throw(env, "java/lang/IllegalStateException", e);
        }
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Command {
    #[serde(default)]
    owner_port: Option<capyio_core::PortRef>,
    action: String,
    node_id: Option<NodeId>,
    host: Option<IpAddr>,
    port: Option<u16>,
    enabled: Option<bool>,
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeControlListener_nativeCommand(
    mut raw: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    request: JString<'_>,
) -> jbyteArray {
    raw.with_env(|env| -> jni::errors::Result<_> {
        let result = (|| {
            let input = string(env, request)?;
            if input.len() > 512 {
                return Err("mesh command too large".into());
            }
            let command = serde_json::from_str(&input).map_err(|e| e.to_string())?;
            lookup(handle)?.command(command)
        })();
        Ok(identity::result_bytes(env, result))
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

impl Supervisor {
    fn command(self: &Arc<Self>, command: Command) -> Result<Vec<u8>, String> {
        match command.action.as_str() {
            "status" => {
                let dir = self.store.directory().map_err(|e| e.to_string())?;
                let peers = self.peers.lock().unwrap();
                let rows: Vec<_> = dir
                    .peers()
                    .map(|record| {
                        let peer = peers.get(&record.node_id);
                        let state = match peer {
                            Some(p) if p.paused => "Idle",
                            Some(p) if p.ready.is_some() => "Ready",
                            Some(p) if p.racing > 0 => "Racing",
                            Some(p) if p.dial == DialPhase::Authenticating => "Authenticating",
                            Some(p) if p.dial == DialPhase::Dialing => "Dialing",
                            Some(p) if p.next > Instant::now() => "Backoff",
                            Some(_) => "Discovering",
                            None => "Idle",
                        };
                        serde_json::json!({
                            "nodeId": record.node_id,
                            "displayName": record.display_name,
                            "pairedAtMs": record.paired_at_ms,
                            "revoked": !record.active(),
                            "trustedPersonal": record.trusted_personal,
                            "policyRevision": record.policy_revision,
                            "state": state,
                            "transport": peer.filter(|_| state == "Ready").and_then(|p| p.transport).map(|path| serde_json::json!({
                                "bearer":path.bearer,"rttMicros":path.rtt_micros,"plane":path.plane,
                            })),
                            "error": peer.and_then(|p| p.error.as_ref()),
                        })
                    })
                    .collect();
                let status = serde_json::json!({
                    "revision": dir.revision(),
                    "peers": rows,
                    "autoConnect": self.auto.load(Ordering::Acquire),
                    "announcing": self.announcing.load(Ordering::Acquire),
                });
                return serde_json::to_vec(&status).map_err(|e| e.to_string());
            }
            "restore" => {
                let peer = command.node_id.ok_or("missing peer")?;
                let port = command.owner_port.ok_or("missing local port")?;
                let dir = self.store.directory().map_err(|e| e.to_string())?;
                let record = dir
                    .peer(peer)
                    .filter(|p| p.active() && p.trusted_personal)
                    .ok_or("personal peer required")?;
                let local = lock_catalog_runtime(self.runtime)?
                    .runtime
                    .snapshot()
                    .local_node;
                let cap = local
                    .capabilities
                    .get(&port.capability_id)
                    .filter(|c| port.node_id == local.id && c.ports.contains_key(&port.port_id))
                    .ok_or("local port unavailable")?;
                if !matches!(
                    cap.class,
                    capyio_core::CapabilityClass::Speaker
                        | capyio_core::CapabilityClass::Touchpad
                        | capyio_core::CapabilityClass::Display
                        | capyio_core::CapabilityClass::Pointer
                        | capyio_core::CapabilityClass::Keyboard
                ) {
                    return Err("automatic restoration forbidden".into());
                }
                let path = self.store.restore_path(record.leaf_sha256, port);
                fs::write(
                    path,
                    if command.enabled.ok_or("missing preference")? {
                        b"1"
                    } else {
                        b"0"
                    },
                )
                .map_err(|e| e.to_string())?;
            }
            "connect" => {
                self.refresh()?;
                let addr = match (command.host, command.port) {
                    (Some(ip), Some(port))
                        if port != 0 && !ip.is_multicast() && !ip.is_unspecified() =>
                    {
                        Some(SocketAddr::new(ip, port))
                    }
                    (None, None) => None,
                    _ => return Err("invalid endpoint".into()),
                };
                self.dial(command.node_id.ok_or("missing peer")?, addr, true)?;
            }
            "disconnect" => self
                .peers
                .lock()
                .unwrap()
                .get_mut(&command.node_id.ok_or("missing peer")?)
                .ok_or("unknown peer")?
                .cancel(),
            "auto" => self.auto.store(
                command.enabled.ok_or("missing preference")?,
                Ordering::Release,
            ),
            "refresh" => self.refresh()?,
            _ => return Err("unknown mesh command".into()),
        }
        Ok(b"{}".to_vec())
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeControlListener_nativeClose(
    _env: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
) {
    let mesh = registry().lock().unwrap().remove(&(handle as u64));
    if let Some(mesh) = mesh {
        mesh.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capyio_control_credentials::NodeIdentityV2;
    use capyio_core::SessionState;
    use capyio_pairing::{PairedPeerV2, PairingState};

    fn wait_for(nodes: &[Arc<Supervisor>], condition: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(12);
        loop {
            for node in nodes {
                node.tick(None).unwrap();
            }
            if condition() {
                return;
            }
            assert!(Instant::now() < until, "mesh did not converge");
            thread::sleep(Duration::from_millis(15));
        }
    }
    fn session(node: &Supervisor, peer: NodeId) -> Option<SessionId> {
        node.peers
            .lock()
            .unwrap()
            .get(&peer)?
            .ready
            .as_ref()
            .map(|v| v.0)
    }
    fn catalog(local: NodeId) -> String {
        include_str!("../../../fixtures/android-core-catalog-v1.json")
            .replace("00000000-0000-4000-8000-00000000a001", &local.to_string())
            .replace("pcm-s16le-48000-stereo", "pcm-s16le-48000-mono")
    }
    fn port(node: &capyio_core::NodeDescriptor, name: &str) -> capyio_core::PortRef {
        let capability = node
            .capabilities
            .values()
            .find(|cap| cap.display_name == name)
            .unwrap();
        capyio_core::PortRef {
            node_id: node.id,
            capability_id: capability.id,
            port_id: *capability.ports.keys().next().unwrap(),
        }
    }
    #[test]
    fn four_android_supervisors_converge_and_isolate_disconnect_and_revocation() {
        let identities: Vec<_> = (0..4)
            .map(|_| NodeIdentityV2::generate(NodeId::new()).unwrap())
            .collect();
        let sockets: Vec<_> = (0..4)
            .map(|_| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap())
            .collect();
        let addresses: Vec<_> = sockets.iter().map(|s| s.local_addr().unwrap()).collect();
        let mut nodes = Vec::new();
        for (i, socket) in sockets.into_iter().enumerate() {
            let identity = &identities[i];
            let local = identity.node_id();
            let root = std::env::temp_dir().join(format!("capyio-android-mesh-{local}"));
            fs::create_dir(&root).unwrap();
            let mut dir = PairedPeerDirectoryV2::new(local).unwrap();
            for (j, peer) in identities.iter().enumerate().filter(|(j, _)| *j != i) {
                let pin = CertificateFingerprint::from_certificate_der(peer.leaf_der()).unwrap();
                let issuer =
                    CertificateFingerprint::from_certificate_der(peer.issuer_der()).unwrap();
                dir.add(
                    dir.revision(),
                    PairedPeerV2 {
                        node_id: peer.node_id(),
                        display_name: format!("Peer {j}"),
                        leaf_sha256: pin,
                        issuer_ref: issuer,
                        paired_at_ms: 1,
                        state: PairingState::Active,
                        trusted_personal: false,
                        policy_revision: 1,
                    },
                )
                .unwrap();
                fs::write(
                    root.join(format!("{}.der", issuer.hex())),
                    peer.issuer_der(),
                )
                .unwrap();
                fs::write(
                    root.join(format!("{}.endpoint", pin.hex())),
                    addresses[j].to_string(),
                )
                .unwrap();
            }
            fs::write(root.join("peers-v2.json"), dir.encode_json().unwrap()).unwrap();
            let store = Arc::new(Store { root, local });
            let endpoint = MeshEndpoint {
                local,
                boot: NodeId::new().as_uuid(),
                certificate: identity.certified_key().unwrap(),
                trust: store.clone(),
            };
            let runtime = allocate_catalog_handle().unwrap();
            let catalog = catalog(local);
            catalog_runtimes()
                .lock()
                .unwrap()
                .insert(runtime, AndroidCatalogRuntimeV1::new(&catalog).unwrap());
            nodes.push(Supervisor::start(runtime, store, endpoint, socket, true).unwrap());
        }
        wait_for(&nodes, || {
            nodes
                .iter()
                .all(|n| n.peers.lock().unwrap().values().all(|p| p.ready.is_some()))
        });
        let mut sessions = BTreeSet::new();
        for (i, n) in nodes.iter().enumerate() {
            let snapshot = lock_catalog_runtime(n.runtime).unwrap().snapshot();
            assert_eq!(
                snapshot
                    .sessions
                    .iter()
                    .filter(|s| s.state == SessionState::Ready)
                    .count(),
                3
            );
            assert_eq!(snapshot.peers.len(), 3);
            assert!(snapshot.routes.is_empty());
            for peer in &nodes[i + 1..] {
                let id = session(n, peer.endpoint.local).unwrap();
                assert_eq!(Some(id), session(peer, n.endpoint.local));
                assert!(sessions.insert(id));
            }
        }
        assert_eq!(sessions.len(), 6);
        let a = &nodes[0];
        let b = &nodes[1];
        let c = &nodes[2];
        let keep = session(a, c.endpoint.local);
        let published_name = "Updated phone microphone";
        let update = catalog(c.endpoint.local).replace("Phone Microphone", published_name);
        lock_catalog_runtime(c.runtime)
            .unwrap()
            .replace_catalog(&update)
            .unwrap();
        wait_for(&nodes, || {
            nodes
                .iter()
                .filter(|node| node.runtime != c.runtime)
                .all(|node| {
                    lock_catalog_runtime(node.runtime)
                        .unwrap()
                        .snapshot()
                        .peers
                        .iter()
                        .find(|peer| peer.id == c.endpoint.local)
                        .is_some_and(|peer| {
                            peer.capabilities
                                .values()
                                .any(|cap| cap.display_name == published_name)
                        })
                })
        });
        let route_id = {
            let mut host = lock_catalog_runtime(a.runtime).unwrap();
            let snapshot = host.snapshot();
            let remote = snapshot
                .peers
                .iter()
                .find(|peer| peer.id == c.endpoint.local)
                .unwrap();
            let route = host
                .runtime
                .create_route(
                    keep.unwrap(),
                    port(remote, published_name),
                    port(&snapshot.local_node, "Phone Speaker"),
                    capyio_core::RouteBackend::AdapterManaged,
                )
                .unwrap();
            host.runtime.set_route_active(route, true, 1).unwrap();
            route
        };
        let previous = session(a, b.endpoint.local);
        a.peers
            .lock()
            .unwrap()
            .get_mut(&b.endpoint.local)
            .unwrap()
            .cancel();
        wait_for(&nodes, || {
            session(a, b.endpoint.local).is_none() && session(b, a.endpoint.local).is_none()
        });
        assert_eq!(session(a, c.endpoint.local), keep);
        a.dial(b.endpoint.local, Some(addresses[1]), true).unwrap();
        wait_for(&nodes, || {
            session(a, b.endpoint.local).is_some()
                && session(b, a.endpoint.local) == session(a, b.endpoint.local)
        });
        assert_ne!(session(a, b.endpoint.local), previous);
        let before_loss = session(a, b.endpoint.local).unwrap();
        a.peers.lock().unwrap()[&b.endpoint.local]
            .ready
            .as_ref()
            .unwrap()
            .1
            .stop();
        wait_for(&nodes, || {
            session(a, b.endpoint.local)
                .is_some_and(|s| s != before_loss && Some(s) == session(b, a.endpoint.local))
        });
        assert_eq!(session(a, c.endpoint.local), keep);
        let mut dir = a.store.directory().unwrap();
        dir.revoke(dir.revision(), b.endpoint.local, 2).unwrap();
        fs::write(
            a.store.root.join("peers-v2.json"),
            dir.encode_json().unwrap(),
        )
        .unwrap();
        wait_for(&nodes, || {
            !a.peers.lock().unwrap().contains_key(&b.endpoint.local)
                && session(b, a.endpoint.local).is_none()
        });
        assert_eq!(session(a, c.endpoint.local), keep);
        {
            let host = lock_catalog_runtime(a.runtime).unwrap();
            let route = host.runtime.route(route_id).unwrap();
            assert_eq!(Some(route.session_id), keep);
            assert_eq!(route.state, capyio_core::RouteState::Active);
        }
        for node in nodes {
            node.close();
            catalog_runtimes().lock().unwrap().remove(&node.runtime);
            fs::remove_dir_all(&node.store.root).unwrap();
        }
    }
}
