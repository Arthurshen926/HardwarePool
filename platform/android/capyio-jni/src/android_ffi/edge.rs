use super::*;
use capyio_control_link::media::{Delivery, MediaChannel, TransportError};
use capyio_core::{
    AuthorizationState, NodeDescriptor, PortRef, Route, RouteId, RouteState, SessionState, StreamId,
};
use capyio_edge_kvm::{
    Event, Lane,
    catalog::{Kind, catalog},
    clipboard::{self, Clipboard},
    transfer,
};
use std::{
    io::{Read, Write},
    os::{
        android::net::SocketAddrExt,
        fd::AsRawFd,
        unix::net::{SocketAddr as LocalAddr, UnixStream},
    },
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

const WATCHDOG: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Default)]
pub(crate) struct EdgeState {
    disabled_clipboard_peers: std::collections::BTreeSet<capyio_core::NodeId>,
    helper: bool,
    clip: bool,
    last_probe: Option<Instant>,
    workers: BTreeMap<RouteId, Arc<Worker>>,
    pulses: BTreeMap<capyio_core::SessionId, u64>,
}
#[derive(Debug, Default)]
struct Worker {
    stop: AtomicBool,
    done: AtomicBool,
    neutral: AtomicBool,
    ready: AtomicBool,
}
impl EdgeState {
    pub(crate) fn catalog(
        &self,
        mut node: NodeDescriptor,
    ) -> Result<NodeDescriptor, capyio_runtime::RuntimeError> {
        let (adapter, caps) = catalog(false, self.helper, self.clip);
        if !caps.is_empty() {
            if !node.adapter_instances.contains_key(&adapter.id) {
                node.add_adapter(adapter.clone())?;
            }
            node.replace_adapter_catalog(adapter.id, caps)?;
        } else if node.adapter_instances.contains_key(&adapter.id) {
            node.replace_adapter_catalog(adapter.id, vec![])?;
            node.adapter_instances.remove(&adapter.id);
        }
        Ok(node)
    }
    pub(super) fn owns(&self, p: PortRef, node: &NodeDescriptor) -> bool {
        node.capabilities
            .get(&p.capability_id)
            .and_then(|c| c.ports.get(&p.port_id))
            .is_some_and(|port| {
                [false, true]
                    .into_iter()
                    .any(|source| Kind::of(p, source, &port.profile).is_some())
            })
    }
    pub(super) fn draining(&mut self, id: RouteId) -> bool {
        if let Some(worker) = self.workers.get(&id) {
            worker.stop.store(true, Ordering::Release);
            return !worker.neutral.load(Ordering::Acquire);
        }
        false
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeCatalogRuntime_nativeClipboardPolicy(
    mut raw: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    json: JString<'_>,
) -> jboolean {
    raw.with_env(|env| -> jni::errors::Result<_> {
        let applied = (|| {
            let list = string(env, json)?;
            if list.len() > 3000 {
                return Err("clipboard preferences exceed limit".into());
            }
            let disabled: std::collections::BTreeSet<capyio_core::NodeId> =
                serde_json::from_str(&list).map_err(|_| "invalid clipboard preference list")?;
            if disabled.len() > 64 {
                return Err("clipboard peer limit".into());
            }
            lock_catalog_runtime(handle as u64)?
                .edge
                .disabled_clipboard_peers = disabled;
            Ok::<_, String>(())
        })();
        Ok(applied.is_ok())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeCatalogRuntime_nativeSyncClipboard(
    mut raw: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    peer: JString<'_>,
) -> jboolean {
    raw.with_env(|env| -> jni::errors::Result<_> {
        let sync = (|| {
            let raw_peer = string(env, peer)?;
            let mut h = lock_catalog_runtime(handle as u64)?;
            let timestamp = now();
            if raw_peer.is_empty() {
                let sessions: Vec<_> = h
                    .edge
                    .workers
                    .iter()
                    .filter_map(|(id, w)| {
                        let r = h.runtime.route(*id).ok()?;
                        (Kind::of(r.source, true, &r.profile) == Some(Kind::Clipboard)
                            && !h.edge.disabled_clipboard_peers.contains(&r.sink.node_id)
                            && w.ready.load(Ordering::Acquire)
                            && !w.stop.load(Ordering::Acquire)
                            && valid(&h, r, r.source, timestamp))
                        .then_some(r.session_id)
                    })
                    .collect();
                for session in sessions {
                    *h.edge.pulses.entry(session).or_default() += 1;
                }
                return Ok::<_, String>(());
            }
            let peer = raw_peer.parse().map_err(|_| "invalid clipboard peer")?;
            if h.edge.disabled_clipboard_peers.contains(&peer) {
                return Err("clipboard disabled".into());
            }
            let session = h
                .edge
                .workers
                .iter()
                .find_map(|(id, w)| {
                    let r = h.runtime.route(*id).ok()?;
                    (r.sink.node_id == peer
                        && Kind::of(r.source, true, &r.profile) == Some(Kind::Clipboard)
                        && w.ready.load(Ordering::Acquire)
                        && !w.stop.load(Ordering::Acquire)
                        && valid(&h, r, r.source, timestamp))
                    .then_some(r.session_id)
                })
                .ok_or("clipboard source unavailable")?;
            *h.edge.pulses.entry(session).or_default() += 1;
            Ok::<_, String>(())
        })();
        Ok(sync.is_ok())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}
fn connect(name: &str, uid: u32) -> Result<UnixStream, String> {
    let addr = LocalAddr::from_abstract_name(name).map_err(|e| e.to_string())?;
    let s = UnixStream::connect_addr(&addr).map_err(|e| e.to_string())?;
    let mut c: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut c as *mut libc::ucred).cast(),
            &mut len,
        )
    } != 0
        || len as usize != size_of::<libc::ucred>()
        || c.uid != uid
    {
        return Err("local peer UID mismatch".into());
    }
    s.set_read_timeout(Some(Duration::from_millis(650)))
        .and_then(|()| s.set_write_timeout(Some(Duration::from_millis(650))))
        .map_err(|e| e.to_string())?;
    Ok(s)
}
fn helper(lane: u8) -> Result<UnixStream, String> {
    let uid = unsafe { libc::getuid() };
    let mut stream = connect(
        &format!("dev.capyio.android.accessibility.input.{uid}"),
        uid,
    )
    .or_else(|_| connect("dev.capyio.android.input.v1", 2000))?;
    let mut hello = [0; 37];
    hello[..4].copy_from_slice(b"CIA1");
    hello[4] = lane;
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut hello[5..]))
        .map_err(|e| e.to_string())?;
    let mut response = [0; 32];
    stream
        .write_all(&hello)
        .and_then(|()| stream.read_exact(&mut response))
        .map_err(|e| e.to_string())?;
    if response != hello[5..] {
        return Err("input helper handshake rejected".into());
    }
    Ok(stream)
}
fn clip_socket(op: u8) -> Result<UnixStream, String> {
    let uid = unsafe { libc::getuid() };
    let mut s = connect(&format!("dev.capyio.android.clipboard.{uid}"), uid)?;
    s.write_all(&[op]).map_err(|e| e.to_string())?;
    Ok(s)
}
fn ack(s: &mut UnixStream) -> Result<(), String> {
    let mut b = [0];
    s.read_exact(&mut b).map_err(|e| e.to_string())?;
    if b == [1] {
        Ok(())
    } else {
        Err("local operation rejected".into())
    }
}
fn read_clip() -> Result<Option<Clipboard>, String> {
    let mut s = clip_socket(1)?;
    let mut len = [0; 4];
    s.read_exact(&mut len).map_err(|e| e.to_string())?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 {
        return Ok(None);
    }
    if len > clipboard::LIMIT {
        return Err("clipboard exceeds limit".into());
    }
    let mut b = vec![0; len];
    s.read_exact(&mut b).map_err(|e| e.to_string())?;
    Ok(Some(Clipboard::decode(&b)?))
}
fn write_clip(item: Clipboard) -> Result<(), String> {
    let b = item.encode()?;
    let mut s = clip_socket(2)?;
    s.write_all(&(b.len() as u32).to_be_bytes())
        .and_then(|()| s.write_all(&b))
        .map_err(|e| e.to_string())?;
    ack(&mut s)
}
fn valid(rt: &AndroidCatalogRuntimeV1, r: &Route, local: PortRef, now: u64) -> bool {
    rt.runtime.route(r.id).is_ok_and(|current| current.epoch==r.epoch && current.session_id==r.session_id && matches!(current.state,RouteState::Starting|RouteState::Active) && matches!(current.authorization,AuthorizationState::Authorized{expires_at_ms:Some(t)} if t>now))
    && rt.runtime.session(r.session_id).is_ok_and(|s|s.state==SessionState::Ready && s.local_node_id==local.node_id)
    && rt.runtime.route_port_lease_claim(r.id,local).is_some_and(|c|c.expires_at_ms>now)
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(u64::MAX, |t| t.as_millis() as u64)
}
pub(super) fn tick(
    handle: u64,
    link: &mut CatalogControlLink,
    now: u64,
    trusted: bool,
) -> Result<(), String> {
    let probe = {
        let mut h = lock_catalog_runtime(handle)?;
        let interval = if h.touchpad_use.is_some() && h.edge.workers.is_empty() {
            Duration::from_secs(15)
        } else {
            Duration::from_secs(3)
        };
        if h.edge.last_probe.is_none_or(|t| t.elapsed() >= interval) {
            h.edge.last_probe = Some(Instant::now());
            true
        } else {
            false
        }
    };
    if probe {
        let input = helper(0).is_ok();
        let clip = clip_socket(0).and_then(|mut s| ack(&mut s)).is_ok();
        let mut h = lock_catalog_runtime(handle)?;
        if (input, clip) != (h.edge.helper, h.edge.clip) {
            h.edge.helper = input;
            h.edge.clip = clip;
            let node = h
                .edge
                .catalog(h.runtime.snapshot().local_node)
                .map_err(|e| e.to_string())?;
            h.runtime
                .replace_local_catalog(node)
                .map_err(|e| e.to_string())?;
            h.publication_revision = h.next_publication_revision().map_err(|e| e.to_string())?;
        }
    }
    let mut h = lock_catalog_runtime(handle)?;
    let ids = h
        .edge
        .workers
        .iter()
        .filter_map(|(id, w)| {
            w.done
                .load(Ordering::Acquire)
                .then_some((*id, w.neutral.load(Ordering::Acquire)))
        })
        .collect::<Vec<_>>();
    for (id, neutral) in ids {
        if h.runtime
            .route(id)
            .is_ok_and(|r| r.session_id == link.session_id())
        {
            link.fence_route_media(id);
            let _ = h.runtime.cancel_personal_route(id);
            if neutral {
                h.edge.workers.remove(&id);
            }
        }
    }
    if !trusted {
        for (id, w) in &h.edge.workers {
            if h.runtime
                .route(*id)
                .is_ok_and(|r| r.session_id == link.session_id())
            {
                w.stop.store(true, Ordering::Release);
            }
        }
        return Ok(());
    }
    let session = link.session_id();
    for (id, local, _) in h.runtime.personal_routes(session) {
        let r = h.runtime.route(id).map_err(|e| e.to_string())?.clone();
        let source = local == r.source;
        let Some(kind) = Kind::of(local, source, &r.profile) else {
            continue;
        };
        let available = if kind == Kind::Clipboard {
            h.edge.clip
        } else {
            h.edge.helper
        };
        if !available {
            if let Some(worker) = h.edge.workers.get(&id) {
                worker.stop.store(true, Ordering::Release);
            }
            continue;
        }
        if !valid(&h, &r, local, now) || (source && kind != Kind::Clipboard) {
            continue;
        }
        if let Some(w) = h.edge.workers.get(&id) {
            if w.ready.load(Ordering::Acquire) && r.state == RouteState::Starting {
                h.runtime.activate_route(id).map_err(|e| e.to_string())?;
            }
            continue;
        }
        if h.edge.workers.len() >= 8 {
            continue;
        }
        let prepared = if source {
            Some(
                link.open_stream(&r, StreamId::new(), Delivery::OrderedReliable, now)
                    .map_err(|e| e.to_string())?,
            )
        } else {
            link.accept_ordered_stream(&r, now)
                .map_err(|e| e.to_string())?
        };
        let Some(prepared) = prepared else { continue };
        let w = Arc::new(Worker::default());
        h.edge.workers.insert(id, w.clone());
        std::thread::spawn(move || {
            let result = prepared.activate(Duration::from_secs(8));
            w.neutral.store(true, Ordering::Release);
            if let Ok(mut channel) = result {
                let allowed = || {
                    !w.stop.load(Ordering::Acquire)
                        && lock_catalog_runtime(handle)
                            .is_ok_and(|h| valid(&h, &r, local, self::now()))
                };
                if allowed() {
                    let _ = if kind == Kind::Clipboard {
                        clip_worker(handle, &r, source, &w, &mut channel, allowed)
                    } else {
                        input_worker(handle, &r, kind, &w, &mut channel, allowed)
                    };
                }
            }
            w.ready.store(false, Ordering::Release);
            w.done.store(true, Ordering::Release);
        });
    }
    Ok(())
}
fn receive(c: &mut MediaChannel) -> Result<Option<Vec<u8>>, String> {
    match c.network_receive(Instant::now() + Duration::from_millis(30)) {
        Ok(b) => Ok(Some(b)),
        Err(TransportError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
fn input_worker(
    handle: u64,
    r: &Route,
    kind: Kind,
    w: &Worker,
    c: &mut MediaChannel,
    allowed: impl Fn() -> bool,
) -> Result<(), String> {
    let lane = if kind == Kind::Pointer {
        Lane::Pointer
    } else {
        Lane::Keyboard
    };
    let mut pointer = capyio_edge_kvm::PointerPosition::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    let first = loop {
        if !allowed() || Instant::now() > deadline {
            return Err("input source not ready".into());
        }
        if let Some(bytes) = receive(c)? {
            break bytes;
        }
    };
    if Event::decode(&first, lane) != Some(Event::Alive) {
        return Err("missing initial input heartbeat".into());
    }
    let mut s = helper(if lane == Lane::Pointer { 1 } else { 2 })?;
    // A successful native heartbeat proves the helper granted this exact lane.
    s.write_all(&Event::Alive.encode())
        .map_err(|e| e.to_string())?;
    ack(&mut s)?;
    c.network_send(&Event::Alive.encode(), Instant::now() + WATCHDOG)
        .map_err(|e| e.to_string())?;
    let mut seen = Instant::now();
    w.neutral.store(false, Ordering::Release);
    w.ready.store(true, Ordering::Release);
    let result = (|| {
        while allowed() && seen.elapsed() < WATCHDOG {
            if let Some(b) = receive(c)? {
                let event = Event::decode(&b, lane).ok_or("invalid input")?;
                if !allowed() {
                    break;
                }
                if let Some(projected) = pointer.project(event)? {
                    s.write_all(&projected.encode())
                        .map_err(|e| e.to_string())?;
                    ack(&mut s)?;
                }
                seen = Instant::now();
                if event == Event::Leave
                    && let Ok(mut h) = lock_catalog_runtime(handle)
                {
                    *h.edge.pulses.entry(r.session_id).or_default() += 1;
                }
            }
        }
        Ok::<_, String>(())
    })();
    s.write_all(&Event::Reset.encode())
        .map_err(|e| e.to_string())?;
    ack(&mut s)?;
    w.neutral.store(true, Ordering::Release);
    result
}
fn clip_worker(
    handle: u64,
    r: &Route,
    source: bool,
    w: &Worker,
    c: &mut MediaChannel,
    live: impl Fn() -> bool,
) -> Result<(), String> {
    let peer = if source {
        r.sink.node_id
    } else {
        r.source.node_id
    };
    let allowed = || {
        live()
            && lock_catalog_runtime(handle)
                .is_ok_and(|h| !h.edge.disabled_clipboard_peers.contains(&peer))
    };
    let pulse = || {
        lock_catalog_runtime(handle)
            .ok()
            .and_then(|h| h.edge.pulses.get(&r.session_id).copied())
            .unwrap_or(0)
    };
    let mut seen = pulse();
    w.ready.store(true, Ordering::Release);
    while live() {
        if source {
            let next = pulse();
            if next != seen {
                seen = next;
                if allowed()
                    && let Some(item) = read_clip()?
                {
                    transfer::send(c, &item, allowed)?;
                }
            }
            std::thread::sleep(Duration::from_millis(12));
        } else if let Some(header) = receive(c)? {
            if !allowed() {
                c.network_send(&[0], Instant::now() + Duration::from_secs(2))
                    .map_err(|e| e.to_string())?;
                continue;
            }
            let current = read_clip()?
                .and_then(|i| i.encode().ok())
                .map(|b| clipboard::digest(&b));
            transfer::receive(c, &header, current, allowed, write_clip)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::EdgeState;

    #[test]
    fn personal_clipboard_defaults_enabled_unless_opted_out() {
        let mut state = EdgeState::default();
        let peer = capyio_core::NodeId::new();
        assert!(!state.disabled_clipboard_peers.contains(&peer));
        state.disabled_clipboard_peers.insert(peer);
        assert!(state.disabled_clipboard_peers.contains(&peer));
    }
}
