//! A separately leased motion Source feeds the current DS4 or DSU projection.
use super::*;
use capyio_control_link::media::{Delivery, TransportError};
use capyio_core::{FormatDescriptor, StreamId};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) struct Worker {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Worker {
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
pub(super) fn start(
    link: &mut CatalogControlLink,
    node: &Arc<Mutex<DesktopNodeState>>,
    receiver: &Arc<Mutex<ControllerReceiver>>,
    id: RouteId,
    ttl: u64,
) -> Result<Worker, String> {
    let owner = receiver.lock().map_err(|_| "controller lock poisoned")?;
    let gamepad = owner
        .workflow
        .route()
        .filter(|_| owner.workflow.peer() == Some(link.peer_node_id()))
        .ok_or("start the paired controller first")?;
    let motion = owner
        .android_listener
        .as_ref()
        .ok_or("controller unavailable")?
        .motion_input();
    drop(owner);
    let now = unix_now_ms()?;
    let route = {
        let mut host = node.lock().map_err(|_| "node lock poisoned")?;
        let r = host.runtime.route(id).map_err(|e| e.to_string())?.clone();
        host.runtime
            .set_local_port_lease_policy(r.sink, capyio_runtime::PortLeasePolicy::Exclusive)
            .map_err(|e| e.to_string())?;
        host.runtime
            .acquire_route_port_lease(id, r.sink, now + ttl, now)
            .map_err(|e| e.to_string())?;
        host.runtime
            .prepare_route(
                id,
                Some(FormatDescriptor::new("imu-si-f32-le")),
                QosMode::Measurement,
                now,
            )
            .map_err(|e| e.to_string())?;
        host.runtime
            .begin_route_start(id, now)
            .map_err(|e| e.to_string())?;
        host.runtime.route(id).map_err(|e| e.to_string())?.clone()
    };
    let media = link
        .open_stream(
            &route,
            StreamId::from_uuid(id.as_uuid()),
            Delivery::DeadlineDatagram,
            now,
        )
        .map_err(|e| e.to_string())?;
    link.send_route_command(id, RouteCommandAction::Start)
        .map_err(|e| e.to_string())?;
    let status = receive_route_status_for(link, node, id)?;
    if status.epoch != route.epoch
        || !matches!(status.state, RouteState::Starting | RouteState::Active)
    {
        return Err("motion Source unavailable".into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let stopping = stop.clone();
    let node = node.clone();
    let thread = thread::Builder::new().name("capyio-controller-motion".into()).spawn(move || {
        let Ok(mut channel) = media.activate(Duration::from_secs(5)) else { return; };
        let mut last_sequence = None;
        while !stopping.load(Ordering::Acquire) {
            let bytes = match channel.network_receive(Instant::now() + Duration::from_millis(40)) {
                Ok(bytes) => bytes,
                Err(TransportError::Io(e)) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => continue,
                Err(_) => break,
            };
            let Ok(mut host) = node.lock() else { break; };
            let Ok(now) = unix_now_ms() else { break; };
            let live = |r: &Route| matches!(r.state,RouteState::Starting | RouteState::Active)
                && matches!(r.authorization,AuthorizationState::Authorized{expires_at_ms:Some(t)} if t > now)
                && host.runtime.route_port_lease_claim(r.id,r.sink).is_some_and(|l|l.expires_at_ms > now);
            if !host.runtime.route(id).is_ok_and(|r| r.epoch == route.epoch && live(r))
                || !host.runtime.route(gamepad).is_ok_and(live) { break; }
            if let Some(sequence) = motion.accept(&bytes, last_sequence) {
                last_sequence = Some(sequence);
                if host.runtime.route(id).is_ok_and(|r| r.state == RouteState::Starting) {
                    let _ = host.runtime.activate_route(id);
                }
            }
        }
        motion.clear();
    }).map_err(|e|e.to_string())?;
    Ok(Worker {
        stop,
        thread: Some(thread),
    })
}
