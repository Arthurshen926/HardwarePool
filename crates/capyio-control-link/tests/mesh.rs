use capyio_control_credentials::NodeIdentityV2;
use capyio_control_link::{CatalogControlLink, MeshSessions};
use capyio_control_tls::{
    ControlTlsError, MeshEndpoint, MeshTrust, MultiPeerControlClient, MultiPeerControlServer,
};
use capyio_core::{
    NodeDescriptor, NodeId, PortDirection, PortRef, RouteBackend, RouteState, SessionState,
};
use capyio_pairing::{CertificateFingerprint, PairedPeerDirectory, PairedPeerV2, PairingState};
use capyio_runtime::NodeRuntime;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    net::{SocketAddr, TcpListener},
    path::Path,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
struct Public {
    node: NodeId,
    address: SocketAddr,
    leaf: Vec<u8>,
    issuer: Vec<u8>,
}
struct Trust {
    directory: Mutex<PairedPeerDirectory>,
    issuers: BTreeMap<CertificateFingerprint, Vec<u8>>,
}
impl MeshTrust for Trust {
    fn directory(&self) -> Result<PairedPeerDirectory, ControlTlsError> {
        Ok(self.directory.lock().unwrap().clone())
    }
    fn issuer(&self, id: CertificateFingerprint) -> Result<Vec<u8>, ControlTlsError> {
        self.issuers
            .get(&id)
            .cloned()
            .ok_or(ControlTlsError::InvalidCredential)
    }
}
fn pin(cert: &[u8]) -> CertificateFingerprint {
    CertificateFingerprint::from_certificate_der(cert).unwrap()
}
fn publish(root: &Path, name: &str, bytes: &[u8]) {
    let temporary = root.join(format!("{name}.tmp"));
    fs::write(&temporary, bytes).unwrap();
    fs::rename(temporary, root.join(name)).unwrap();
}
fn wait(root: &Path, name: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !root.join(name).is_file() {
        assert!(Instant::now() < deadline, "timeout waiting for {name}");
        thread::sleep(Duration::from_millis(5));
    }
}
fn barrier(root: &Path, phase: &str, index: usize) {
    publish(root, &format!("{phase}-{index}"), b"ready");
    for n in 0..4 {
        wait(root, &format!("{phase}-{n}"));
    }
}
fn trust_record(p: &Public) -> PairedPeerV2 {
    PairedPeerV2 {
        node_id: p.node,
        display_name: p.node.to_string(),
        leaf_sha256: pin(&p.leaf),
        issuer_ref: pin(&p.issuer),
        paired_at_ms: 1,
        state: PairingState::Active,
        trusted_personal: false,
        policy_revision: 1,
    }
}
fn port(node: &NodeDescriptor, name: &str) -> PortRef {
    let cap = node
        .capabilities
        .values()
        .find(|c| c.display_name == name)
        .unwrap();
    PortRef {
        node_id: node.id,
        capability_id: cap.id,
        port_id: *cap.ports.keys().next().unwrap(),
    }
}

fn exchange_bytes(
    link: &mut CatalogControlLink,
    runtime: &mut NodeRuntime,
    peer: NodeId,
    source: bool,
) {
    use capyio_control_link::media::Delivery;
    use capyio_core::{FormatDescriptor, QosMode, RouteId, StreamId};
    // Exercise the Android intent and acknowledgement over this authenticated
    // connection before streaming. Heartbeats delimit separately queued v2 controls.
    use capyio_protocol::v2::{TouchpadUse, touchpad_use::Action};
    for (sequence, request, reply) in [
        (101, Action::Start, Action::Accepted),
        (102, Action::Stop, Action::Stopped),
    ] {
        let message = |action: Action| TouchpadUse {
            operation: vec![3; 16],
            action: action as i32,
            detail: String::new(),
        };
        if source {
            link.send_touchpad_use(message(request)).unwrap();
            link.send_heartbeat(sequence, false).unwrap();
            link.receive_heartbeat().unwrap();
            assert_eq!(link.take_touchpad_use().unwrap(), message(reply));
        } else {
            link.receive_heartbeat().unwrap();
            assert_eq!(link.take_touchpad_use().unwrap(), message(request));
            link.send_touchpad_use(message(reply)).unwrap();
            link.send_heartbeat(sequence, true).unwrap();
        }
    }
    // A fast cancel/relaunch must not overwrite the earlier cancellation.
    let display = |id, cancel| capyio_protocol::v2::DisplayUseRequest {
        operation: vec![id; 16],
        cancel,
        ..Default::default()
    };
    if source {
        for command in [display(1, false), display(1, true), display(2, false)] {
            link.request_display(command).unwrap();
        }
        link.send_heartbeat(103, false).unwrap();
        link.receive_heartbeat().unwrap();
    } else {
        link.receive_heartbeat().unwrap();
        for expected in [display(1, false), display(1, true), display(2, false)] {
            assert_eq!(link.take_display_request(), Some(expected));
        }
        link.send_heartbeat(103, true).unwrap();
    }
    let inventory = capyio_control_link::media::InterfaceInventory::default();
    link.observe_media_interfaces(inventory.clone());
    let route_id: RouteId = "00000000-0000-4000-a000-000000000012".parse().unwrap();
    let stream: StreamId = "00000000-0000-4000-a000-000000000013".parse().unwrap();
    let snap = runtime.snapshot();
    let remote = snap.peers.iter().find(|n| n.id == peer).unwrap();
    let (a, b) = if source {
        (&snap.local_node, remote)
    } else {
        (remote, &snap.local_node)
    };
    let (a, b) = (port(a, "Bytes Source"), port(b, "Bytes Sink"));
    runtime
        .create_route_with_id(
            route_id,
            link.session_id(),
            a,
            b,
            RouteBackend::CapyDataPlane,
        )
        .unwrap();
    runtime.authorize_route(route_id, Some(30000)).unwrap();
    runtime
        .prepare_route(
            route_id,
            Some(FormatDescriptor::new("bytes")),
            QosMode::Interactive,
            1,
        )
        .unwrap();
    runtime
        .set_local_port_lease_policy(
            if source { a } else { b },
            capyio_runtime::PortLeasePolicy::Exclusive,
        )
        .unwrap();
    runtime
        .acquire_route_port_lease(route_id, if source { a } else { b }, 30000, 1)
        .unwrap();
    runtime.begin_route_start(route_id, 1).unwrap();
    let route = runtime.route(route_id).unwrap();
    let ready = if source {
        let ready = link
            .open_stream(route, stream, Delivery::OrderedReliable, 1)
            .unwrap();
        link.send_heartbeat(1, false).unwrap();
        link.receive_heartbeat().unwrap();
        ready
    } else {
        link.receive_heartbeat().unwrap();
        let ready = link
            .accept_stream(route, stream, Delivery::OrderedReliable, 1)
            .unwrap();
        link.send_heartbeat(1, true).unwrap();
        ready
    };
    let mut media = ready.activate(Duration::from_secs(2)).unwrap();
    runtime.activate_route(route_id).unwrap();
    let deadline = || Instant::now() + Duration::from_secs(2);
    let units: Vec<[u8; 512]> = (0..32).map(|i| [i; 512]).collect();
    if source {
        media
            .send_batch(units.iter().map(|b| &b[..]), deadline())
            .unwrap();
        media.flush(deadline()).unwrap();
        media.request_rekey();
        link.request_probe_rekey().unwrap();
    } else {
        for unit in &units {
            assert_eq!(media.network_receive(deadline()).unwrap(), unit);
        }
    }
    for seq in 2..6 {
        link.send_heartbeat(seq, false).unwrap();
        link.receive_heartbeat().unwrap();
    }
    assert_eq!(media.send_generation().unwrap(), 2);
    // A newly bound RNDIS socket must be offered and authenticated without reopening the Stream.
    use capyio_control_link::media::{Bearer, Interface};
    inventory.lock().unwrap().push(Interface {
        ip: if source { "127.0.0.2" } else { "127.0.0.3" }
            .parse()
            .unwrap(),
        index: 77,
        prefix: 8,
        bearer: Bearer::UsbRndis,
    });
    for seq in 6..82 {
        link.send_heartbeat(seq, false).unwrap();
        link.receive_heartbeat().unwrap();
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(media.active_path().unwrap().bearer, Bearer::UsbRndis);
    inventory.lock().unwrap().clear();
    for seq in 82..92 {
        link.send_heartbeat(seq, false).unwrap();
        link.receive_heartbeat().unwrap();
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(media.active_path().unwrap().bearer, Bearer::Lan);
    if source {
        media.network_send(b"after rotation", deadline()).unwrap();
        media.flush(deadline()).unwrap();
    } else {
        assert_eq!(
            media.network_receive(deadline()).unwrap(),
            b"after rotation"
        );
    }
    // Exercise both v2 envelope variants over the committed mTLS connection.
    // On the owner side a live stream and future opens share the displaced gate.
    use capyio_control_link::media::workstation::{MediaFenceDirectory, WorkstationMessage};
    use capyio_core::workstation::{IntentTrigger, RestorePolicy, RouteIntent};
    use capyio_runtime::{PersonalPolicy, PreemptOutcome, PreemptRoute};
    let alternate: RouteId = "00000000-0000-4000-a000-000000000014".parse().unwrap();
    let proposal = PreemptRoute {
        operation_id: "00000000-0000-4000-a000-000000000015".parse().unwrap(),
        new_route_id: alternate,
        owner_port: b,
        expected_owner_fence: 1,
        expected_new_route_epoch: 0,
        trigger: IntentTrigger::Manual,
    };
    let intent = RouteIntent {
        source: a,
        sink: b,
        profile: runtime.route(route_id).unwrap().profile.clone(),
        restore: RestorePolicy::ManualOnly,
    };
    if source {
        let prepared = link.prepare_preempt(runtime, proposal, &intent).unwrap();
        link.send_preempt(prepared).unwrap();
        link.send_heartbeat(92, false).unwrap();
        link.receive_heartbeat().unwrap();
        let Some(WorkstationMessage::Result(result)) = link.take_workstation_message() else {
            panic!("missing committed reply")
        };
        assert_eq!(result.operation_id, proposal.operation_id);
        assert_eq!(result.outcome, PreemptOutcome::Committed);
        assert_eq!(result.new_route_epoch, Some(1));
    } else {
        link.receive_heartbeat().unwrap();
        let Some(WorkstationMessage::Request(q, i)) = link.take_workstation_message() else {
            panic!("missing replacement proposal")
        };
        assert_eq!((q, &i), (proposal, &intent));
        let policy = PersonalPolicy {
            trusted_personal: true,
            published: true,
            restore: RestorePolicy::ManualOnly,
        };
        let session = link.session_id();
        let mut gates = MediaFenceDirectory::default();
        gates.observe(link);
        assert_eq!(
            runtime
                .prepare_personal_offer(session, q, &i, policy, 2)
                .outcome,
            PreemptOutcome::Prepared
        );
        let (old, s) = runtime.displaced_owner(b).unwrap();
        gates.revoke(s, old).unwrap();
        assert!(media.send_generation().is_err());
        runtime
            .acknowledge_drain(b, old, runtime.owner_fence(b), true)
            .unwrap();
        let result = runtime.commit_preempt(session, q, policy, 3);
        assert_eq!(result.outcome, PreemptOutcome::Committed);
        link.send_preempt_result(result).unwrap();
        link.send_heartbeat(92, true).unwrap();
    }
    println!(
        "typed capyio.data.bytes/1 Route {route_id} epoch {}: 32 reliable units plus generation 2 over committed TLS exporter",
        runtime.route(route_id).unwrap().epoch
    );
}

#[test]
fn mesh_node_process() {
    let Ok(dir) = env::var("CAPYIO_TEST_MESH_DIR") else {
        return;
    };
    let root = Path::new(&dir);
    let i: usize = env::var("CAPYIO_TEST_MESH_NODE").unwrap().parse().unwrap();
    let id = NodeId::new();
    let identity = NodeIdentityV2::generate(id).unwrap();
    let original = pin(identity.leaf_der());
    let mut secret = identity.encode_secret().unwrap();
    drop(identity);
    let identity = NodeIdentityV2::decode_secret(&secret).unwrap();
    secret.fill(0);
    assert_eq!(original, pin(identity.leaf_der()));
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let local = Public {
        node: id,
        address: socket.local_addr().unwrap(),
        leaf: identity.leaf_der().to_vec(),
        issuer: identity.issuer_der().to_vec(),
    };
    publish(
        root,
        &format!("public-{i}"),
        &serde_json::to_vec(&local).unwrap(),
    );
    let all: Vec<Public> = (0..4)
        .map(|n| {
            let name = format!("public-{n}");
            wait(root, &name);
            serde_json::from_slice(&fs::read(root.join(name)).unwrap()).unwrap()
        })
        .collect();
    let mut directory = PairedPeerDirectory::new(id).unwrap();
    for p in all.iter().filter(|p| p.node != id) {
        directory
            .add(directory.revision(), trust_record(p))
            .unwrap();
    }
    let trust = Arc::new(Trust {
        directory: Mutex::new(directory),
        issuers: all
            .iter()
            .map(|p| (pin(&p.issuer), p.issuer.clone()))
            .collect(),
    });
    let endpoint = MeshEndpoint {
        local: id,
        boot: NodeId::new().as_uuid(),
        certificate: identity.certified_key().unwrap(),
        trust: trust.clone(),
    };
    let sessions = MeshSessions::new(id);
    let (tx, rx) = mpsc::channel();
    let mut server = MultiPeerControlServer::new(socket, endpoint.clone()).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let listener = thread::spawn({
        let stop = stop.clone();
        let tx = tx.clone();
        move || {
            while !stop.load(Ordering::Acquire) {
                let tx = tx.clone();
                server
                    .poll(move |c| {
                        let _ = tx.send(c);
                    })
                    .unwrap();
                thread::sleep(Duration::from_millis(2));
            }
        }
    });
    barrier(root, "listening", i);
    thread::scope(|scope| {
        for p in all.iter().filter(|p| p.node != id) {
            let tx = tx.clone();
            let endpoint = &endpoint;
            scope.spawn(move || {
                tx.send(MultiPeerControlClient::connect(endpoint, p.node, p.address).unwrap())
                    .unwrap()
            });
        }
    });
    let candidates = (0..6)
        .map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect::<Vec<_>>();
    barrier(root, "authenticated", i);
    let mut descriptor = if i < 2 {
        capyio_testkit::windows_node()
    } else {
        capyio_testkit::android_node()
    };
    descriptor.id = id;
    if i < 2 {
        for c in descriptor.capabilities.values_mut() {
            let name = match c.display_name.as_str() {
                "Windows Microphone" => "Bytes Source",
                "Windows Virtual Microphone" => "Bytes Sink",
                _ => continue,
            };
            c.display_name = name.into();
            for p in c.ports.values_mut() {
                p.profile = capyio_core::ProfileId::new("capyio.data.bytes", 1);
                p.formats = vec![capyio_core::FormatDescriptor::new("bytes")];
            }
        }
    }
    let sources = BTreeSet::from_iter(
        descriptor
            .capabilities
            .values()
            .filter(|c| {
                c.availability != capyio_core::Availability::Offline
                    && c.ports
                        .values()
                        .any(|p| p.direction == PortDirection::Source)
            })
            .map(|c| c.id),
    );
    let runtime = Mutex::new(NodeRuntime::new(descriptor).unwrap());
    let mut links = thread::scope(|scope| {
        let mut workers = vec![];
        for c in candidates {
            let (sessions, runtime, sources) = (&sessions, &runtime, &sources);
            workers.push(scope.spawn(move || {
                let peer = c.peer();
                let s = sessions.arbitrate(c).ok()?;
                let dialed = s.dialed();
                let mut link = s
                    .admit(&mut runtime.lock().unwrap(), peer.to_string())
                    .unwrap();
                let catalog = link
                    .prepare_catalog(&runtime.lock().unwrap(), sources)
                    .unwrap();
                if dialed {
                    link.send_catalog(catalog).unwrap();
                    let remote = link.receive_catalog().unwrap();
                    link.apply_catalog(&mut runtime.lock().unwrap(), remote)
                        .unwrap();
                } else {
                    let remote = link.receive_catalog().unwrap();
                    link.apply_catalog(&mut runtime.lock().unwrap(), remote)
                        .unwrap();
                    link.send_catalog(catalog).unwrap();
                }
                Some((peer, link))
            }));
        }
        workers
            .into_iter()
            .filter_map(|w| w.join().unwrap())
            .collect::<BTreeMap<_, CatalogControlLink>>()
    });
    let mut runtime = runtime.into_inner().unwrap();
    assert_eq!(links.len(), 3);
    if i < 2 {
        let peer = all[1 - i].node;
        exchange_bytes(links.get_mut(&peer).unwrap(), &mut runtime, peer, i == 0);
    }
    let route = if i == 0 {
        let snapshot = runtime.snapshot();
        let remote = snapshot.peers.iter().find(|p| p.id == all[1].node).unwrap();
        let r = runtime
            .create_route(
                links[&remote.id].session_id(),
                port(&snapshot.local_node, "System Mix"),
                port(remote, "Windows Speaker"),
                RouteBackend::CapyDataPlane,
            )
            .unwrap();
        runtime.set_route_active(r, true, 1).unwrap();
        Some(r)
    } else {
        None
    };
    barrier(root, "active", i);
    // Both ends reject a late authenticated duplicate before Runtime admission.
    let target = &all[(i + 1) % 4];
    let late = MultiPeerControlClient::connect(&endpoint, target.node, target.address).unwrap();
    assert!(sessions.arbitrate(late).is_err());
    assert!(
        sessions
            .arbitrate(rx.recv_timeout(Duration::from_secs(5)).unwrap())
            .is_err()
    );
    if let Some(r) = route {
        assert_eq!(runtime.route(r).unwrap().state, RouteState::Active);
        println!("Windows pair retained Active Route {r} after late duplicate closure");
    }
    let mut results = BTreeMap::new();
    for (peer, link) in &mut links {
        assert_eq!(
            link.tls_binding().client_node_id,
            if id.as_uuid().as_bytes() < peer.as_uuid().as_bytes() {
                id
            } else {
                *peer
            }
        );
        assert_eq!(
            runtime.session(link.session_id()).unwrap().state,
            SessionState::Ready
        );
        let mut key = [0; 32];
        link.export_keying_material(&mut key, b"EXPORTER-CapyIO-test", b"mesh")
            .unwrap();
        results.insert(
            peer.to_string(),
            (link.session_id().to_string(), pin(&key).hex()),
        );
        link.send_heartbeat(42, false).unwrap();
    }
    for link in links.values_mut() {
        assert_eq!(link.receive_heartbeat().unwrap().sequence, 42);
    }
    publish(
        root,
        &format!("result-{i}"),
        &serde_json::to_vec(&results).unwrap(),
    );
    barrier(root, "negatives", i);
    // Node 1 still trusts Node 0. Exercise the listener's pin and tombstone checks independently.
    if i == 0 {
        let mut bad = PairedPeerDirectory::new(id).unwrap();
        let mut p = trust_record(&all[1]);
        p.leaf_sha256 = pin(b"wrong leaf");
        bad.add(0, p).unwrap();
        *trust.directory.lock().unwrap() = bad;
        publish(root, "wrong-pin", b"1");
        wait(root, "wrong-rejected");
        let mut revoked = PairedPeerDirectory::new(id).unwrap();
        revoked.add(0, trust_record(&all[1])).unwrap();
        revoked.revoke(1, all[1].node, 2).unwrap();
        *trust.directory.lock().unwrap() = revoked;
        publish(root, "revoked", b"1");
    }
    if i == 1 {
        wait(root, "wrong-pin");
        assert!(MultiPeerControlClient::connect(&endpoint, all[0].node, all[0].address).is_err());
        publish(root, "wrong-rejected", b"1");
        wait(root, "revoked");
        assert!(MultiPeerControlClient::connect(&endpoint, all[0].node, all[0].address).is_err());
    }
    barrier(root, "done", i);
    stop.store(true, Ordering::Release);
    listener.join().unwrap();
}

#[test]
fn four_processes_twelve_dials_six_ready_sessions() {
    let root = env::temp_dir().join(format!("capyio-loopback-{}", NodeId::new()));
    fs::create_dir(&root).unwrap();
    let children: Vec<_> = (0..4)
        .map(|i| {
            Command::new(env::current_exe().unwrap())
                .args(["--exact", "mesh_node_process", "--nocapture"])
                .env("CAPYIO_TEST_MESH_DIR", &root)
                .env("CAPYIO_TEST_MESH_NODE", i.to_string())
                .spawn()
                .unwrap()
        })
        .collect();
    let success: Vec<_> = children
        .into_iter()
        .map(|mut c| c.wait().unwrap().success())
        .collect();
    assert_eq!(success, [true; 4]);
    let mut pairs = BTreeMap::new();
    let mut pins = BTreeSet::new();
    for i in 0..4 {
        let local: Public =
            serde_json::from_slice(&fs::read(root.join(format!("public-{i}"))).unwrap()).unwrap();
        assert!(pins.insert(pin(&local.leaf)));
        println!(
            "loopback Node {}: leaf SHA-256 {}",
            local.node,
            pin(&local.leaf).hex()
        );
        let report: BTreeMap<String, (String, String)> =
            serde_json::from_slice(&fs::read(root.join(format!("result-{i}"))).unwrap()).unwrap();
        for (peer, result) in report {
            let mut pair = [local.node.to_string(), peer];
            pair.sort();
            pairs.entry(pair).or_insert_with(Vec::new).push(result);
        }
    }
    assert_eq!(pairs.len(), 6);
    let mut sessions = BTreeSet::new();
    for (pair, views) in &pairs {
        assert_eq!(views.len(), 2);
        assert_eq!(views[0], views[1]);
        assert!(sessions.insert(&views[0].0));
        println!(
            "{} <-> {}: Ready Session {}, exporter agreement verified",
            pair[0], pair[1], views[0].0
        );
    }
    fs::remove_dir_all(root).unwrap();
}

fn endpoint(identity: &NodeIdentityV2, claim: NodeId, peer: &Public) -> (MeshEndpoint, Arc<Trust>) {
    let mut directory = PairedPeerDirectory::new(claim).unwrap();
    directory.add(0, trust_record(peer)).unwrap();
    let trust = Arc::new(Trust {
        directory: Mutex::new(directory),
        issuers: BTreeMap::from([(pin(&peer.issuer), peer.issuer.clone())]),
    });
    (
        MeshEndpoint {
            local: claim,
            boot: NodeId::new().as_uuid(),
            certificate: identity.certified_key().unwrap(),
            trust: trust.clone(),
        },
        trust,
    )
}
fn public(id: &NodeIdentityV2, addr: SocketAddr) -> Public {
    Public {
        node: id.node_id(),
        address: addr,
        leaf: id.leaf_der().to_vec(),
        issuer: id.issuer_der().to_vec(),
    }
}
#[test]
fn reverse_only_dial_rechecks_trust_after_selection_and_rejects_false_node_claims() {
    let mut ids = [NodeId::new(), NodeId::new()];
    ids.sort_by_key(|id| *id.as_uuid().as_bytes());
    let lower = NodeIdentityV2::generate(ids[0]).unwrap();
    let higher = NodeIdentityV2::generate(ids[1]).unwrap();
    let socket = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    let (server_endpoint, server_trust) = endpoint(&lower, ids[0], &public(&higher, addr));
    let (client_endpoint, _) = endpoint(&higher, ids[1], &public(&lower, addr));
    let mut server = MultiPeerControlServer::new(socket, server_endpoint).unwrap();
    let (send, receive) = mpsc::channel();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            while !stop.load(Ordering::Acquire) {
                let send = send.clone();
                server
                    .poll(move |c| {
                        let _ = send.send(c);
                    })
                    .unwrap();
                thread::sleep(Duration::from_millis(2));
            }
        });
        // Keep one slow TCP client pending throughout several ordinary TLS admissions.
        let slow = std::net::TcpStream::connect(addr).unwrap();
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let false_id = NodeId::new();
            let (wrong_claim, _) = endpoint(&higher, false_id, &public(&lower, addr));
            assert!(MultiPeerControlClient::connect(&wrong_claim, ids[0], addr).is_err());
            let install = |p: PairedPeerV2| {
                let mut directory = PairedPeerDirectory::new(ids[0]).unwrap();
                directory.add(0, p).unwrap();
                *server_trust.directory.lock().unwrap() = directory;
            };
            let mut wrong_san = trust_record(&public(&higher, addr));
            wrong_san.node_id = false_id;
            install(wrong_san);
            assert!(MultiPeerControlClient::connect(&wrong_claim, ids[0], addr).is_err());
            install(trust_record(&public(&higher, addr)));
            let dial = MultiPeerControlClient::connect(&client_endpoint, ids[0], addr).unwrap();
            let accept = receive.recv_timeout(Duration::from_secs(3)).unwrap();
            let (a, b) = thread::scope(|s| {
                let a = s.spawn(|| MeshSessions::new(ids[0]).arbitrate(accept).unwrap());
                let b = MeshSessions::new(ids[1]).arbitrate(dial).unwrap();
                (a.join().unwrap(), b)
            });
            assert!(!a.dialed());
            assert!(b.dialed());
            server_trust
                .directory
                .lock()
                .unwrap()
                .revoke(1, ids[1], 2)
                .unwrap();
            let mut node = capyio_testkit::windows_node();
            node.id = ids[0];
            let mut runtime = NodeRuntime::new(node).unwrap();
            assert!(
                a.admit(&mut runtime, "revoked during selection".into())
                    .is_err()
            );
            assert!(runtime.snapshot().sessions.is_empty());
            slow.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            let mut buf = [0; 1];
            use std::io::Read;
            match (&slow).read(&mut buf) {
                Ok(0) => (),
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => (),
                other => panic!("idle TLS handshake missed deadline: {other:?}"),
            }
        }));
        stop.store(true, Ordering::Release);
        if let Err(error) = run {
            std::panic::resume_unwind(error);
        }
    });
}
