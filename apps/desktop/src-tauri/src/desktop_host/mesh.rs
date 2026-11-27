use super::*;
use capyio_control_link::MeshSessions;
use capyio_control_tls::{
    ControlTlsError, MeshEndpoint, MeshTrust, MultiPeerControlClient, MultiPeerControlServer,
    VerifiedCandidate,
};
use capyio_discovery::{DISCOVERY_CANDIDATE_TTL_MS, DiscoveryAnnouncement};
use capyio_discovery_udp::MeshDiscoverySocket;
use capyio_pairing::{CertificateFingerprint, PairedPeerDirectoryV2};
use std::{
    net::Ipv4Addr,
    sync::{Condvar, Weak},
};

struct Trust(WindowsPairingStore);
pub(crate) fn mesh_endpoint(store: &WindowsPairingStore) -> Result<MeshEndpoint, String> {
    let id = store.identity().map_err(|e| e.to_string())?;
    Ok(MeshEndpoint {
        local: id.node_id(),
        boot: NodeId::new().as_uuid(),
        certificate: id.certified_key()?,
        trust: Arc::new(Trust(store.clone())),
    })
}
impl MeshTrust for Trust {
    fn directory(&self) -> Result<PairedPeerDirectoryV2, ControlTlsError> {
        self.0
            .load_v2()
            .map_err(|_| ControlTlsError::InvalidCredential)
    }
    fn issuer(&self, id: CertificateFingerprint) -> Result<Vec<u8>, ControlTlsError> {
        self.0
            .issuer(id)
            .map_err(|_| ControlTlsError::InvalidCredential)
    }
}

#[derive(Clone, Copy, Serialize, PartialEq)]
enum Phase {
    Idle,
    Discovering,
    Dialing,
    Authenticating,
    Racing,
    Ready,
    Backoff,
}
struct Peer {
    phase: Phase,
    paused: bool,
    dialing: bool,
    failures: u8,
    next: Instant,
    ready_since: Option<Instant>,
    hint: Option<SocketAddr>,
    endpoints: BTreeMap<SocketAddr, Instant>,
    generation: u64,
}
impl Default for Peer {
    fn default() -> Self {
        Self {
            phase: Phase::Discovering,
            paused: false,
            dialing: false,
            failures: 0,
            next: Instant::now(),
            ready_since: None,
            hint: None,
            endpoints: Default::default(),
            generation: 0,
        }
    }
}
impl Peer {
    fn backoff(&mut self) {
        let cap = (250u64 << self.failures.min(7)).min(30000);
        self.failures = self.failures.saturating_add(1);
        self.next = Instant::now()
            + Duration::from_millis(
                (NodeId::new().as_uuid().as_u128() % u128::from(cap + 1)) as u64,
            );
        self.phase = Phase::Backoff;
    }
    fn address(&mut self) -> Option<SocketAddr> {
        self.endpoints
            .retain(|_, seen| seen.elapsed() < Duration::from_millis(DISCOVERY_CANDIDATE_TTL_MS));
        let mut choices: Vec<_> = self.endpoints.keys().copied().collect();
        if let Some(hint) = self.hint
            && !choices.contains(&hint)
        {
            choices.push(hint);
        }
        if choices.is_empty() {
            None
        } else {
            Some(choices[usize::from(self.failures) % choices.len()])
        }
    }
}
struct NativeMesh {
    host: Arc<MeshHostContext>,
    endpoint: MeshEndpoint,
    sessions: MeshSessions,
    peers: Mutex<BTreeMap<NodeId, Peer>>,
    peer_ready: Condvar,
    store: WindowsPairingStore,
    auto: AtomicBool,
    stop: AtomicBool,
}
pub(crate) struct MeshSupervisor {
    shared: Arc<NativeMesh>,
    worker: Option<JoinHandle<()>>,
    pub(super) address: SocketAddr,
}
impl MeshSupervisor {
    pub(super) fn start(
        host: Arc<MeshHostContext>,
        store: WindowsPairingStore,
        enrollment: Weak<Mutex<capyio_enrollment::EnrollmentManager>>,
    ) -> Result<Self, String> {
        let port = store
            .control_port()
            .map_err(|e| e.to_string())?
            .unwrap_or(0);
        let listener = match TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)) {
            Err(e) if port != 0 && e.kind() == std::io::ErrorKind::AddrInUse => {
                TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0))
            }
            result => result,
        }
        .map_err(|e| e.to_string())?;
        Self::start_on(host, store, enrollment, listener)
    }
    fn start_on(
        host: Arc<MeshHostContext>,
        store: WindowsPairingStore,
        enrollment: Weak<Mutex<capyio_enrollment::EnrollmentManager>>,
        listener: TcpListener,
    ) -> Result<Self, String> {
        let endpoint = mesh_endpoint(&store)?;
        let local = endpoint.local;
        let address = listener.local_addr().map_err(|e| e.to_string())?;
        store
            .remember_control_port(address.port())
            .map_err(|e| e.to_string())?;
        let server =
            MultiPeerControlServer::new(listener, endpoint.clone()).map_err(|e| e.to_string())?;
        let shared = Arc::new(NativeMesh {
            host,
            endpoint,
            sessions: MeshSessions::new(local),
            peers: Default::default(),
            peer_ready: Condvar::new(),
            auto: AtomicBool::new(store.auto_connect().map_err(|e| e.to_string())?),
            store,
            stop: AtomicBool::new(false),
        });
        shared.host.control_plane.lock().unwrap().listen_port = Some(address.port());
        let owner = shared.clone();
        let worker = thread::Builder::new()
            .name("capyio-mesh-supervisor".into())
            .spawn(move || owner.run(server, enrollment, address))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            shared,
            worker: Some(worker),
            address,
        })
    }
    pub(crate) fn set_auto_connect(&self, enabled: bool) -> Result<(), String> {
        self.shared
            .store
            .set_auto_connect(enabled)
            .map_err(|e| e.to_string())?;
        self.shared.auto.store(enabled, Ordering::Release);
        Ok(())
    }
    pub(crate) fn auto_connect(&self) -> bool {
        self.shared.auto.load(Ordering::Acquire)
    }
    pub(crate) fn online_count(&self) -> usize {
        self.shared
            .host
            .links
            .lock()
            .unwrap()
            .values()
            .filter(|link| link.is_active())
            .count()
    }
    pub(crate) fn status(&self) -> Result<serde_json::Value, String> {
        let dir = self.shared.store.load_v2().map_err(|e| e.to_string())?;
        let states = self.shared.peers.lock().unwrap();
        let links = self.shared.host.links.lock().unwrap();
        let peers: Vec<_> = dir
            .peers()
            .map(|p| {
                let link = links.get(&p.node_id).filter(|link| p.active() && link.is_active());
                let mut phase = states.get(&p.node_id).map_or(Phase::Idle, |s| s.phase);
                if link.is_none() && phase == Phase::Ready {
                    phase = Phase::Idle;
                }
                serde_json::json!({
                    "nodeId":p.node_id,
                    "displayName":p.display_name,
                    "revoked":!p.active(),
                    "trustedPersonal":p.trusted_personal,
                    "policyRevision":p.policy_revision,
                    "state":phase,
                    "transport":link.and_then(|link| *link.transport.lock().unwrap()).map(|path| serde_json::json!({
                        "bearer":path.bearer,"rttMicros":path.rtt_micros,"plane":path.plane,
                    })),
                })
            })
            .collect();
        Ok(
            serde_json::json!({"revision":dir.revision(),"peers":peers,"autoConnect":self.auto_connect()}),
        )
    }
    pub(crate) fn reset(&self) -> Result<(), String> {
        self.shared
            .store
            .reset_v2_pairing()
            .map_err(|e| e.to_string())
    }
    pub(crate) fn set_trust(&self, id: NodeId, expected: u64, value: bool) -> Result<(), String> {
        self.shared
            .store
            .set_peer_trusted_personal(id, expected, value)
            .map_err(|e| e.to_string())?;
        if !value && self.shared.host.links.lock().unwrap().contains_key(&id) {
            self.disconnect(id)?;
        }
        Ok(())
    }
    pub(super) fn connect_now(
        &self,
        id: NodeId,
        address: Option<SocketAddr>,
    ) -> Result<(), String> {
        let dir = self.shared.store.load_v2().map_err(|e| e.to_string())?;
        if !dir.peer(id).is_some_and(|p| p.active()) {
            return Err("peer is not actively paired".into());
        }
        let use_any_candidate = address.is_none();
        let (target, generation) = {
            let mut peers = self.shared.peers.lock().unwrap();
            let p = peers.entry(id).or_default();
            p.paused = false;
            if self
                .shared
                .host
                .links
                .lock()
                .unwrap()
                .get(&id)
                .is_some_and(ControlLinkController::is_active)
            {
                return if address.is_none() {
                    Ok(())
                } else {
                    Err("peer already has an authenticated connection".into())
                };
            }
            if p.dialing {
                let generation = p.generation;
                drop(peers);
                if use_any_candidate && self.shared.wait_for_ready(id, generation) {
                    return Ok(());
                }
                return Err("a native dial is already in progress".into());
            }
            let addr = match address.or_else(|| p.address()) {
                Some(addr) => addr,
                None => {
                    let mut control = self.shared.host.control_plane.lock().unwrap();
                    let now = control.clock.elapsed().as_millis() as u64;
                    control.resolve_control_dial(id, now)?.candidate.endpoint
                }
            };
            p.dialing = true;
            p.phase = Phase::Dialing;
            (addr, p.generation)
        };
        match self.shared.dial(id, target, generation) {
            // A simultaneous inbound candidate may win while our dial is closing.
            Err(_) if use_any_candidate && self.shared.wait_for_ready(id, generation) => Ok(()),
            result => result,
        }
    }
    pub(super) fn disconnect(&self, id: NodeId) -> Result<(), String> {
        if !self
            .shared
            .store
            .load_v2()
            .map_err(|e| e.to_string())?
            .peer(id)
            .is_some_and(|p| p.active())
        {
            return Err("unknown active peer".into());
        }
        let controller = {
            let mut peers = self.shared.peers.lock().unwrap();
            let p = peers.entry(id).or_default();
            p.paused = true;
            p.phase = Phase::Idle;
            p.generation = p
                .generation
                .checked_add(1)
                .ok_or("peer generation exhausted")?;
            self.shared.host.links.lock().unwrap().remove(&id)
        };
        if let Some(c) = controller {
            c.stop_and_join()?;
        }
        Ok(())
    }
    pub(crate) fn disconnect_all(&self) -> Result<(), String> {
        let directory = self.shared.store.load_v2().map_err(|e| e.to_string())?;
        let controllers = {
            let mut peers = self.shared.peers.lock().unwrap();
            if directory.peers().filter(|p| p.active()).any(|record| {
                peers
                    .get(&record.node_id)
                    .is_some_and(|p| p.generation == u64::MAX)
            }) {
                return Err("peer generation exhausted".into());
            }
            for record in directory.peers().filter(|p| p.active()) {
                let peer = peers.entry(record.node_id).or_default();
                peer.paused = true;
                peer.phase = Phase::Idle;
                peer.generation += 1;
            }
            std::mem::take(&mut *self.shared.host.links.lock().unwrap())
        };
        self.shared.peer_ready.notify_all();
        let errors: Vec<_> = controllers
            .into_values()
            .filter_map(|c| c.stop_and_join().err())
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }
    pub(super) fn shutdown(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

impl NativeMesh {
    fn wait_for_ready(&self, id: NodeId, generation: u64) -> bool {
        let eligible = |p: &Peer| !p.paused && p.generation == generation;
        let ready = || {
            self.host
                .links
                .lock()
                .unwrap()
                .get(&id)
                .is_some_and(ControlLinkController::is_active)
        };
        let (peers, _) = self
            .peer_ready
            .wait_timeout_while(
                self.peers.lock().unwrap(),
                Duration::from_secs(1),
                |peers| peers.get(&id).is_some_and(&eligible) && !ready(),
            )
            .unwrap();
        peers.get(&id).is_some_and(eligible) && ready()
    }
    fn dial(&self, id: NodeId, address: SocketAddr, generation: u64) -> Result<(), String> {
        let result = (|| {
            self.phase(id, generation, Phase::Authenticating)?;
            let candidate = MultiPeerControlClient::connect(&self.endpoint, id, address)
                .map_err(|e| e.to_string())?;
            self.attach(candidate, generation)
        })();
        if let Some(p) = self.peers.lock().unwrap().get_mut(&id) {
            p.dialing = false;
            if result.is_err() && !p.paused && p.phase != Phase::Ready {
                p.backoff();
            }
        }
        result
    }
    fn phase(&self, id: NodeId, generation: u64, phase: Phase) -> Result<(), String> {
        let mut peers = self.peers.lock().unwrap();
        let p = peers.get_mut(&id).ok_or("unpaired")?;
        if p.paused || p.generation != generation || self.stop.load(Ordering::Acquire) {
            return Err("connection suspended".into());
        }
        if p.phase != Phase::Ready {
            p.phase = phase;
        }
        Ok(())
    }
    fn attach(&self, c: VerifiedCandidate, generation: u64) -> Result<(), String> {
        let id = c.peer();
        self.phase(id, generation, Phase::Racing)?;
        let verified_pin = c.peer_pin();
        let address = c.peer_addr().map_err(|e| e.to_string())?;
        let selected = self.sessions.arbitrate(c).map_err(|e| e.to_string())?;
        let dialed = selected.dialed();
        let plan = self
            .host
            .control_plane
            .lock()
            .unwrap()
            .resolve_manual_control_dial(id, address)?;
        if plan.candidate.peer_certificate_sha256 != verified_pin {
            return Err("pin changed during admission".into());
        }
        let published = self.host.selected.lock().unwrap().clone();
        let mut link = {
            let mut node = self.host.node.lock().unwrap();
            selected
                .admit(&mut node.runtime, plan.display_name.clone())
                .map_err(|e| e.to_string())?
        };
        link.configure_media_interfaces(true, false, Vec::new());
        let exchange = (|| {
            let catalog =
                link.prepare_catalog(&self.host.node.lock().unwrap().runtime, &published)?;
            if dialed {
                link.send_catalog(catalog)?;
                let remote = link.receive_catalog()?;
                link.apply_catalog(&mut self.host.node.lock().unwrap().runtime, remote)?;
            } else {
                let remote = link.receive_catalog()?;
                link.apply_catalog(&mut self.host.node.lock().unwrap().runtime, remote)?;
                link.send_catalog(catalog)?;
            }
            Ok::<_, capyio_control_link::CatalogLinkError>(())
        })();
        let mut peers = self.peers.lock().unwrap();
        let admission = exchange.map_err(|e| e.to_string()).and_then(|()| {
            if self.stop.load(Ordering::Acquire)
                || !peers
                    .get(&id)
                    .is_some_and(|p| !p.paused && p.generation == generation)
            {
                return Err("connection suspended".into());
            }
            let trust = self.store.load_v2().map_err(|e| e.to_string())?;
            if !trust
                .active_by_leaf(plan.candidate.peer_certificate_sha256)
                .is_some_and(|p| p.node_id == id)
            {
                return Err("peer revoked during admission".into());
            }
            Ok(())
        });
        if let Err(e) = admission {
            let _ = link.close_and_reconcile(&mut self.host.node.lock().unwrap().runtime);
            return Err(e);
        }
        let pin = plan.candidate.peer_certificate_sha256;
        let session = link.session_id();
        let controller = ControlLinkController::spawn(
            link,
            self.host.node.clone(),
            self.host.control_plane.clone(),
            self.host.selected.clone(),
            plan,
            self.host.controller_receiver.clone(),
            self.host.android_receivers.clone(),
        )
        .inspect_err(|_| {
            let _ = self
                .host
                .node
                .lock()
                .unwrap()
                .runtime
                .close_session(session);
        })?;
        let mut links = self.host.links.lock().unwrap();
        links.insert(id, controller);
        drop(links);
        let p = peers.get_mut(&id).expect("admitted peer");
        p.phase = Phase::Ready;
        p.ready_since = Some(Instant::now());
        self.peer_ready.notify_all();
        if dialed {
            p.hint = Some(address);
        }
        drop(peers);
        if dialed {
            let _ = self.store.remember_endpoint(pin, address);
        }
        Ok(())
    }
    fn run(
        self: Arc<Self>,
        mut server: MultiPeerControlServer,
        enrollment: Weak<Mutex<capyio_enrollment::EnrollmentManager>>,
        address: SocketAddr,
    ) {
        let announce = DiscoveryAnnouncement::new(
            self.endpoint.local,
            address.port(),
            (self.endpoint.boot.as_u128() as u64).max(1),
        )
        .expect("validated listener");
        let mut discovery = None;
        let mut network = Instant::now();
        let mut schedule = Instant::now();
        let mut workers = Vec::<JoinHandle<()>>::new();
        while !self.stop.load(Ordering::Acquire) {
            let owner = self.clone();
            let _ = server.poll(move |candidate| {
                let id = candidate.peer();
                let generation = owner
                    .peers
                    .lock()
                    .unwrap()
                    .entry(id)
                    .or_default()
                    .generation;
                let _ = owner.attach(candidate, generation);
            });
            if !address.ip().is_loopback() && Instant::now() >= network {
                if discovery.is_none() {
                    discovery = MeshDiscoverySocket::bind().ok();
                }
                if let Some(udp) = &mut discovery {
                    let interfaces = network_interfaces::enumerate()
                        .unwrap_or_default()
                        .iter()
                        .filter_map(|i| i.ipv4.parse().ok())
                        .collect();
                    udp.interfaces(&interfaces);
                    udp.announce(announce);
                }
                self.host.control_plane.lock().unwrap().discovery_listening = discovery.is_some();
                network = Instant::now() + Duration::from_secs(2);
            }
            if let Some(udp) = &discovery {
                for _ in 0..32 {
                    let Ok(Some(packet)) = udp.receive() else {
                        break;
                    };
                    let admitted = {
                        let mut control = self.host.control_plane.lock().unwrap();
                        let now = control.clock.elapsed().as_millis() as u64;
                        control.discovery_ingress.expire(now);
                        control
                            .discovery_ingress
                            .ingest(packet.source.ip(), packet.payload(), now)
                            .is_ok()
                    };
                    if admitted
                        && let Ok(hint) = DiscoveryAnnouncement::decode(packet.payload())
                        && let Some(p) = self.peers.lock().unwrap().get_mut(&hint.node_id)
                    {
                        let addr = SocketAddr::new(packet.source.ip(), hint.control_port);
                        if p.endpoints.contains_key(&addr) || p.endpoints.len() < 8 {
                            p.endpoints.insert(addr, Instant::now());
                        }
                    }
                }
            }
            if Instant::now() >= schedule {
                workers.retain(|w| !w.is_finished());
                self.schedule(&mut workers, &enrollment);
                schedule = Instant::now() + Duration::from_millis(250);
            }
            thread::sleep(Duration::from_millis(15));
        }
        drop(server);
        for w in workers {
            let _ = w.join();
        }
    }
    fn schedule(
        self: &Arc<Self>,
        workers: &mut Vec<JoinHandle<()>>,
        enrollment: &Weak<Mutex<capyio_enrollment::EnrollmentManager>>,
    ) {
        let trust = self.store.load_v2();
        let active: BTreeSet<_> = trust
            .iter()
            .flat_map(|d| d.peers())
            .filter(|p| p.active())
            .map(|p| p.node_id)
            .collect();
        let status = enrollment.upgrade().map(|m| m.lock().unwrap().status());
        let mut peers = self.peers.lock().unwrap();
        let mut links = self.host.links.lock().unwrap();
        let stale: Vec<_> = links
            .keys()
            .filter(|id| !active.contains(id))
            .copied()
            .collect();
        let closed: Vec<_> = stale.iter().filter_map(|id| links.remove(id)).collect();
        peers.retain(|id, _| active.contains(id));
        for id in active {
            let p = peers.entry(id).or_insert_with(|| {
                let hint = trust
                    .as_ref()
                    .ok()
                    .and_then(|d| d.peer(id))
                    .and_then(|p| self.store.endpoint_hint(p.leaf_sha256).ok().flatten());
                Peer {
                    hint,
                    ..Default::default()
                }
            });
            if let Some(s) = &status
                && s.phase == "complete"
                && s.peer_node_id.as_deref() == Some(&id.to_string())
                && let (Some(ip), Some(port)) = (&s.peer_control_host, s.peer_control_port)
                && let Ok(ip) = ip.parse()
            {
                p.hint = Some(SocketAddr::new(ip, port));
            }
            if p.paused {
                p.phase = Phase::Idle;
                continue;
            }
            if links.get(&id).is_some_and(|c| c.is_active()) {
                p.phase = Phase::Ready;
                if p.ready_since
                    .is_some_and(|t| t.elapsed() >= Duration::from_secs(10))
                {
                    p.failures = 0;
                }
                continue;
            }
            if p.phase == Phase::Ready {
                p.ready_since = None;
                p.backoff();
            }
            if !self.auto.load(Ordering::Acquire)
                || p.dialing
                || Instant::now() < p.next
                || workers.len() >= 8
            {
                continue;
            }
            let Some(address) = p.address() else {
                p.phase = Phase::Discovering;
                continue;
            };
            p.dialing = true;
            p.phase = Phase::Dialing;
            let owner = self.clone();
            let generation = p.generation;
            workers.push(thread::spawn(move || {
                let _ = owner.dial(id, address, generation);
            }));
        }
        drop(links);
        drop(peers);
        for c in closed {
            let _ = c.stop_and_join();
        }
    }
}

impl Drop for MeshSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use capyio_pairing::{PairedPeerV2, PreparedPeerV2};
    use std::{fs, path::PathBuf};

    struct Lab(PathBuf);
    impl Drop for Lab {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    fn context(store: &WindowsPairingStore) -> Arc<MeshHostContext> {
        let local = store.identity().unwrap().node_id();
        let mut plane = DesktopControlPlaneState::new(local).unwrap();
        plane.attach_pairing_store(store.clone()).unwrap();
        let mut catalog = capyio_testkit::windows_node();
        catalog.id = local;
        Arc::new(MeshHostContext {
            node: Arc::new(Mutex::new(DesktopNodeState {
                runtime: NodeRuntime::new(catalog).unwrap(),
                media_fences: Default::default(),
                #[cfg(windows)]
                display_host: Default::default(),
                #[cfg(windows)]
                mirror_picks: Default::default(),
                #[cfg(windows)]
                secondary_display: None,
                #[cfg(windows)]
                display_targets: Default::default(),
            })),
            control_plane: Arc::new(Mutex::new(plane)),
            links: Default::default(),
            selected: Default::default(),
            controller_receiver: Default::default(),
            android_receivers: Arc::new(Mutex::new(
                android_receivers::AndroidReceiverActions::new(),
            )),
        })
    }
    fn pair(store: &WindowsPairingStore, remote: &WindowsPairingStore, at: SocketAddr) {
        let id = remote.identity().unwrap();
        let pin = CertificateFingerprint::from_certificate_der(id.leaf_der()).unwrap();
        let p = PreparedPeerV2 {
            local_node: store.identity().unwrap().node_id(),
            expected_revision: 0,
            peer: PairedPeerV2 {
                node_id: id.node_id(),
                display_name: "PC".into(),
                leaf_sha256: pin,
                issuer_ref: CertificateFingerprint::from_certificate_der(id.issuer_der()).unwrap(),
                paired_at_ms: 0,
                state: PairingState::Active,
                trusted_personal: false,
                policy_revision: 1,
            },
            issuer_der: id.issuer_der().to_vec(),
        };
        store
            .stage_enrollment(&serde_json::to_vec(&p).unwrap())
            .unwrap();
        store.commit_pending_enrollment().unwrap();
        store.remember_endpoint(pin, at).unwrap();
    }
    #[test]
    #[ignore = "requires compiled JVM fixture and host JNI library"]
    fn two_windows_and_two_android_jvm_supervisors_exchange_catalogs() {
        use std::process::{Child, Command};
        struct Java(Child);
        impl Drop for Java {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let lab = Lab(std::env::temp_dir().join(format!("capyio-mixed-mesh-{}", NodeId::new())));
        let stores: Vec<_> = (0..2)
            .map(|i| WindowsPairingStore::open_v2(&lab.0.join(format!("pc{i}"))).unwrap())
            .collect();
        let sockets: Vec<_> = (0..2)
            .map(|_| TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap())
            .collect();
        for (i, store) in stores.iter().enumerate() {
            let identity = store.identity().unwrap();
            let name = format!("windows{i}");
            for (ext, data) in [
                ("id", identity.node_id().to_string().as_bytes()),
                ("leaf", identity.leaf_der()),
                ("der", identity.issuer_der()),
            ] {
                fs::write(lab.0.join(format!("{name}.{ext}")), data).unwrap();
            }
            pair(store, &stores[1 - i], sockets[1 - i].local_addr().unwrap());
        }
        let classpath =
            std::env::var_os("CAPYIO_JVM_TEST_CLASSPATH").expect("JVM fixture classpath");
        let library = std::env::var("CAPYIO_JVM_TEST_LIBRARY").expect("host JNI library directory");
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../platform/android/fixtures/android-core-catalog-v1.json");
        // Only the observer build exercises data frames in this fixture. It
        // uses the normal control worker and lease, with a counting input sink.
        let observe = cfg!(feature = "touchpad-observer-lab");
        let fixture = if observe {
            let mut catalog: serde_json::Value =
                serde_json::from_slice(&fs::read(&fixture).unwrap()).unwrap();
            catalog["capabilities"].as_array_mut().unwrap().push(serde_json::json!({
                "key":"android.touchpad","display_name":"Tablet Touchpad","class":"touchpad",
                "availability":"available","permission_requirement":"none","adapter_attached":true,
                "adapter_type":"dev.capyio.android.touchpad-private","adapter_version":"1",
                "supported_route_modes":["adapter_managed"],"ports":[{"key":"android.touchpad.source",
                "display_name":"Touchpad Source","direction":"source","profile":"capyio.input.touchpad-frames/1",
                "formats":["touchpad-frame-v1"],"qos_modes":["interactive"],"clock_domain":"android.uptime_nanos",
                "interoperability":"adapter_managed"}]
            }));
            let path = lab.0.join("touchpad-fixture.json");
            fs::write(&path, serde_json::to_vec(&catalog).unwrap()).unwrap();
            fs::write(lab.0.join("observe-touchpad"), []).unwrap();
            path
        } else {
            fixture
        };
        let mut java = Java(
            Command::new("java")
                .arg(format!("-Djava.library.path={library}"))
                .arg("-cp")
                .arg(classpath)
                .arg("dev.capyio.android.MeshSignerTest")
                .arg(fixture)
                .arg(&lab.0)
                .spawn()
                .unwrap(),
        );
        until(|| lab.0.join("android-listening").exists());
        let mut android_ids = Vec::new();
        for i in 0..2 {
            let file = |suffix: &str| lab.0.join(format!("android{i}.{suffix}"));
            let id = fs::read_to_string(file("id"))
                .unwrap()
                .parse::<NodeId>()
                .unwrap();
            let port = fs::read_to_string(file("port"))
                .unwrap()
                .parse::<u16>()
                .unwrap();
            let pin =
                CertificateFingerprint::from_certificate_der(&fs::read(file("leaf")).unwrap())
                    .unwrap();
            let issuer = fs::read(file("der")).unwrap();
            for store in &stores {
                let proposal = PreparedPeerV2 {
                    local_node: store.identity().unwrap().node_id(),
                    expected_revision: store.load_v2().unwrap().revision(),
                    peer: PairedPeerV2 {
                        node_id: id,
                        display_name: format!("Android {i}"),
                        leaf_sha256: pin,
                        issuer_ref: CertificateFingerprint::from_certificate_der(&issuer).unwrap(),
                        paired_at_ms: 1,
                        state: PairingState::Active,
                        trusted_personal: false,
                        policy_revision: 1,
                    },
                    issuer_der: issuer.clone(),
                };
                store
                    .stage_enrollment(&serde_json::to_vec(&proposal).unwrap())
                    .unwrap();
                store.commit_pending_enrollment().unwrap();
                store
                    .remember_endpoint(pin, SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
                    .unwrap();
            }
            android_ids.push(id);
        }
        if observe {
            stores[0]
                .set_peer_trusted_personal(
                    android_ids[1],
                    stores[0].load_v2().unwrap().revision(),
                    true,
                )
                .unwrap();
        }
        let nodes: Vec<_> = stores
            .into_iter()
            .zip(sockets)
            .map(|(store, socket)| {
                let ctx = context(&store);
                if observe {
                    touchpad_data::install_catalog(&mut ctx.node.lock().unwrap().runtime).unwrap();
                }
                MeshSupervisor::start_on(ctx, store, Weak::new(), socket).unwrap()
            })
            .collect();
        until(|| {
            lab.0.join("android-ready").exists()
                && nodes.iter().all(|node| {
                    let peers = node
                        .shared
                        .host
                        .node
                        .lock()
                        .unwrap()
                        .runtime
                        .snapshot()
                        .peers;
                    peers.len() == 3
                        && peers.iter().all(|peer| connected(node, peer.id))
                        && android_ids.iter().all(|id| {
                            peers.iter().any(|peer| {
                                peer.id == *id
                                    && peer
                                        .capabilities
                                        .values()
                                        .any(|cap| cap.display_name == "Phone Microphone")
                            })
                        })
                })
        });
        if observe {
            let state = &nodes[0].shared.host.node;
            let tablet = android_ids[1];
            let touchpad = |r: &Route| {
                r.source.node_id == tablet
                    && r.profile == capyio_core::ProfileId::touchpad_frames_v1()
            };
            until(|| {
                state
                    .lock()
                    .unwrap()
                    .runtime
                    .snapshot()
                    .routes
                    .iter()
                    .any(|r| touchpad(r) && r.state == RouteState::Active)
            });
            fs::write(lab.0.join("stop-touchpad"), []).unwrap();
            until(|| {
                state
                    .lock()
                    .unwrap()
                    .runtime
                    .snapshot()
                    .routes
                    .iter()
                    .any(|r| touchpad(r) && r.state == RouteState::Stopped)
            });
            assert!(connected(&nodes[0], tablet));
            let host = state.lock().unwrap();
            let route = host
                .runtime
                .snapshot()
                .routes
                .into_iter()
                .find(touchpad)
                .unwrap();
            assert!(
                host.runtime
                    .route_port_lease_claim(route.id, route.sink)
                    .is_none()
            );
            drop(host);
            assert!(
                !state
                    .lock()
                    .unwrap()
                    .runtime
                    .snapshot()
                    .routes
                    .iter()
                    .any(|r| r.source.node_id == android_ids[0])
            );
        }
        fs::write(lab.0.join("verified"), []).unwrap();
        assert!(java.0.wait().unwrap().success());
    }
    fn until(mut ready: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < end, "native mesh condition timed out");
            thread::sleep(Duration::from_millis(25));
        }
    }
    fn connected(mesh: &MeshSupervisor, peer: NodeId) -> bool {
        mesh.shared
            .host
            .links
            .lock()
            .unwrap()
            .get(&peer)
            .is_some_and(ControlLinkController::is_active)
    }
    #[test]
    fn two_headless_windows_supervisors_reconnect_pause_and_revoke() {
        let lab =
            Lab(std::env::temp_dir().join(format!("capyio-mesh-supervisors-{}", NodeId::new())));
        let a = WindowsPairingStore::open_v2(&lab.0.join("a")).unwrap();
        let b = WindowsPairingStore::open_v2(&lab.0.join("b")).unwrap();
        let a_id = a.identity().unwrap().node_id();
        let b_id = b.identity().unwrap().node_id();
        let sa = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let sb = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        pair(&a, &b, sb.local_addr().unwrap());
        pair(&b, &a, sa.local_addr().unwrap());
        let left = MeshSupervisor::start_on(context(&a), a.clone(), Weak::new(), sa).unwrap();
        let right = MeshSupervisor::start_on(context(&b), b, Weak::new(), sb).unwrap();
        until(|| connected(&left, b_id) && connected(&right, a_id));
        thread::sleep(Duration::from_millis(1200));
        assert!(connected(&left, b_id) && connected(&right, a_id));
        left.disconnect(b_id).unwrap();
        until(|| !connected(&right, a_id));
        thread::sleep(Duration::from_millis(750));
        assert!(!connected(&left, b_id));
        left.set_auto_connect(false).unwrap();
        assert!(!a.auto_connect().unwrap());
        left.connect_now(b_id, None).unwrap();
        until(|| connected(&left, b_id) && connected(&right, a_id));
        a.revoke_v2(b_id, 1, 2).unwrap();
        until(|| !connected(&left, b_id) && !connected(&right, a_id));
        assert!(left.connect_now(b_id, None).is_err());
    }
}
