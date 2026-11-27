//! Connection-scoped workstation delegation. Each endpoint has one serialized owner.
use crate::{
    BrokerPrincipal,
    local_pipe::{self, NamedPipe},
};
use capyio_core::{RouteId, SessionId, StreamId};
use capyio_windows_input::{
    VHF_BROKER_RECORD_SIZE, VhfBrokerClient, VhfBrokerSnapshot, VhfWin32Transport,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::File,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use uuid::Uuid;

mod monitors;
pub use monitors::{MonitorMode, MonitorTarget, STALE_MONITOR_LEASE};
const INPUT: &str = r"\\.\pipe\CapyIO.Input.Control.v2";
const MONITOR: &str = r"\\.\pipe\CapyIO.Monitor.Control.v2";
const TTL: Duration = Duration::from_secs(8);
// A fixed binary event lane multiplexed on the verified local lease connection.
const DATA: u32 = 0x32465054;
const RECORD_BYTES: usize = 4 + 16 + 8 + 8 + VHF_BROKER_RECORD_SIZE;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrokerBinding {
    pub session: SessionId,
    pub route: RouteId,
    pub stream: StreamId,
    pub epoch: u64,
    pub owner_fence: u64,
}
impl BrokerBinding {
    fn validate(self) -> Result<(), String> {
        if self.session.as_uuid().is_nil()
            || self.route.as_uuid().is_nil()
            || self.stream.as_uuid().is_nil()
            || self.epoch == 0
            || self.owner_fence == 0
        {
            return Err("invalid route binding".into());
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BrokerLeaseId(Uuid);
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {
    pub id: BrokerLeaseId,
    pub fence: u64,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum InputOp {
    OpenTouchpad {
        binding: BrokerBinding,
        limits: TouchpadLimits,
    },
    Renew {
        lease: Lease,
    },
    Close {
        lease: Lease,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum MonitorOp {
    /// Resolve a lost Create reply using the original exact Session/Route/epoch binding.
    RemoveBinding {
        binding: BrokerBinding,
    },
    Create {
        binding: BrokerBinding,
        mode: MonitorMode,
    },
    Reconfigure {
        lease: Lease,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_binding: Option<BrokerBinding>,
        mode: MonitorMode,
    },
    Renew {
        lease: Lease,
    },
    Remove {
        lease: Lease,
    },
}
#[derive(Clone, Copy)]
pub(crate) enum Endpoint {
    Input,
    Monitor,
}
impl Endpoint {
    fn name(self) -> &'static str {
        match self {
            Self::Input => INPUT,
            Self::Monitor => MONITOR,
        }
    }
}

fn exchange<Q: Serialize, R: DeserializeOwned>(pipe: &mut File, request: &Q) -> Result<R, String> {
    exchange_reply(pipe, request)?
}
fn exchange_reply<Q: Serialize, R: DeserializeOwned>(
    pipe: &mut File,
    request: &Q,
) -> Result<Result<R, String>, String> {
    let bytes = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    local_pipe::write_frame(pipe, &bytes, local_pipe::MAX_CONTROL_BYTES)?;
    let reply =
        local_pipe::read_frame(pipe, local_pipe::MAX_CONTROL_BYTES, Duration::from_secs(3))?;
    serde_json::from_slice::<Result<R, String>>(&reply).map_err(|_| "invalid broker reply".into())
}
#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TouchpadLimits {
    pub max_contacts: u8,
}
impl TouchpadLimits {
    fn validate(self) -> Result<(), String> {
        if (1..=5).contains(&self.max_contacts) {
            Ok(())
        } else {
            Err("invalid touchpad contact limit".into())
        }
    }
}
pub struct InputClient {
    file: File,
    lease: Lease,
    binding: BrokerBinding,
    timer: Option<local_pipe::HighResTimer>,
}
impl InputClient {
    pub fn open(binding: BrokerBinding, limits: TouchpadLimits) -> Result<Self, String> {
        binding.validate()?;
        limits.validate()?;
        let mut file = local_pipe::open_delegated(INPUT)?;
        let lease = exchange(&mut file, &InputOp::OpenTouchpad { binding, limits })?;
        Ok(Self {
            file,
            lease,
            binding,
            timer: local_pipe::HighResTimer::new(),
        })
    }
    pub fn renew(&mut self) -> Result<(), String> {
        let _: Lease = exchange(&mut self.file, &InputOp::Renew { lease: self.lease })?;
        Ok(())
    }
    pub fn submit(&mut self, data: &[u8; VHF_BROKER_RECORD_SIZE]) -> Result<(), String> {
        let mut record = [0u8; RECORD_BYTES];
        record[..4].copy_from_slice(&DATA.to_le_bytes());
        record[4..20].copy_from_slice(self.lease.id.0.as_bytes());
        record[20..28].copy_from_slice(&self.lease.fence.to_le_bytes());
        record[28..36].copy_from_slice(&self.binding.epoch.to_le_bytes());
        record[36..].copy_from_slice(data);
        let timer = self.timer.as_ref();
        local_pipe::write_realtime_all(&self.file, &record, Duration::from_secs(2), timer)?;
        let mut ack = [0];
        local_pipe::read_realtime_exact(&self.file, &mut ack, Duration::from_secs(2), timer)?;
        (ack == [1])
            .then_some(())
            .ok_or_else(|| "touchpad submission rejected".into())
    }
    pub fn close(&mut self) -> Result<(), String> {
        let _: Lease = exchange(&mut self.file, &InputOp::Close { lease: self.lease })?;
        Ok(())
    }
}
pub struct MonitorClient {
    file: File,
    connected: bool,
}
impl MonitorClient {
    pub fn connect() -> Result<Self, String> {
        Ok(Self {
            file: local_pipe::open_delegated(MONITOR)?,
            connected: true,
        })
    }
    pub fn apply(&mut self, op: MonitorOp) -> Result<MonitorTarget, String> {
        if !self.connected {
            return Err("monitor broker connection closed".into());
        }
        exchange_reply(&mut self.file, &op).inspect_err(|_| self.connected = false)?
    }
    pub fn connected(&self) -> bool {
        self.connected
    }

    /// Only the interactive client calls CCD. Refresh every target from the
    /// authenticated service so callers cannot smuggle a physical target ID.
    pub fn position(
        &mut self,
        positions: &[(Lease, capyio_core::workstation::Rect)],
    ) -> Result<(), String> {
        use capyio_windows_display::*;
        let ctx = DisplaySessionContext::query().map_err(|e| e.to_string())?;
        let interactive = InteractiveDisplaySessionId::new(ctx.process_session_id())
            .map_err(|e| e.to_string())?;
        let proof = ctx
            .verify_authorized(interactive)
            .map_err(|e| e.to_string())?;
        let mut targets = Vec::with_capacity(positions.len());
        let mut last_renewal = Instant::now();
        for &(lease, rect) in positions {
            if last_renewal.elapsed() >= TTL / 4 {
                for &(other, _) in positions {
                    self.apply(MonitorOp::Renew { lease: other })?;
                }
                last_renewal = Instant::now();
            }
            let target = self.apply(MonitorOp::Renew { lease })?;
            let mode = IddMonitorMode {
                width: target.mode.width,
                height: target.mode.height,
                refresh_millihz: target.mode.refresh_millihz,
            };
            let monitor = SudoVdaConnectedMonitor {
                identity: IddMonitorIdentity::new(target.identity).map_err(|e| e.to_string())?,
                mode,
                target_id: target.target_id,
                adapter_luid_low: target.adapter_low,
                adapter_luid_high: target.adapter_high,
            }
            .as_idd_monitor();
            configure_owned_windows_display_output(monitor, mode).map_err(|e| e.to_string())?;
            targets.push((monitor, rect));
        }
        position_owned_outputs(proof, &targets).map_err(|e| e.to_string())
    }
}

struct InputLease<T: capyio_windows_input::VhfBrokerRecordTransport> {
    lease: Lease,
    binding: BrokerBinding,
    expires: Instant,
    sequence: u32,
    released: bool,
    limits: TouchpadLimits,
    device: VhfBrokerClient<T>,
}
impl<T: capyio_windows_input::VhfBrokerRecordTransport> Drop for InputLease<T> {
    fn drop(&mut self) {
        if !self.released {
            let _ = self.release();
        }
        // Closing the exclusive file also triggers the driver's neutral cleanup.
    }
}
impl<T: capyio_windows_input::VhfBrokerRecordTransport> InputLease<T> {
    fn release(&mut self) -> Result<(), String> {
        let neutral = self.device.submit(&VhfBrokerSnapshot::default());
        let close = self.device.close();
        self.released = true;
        neutral
            .and(close)
            .map_err(|e| format!("CleanupPending: {e}"))
    }
    fn submit(&mut self, bytes: &[u8; RECORD_BYTES], now: Instant) -> Result<(), String> {
        if now >= self.expires
            || bytes[4..20] != *self.lease.id.0.as_bytes()
            || bytes[20..28] != self.lease.fence.to_le_bytes()
            || bytes[28..36] != self.binding.epoch.to_le_bytes()
        {
            return Err("expired or stale input producer".into());
        }
        let data = VhfBrokerSnapshot::decode_data(
            bytes[36..].try_into().expect("fixed event"),
            self.sequence,
        )
        .map_err(|e| e.to_string())?;
        if data.contacts().len() > usize::from(self.limits.max_contacts) {
            return Err("lease contact limit exceeded".into());
        }
        self.device.submit(&data).map_err(|e| e.to_string())?;
        self.sequence = self
            .sequence
            .checked_add(1)
            .ok_or("input sequence exhausted")?;
        self.expires = now + TTL;
        Ok(())
    }
}
#[derive(Default)]
struct Resources {
    input: Option<InputLease<VhfWin32Transport>>,
    monitors: monitors::MonitorLeases<monitors::Device>,
    fence: u64,
}
impl Resources {
    fn next(&mut self) -> Result<Lease, String> {
        self.fence = self.fence.checked_add(1).ok_or("broker fence exhausted")?;
        Ok(Lease {
            id: BrokerLeaseId(Uuid::new_v4()),
            fence: self.fence,
        })
    }
    fn input(&mut self, op: InputOp) -> Result<Lease, String> {
        let now = Instant::now();
        match op {
            InputOp::OpenTouchpad { binding, limits } => {
                binding.validate()?;
                limits.validate()?;
                if self.input.is_some() {
                    return Err("touchpad already leased".into());
                }
                let lease = self.next()?;
                let mut device = VhfBrokerClient::connect(
                    VhfWin32Transport::open().map_err(|e| e.to_string())?,
                    lease.fence,
                )
                .map_err(|e| e.to_string())?;
                device
                    .submit(&VhfBrokerSnapshot::default())
                    .map_err(|e| e.to_string())?;
                self.input = Some(InputLease {
                    lease,
                    binding,
                    device,
                    limits,
                    released: false,
                    sequence: 1,
                    expires: now + TTL,
                });
                Ok(lease)
            }
            InputOp::Renew { lease } | InputOp::Close { lease } => {
                let held = self
                    .input
                    .as_mut()
                    .filter(|v| v.lease == lease && now < v.expires)
                    .ok_or("stale input lease")?;
                held.expires = now + TTL;
                if matches!(op, InputOp::Close { .. }) {
                    let mut held = self.input.take().expect("verified input lease");
                    held.release()?;
                }
                Ok(lease)
            }
        }
    }
    fn disconnect(&mut self) {
        self.input.take();
        self.monitors.disconnect();
    }
    fn tick(&mut self, endpoint: Endpoint) {
        if self
            .input
            .as_ref()
            .is_some_and(|v| Instant::now() >= v.expires)
        {
            self.input.take();
        }
        if matches!(endpoint, Endpoint::Monitor) {
            self.monitors.tick(Instant::now());
        }
    }
}

pub(crate) struct Listener {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<(), String>>>,
}
impl Listener {
    pub(crate) fn start(endpoint: Endpoint, principal: BrokerPrincipal) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let done = stop.clone();
        let (ready, wait) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name(endpoint.name().into())
            .spawn(move || {
                let pipe =
                    NamedPipe::create_exclusive(endpoint.name(), &principal.delegation_acl());
                let _ = ready.send(pipe.as_ref().map(|_| ()).map_err(Clone::clone));
                let pipe = pipe?;
                let input_timer = matches!(endpoint, Endpoint::Input)
                    .then(local_pipe::HighResTimer::new)
                    .flatten();
                let mut resources = Resources::default();
                let mut connected = false;
                let mut logon = None;
                let mut activity = Instant::now();
                while !done.load(Ordering::Acquire) {
                    resources.tick(endpoint);
                    if !connected {
                        connected = pipe.try_connect()?;
                        activity = Instant::now();
                    }
                    if connected {
                        let result = (|| {
                            let event =
                                matches!(endpoint, Endpoint::Input).then_some((DATA, RECORD_BYTES));
                            let Some(prefix) = pipe.peek_frame(event)? else {
                                return if activity.elapsed() >= TTL {
                                    Err("idle broker connection".into())
                                } else {
                                    Ok(false)
                                };
                            };
                            let verify = |logon: &mut Option<(u32, i64)>| -> Result<(), String> {
                                let current = pipe.writer(&principal)?;
                                if logon.get_or_insert(current) != &current {
                                    return Err("broker logon changed".into());
                                }
                                Ok(())
                            };
                            match endpoint {
                                Endpoint::Input if prefix == DATA => {
                                    let mut record = [0u8; RECORD_BYTES];
                                    pipe.read_realtime_exact(&mut record, input_timer.as_ref())?;
                                    if logon.is_none() {
                                        verify(&mut logon)?;
                                    }
                                    resources
                                        .input
                                        .as_mut()
                                        .ok_or("input lease missing")?
                                        .submit(&record, Instant::now())?;
                                    pipe.write_realtime_all(&[1], input_timer.as_ref())?;
                                }
                                Endpoint::Input => {
                                    let cmd = pipe.read_json()?;
                                    verify(&mut logon)?;
                                    resources.tick(endpoint);
                                    pipe.write_response(&resources.input(cmd))?;
                                }
                                Endpoint::Monitor => {
                                    let cmd = pipe.read_json()?;
                                    verify(&mut logon)?;
                                    resources.tick(endpoint);
                                    let lease = if matches!(cmd, MonitorOp::Create { .. }) {
                                        Some(resources.next()?)
                                    } else {
                                        None
                                    };
                                    pipe.write_response(&resources.monitors.apply(
                                        cmd,
                                        lease,
                                        Instant::now(),
                                    ))?;
                                }
                            }
                            Ok::<_, String>(true)
                        })();
                        match result {
                            Ok(true) => {
                                activity = Instant::now();
                                continue;
                            }
                            Ok(false) => {}
                            Err(_) => {
                                resources.disconnect();
                                pipe.disconnect();
                                connected = false;
                                logon = None;
                            }
                        }
                    }
                    if connected && matches!(endpoint, Endpoint::Input) && resources.input.is_some()
                    {
                        if activity.elapsed() < Duration::from_millis(20) {
                            thread::yield_now();
                            if let Some(timer) = input_timer.as_ref() {
                                timer.sleep_micros(400);
                            } else {
                                thread::sleep(Duration::from_millis(1));
                            }
                        } else if let Some(timer) = input_timer.as_ref() {
                            timer.sleep_micros(1_000);
                        } else {
                            thread::sleep(Duration::from_millis(2));
                        }
                    } else {
                        thread::sleep(Duration::from_millis(2));
                    }
                }
                resources.disconnect();
                resources.monitors.shutdown()
            })
            .map_err(|e| e.to_string())?;
        let listener = Self {
            stop,
            thread: Some(thread),
        };
        wait.recv()
            .map_err(|_| "broker listener startup failed")??;
        Ok(listener)
    }
    pub(crate) fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }
    pub(crate) fn shutdown(&mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            t.join().map_err(|_| "broker listener panicked")??;
        }
        Ok(())
    }
}
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capyio_windows_input::{
        VhfBrokerContact, VhfBrokerRecordEncoder, VhfBrokerRecordTransport, VhfBrokerTransportError,
    };
    #[derive(Default, Clone)]
    struct Driver(Arc<std::sync::Mutex<Vec<[u8; 50]>>>);
    impl VhfBrokerRecordTransport for Driver {
        fn transact(&mut self, r: &[u8; 50]) -> Result<[u8; 50], VhfBrokerTransportError> {
            self.0.lock().unwrap().push(*r);
            let mut ack = [0; 50];
            ack[..6].copy_from_slice(&r[..6]);
            ack[6] = 3;
            ack[8] = 8;
            ack[12..16].copy_from_slice(&r[12..16]);
            ack[16..20].copy_from_slice(&r[12..16]);
            Ok(ack)
        }
    }
    #[test]
    fn five_contacts_release_to_neutral_before_file_close() {
        let log = Driver::default();
        let now = Instant::now();
        let id = Uuid::new_v4();
        let binding = BrokerBinding {
            session: Default::default(),
            route: Default::default(),
            stream: Default::default(),
            epoch: 3,
            owner_fence: 2,
        };
        let lease = Lease {
            id: BrokerLeaseId(id),
            fence: 7,
        };
        let mut input = InputLease {
            lease,
            binding,
            limits: TouchpadLimits { max_contacts: 5 },
            released: false,
            sequence: 1,
            expires: now + TTL,
            device: VhfBrokerClient::connect(log.clone(), 7).unwrap(),
        };
        let mut encoder = VhfBrokerRecordEncoder::new(3).unwrap();
        encoder.hello().unwrap();
        let contacts = (0..5)
            .map(|i| VhfBrokerContact {
                contact_id: i,
                x: 10,
                y: 20,
                confidence: true,
            })
            .collect::<Vec<_>>();
        let mut record = [0u8; RECORD_BYTES];
        record[4..20].copy_from_slice(id.as_bytes());
        record[20..28].copy_from_slice(&7u64.to_le_bytes());
        record[28..36].copy_from_slice(&3u64.to_le_bytes());
        record[36..].copy_from_slice(&encoder.data(4, 1, &contacts).unwrap());
        assert!(input.submit(&record, now + TTL).is_err());
        record[28] = 2;
        assert!(input.submit(&record, now).is_err());
        record[28] = 3;
        input.submit(&record, now).unwrap();
        assert!(input.submit(&record, now).is_err());
        drop(input);
        let log = log.0.lock().unwrap();
        assert_eq!(log[1][18], 5);
        assert_eq!(&log[2][18..20], &[0, 0]);
        assert_eq!(log[3][6], 4);
    }
    #[test]
    fn closed_schemas_reject_arbitrary_authority() {
        let id = Uuid::new_v4();
        let s = format!(r#"{{"op":"renew","lease":{{"id":"{id}","fence":1}},"pid":42}}"#);
        assert!(serde_json::from_str::<InputOp>(&s).is_err());
        assert!(serde_json::from_str::<MonitorOp>(&s).is_err());
    }
}
