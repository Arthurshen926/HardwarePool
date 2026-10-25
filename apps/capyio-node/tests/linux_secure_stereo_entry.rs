#![cfg(all(target_os = "linux", feature = "paired-store"))]
//! Actual Node FIFO + private synthetic Secret Service + pinned TLS handshake.
//! Ordinary tests stop before media. The explicit ignored private-graph test below
//! exercises the actual launcher and shared receive job, not Android AudioTrack.
#[allow(dead_code)]
#[path = "../../../platform/linux/capyio-audio/tests/support/bilateral_fixture.rs"]
mod credentials;
#[path = "support/paired_store.rs"]
mod paired_store;
use capyio_android_jni::{
    AndroidCatalogRuntimeV1,
    secure_stereo_receiver::SecureStereoSinkAdmission,
    stereo_supervisor::{StereoSinkSupervisor, StereoSupervisorEvent},
};
use capyio_control_credentials::ControlCredentialBundle;
use capyio_control_tls::{
    AuthenticatedControlClientChannel, ControlTlsBinding, ControlTlsEndpoint,
    ControlTlsNodeBinding, ControlTlsServerIdentity,
};
use capyio_core::*;
use capyio_pairing::{CredentialHandle, PairedPeerDirectory, PairedPeerRecord};
use capyio_protocol::SECURE_AUDIO_STEREO_FORMAT;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{self, Read, Write},
    os::fd::AsFd,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
const BOUND: Duration = Duration::from_secs(5);
fn nonblocking(fd: impl AsFd) {
    let flags = rustix::fs::fcntl_getfl(&fd).unwrap();
    rustix::fs::fcntl_setfl(fd, flags | rustix::fs::OFlags::NONBLOCK).unwrap();
}
fn drain(reader: &mut impl Read, bytes: &mut Vec<u8>) {
    let mut buffer = [0; 4096];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => bytes.extend_from_slice(&buffer[..n]),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => panic!("output: {e}"),
        }
        assert!(bytes.len() <= 1_048_576);
    }
}
struct Process {
    child: Child,
    pairing: paired_store::PersistedPairing,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}
impl Process {
    fn new(pairing: paired_store::PersistedPairing) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_capyio-node"))
            .args(pairing.args("linux-capture"))
            .env_remove("RUST_LOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        nonblocking(child.stdin.as_ref().unwrap());
        nonblocking(child.stdout.as_ref().unwrap());
        nonblocking(child.stderr.as_ref().unwrap());
        Self {
            child,
            pairing,
            stdout: vec![],
            stderr: vec![],
        }
    }
    fn command(&mut self, value: Value) {
        let body = serde_json::to_vec(&value).unwrap();
        let mut frame = Vec::from(u32::try_from(body.len()).unwrap().to_be_bytes());
        frame.extend(body);
        let until = Instant::now() + BOUND;
        let mut n = 0;
        while n < frame.len() {
            assert!(Instant::now() < until);
            match self.child.stdin.as_mut().unwrap().write(&frame[n..]) {
                Ok(0) => panic!("input closed"),
                Ok(count) => n += count,
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) =>
                {
                    thread::sleep(Duration::from_millis(2))
                }
                Err(e) => panic!("input: {e}"),
            }
        }
    }
    fn collect(&mut self) {
        drain(self.child.stdout.as_mut().unwrap(), &mut self.stdout);
        drain(self.child.stderr.as_mut().unwrap(), &mut self.stderr);
        self.pairing.assert_no_leak(&self.stdout);
        self.pairing.assert_no_leak(&self.stderr);
    }
    fn event(&mut self, expected: &str) -> Value {
        let value = self.next_event();
        assert_eq!(value["event"], expected, "{value}");
        value
    }
    fn next_event(&mut self) -> Value {
        let until = Instant::now() + BOUND;
        loop {
            self.collect();
            if self.stdout.len() >= 4 {
                let n = u32::from_be_bytes(self.stdout[..4].try_into().unwrap()) as usize;
                assert!((1..=4096).contains(&n));
                if self.stdout.len() >= n + 4 {
                    let value: Value = serde_json::from_slice(&self.stdout[4..n + 4]).unwrap();
                    self.stdout.drain(..n + 4);
                    assert_eq!(value["version"], 1);
                    return value;
                }
            }
            assert!(
                Instant::now() < until,
                "missing Node event; stderr={}",
                String::from_utf8_lossy(&self.stderr)
            );
            thread::sleep(Duration::from_millis(2));
        }
    }
    fn no_helper(&self) {
        let children = std::fs::read_to_string(format!(
            "/proc/{}/task/{}/children",
            self.child.id(),
            self.child.id()
        ))
        .unwrap();
        assert!(
            children.trim().is_empty(),
            "no capture child before media binding"
        );
    }
    fn finish(&mut self) -> bool {
        let until = Instant::now() + BOUND;
        loop {
            self.collect();
            if let Some(status) = self.child.try_wait().unwrap() {
                self.collect();
                let state = self.pairing.service.state.lock().unwrap();
                assert!(state.reads > 0);
                assert_eq!(state.forbidden, 0);
                return status.success();
            }
            assert!(Instant::now() < until, "bounded process exit");
            thread::sleep(Duration::from_millis(2));
        }
    }
}
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
fn pending(seconds: u64) -> (Process, StereoSinkSupervisor, Value, ControlTlsBinding) {
    let (p, s, v, b, _) = pending_target(seconds, "synthetic.never.opened");
    (p, s, v, b)
}
fn pending_target(
    seconds: u64,
    target: &str,
) -> (
    Process,
    StereoSinkSupervisor,
    Value,
    ControlTlsBinding,
    ControlTlsServerIdentity,
) {
    let mut catalog: Value = serde_json::from_str(include_str!(
        "../../../platform/android/fixtures/android-core-catalog-v1.json"
    ))
    .unwrap();
    let cap = catalog["capabilities"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|v| v["class"] == "speaker")
        .unwrap();
    cap["speaker_selection"] = json!({"profile":"secure_stereo_tls13_v1","revision":1});
    cap["ports"][0]["formats"] = json!([SECURE_AUDIO_STEREO_FORMAT]);
    let mut host = AndroidCatalogRuntimeV1::new(&catalog.to_string()).unwrap();
    let android = host.snapshot().local_node;
    let speaker = android
        .capabilities
        .values()
        .find(|c| c.class == CapabilityClass::Speaker)
        .unwrap();
    let sink = PortRef {
        node_id: android.id,
        capability_id: speaker.id,
        port_id: *speaker.ports.keys().next().unwrap(),
    };
    let local = NodeId::new();
    let (android_server, android_client, linux_server, _) = credentials::credentials();
    let bundle = ControlCredentialBundle::new(
        linux_server.certificate_chain_der.clone(),
        linux_server.private_key_der.clone(),
        linux_server.client_ca_der.clone(),
    )
    .unwrap();
    let mut directory = PairedPeerDirectory::new(local).unwrap();
    directory
        .add(
            PairedPeerRecord::new(
                android.id,
                "synthetic stereo",
                "localhost",
                CredentialHandle::new("synthetic.stereo.only").unwrap(),
                linux_server.expected_peer_certificate,
                1,
            )
            .unwrap(),
        )
        .unwrap();
    let pairing =
        paired_store::PersistedPairing::new(local, &directory.encode_json().unwrap(), &bundle);
    let mut process = Process::new(pairing);
    process.command(json!({"version":1,"node_id":local,"sink":sink,"listen":"127.0.0.1:0","media":"127.0.0.1:0","target":target,"duration_secs":seconds,"media_security":"pinned_tls13_stereo_v1"}));
    process.command(json!({"version":1,"credential_source":"paired-store"}));
    let listening = process.event("listening");
    let client = AuthenticatedControlClientChannel::connect_fresh_session(
        ControlTlsEndpoint {
            address: listening["address"].as_str().unwrap().parse().unwrap(),
            io_timeout: BOUND,
        },
        "localhost",
        android_client,
        ControlTlsNodeBinding::new(local, android.id).unwrap(),
    )
    .unwrap();
    let link = host
        .admit_dialed_catalog_exchange(client, "synthetic linux".into(), &BTreeSet::new())
        .unwrap();
    let binding = link.tls_binding();
    let mut supervisor = StereoSinkSupervisor::new(host, link, 1).unwrap();
    let approval = process.event("approval_required");
    let id: RouteId = serde_json::from_value(approval["route_id"].clone()).unwrap();
    let until = Instant::now() + BOUND;
    loop {
        if let Some(event) = supervisor.poll().unwrap() {
            assert_eq!(
                event,
                StereoSupervisorEvent::PendingApproval { route_id: id }
            );
            break;
        }
        assert!(Instant::now() < until);
    }
    process.no_helper();
    assert!(
        supervisor
            .host_handle()
            .lock()
            .unwrap()
            .snapshot()
            .port_leases
            .is_empty()
    );
    assert_eq!(approval["format"], SECURE_AUDIO_STEREO_FORMAT);
    (process, supervisor, approval, binding, android_server)
}
fn approval(value: &Value) -> Value {
    json!({"version":1,"command":"approve","request_id":value["request_id"],"route_id":value["route_id"]})
}
fn admission(binding: ControlTlsBinding, route: RouteId) -> SecureStereoSinkAdmission {
    SecureStereoSinkAdmission {
        expected: binding,
        route_id: route,
        stream_id: StreamId::new(),
        local_address: "127.0.0.1".parse().unwrap(),
        lifetime: Duration::from_secs(10),
    }
}
fn peer_approved(process: &mut Process, supervisor: &mut StereoSinkSupervisor, prompt: &Value) {
    process.command(approval(prompt));
    process.event("awaiting_peer_approval");
    let until = Instant::now() + BOUND;
    loop {
        if let Some(event) = supervisor.poll().unwrap() {
            assert_eq!(
                event,
                StereoSupervisorEvent::PeerApproved {
                    route_id: supervisor.route_id().unwrap()
                }
            );
            break;
        }
        assert!(Instant::now() < until);
    }
    process.no_helper();
    assert!(
        supervisor
            .host_handle()
            .lock()
            .unwrap()
            .snapshot()
            .port_leases
            .is_empty()
    );
}
#[test]
fn node_stereo_requires_fresh_bilateral_approval_then_crosses_claims_and_start() {
    let (mut process, mut supervisor, prompt, binding) = pending(10);
    let route = supervisor.route_id().unwrap();
    assert!(
        supervisor
            .approve(route, true, admission(binding, route))
            .is_err(),
        "early Android click not queued"
    );
    peer_approved(&mut process, &mut supervisor, &prompt);
    assert_eq!(
        supervisor.host_handle().lock().unwrap().snapshot().routes[0].state,
        RouteState::Draft
    );
    supervisor
        .approve(route, true, admission(binding, route))
        .unwrap();
    process.event("awaiting_peer_offer");
    let until = Instant::now() + BOUND;
    loop {
        if let Some(StereoSupervisorEvent::Starting { route_id }) = supervisor.poll().unwrap() {
            assert_eq!(route_id, route);
            break;
        }
        assert!(Instant::now() < until);
    }
    process.no_helper();
    let snapshot = supervisor.host_handle().lock().unwrap().snapshot();
    assert_eq!(snapshot.routes[0].state, RouteState::Starting);
    assert_eq!(snapshot.routes[0].epoch, 1);
    assert!(!snapshot.port_leases.is_empty());
    process.command(json!({"version":1,"command":"stop"}));
    process.event("stopped");
    assert!(process.finish());
    supervisor.stop().unwrap();
    assert!(
        supervisor
            .host_handle()
            .lock()
            .unwrap()
            .snapshot()
            .port_leases
            .is_empty()
    );
}
#[test]
fn node_stereo_wrong_request_or_route_never_grants() {
    for field in ["request_id", "route_id"] {
        let (mut process, mut supervisor, prompt, _) = pending(10);
        let mut command = approval(&prompt);
        command[field] = json!(MessageId::new());
        process.command(command);
        process.event("failed");
        assert!(!process.finish());
        assert!(
            supervisor
                .host_handle()
                .lock()
                .unwrap()
                .snapshot()
                .port_leases
                .is_empty()
        );
        assert!(supervisor.poll().is_err());
    }
}
#[test]
fn node_stereo_stop_without_approval_and_terminal_eof_never_capture() {
    for eof in [false, true] {
        let (mut process, mut supervisor, _, _) = pending(10);
        if eof {
            drop(process.child.stdin.take());
        } else {
            process.command(json!({"version":1,"command":"stop"}));
            process.event("stopped");
        }
        assert_eq!(process.finish(), !eof);
        assert!(
            supervisor
                .host_handle()
                .lock()
                .unwrap()
                .snapshot()
                .port_leases
                .is_empty()
        );
        assert!(supervisor.poll().is_err());
    }
}
#[test]
fn node_stereo_android_denial_and_original_short_expiry_retire_without_media() {
    for deny in [false, true] {
        let (mut process, mut supervisor, prompt, binding) = pending(if deny { 10 } else { 1 });
        peer_approved(&mut process, &mut supervisor, &prompt);
        if deny {
            let route = supervisor.route_id().unwrap();
            assert!(
                supervisor
                    .approve(route, false, admission(binding, route))
                    .is_err()
            );
        }
        process.event("failed");
        assert!(!process.finish());
        assert!(
            supervisor
                .host_handle()
                .lock()
                .unwrap()
                .snapshot()
                .port_leases
                .is_empty()
        );
    }
}

#[test]
fn node_stereo_rejects_unpaired_and_invalid_configuration_before_credentials_or_network() {
    let base = json!({"version":1,"node_id":NodeId::new(),"sink":PortRef{node_id:NodeId::new(),capability_id:CapabilityId::new(),port_id:PortId::new()},"listen":"127.0.0.1:0","media":"127.0.0.1:0","target":"synthetic.never.opened","duration_secs":10,"media_security":"pinned_tls13_stereo_v1"});
    let mut cases = vec![base.clone()]; // Valid stereo still rejects private credential mode.
    for (key, value) in [
        ("duration_secs", json!(0)),
        ("duration_secs", json!(61)),
        ("endpoint_mode", json!("virtual_speaker")),
        ("target", json!("auto")),
        ("media", json!("127.0.0.1:9001")),
    ] {
        let mut invalid = base.clone();
        invalid[key] = value;
        cases.push(invalid);
    }
    for config in cases {
        let mut child = Command::new(env!("CARGO_BIN_EXE_capyio-node"))
            .args(["linux-capture", "--trusted-lab"])
            .env_remove("RUST_LOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let body = serde_json::to_vec(&config).unwrap();
        let input = child.stdin.as_mut().unwrap();
        input
            .write_all(&u32::try_from(body.len()).unwrap().to_be_bytes())
            .unwrap();
        input.write_all(&body).unwrap();
        // Keep input open: rejection must precede any credential read or EOF.
        let until = Instant::now() + BOUND;
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(!status.success());
                break;
            }
            if Instant::now() >= until {
                let _ = child.kill();
                let _ = child.wait();
                panic!("configuration validation waited for credentials");
            }
            thread::sleep(Duration::from_millis(2));
        }
        let mut output = vec![];
        child
            .stdout
            .take()
            .unwrap()
            .read_to_end(&mut output)
            .unwrap();
        assert!(output.len() >= 4);
        let size = u32::from_be_bytes(output[..4].try_into().unwrap()) as usize;
        assert_eq!(size + 4, output.len());
        let value: Value = serde_json::from_slice(&output[4..]).unwrap();
        assert_eq!(value, json!({"version":1,"event":"failed"}));
    }
}

// This ignored fixture has an independent Python graph/process/waveform oracle.
// Its synthetic Sink uses the same copy/write/ACK contract as Android, but does
// not call AudioTrack, grant device access, or assert physical playback.
const ENTRY_PREFIX: &str = ".capyio-stereo-entry-";
fn entry_publish(root: &std::path::Path, scenario: &str, node: u32, stage: &str, extra: Value) {
    let mut value = json!({"version":1,"scenario":scenario,"stage":stage,
        "format":SECURE_AUDIO_STEREO_FORMAT,"surface":"explicit_node_bilateral_entry",
        "owner_pid":std::process::id(),"node_pid":node});
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    let path = root.join(format!("{ENTRY_PREFIX}{stage}.json"));
    let temporary = path.with_extension("tmp");
    std::fs::write(&temporary, serde_json::to_vec(&value).unwrap()).unwrap();
    std::fs::rename(temporary, path).unwrap();
}
fn entry_wait(root: &std::path::Path, name: &str) {
    let end = Instant::now() + BOUND;
    while !root.join(format!("{ENTRY_PREFIX}{name}")).is_file() {
        assert!(
            Instant::now() < end,
            "missing independent graph observation: {name}"
        );
        thread::sleep(Duration::from_millis(2));
    }
}
fn capture_child(node: u32) -> u32 {
    let children = std::fs::read_to_string(format!("/proc/{node}/task/{node}/children")).unwrap();
    let pids: Vec<u32> = children
        .split_whitespace()
        .map(|p| p.parse().unwrap())
        .collect();
    assert_eq!(pids.len(), 1, "exactly one owned capture helper");
    assert_eq!(
        std::fs::read_link(format!("/proc/{}/exe", pids[0])).unwrap(),
        std::fs::canonicalize("/usr/bin/pw-cat").unwrap()
    );
    pids[0]
}

#[test]
#[ignore = "requires explicit private stereo-entry harness and real private PipeWire graph"]
fn hosted_bilateral_stereo_entry_media() {
    use capyio_android_jni::stereo_job::{BOUND as MEDIA_BOUND, ENABLED, FAILED, STOPPED};
    use std::path::Path;
    assert_eq!(
        std::env::var("CAPYIO_STEREO_ENTRY_HOSTED").as_deref(),
        Ok("1")
    );
    assert_eq!(std::env::var("CAPYIO_PIPEWIRE_TEST").as_deref(), Ok("1"));
    assert_eq!(
        std::env::var("PIPEWIRE_REMOTE").as_deref(),
        Ok("capyio-test")
    );
    let root = std::path::PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
    assert_eq!(
        std::fs::read_to_string(root.join(".capyio-pipewire-capture")).unwrap(),
        "capyio-hosted-pipewire-capture-v1\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.join(".capyio-stereo-entry")).unwrap(),
        "capyio-hosted-stereo-entry-v1\n"
    );
    let scenario = std::env::var("CAPYIO_STEREO_ENTRY_SCENARIO").unwrap();
    assert!(["waveform", "partial_ack", "stop", "backpressure"].contains(&scenario.as_str()));
    let (mut process, mut supervisor, prompt, binding, identity) =
        pending_target(20, "capyio.test.stereo.source");
    let node = process.child.id();
    let route = supervisor.route_id().unwrap();
    let host = supervisor.host_handle();
    let pending_evidence = json!({"helper_absent":true,"lease_count":0,"pcm_bytes_accepted":0});
    entry_publish(
        &root,
        &scenario,
        node,
        "before_source",
        pending_evidence.clone(),
    );
    entry_wait(&root, "source_checked");
    process.no_helper();
    peer_approved(&mut process, &mut supervisor, &prompt);
    entry_publish(&root, &scenario, node, "before_sink", pending_evidence);
    entry_wait(&root, "sink_checked");
    process.no_helper();
    let mut sink_admission = admission(binding, route);
    sink_admission.lifetime = Duration::from_secs(20);
    supervisor.approve(route, true, sink_admission).unwrap();
    process.event("awaiting_peer_offer");
    let end = Instant::now() + BOUND;
    loop {
        if let Some(StereoSupervisorEvent::Starting { route_id }) = supervisor.poll().unwrap() {
            assert_eq!(route_id, route);
            break;
        }
        assert!(Instant::now() < end);
    }
    process.no_helper();
    let job = supervisor.start_media(identity, 7, 1).unwrap();
    process.event("bound");
    let end = Instant::now() + BOUND;
    while job.state() != MEDIA_BOUND {
        assert!(Instant::now() < end);
        assert_ne!(job.state(), FAILED);
        supervisor.poll().unwrap();
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(job.metrics().records_admitted, 0);
    assert_eq!(job.accepted_bytes(), 0);
    let helper = capture_child(node);
    entry_publish(
        &root,
        &scenario,
        node,
        "bound",
        json!({"helper_pid":helper,
        "route_state":"Starting","control_generation":1,"job_generation":1,
        "records_admitted":0,"pcm_bytes_accepted":0}),
    );
    entry_wait(&root, "sink_ready");
    job.enable().unwrap();
    entry_publish(
        &root,
        &scenario,
        node,
        "pcm_enabled",
        json!({"helper_pid":helper,
        "records_admitted":0,"pcm_bytes_accepted":0}),
    );

    let mut pcm = Vec::with_capacity(2 * 1024 * 1024);
    let mut buffer = [0; 1920];
    let mut pending_ack = None;
    let mut last_permit = None;
    let mut awaiting_confirmation = false;
    let mut read_permits = 0_u64;
    let mut pcm_bytes_copied = 0_u64;
    let mut acknowledgements = 0_u64;
    let mut busy_ack_retries = 0_u64;
    let mut partial_writes = 0_u64;
    let mut withheld_ack_failed = false;
    let target_records = if ["waveform", "partial_ack"].contains(&scenario.as_str()) {
        600
    } else {
        5
    };
    let end = Instant::now() + Duration::from_secs(12);
    loop {
        assert!(Instant::now() < end, "bounded real entry media proof");
        supervisor.poll().unwrap();
        assert_eq!(job.state(), ENABLED);
        assert_eq!(
            host.lock().unwrap().snapshot().routes[0].state,
            RouteState::Starting
        );
        if awaiting_confirmation && job.accepted_bytes() == pcm.len() as u64 {
            awaiting_confirmation = false;
        }
        if !awaiting_confirmation && pending_ack.is_none() {
            assert_eq!(job.accepted_bytes(), pcm.len() as u64);
            if job.metrics().records_accepted >= target_records
                && root.join(format!("{ENTRY_PREFIX}links_ready")).is_file()
                && scenario != "backpressure"
            {
                break;
            }
            let accepted = job.accepted_bytes();
            if let Some(permit) = job.try_read(1, &mut buffer).unwrap() {
                assert_eq!(permit.generation, 1);
                assert!(permit.token > 0 && permit.length > 0);
                assert_eq!(permit.offset + permit.length, 1920);
                assert_eq!(permit.offset % 4, 0);
                assert_eq!(job.accepted_bytes(), accepted, "copy is not acceptance");
                assert_eq!(pcm.len() as u64, accepted);
                last_permit = Some(permit);
                read_permits += 1;
                pcm_bytes_copied += permit.length as u64;
                if scenario == "backpressure" && job.metrics().records_accepted >= target_records {
                    // No platform write and no ACK. Original admission remains
                    // valid; only this outstanding record's budget may end it.
                    assert!(
                        Instant::now() + Duration::from_secs(1)
                            < job.snapshot().monotonic_deadline()
                    );
                    // 500 ms is an external observation bound, not a change
                    // to or measurement of the worker's 250 ms record budget.
                    let failed_by = Instant::now() + Duration::from_millis(500);
                    while job.state() != FAILED {
                        assert!(
                            Instant::now() < failed_by,
                            "unacknowledged PCM must fail boundedly"
                        );
                        thread::sleep(Duration::from_millis(2));
                    }
                    assert!(Instant::now() < failed_by, "observe failure within bound");
                    assert_eq!(job.accepted_bytes(), accepted);
                    assert!(
                        job.acknowledge(permit.generation, permit.token, permit.offset, 0)
                            .is_err()
                    );
                    withheld_ack_failed = true;
                    break;
                }
                let written = if scenario == "partial_ack" {
                    permit.length.min(960)
                } else {
                    permit.length
                };
                assert!(pcm.len() + written <= 2 * 1024 * 1024);
                pcm.extend_from_slice(&buffer[..written]);
                partial_writes += u64::from(written < permit.length);
                pending_ack = Some((permit, written));
            }
        }
        if let Some((permit, written)) = pending_ack {
            if job
                .acknowledge(permit.generation, permit.token, permit.offset, written)
                .unwrap()
            {
                pending_ack = None;
                acknowledgements += 1;
                awaiting_confirmation = true;
            } else {
                busy_ack_retries += 1;
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
    assert!(pending_ack.is_none() && !awaiting_confirmation);
    assert!(Instant::now() < job.snapshot().monotonic_deadline());
    assert_eq!(job.accepted_bytes(), pcm.len() as u64);
    let source_final = if withheld_ack_failed {
        // Retire the already failed media attempt through its actual owner.
        assert!(supervisor.poll().is_err());
        process.next_event()
    } else {
        process.command(json!({"version":1,"command":"stop"}));
        process.event("stopped")
    };
    let node_success = process.finish();
    if !withheld_ack_failed {
        assert!(node_success);
        assert_eq!(source_final["terminal_cause"], "local_stop");
    } else {
        assert_eq!(source_final["event"] == "stopped", node_success);
        assert!(["failed", "stopped"].contains(&source_final["event"].as_str().unwrap()));
    }
    supervisor.stop().unwrap();
    let worker_end = Instant::now() + BOUND;
    while !job.worker_exited() {
        assert!(Instant::now() < worker_end);
        thread::sleep(Duration::from_millis(2));
    }
    job.reap_finished();
    assert!(job.finished());
    assert!(matches!(job.state(), FAILED | STOPPED));
    assert!(host.lock().unwrap().snapshot().port_leases.is_empty());
    assert!(supervisor.cleanup_error().is_none());
    assert!(!Path::new(&format!("/proc/{helper}")).exists());
    assert!(!Path::new(&format!("/proc/{node}")).exists());
    let metrics = job.metrics();
    assert_eq!(metrics.pcm_bytes_accepted, pcm.len() as u64);
    assert!(job.try_read(1, &mut buffer).is_err());
    let last = last_permit.expect("at least one actual PCM permit");
    assert!(
        job.acknowledge(last.generation, last.token, last.offset, 0)
            .is_err()
    );
    assert_eq!(job.metrics(), metrics);
    std::fs::write(root.join("received-stereo-entry.pcm"), &pcm).unwrap();
    entry_publish(
        &root,
        &scenario,
        node,
        "stopped",
        json!({
            "helper_pid":helper,"route_state":"Starting","control_generation":1,"job_generation":1,
            "terminal_cause":if withheld_ack_failed { "withheld_ack_failure" } else { "local_stop" },
            "source_terminal_cause":source_final["terminal_cause"],"node_success":node_success,"job_state":job.state(),
            "withheld_ack_failed":withheld_ack_failed,"authority_unexpired":true,
            "records_admitted":metrics.records_admitted,"records_accepted":metrics.records_accepted,
            "pcm_bytes_accepted":metrics.pcm_bytes_accepted,"actual_sink_bytes":pcm.len(),
            "read_permits":read_permits,"pcm_bytes_copied":pcm_bytes_copied,"acknowledgements":acknowledgements,
            "busy_ack_retries":busy_ack_retries,"partial_writes":partial_writes,"copied_without_ack_checked":true,
            "source_packets_sent":source_final["packets_sent"],"source_packets_captured":source_final["packets_captured"],
            "source_bytes_read":source_final["bytes_read"],"source_transport_bytes_sent":source_final["transport_bytes_sent"],
            "leases_released":true,"node_reaped":true,"helper_reaped":true,"worker_reaped":true,"post_stop_unchanged":true
        }),
    );
    entry_wait(&root, "stop_checked");
}
