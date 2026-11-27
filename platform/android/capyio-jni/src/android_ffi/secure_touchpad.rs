//! Service-owned handoff: control prepares a listener; the foreground Java
//! touchpad worker takes it and owns all record I/O. UI supplies no endpoints.
use super::*;
use capyio_control_tls::touchpad::{
    TouchpadTlsBinding, TouchpadTlsChannel, TouchpadTlsListener, TouchpadTlsStopHandle,
};
use capyio_core::{RouteId, RouteState, SessionState};
use capyio_protocol::TouchpadDataOffer;
use capyio_remote_touchpad_adapter::{
    PrivateTouchpadRouteBinding, PrivateTouchpadTransportCodecV1,
};
use std::{
    collections::VecDeque,
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

const MAX_INFLIGHT_TOUCHPAD_ACKS: usize = 32;
const VALIDATION_REFRESH_INTERVAL: Duration = Duration::from_millis(200);

static NEXT_JOB: AtomicU64 = AtomicU64::new(1);
static JOBS: OnceLock<Mutex<BTreeMap<u64, Job>>> = OnceLock::new();
struct Job {
    runtime: u64,
    binding: TouchpadTlsBinding,
    listener: Option<TouchpadTlsListener>,
    stopped: Arc<AtomicBool>,
    stop: Option<TouchpadTlsStopHandle>,
}
struct Sender {
    channel: TouchpadTlsChannel,
    acks: MotionAcks,
    activated: bool,
    last_validated: Instant,
}

struct MotionAcks {
    codec: PrivateTouchpadTransportCodecV1,
    pending: VecDeque<u64>,
}

impl MotionAcks {
    fn accept(&mut self, ack: &[u8]) -> Result<(), String> {
        let expected = *self.pending.front().ok_or("unexpected touchpad ACK")?;
        self.codec
            .validate_ack(ack, expected)
            .map_err(|e| e.to_string())?;
        self.pending.pop_front();
        Ok(())
    }

    fn wait_for_slot(
        &mut self,
        receive: impl FnOnce() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        if self.pending.len() == MAX_INFLIGHT_TOUCHPAD_ACKS {
            self.accept(&receive()?)?;
        }
        Ok(())
    }

    fn drain(
        &mut self,
        mut receive: impl FnMut() -> Result<Vec<u8>, String>,
    ) -> Result<(), String> {
        while !self.pending.is_empty() {
            self.accept(&receive()?)?;
        }
        Ok(())
    }
}

thread_local! {
    static CHANNELS: RefCell<BTreeMap<u64, Sender>> = const { RefCell::new(BTreeMap::new()) };
}
fn jobs() -> &'static Mutex<BTreeMap<u64, Job>> {
    JOBS.get_or_init(|| Mutex::new(BTreeMap::new()))
}
fn now() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|t| t.as_millis() as u64)
        .map_err(|e| e.to_string())
}

pub(super) fn prepare(
    runtime: u64,
    binding: TouchpadTlsBinding,
    listener: TouchpadTlsListener,
) -> Result<TouchpadDataOffer, String> {
    validate(runtime, binding)?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let mut jobs = jobs()
        .lock()
        .map_err(|_| "touchpad job registry poisoned")?;
    if jobs.len() >= MAX_CATALOG_RUNTIMES || jobs.values().any(|job| job.runtime == runtime) {
        return Err("a touchpad data connection is already owned by this Node".to_owned());
    }
    let id = NEXT_JOB
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            n.checked_add(1).filter(|n| *n <= i64::MAX as u64)
        })
        .map_err(|_| "touchpad job identities exhausted")?;
    jobs.insert(
        id,
        Job {
            runtime,
            binding,
            listener: Some(listener),
            stopped: Arc::new(AtomicBool::new(false)),
            stop: None,
        },
    );
    Ok(TouchpadDataOffer {
        port,
        stream_id: binding.stream_id,
    })
}

fn validate(runtime: u64, binding: TouchpadTlsBinding) -> Result<capyio_core::Route, String> {
    let mut runtimes = catalog_runtimes()
        .lock()
        .map_err(|_| "Runtime registry poisoned")?;
    let host = runtimes
        .get_mut(&runtime)
        .ok_or("touchpad Runtime is absent")?;
    let now = now()?;
    host.runtime.expire_port_leases(now);
    let route = host
        .runtime
        .route(binding.route_id)
        .map_err(|e| e.to_string())?;
    let current = TouchpadTlsBinding::from_route(binding.session, route, binding.stream_id, now)
        .map_err(|e| e.to_string())?;
    if host
        .runtime
        .session(binding.session.session_id)
        .map_err(|e| e.to_string())?
        .state
        != SessionState::Ready
        || host
            .runtime
            .route_port_lease_claim(route.id, route.source)
            .is_none_or(|lease| lease.expires_at_ms <= now)
        || current.expires_at_ms < binding.expires_at_ms
        || current
            != (TouchpadTlsBinding {
                expires_at_ms: current.expires_at_ms,
                ..binding
            })
    {
        return Err("touchpad Route/Session/lease is no longer authorized".to_owned());
    }
    Ok(route.clone())
}

pub(super) fn stop_runtime(runtime: u64, route: Option<RouteId>) {
    if let Ok(mut jobs) = jobs().lock() {
        jobs.retain(|_, job| {
            if job.runtime != runtime || route.is_some_and(|id| id != job.binding.route_id) {
                return true;
            }
            job.stopped.store(true, Ordering::Release);
            if let Some(stop) = &job.stop {
                stop.stop();
            }
            // A taken job keeps its cancellation reason until its Java worker
            // closes it. Untaken listeners have no worker and can be removed now.
            job.listener.is_none()
        });
    }
}

pub(super) fn drained(runtime: u64, id: RouteId) -> bool {
    jobs().lock().is_ok_and(|jobs| {
        !jobs
            .values()
            .any(|j| j.runtime == runtime && j.binding.route_id == id)
    })
}

fn stop_job(id: u64) {
    let job = jobs().lock().ok().and_then(|mut jobs| jobs.remove(&id));
    if let Some(job) = job {
        job.stopped.store(true, Ordering::Release);
        if let Some(stop) = job.stop {
            stop.stop();
        }
        if let Ok(mut runtimes) = catalog_runtimes().lock()
            && let Some(host) = runtimes.get_mut(&job.runtime)
        {
            let _ = host.runtime.set_route_active(
                job.binding.route_id,
                false,
                now().unwrap_or(u64::MAX),
            );
        }
    }
}

fn was_stopped(id: u64) -> bool {
    jobs()
        .lock()
        .ok()
        .and_then(|jobs| jobs.get(&id).map(|job| job.stopped.load(Ordering::Acquire)))
        .unwrap_or(false)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeTouchpadData_nativeWasStopped(
    mut env: EnvUnowned<'_>,
    _class: JClass<'_>,
    id: jlong,
) -> jboolean {
    env.with_env(|_| -> jni::errors::Result<_> {
        Ok(catch_unwind(AssertUnwindSafe(|| was_stopped(id as u64))).unwrap_or(false))
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

fn open(id: u64) -> Result<jlong, String> {
    let (runtime, binding, listener, stopped) = {
        let mut jobs = jobs()
            .lock()
            .map_err(|_| "touchpad job registry poisoned")?;
        let job = jobs.get_mut(&id).ok_or("touchpad request was cancelled")?;
        (
            job.runtime,
            job.binding,
            job.listener
                .take()
                .ok_or("touchpad connection already taken")?,
            job.stopped.clone(),
        )
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let channel = loop {
        if stopped.load(Ordering::Acquire) || Instant::now() >= deadline {
            return Err("touchpad connection cancelled or timed out".to_owned());
        }
        validate(runtime, binding)?;
        match listener.try_accept() {
            Ok(Some(channel)) => break channel,
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => return Err(error.to_string()),
        }
    };
    validate(runtime, binding)?;
    let stop = channel.stop_handle().map_err(|e| e.to_string())?;
    {
        let mut jobs = jobs()
            .lock()
            .map_err(|_| "touchpad job registry poisoned")?;
        jobs.get_mut(&id)
            .ok_or("touchpad request was cancelled")?
            .stop = Some(stop);
    }
    let packet_config = AndroidTouchpadBridgeConfigV1 {
        stream_id: binding.stream_id.to_string(),
        stream_epoch: binding.epoch,
        clock_domain_id: "android.elapsed-realtime-nanos".to_owned(),
        // Shared UI/TouchpadContactSnapshot coordinates are normalized to 10,000,
        // not the 16-bit HID range. The packet encoder performs HID scaling.
        width_px: 10_000,
        height_px: 10_000,
        width_himetric: 12_000,
        height_himetric: 7_000,
        max_contacts: 5,
        reports_pressure: true,
        first_sequence: 0,
    };
    let route_config = AndroidTouchpadRouteConfigV1 {
        route_id: binding.route_id.to_string(),
        session_id: binding.session.session_id.to_string(),
        source_node_id: binding.source.node_id.to_string(),
        source_capability_id: binding.source.capability_id.to_string(),
        source_port_id: binding.source.port_id.to_string(),
        sink_node_id: binding.sink.node_id.to_string(),
        sink_capability_id: binding.sink.capability_id.to_string(),
        sink_port_id: binding.sink.port_id.to_string(),
        authorization_expires_at_ms: Some(binding.expires_at_ms),
    };
    let session = AndroidTouchpadRecordSessionV1::new(packet_config, route_config)
        .map_err(|e| e.to_string())?;
    let handle = NEXT_RECORD_HANDLE.with(|next| {
        let handle = next.get();
        let successor = handle
            .checked_add(1)
            .filter(|n| *n <= i64::MAX as u64)
            .ok_or("record handles exhausted")?;
        next.set(successor);
        Ok::<_, String>(handle)
    })?;
    RECORD_SESSIONS.with_borrow_mut(|sessions| {
        sessions.insert(handle, session);
    });
    CHANNELS.with_borrow_mut(|channels| {
        channels.insert(
            id,
            Sender {
                channel,
                acks: MotionAcks {
                    codec: PrivateTouchpadTransportCodecV1::new(PrivateTouchpadRouteBinding {
                        route_id: binding.route_id,
                        session_id: binding.session.session_id,
                        source: binding.source,
                        sink: binding.sink,
                        route_epoch: binding.epoch,
                        authorization_expires_at_ms: Some(binding.expires_at_ms),
                    }),
                    pending: VecDeque::with_capacity(MAX_INFLIGHT_TOUCHPAD_ACKS),
                },
                activated: false,
                last_validated: Instant::now() - VALIDATION_REFRESH_INTERVAL,
            },
        );
    });
    Ok(handle as jlong)
}

fn send(id: u64, bytes: &[u8], terminal_motion: bool) -> Result<(), String> {
    let (runtime, binding) = {
        let jobs = jobs()
            .lock()
            .map_err(|_| "touchpad job registry poisoned")?;
        let job = jobs.get(&id).ok_or("touchpad connection cancelled")?;
        if job.stopped.load(Ordering::Acquire) {
            return Err("touchpad connection cancelled".into());
        }
        (job.runtime, job.binding)
    };
    let motion = bytes.get(5) == Some(&2);
    let needs_validate = CHANNELS.with_borrow(|channels| {
        let sender = channels.get(&id).ok_or("touchpad worker has no channel")?;
        Ok::<_, String>(
            !sender.activated
                || !motion
                || terminal_motion
                || sender.last_validated.elapsed() >= VALIDATION_REFRESH_INTERVAL,
        )
    })?;
    let route = if needs_validate {
        Some(validate(runtime, binding)?)
    } else {
        None
    };
    CHANNELS.with_borrow_mut(|channels| {
        let Sender {
            channel,
            acks,
            activated,
            last_validated,
        } = channels
            .get_mut(&id)
            .ok_or("touchpad worker has no channel")?;
        if let Some(route) = &route {
            channel
                .refresh_from_route(route, now()?)
                .map_err(|e| e.to_string())?;
            *last_validated = Instant::now();
            if route.state == RouteState::Active {
                *activated = true;
            }
        }
        if motion {
            let sequence = u64::from_le_bytes(
                bytes
                    .get(16..24)
                    .ok_or("invalid record")?
                    .try_into()
                    .map_err(|_| "invalid sequence")?,
            );
            while let Some(ack) = channel.try_receive_record().map_err(|e| e.to_string())? {
                acks.accept(&ack)?;
            }
            if terminal_motion {
                channel.flush_records().map_err(|e| e.to_string())?;
                acks.drain(|| channel.receive_record().map_err(|e| e.to_string()))?;
            }
            acks.wait_for_slot(|| channel.receive_record().map_err(|e| e.to_string()))?;
            channel
                .send_record_pipelined(bytes)
                .map_err(|e| e.to_string())?;
            acks.pending.push_back(sequence);
            if route
                .as_ref()
                .is_some_and(|r| r.state == RouteState::Starting)
                || terminal_motion
            {
                acks.drain(|| channel.receive_record().map_err(|e| e.to_string()))?;
            }
        } else {
            if !acks.pending.is_empty() {
                channel.flush_records().map_err(|e| e.to_string())?;
                acks.drain(|| channel.receive_record().map_err(|e| e.to_string()))?;
            }
            // send_record already flushes ordered data.
            channel.send_record(bytes).map_err(|e| e.to_string())?;
        }
        Ok::<_, String>(())
    })?;
    if needs_validate {
        validate(runtime, binding)?;
        if motion {
            let mut runtimes = catalog_runtimes()
                .lock()
                .map_err(|_| "Runtime registry poisoned")?;
            let host = runtimes.get_mut(&runtime).ok_or("Runtime removed")?;
            let route_state = host
                .runtime
                .route(binding.route_id)
                .map_err(|e| e.to_string())?
                .state;
            if route_state == RouteState::Starting {
                host.runtime
                    .activate_route(binding.route_id)
                    .map_err(|e| e.to_string())?;
            }
            if matches!(route_state, RouteState::Starting | RouteState::Active) {
                CHANNELS.with_borrow_mut(|channels| {
                    if let Some(sender) = channels.get_mut(&id) {
                        sender.activated = true;
                        sender.last_validated = Instant::now();
                    }
                });
            }
        }
    }
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeTouchpadData_nativePending(
    mut env: EnvUnowned<'_>,
    _class: JClass<'_>,
    runtime: jlong,
) -> jlong {
    env.with_env(|_| -> jni::errors::Result<_> {
        Ok(catch_unwind(AssertUnwindSafe(|| {
            jobs()
                .lock()
                .ok()
                .and_then(|jobs| {
                    jobs.iter()
                        .find(|(_, job)| job.runtime == runtime as u64 && job.listener.is_some())
                        .map(|(id, _)| *id as jlong)
                })
                .unwrap_or(0)
        }))
        .unwrap_or(0))
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeTouchpadData_nativeOpen(
    mut unowned: EnvUnowned<'_>,
    _class: JClass<'_>,
    id: jlong,
) -> jlong {
    unowned
        .with_env(|env| -> jni::errors::Result<_> {
            let result = catch_unwind(AssertUnwindSafe(|| open(catalog_handle(id)?)));
            Ok(match result {
                Ok(Ok(handle)) => handle,
                _ => {
                    stop_job(id as u64);
                    throw(
                        env,
                        "java/lang/IllegalStateException",
                        "secure touchpad opening failed",
                    );
                    0
                }
            })
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeTouchpadData_nativeSend(
    mut unowned: EnvUnowned<'_>,
    _class: JClass<'_>,
    id: jlong,
    record: JByteArray<'_>,
    terminal_motion: jboolean,
) -> jboolean {
    unowned
        .with_env(|env| -> jni::errors::Result<_> {
            let result = catch_unwind(AssertUnwindSafe(|| -> Result<(), String> {
                if record.is_null() || record.len(env).map_err(|e| e.to_string())? > 176 {
                    return Err("invalid touchpad record bound".to_owned());
                }
                let bytes = env.convert_byte_array(&record).map_err(|e| e.to_string())?;
                send(catalog_handle(id)?, &bytes, terminal_motion)
            }));
            if matches!(result, Ok(Ok(()))) {
                Ok(true)
            } else {
                if !was_stopped(id as u64) {
                    stop_job(id as u64);
                }
                Ok(false)
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeTouchpadData_nativeStop(
    mut env: EnvUnowned<'_>,
    _class: JClass<'_>,
    id: jlong,
) {
    env.with_env(|_| -> jni::errors::Result<_> {
        let _ = catch_unwind(AssertUnwindSafe(|| stop_job(id as u64)));
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeTouchpadData_nativeClose(
    mut env: EnvUnowned<'_>,
    _class: JClass<'_>,
    id: jlong,
) {
    env.with_env(|_| -> jni::errors::Result<_> {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            CHANNELS.with_borrow_mut(|channels| {
                channels.remove(&(id as u64));
            });
            stop_job(id as u64);
        }));
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use capyio_core::{CapabilityId, NodeId, PortId, PortRef, SessionId};

    fn codec() -> PrivateTouchpadTransportCodecV1 {
        let port = || PortRef {
            node_id: NodeId::new(),
            capability_id: CapabilityId::new(),
            port_id: PortId::new(),
        };
        PrivateTouchpadTransportCodecV1::new(PrivateTouchpadRouteBinding {
            route_id: RouteId::new(),
            session_id: SessionId::new(),
            source: port(),
            sink: port(),
            route_epoch: 1,
            authorization_expires_at_ms: Some(60_000),
        })
    }

    #[test]
    fn full_window_waits_at_capacity_and_drains_for_close() {
        let codec = codec();
        let ack = |sequence| codec.encode_ack(sequence).as_bytes().to_vec();
        let mut window = MotionAcks {
            codec: codec.clone(),
            pending: VecDeque::new(),
        };
        for sequence in 0..MAX_INFLIGHT_TOUCHPAD_ACKS as u64 {
            window
                .wait_for_slot(|| panic!("space remains in the ACK window"))
                .unwrap();
            window.pending.push_back(sequence);
        }
        window.wait_for_slot(|| Ok(ack(0))).unwrap();
        window.pending.push_back(MAX_INFLIGHT_TOUCHPAD_ACKS as u64);
        assert_eq!(window.pending.len(), MAX_INFLIGHT_TOUCHPAD_ACKS);
        let mut remaining = (1..=MAX_INFLIGHT_TOUCHPAD_ACKS as u64).map(&ack);
        window.drain(|| Ok(remaining.next().unwrap())).unwrap();
        assert!(window.pending.is_empty());
        assert!(remaining.next().is_none());
        assert_eq!(
            window.accept(&ack(MAX_INFLIGHT_TOUCHPAD_ACKS as u64)),
            Err("unexpected touchpad ACK".into())
        );
    }

    #[test]
    fn mismatched_sequence_fails_without_advancing_the_window() {
        let codec = codec();
        let wrong = codec.encode_ack(8);
        let mut window = MotionAcks {
            codec,
            pending: VecDeque::from([7]),
        };
        assert!(
            window
                .accept(wrong.as_bytes())
                .unwrap_err()
                .contains("sequence")
        );
        assert_eq!(window.pending.front(), Some(&7));
    }
}
