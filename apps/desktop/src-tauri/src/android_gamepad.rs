#[cfg(test)]
use std::net::UdpSocket;
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use capyio_core::StreamId;
use capyio_data_plane::{
    DataEnvelope, ImuAccuracy, ImuCalibration, ImuComponentTimestampsV1, ImuCoordinateFrame,
    ImuSampleV1, ImuSensorMetadataV1, ImuUnitsV1,
};
use capyio_dsu_adapter::{DsuGamepadWorkerSender, DsuImuWorkerSender, DsuSubmitOutcome};
use capyio_input::{
    DpadState, GamepadButton, GamepadButtons, GamepadControls, GamepadState, InputFrameHeader,
    SignedAxis, StickState, TriggerValue,
};
use serde::Deserialize;

const MAX_PACKET_BYTES: usize = 2_048;
const MAX_SESSION_BYTES: usize = 64;
const PEER_TIMEOUT: Duration = Duration::from_millis(350);
const RECEIVE_POLL: Duration = Duration::from_millis(40);

#[derive(Clone, Debug)]
pub(crate) struct AndroidAcceptedState {
    pub(crate) controls: GamepadState,
    pub(crate) motion: DataEnvelope<ImuSampleV1>,
    pub(crate) remote_sequence: u64,
    pub(crate) motion_available: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct AndroidReceiverSnapshot {
    pub(crate) accepted_packets: u64,
    pub(crate) rejected_packets: u64,
    pub(crate) replayed_packets: u64,
    pub(crate) peer_timeouts: u64,
    pub(crate) projection_queue_full: u64,
    pub(crate) peer_connected: bool,
    pub(crate) packet_age_millis: Option<u64>,
    pub(crate) latest: Option<AndroidAcceptedState>,
    pub(crate) last_event: &'static str,
}

#[cfg(windows)]
struct NativePad {
    target: capyio_windows_input::vigem::Target<capyio_windows_input::vigem::WindowsBus>,
    motors: Arc<std::sync::atomic::AtomicU32>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
#[cfg(windows)]
impl Drop for NativePad {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.target.stop();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[derive(Clone)]
enum ProjectionSenders {
    #[cfg(windows)]
    Native(Arc<Mutex<Option<NativePad>>>),
    Dsu {
        motion: DsuImuWorkerSender,
        controls: Option<DsuGamepadWorkerSender>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AndroidControllerPacket {
    version: u8,
    #[serde(default)]
    motion_available: Option<bool>,
    #[serde(default)]
    gamepad_motion_enabled: Option<bool>,
    token: String,
    session: String,
    sequence: u64,
    timestamp_nanos: u64,
    buttons: u32,
    dpad_x: i8,
    dpad_y: i8,
    left_x: i32,
    left_y: i32,
    right_x: i32,
    right_y: i32,
    left_trigger: u32,
    right_trigger: u32,
    acceleration: [f64; 3],
    angular_velocity: [f64; 3],
    acceleration_timestamp_nanos: u64,
    angular_velocity_timestamp_nanos: u64,
}

struct ValidatedPacket {
    motion_available: bool,
    session: String,
    remote_sequence: u64,
    timestamp_nanos: u64,
    controls: GamepadControls,
    acceleration: [f64; 3],
    angular_velocity: [f64; 3],
    acceleration_timestamp_nanos: u64,
    angular_velocity_timestamp_nanos: u64,
}

#[derive(Clone, Copy)]
struct MotionFrame {
    timestamp_nanos: u64,
    acceleration: [f64; 3],
    angular_velocity: [f64; 3],
    acceleration_timestamp_nanos: u64,
    angular_velocity_timestamp_nanos: u64,
}

#[derive(Clone, Default)]
pub(super) struct MotionInput(Arc<Mutex<Option<(Instant, MotionFrame)>>>);
impl MotionInput {
    pub(super) fn accept(&self, bytes: &[u8], last: Option<u64>) -> Option<u64> {
        if bytes.len() != 48 {
            return None;
        }
        let u64_at = |i| u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
        let sequence = u64_at(0);
        let acceleration_timestamp_nanos = u64_at(8);
        let angular_velocity_timestamp_nanos = u64_at(16);
        if last.is_some_and(|n| sequence <= n)
            || acceleration_timestamp_nanos == 0
            || angular_velocity_timestamp_nanos == 0
        {
            return None;
        }
        let f = |i| f64::from(f32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()));
        let acceleration = [f(24), f(28), f(32)];
        let angular_velocity = [f(36), f(40), f(44)];
        if !acceleration
            .iter()
            .chain(&angular_velocity)
            .all(|x| x.is_finite())
        {
            return None;
        }
        *self.0.lock().ok()? = Some((
            Instant::now(),
            MotionFrame {
                timestamp_nanos: acceleration_timestamp_nanos.max(angular_velocity_timestamp_nanos),
                acceleration,
                angular_velocity,
                acceleration_timestamp_nanos,
                angular_velocity_timestamp_nanos,
            },
        ));
        Some(sequence)
    }
    pub(super) fn clear(&self) {
        if let Ok(mut state) = self.0.lock() {
            *state = None;
        }
    }
}
struct ReceiverState {
    motion_input: Option<MotionInput>,
    snapshot: AndroidReceiverSnapshot,
    controls_stream_id: StreamId,
    motion_stream_id: StreamId,
    stream_epoch: u64,
    next_controls_sequence: u64,
    next_motion_sequence: u64,
}

impl ReceiverState {
    fn new() -> Self {
        Self {
            motion_input: None,
            snapshot: AndroidReceiverSnapshot {
                last_event: "listening",
                ..AndroidReceiverSnapshot::default()
            },
            controls_stream_id: StreamId::new(),
            motion_stream_id: StreamId::new(),
            stream_epoch: 1,
            next_controls_sequence: 0,
            next_motion_sequence: 0,
        }
    }

    fn controls_anchor(&self) -> GamepadState {
        GamepadState {
            header: InputFrameHeader {
                stream_id: self.controls_stream_id,
                stream_epoch: self.stream_epoch,
                sequence: self.next_controls_sequence,
                source_timestamp_nanos: 1,
            },
            controls: GamepadControls::neutral(),
        }
    }

    fn motion_anchor(&self) -> DataEnvelope<ImuSampleV1> {
        motion_envelope(
            self.motion_stream_id,
            self.stream_epoch,
            self.next_motion_sequence,
            MotionFrame {
                timestamp_nanos: 1,
                acceleration: [0.0, 0.0, 9.806_65],
                angular_velocity: [0.0; 3],
                acceleration_timestamp_nanos: 1,
                angular_velocity_timestamp_nanos: 1,
            },
        )
    }

    fn accept(&mut self, mut packet: ValidatedPacket) -> AndroidAcceptedState {
        if let Some(input) = &self.motion_input {
            let current = input
                .0
                .lock()
                .ok()
                .and_then(|s| *s)
                .filter(|(received, _)| received.elapsed() < Duration::from_millis(60));
            packet.motion_available = current.is_some();
            if let Some((_, frame)) = current {
                packet.acceleration = frame.acceleration;
                packet.angular_velocity = frame.angular_velocity;
                packet.acceleration_timestamp_nanos = frame.acceleration_timestamp_nanos;
                packet.angular_velocity_timestamp_nanos = frame.angular_velocity_timestamp_nanos;
            }
        }
        let controls = GamepadState {
            header: InputFrameHeader {
                stream_id: self.controls_stream_id,
                stream_epoch: self.stream_epoch,
                sequence: self.next_controls_sequence,
                source_timestamp_nanos: packet.timestamp_nanos,
            },
            controls: packet.controls,
        };
        let mut motion = motion_envelope(
            self.motion_stream_id,
            self.stream_epoch,
            self.next_motion_sequence,
            MotionFrame {
                timestamp_nanos: if packet.motion_available {
                    packet
                        .acceleration_timestamp_nanos
                        .max(packet.angular_velocity_timestamp_nanos)
                } else {
                    packet.timestamp_nanos
                },
                acceleration: packet.acceleration,
                angular_velocity: packet.angular_velocity,
                acceleration_timestamp_nanos: packet.acceleration_timestamp_nanos,
                angular_velocity_timestamp_nanos: packet.angular_velocity_timestamp_nanos,
            },
        );
        self.next_controls_sequence = self.next_controls_sequence.saturating_add(1);
        self.next_motion_sequence = self.next_motion_sequence.saturating_add(1);
        if !packet.motion_available {
            motion.clock_domain_id = "capyio.projection.neutral".to_owned();
            motion.payload.acceleration = [0.0, 0.0, 9.806_65];
            motion.payload.angular_velocity = [0.0; 3];
            motion.payload.component_timestamps = None;
        }
        AndroidAcceptedState {
            controls,
            motion,
            remote_sequence: packet.remote_sequence,
            motion_available: packet.motion_available,
        }
    }

    fn neutralize(&mut self, timestamp_nanos: u64) -> AndroidAcceptedState {
        let remote_sequence = self
            .snapshot
            .latest
            .as_ref()
            .map_or(0, |latest| latest.remote_sequence);
        let controls = GamepadState {
            header: InputFrameHeader {
                stream_id: self.controls_stream_id,
                stream_epoch: self.stream_epoch,
                sequence: self.next_controls_sequence,
                source_timestamp_nanos: timestamp_nanos,
            },
            controls: GamepadControls::neutral(),
        };
        let motion = motion_envelope(
            self.motion_stream_id,
            self.stream_epoch,
            self.next_motion_sequence,
            MotionFrame {
                timestamp_nanos,
                acceleration: [0.0, 0.0, 9.806_65],
                angular_velocity: [0.0; 3],
                acceleration_timestamp_nanos: timestamp_nanos,
                angular_velocity_timestamp_nanos: timestamp_nanos,
            },
        );
        self.next_controls_sequence = self.next_controls_sequence.saturating_add(1);
        self.next_motion_sequence = self.next_motion_sequence.saturating_add(1);
        let neutral = AndroidAcceptedState {
            controls,
            motion,
            remote_sequence,
            motion_available: false,
        };
        self.snapshot.latest = Some(neutral.clone());
        neutral
    }
}

pub(crate) struct AndroidGamepadListener {
    local_address: SocketAddrV4,
    token: String,
    state: Arc<Mutex<ReceiverState>>,
    projection: Arc<Mutex<Option<ProjectionSenders>>>,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl AndroidGamepadListener {
    #[cfg(test)]
    pub(crate) fn start(port: u16, token: String) -> Result<Self, String> {
        if token.len() < 8
            || token.len() > 64
            || !token.bytes().all(|value| value.is_ascii_hexdigit())
        {
            return Err(
                "Android controller pairing token must contain 8..=64 hexadecimal characters"
                    .to_owned(),
            );
        }
        let socket = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port))
            .map_err(|error| format!("failed to bind Android controller UDP listener: {error}"))?;
        socket
            .set_read_timeout(Some(RECEIVE_POLL))
            .map_err(|error| format!("failed to configure Android controller listener: {error}"))?;
        let local_address = match socket
            .local_addr()
            .map_err(|error| format!("failed to inspect Android controller listener: {error}"))?
        {
            std::net::SocketAddr::V4(address) => address,
            std::net::SocketAddr::V6(_) => {
                return Err("Android controller listener unexpectedly bound IPv6".to_owned());
            }
        };
        Self::spawn(local_address, token, move |buffer| socket.recv(buffer))
    }

    pub(crate) fn encrypted(
        media: capyio_control_link::media::PreparedMedia,
        route: capyio_core::RouteId,
        live: impl Fn() -> bool + Send + 'static,
    ) -> Result<Self, String> {
        let mut ready = Some(media);
        let mut channel = None;
        let listener = Self::spawn(
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0),
            route.as_uuid().simple().to_string(),
            move |buffer| {
                if !live() {
                    return Err(io::ErrorKind::ConnectionAborted.into());
                }
                if let Some(prepared) = ready.take() {
                    channel = Some(
                        prepared
                            .activate(Duration::from_secs(5))
                            .map_err(io::Error::other)?,
                    );
                }
                let bytes = channel
                    .as_mut()
                    .unwrap()
                    .network_receive(Instant::now() + RECEIVE_POLL)
                    .map_err(|e| match e {
                        capyio_control_link::media::TransportError::Io(e) => e,
                        e => io::Error::other(e),
                    })?;
                if !live() {
                    return Err(io::ErrorKind::ConnectionAborted.into());
                }
                if bytes.len() <= buffer.len() {
                    buffer[..bytes.len()].copy_from_slice(&bytes);
                }
                Ok(bytes.len())
            },
        )?;
        listener
            .state
            .lock()
            .map_err(|_| "controller lock poisoned")?
            .motion_input = Some(MotionInput::default());
        Ok(listener)
    }

    fn spawn(
        local_address: SocketAddrV4,
        token: String,
        receive: impl FnMut(&mut [u8]) -> io::Result<usize> + Send + 'static,
    ) -> Result<Self, String> {
        let state = Arc::new(Mutex::new(ReceiverState::new()));
        let projection = Arc::new(Mutex::new(None::<ProjectionSenders>));
        let stopped = Arc::new(AtomicBool::new(false));
        let thread_state = Arc::clone(&state);
        let thread_projection = Arc::clone(&projection);
        let thread_stopped = Arc::clone(&stopped);
        let expected_token = token.clone();
        let thread = thread::Builder::new()
            .name("capyio-android-gamepad".to_owned())
            .spawn(move || {
                run_listener(
                    receive,
                    &expected_token,
                    &thread_state,
                    &thread_projection,
                    &thread_stopped,
                );
            })
            .map_err(|error| format!("failed to start Android controller listener: {error}"))?;
        Ok(Self {
            local_address,
            token,
            state,
            projection,
            stopped,
            thread: Some(thread),
        })
    }

    pub(super) fn motion_input(&self) -> MotionInput {
        self.state
            .lock()
            .unwrap()
            .motion_input
            .clone()
            .unwrap_or_default()
    }

    #[must_use]
    pub(crate) const fn local_address(&self) -> SocketAddrV4 {
        self.local_address
    }

    #[must_use]
    pub(crate) fn token(&self) -> &str {
        &self.token
    }

    pub(crate) fn snapshot(&self) -> AndroidReceiverSnapshot {
        self.state
            .lock()
            .map(|state| {
                let mut snapshot = state.snapshot.clone();
                snapshot.packet_age_millis = state.snapshot.packet_age_millis;
                snapshot
            })
            .unwrap_or_else(|_| AndroidReceiverSnapshot {
                last_event: "state_lock_poisoned",
                ..AndroidReceiverSnapshot::default()
            })
    }

    pub(crate) fn anchors(&self) -> Result<(DataEnvelope<ImuSampleV1>, GamepadState), String> {
        self.state
            .lock()
            .map(|state| (state.motion_anchor(), state.controls_anchor()))
            .map_err(|_| "Android controller state lock poisoned".to_owned())
    }

    #[cfg(windows)]
    pub(crate) fn attach_native(
        &self,
        kind: capyio_windows_input::vigem::TargetKind,
    ) -> Result<(), String> {
        use capyio_windows_input::vigem::{Target, WindowsBus};
        use std::num::NonZeroU32;
        let bus = WindowsBus::open().map_err(|e| format!("ViGEmBus: {e}"))?;
        // Nonzero serials identify this process's target. Never unplug an existing serial on conflict.
        let serial = NonZeroU32::new(1 + (std::process::id() % 65534)).unwrap();
        let target =
            Target::attach(bus.clone(), kind, serial).map_err(|e| format!("ViGEmBus: {e}"))?;
        let motors = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let state = motors.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = thread::Builder::new()
            .name("capyio-vigem-feedback".into())
            .spawn(move || {
                while !stopping.load(Ordering::Acquire) {
                    match bus.next_feedback(kind, serial, &stopping) {
                        Ok(capyio_input::HapticsEffect::Stop) => state.store(0, Ordering::Release),
                        Ok(capyio_input::HapticsEffect::Rumble {
                            low_frequency,
                            high_frequency,
                            ..
                        }) => {
                            state.store(
                                (u32::from(low_frequency.get() / 257) << 8)
                                    | u32::from(high_frequency.get() / 257),
                                Ordering::Release,
                            );
                        }
                        Err(_) => break,
                    }
                }
                state.store(0, Ordering::Release);
            })
            .map_err(|e| e.to_string())?;
        let target = NativePad {
            target,
            motors,
            stop,
            thread: Some(thread),
        };
        let mut slot = self
            .projection
            .lock()
            .map_err(|_| "projection lock poisoned")?;
        *slot = Some(ProjectionSenders::Native(Arc::new(Mutex::new(Some(
            target,
        )))));
        Ok(())
    }

    pub(crate) fn feedback_motors(&self) -> Option<[u8; 2]> {
        #[cfg(windows)]
        if let ProjectionSenders::Native(target) = self.projection.lock().ok()?.as_ref()? {
            let guard = target.lock().ok()?;
            let pad = guard.as_ref()?;
            if pad.thread.as_ref()?.is_finished() {
                return None;
            }
            let motors = pad.motors.load(Ordering::Acquire);
            return Some([motors as u8, (motors >> 8) as u8]);
        }
        None
    }

    pub(crate) fn native_active(&self) -> bool {
        #[cfg(windows)]
        if let Ok(slot) = self.projection.lock()
            && let Some(ProjectionSenders::Native(target)) = slot.as_ref()
        {
            return target.lock().is_ok_and(|t| t.is_some());
        }
        false
    }

    pub(crate) fn set_projection(
        &self,
        motion: Option<DsuImuWorkerSender>,
        controls: Option<DsuGamepadWorkerSender>,
    ) -> Result<(), String> {
        let mut slot = self
            .projection
            .lock()
            .map_err(|_| "Android controller projection lock poisoned".to_owned())?;
        *slot = match (motion, controls) {
            (Some(motion), controls) => Some(ProjectionSenders::Dsu { motion, controls }),
            (None, None) => None,
            _ => {
                return Err("Android controller projection requires a motion sender".to_owned());
            }
        };
        Ok(())
    }

    pub(crate) fn stop(&mut self) -> Result<AndroidReceiverSnapshot, String> {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return Ok(self.snapshot());
        }
        if let Ok(mut projection) = self.projection.lock()
            && let Some(senders) = projection.take()
        {
            request_projection_offline(&senders);
        }
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| "Android controller listener thread panicked".to_owned())?;
        }
        Ok(self.snapshot())
    }
}

impl Drop for AndroidGamepadListener {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn run_listener(
    mut receive: impl FnMut(&mut [u8]) -> io::Result<usize>,
    expected_token: &str,
    state: &Arc<Mutex<ReceiverState>>,
    projection: &Arc<Mutex<Option<ProjectionSenders>>>,
    stopped: &Arc<AtomicBool>,
) {
    let started = Instant::now();
    let mut buffer = [0_u8; MAX_PACKET_BYTES + 1];
    let mut last_session = None::<String>;
    let mut last_remote_sequence = None::<u64>;
    let mut last_received = None::<Instant>;
    let mut timeout_neutralized = false;
    while !stopped.load(Ordering::Acquire) {
        match receive(&mut buffer) {
            Ok(length) => {
                if length > MAX_PACKET_BYTES {
                    reject(state, "packet_too_large");
                    continue;
                }
                let packet = match decode_packet(&buffer[..length], expected_token) {
                    Ok(packet) => packet,
                    Err(_) => {
                        reject(state, "packet_rejected");
                        continue;
                    }
                };
                if last_session.as_deref() == Some(packet.session.as_str())
                    && last_remote_sequence
                        .is_some_and(|sequence| packet.remote_sequence <= sequence)
                {
                    if let Ok(mut guard) = state.lock() {
                        guard.snapshot.replayed_packets =
                            guard.snapshot.replayed_packets.saturating_add(1);
                        guard.snapshot.last_event = "replay_rejected";
                    }
                    continue;
                }
                if last_session.as_deref() != Some(packet.session.as_str()) {
                    last_session = Some(packet.session.clone());
                }
                last_remote_sequence = Some(packet.remote_sequence);
                let accepted = {
                    let Ok(mut guard) = state.lock() else {
                        break;
                    };
                    let accepted = guard.accept(packet);
                    guard.snapshot.accepted_packets =
                        guard.snapshot.accepted_packets.saturating_add(1);
                    guard.snapshot.peer_connected = true;
                    guard.snapshot.packet_age_millis = Some(0);
                    guard.snapshot.latest = Some(accepted.clone());
                    guard.snapshot.last_event = "packet_accepted";
                    accepted
                };
                last_received = Some(Instant::now());
                timeout_neutralized = false;
                if let Some(senders) = projection.lock().ok().and_then(|slot| slot.clone())
                    && let Some(event) = submit_projection_state(&senders, accepted)
                    && let Ok(mut guard) = state.lock()
                {
                    if event == "projection_queue_full" {
                        guard.snapshot.projection_queue_full =
                            guard.snapshot.projection_queue_full.saturating_add(1);
                    }
                    guard.snapshot.last_event = event;
                }
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => {
                if let Ok(mut guard) = state.lock() {
                    guard.snapshot.last_event = "socket_failed";
                }
                break;
            }
        }
        if let Some(received) = last_received {
            let age = received.elapsed();
            if let Ok(mut guard) = state.lock() {
                guard.snapshot.packet_age_millis =
                    Some(u64::try_from(age.as_millis()).unwrap_or(u64::MAX));
            }
            if age >= PEER_TIMEOUT && !timeout_neutralized {
                let neutral = if let Ok(mut guard) = state.lock() {
                    let timestamp = u64::try_from(started.elapsed().as_nanos())
                        .unwrap_or(u64::MAX)
                        .saturating_add(1);
                    let neutral = guard.neutralize(timestamp);
                    guard.snapshot.peer_connected = false;
                    guard.snapshot.peer_timeouts = guard.snapshot.peer_timeouts.saturating_add(1);
                    guard.snapshot.last_event = "peer_timeout_neutral";
                    Some(neutral)
                } else {
                    None
                };
                if let Some(neutral) = neutral
                    && let Some(senders) = projection.lock().ok().and_then(|slot| slot.clone())
                    && let Some(event) = {
                        request_projection_offline(&senders);
                        submit_projection_state(&senders, neutral)
                    }
                    && let Ok(mut guard) = state.lock()
                {
                    guard.snapshot.projection_queue_full =
                        guard.snapshot.projection_queue_full.saturating_add(1);
                    guard.snapshot.last_event = event;
                }
                #[cfg(windows)]
                if let Ok(mut slot) = projection.lock()
                    && matches!(slot.as_ref(), Some(ProjectionSenders::Native(_)))
                    && let Some(target) = slot.take()
                {
                    request_projection_offline(&target);
                }
                timeout_neutralized = true;
            }
        }
    }
    if let Ok(mut slot) = projection.lock()
        && let Some(senders) = slot.take()
    {
        request_projection_offline(&senders);
    }
    if let Ok(mut guard) = state.lock() {
        guard.snapshot.peer_connected = false;
    }
}

pub(crate) fn screen_imu_to_controller(
    acceleration: [f64; 3],
    angular_velocity: [f64; 3],
) -> ([f64; 3], [f64; 3]) {
    (
        [acceleration[0], acceleration[2], -acceleration[1]],
        [
            angular_velocity[0],
            angular_velocity[2],
            -angular_velocity[1],
        ],
    )
}

fn submit_projection_state(
    projection: &ProjectionSenders,
    accepted: AndroidAcceptedState,
) -> Option<&'static str> {
    match projection {
        #[cfg(windows)]
        ProjectionSenders::Native(target) => {
            let mut target = target.lock().ok()?;
            let (acceleration_m_s2, angular_velocity_rad_s) = screen_imu_to_controller(
                accepted.motion.payload.acceleration,
                accepted.motion.payload.angular_velocity,
            );
            let motion = capyio_windows_input::vigem::PadMotion {
                acceleration_m_s2,
                angular_velocity_rad_s,
                timestamp_nanos: accepted.motion.source_timestamp_nanos,
            };
            if target
                .as_mut()?
                .target
                .submit(accepted.controls.controls, motion)
                .is_err()
            {
                target.take();
                Some("vigem_disconnected")
            } else {
                None
            }
        }
        ProjectionSenders::Dsu { motion, controls } => {
            if !accepted.motion_available {
                // DSU has no absent-motion sample. Stop the export instead of
                // republishing its cached measurement with new controls.
                motion.request_stop();
                return Some("motion_unavailable_dsu_stopped");
            }
            let motion = motion.try_submit(accepted.motion);
            let controls = controls
                .as_ref()
                .map(|sender| sender.try_submit(accepted.controls));
            (matches!(motion, DsuSubmitOutcome::QueueFull)
                || matches!(controls, Some(DsuSubmitOutcome::QueueFull)))
            .then_some("projection_queue_full")
        }
    }
}

fn request_projection_offline(projection: &ProjectionSenders) {
    match projection {
        #[cfg(windows)]
        ProjectionSenders::Native(target) => {
            if let Ok(mut t) = target.lock() {
                t.take();
            }
        }
        ProjectionSenders::Dsu { controls, .. } => {
            if let Some(controls) = controls {
                let _ = controls.request_neutral();
            }
        }
    }
}

fn reject(state: &Arc<Mutex<ReceiverState>>, event: &'static str) {
    if let Ok(mut guard) = state.lock() {
        guard.snapshot.rejected_packets = guard.snapshot.rejected_packets.saturating_add(1);
        guard.snapshot.last_event = event;
    }
}

fn decode_packet(bytes: &[u8], expected_token: &str) -> Result<ValidatedPacket, String> {
    let packet: AndroidControllerPacket =
        serde_json::from_slice(bytes).map_err(|_| "invalid JSON packet".to_owned())?;
    if packet.version != 1 && packet.version != 2 {
        return Err("unsupported Android controller packet version".to_owned());
    }
    if !tokens_equal(packet.token.as_bytes(), expected_token.as_bytes()) {
        return Err("pairing token mismatch".to_owned());
    }
    if packet.session.is_empty()
        || packet.session.len() > MAX_SESSION_BYTES
        || !packet
            .session
            .bytes()
            .all(|value| value.is_ascii_hexdigit() || value == b'-')
    {
        return Err("invalid Android controller session".to_owned());
    }
    if packet.timestamp_nanos == 0 {
        return Err("Android controller timestamps must be positive".to_owned());
    }
    let fresh = |timestamp: u64| {
        timestamp > 1
            && timestamp <= packet.timestamp_nanos
            && packet.timestamp_nanos - timestamp <= 350_000_000
    };
    let fresh_motion = fresh(packet.acceleration_timestamp_nanos)
        && fresh(packet.angular_velocity_timestamp_nanos);
    let motion_available = if packet.version == 2 {
        let available = packet
            .motion_available
            .ok_or("missing motion availability")?;
        packet
            .gamepad_motion_enabled
            .ok_or("missing gamepad motion selection")?;
        if available && !fresh_motion {
            return Err("stale or invalid motion timestamps".to_owned());
        }
        if !available
            && (packet.acceleration_timestamp_nanos != 0
                || packet.angular_velocity_timestamp_nanos != 0)
        {
            return Err("unavailable motion must have absent timestamps".to_owned());
        }
        available
    } else {
        fresh_motion
    };
    let mut buttons = GamepadButtons::empty();
    for button in [
        GamepadButton::South,
        GamepadButton::East,
        GamepadButton::West,
        GamepadButton::North,
        GamepadButton::LeftShoulder,
        GamepadButton::RightShoulder,
        GamepadButton::LeftStick,
        GamepadButton::RightStick,
        GamepadButton::Select,
        GamepadButton::Start,
        GamepadButton::Guide,
        GamepadButton::Touchpad,
        GamepadButton::Paddle1,
        GamepadButton::Paddle2,
        GamepadButton::Paddle3,
        GamepadButton::Paddle4,
    ] {
        if packet.buttons & (1_u32 << button as u8) != 0 {
            buttons = buttons.with(button);
        }
    }
    if packet.buttons & !0xffff != 0 {
        return Err("Android controller button mask has unknown bits".to_owned());
    }
    let axis = |value: i32| {
        let narrowed =
            i16::try_from(value).map_err(|_| "gamepad axis is outside i16".to_owned())?;
        SignedAxis::new(narrowed).map_err(|error| error.to_string())
    };
    let trigger = |value: u32| {
        u16::try_from(value)
            .map(TriggerValue::new)
            .map_err(|_| "gamepad trigger is outside u16".to_owned())
    };
    let controls = GamepadControls {
        buttons,
        dpad: DpadState {
            x: packet.dpad_x,
            y: packet.dpad_y,
        },
        left_stick: StickState {
            x: axis(packet.left_x)?,
            y: axis(packet.left_y)?,
        },
        right_stick: StickState {
            x: axis(packet.right_x)?,
            y: axis(packet.right_y)?,
        },
        left_trigger: trigger(packet.left_trigger)?,
        right_trigger: trigger(packet.right_trigger)?,
    };
    controls.validate().map_err(|error| error.to_string())?;
    for value in packet
        .acceleration
        .iter()
        .chain(packet.angular_velocity.iter())
    {
        if !value.is_finite() {
            return Err("Android controller IMU axes must be finite".to_owned());
        }
    }
    Ok(ValidatedPacket {
        motion_available,
        session: packet.session,
        remote_sequence: packet.sequence,
        timestamp_nanos: packet.timestamp_nanos,
        controls,
        acceleration: packet.acceleration,
        angular_velocity: packet.angular_velocity,
        acceleration_timestamp_nanos: packet.acceleration_timestamp_nanos,
        angular_velocity_timestamp_nanos: packet.angular_velocity_timestamp_nanos,
    })
}

fn motion_envelope(
    stream_id: StreamId,
    stream_epoch: u64,
    sequence: u64,
    frame: MotionFrame,
) -> DataEnvelope<ImuSampleV1> {
    DataEnvelope {
        profile: ImuSampleV1::profile(),
        stream_id,
        stream_epoch,
        sequence,
        source_timestamp_nanos: frame.timestamp_nanos,
        receive_timestamp_nanos: frame.timestamp_nanos,
        clock_domain_id: "android.sensor.elapsed_realtime".to_owned(),
        payload: ImuSampleV1 {
            acceleration: frame.acceleration,
            angular_velocity: frame.angular_velocity,
            magnetic_field: None,
            units: ImuUnitsV1::default(),
            coordinate_frame: ImuCoordinateFrame::AndroidDeviceXRightYUpZOut,
            accuracy: ImuAccuracy::Unreliable,
            calibration: ImuCalibration::Raw,
            sensor: ImuSensorMetadataV1 {
                sensor_name: "Android Controller Lab accelerometer + gyroscope".to_owned(),
                vendor: "Android SensorManager".to_owned(),
                version: 1,
                android_sensor_type: None,
            },
            component_timestamps: Some(ImuComponentTimestampsV1 {
                acceleration_nanos: frame.acceleration_timestamp_nanos,
                angular_velocity_nanos: frame.angular_velocity_timestamp_nanos,
                magnetic_field_nanos: None,
            }),
        },
    }
}

fn tokens_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::UdpSocket;

    const TOKEN: &str = "1234abcd";

    fn packet(sequence: u64, buttons: u32) -> String {
        format!(
            "{{\"version\":1,\"token\":\"{TOKEN}\",\"session\":\"abc-123\",\"sequence\":{sequence},\"timestampNanos\":100,\"buttons\":{buttons},\"dpadX\":0,\"dpadY\":0,\"leftX\":0,\"leftY\":0,\"rightX\":0,\"rightY\":0,\"leftTrigger\":0,\"rightTrigger\":0,\"acceleration\":[0.0,0.0,9.8],\"angularVelocity\":[0.1,0.2,0.3],\"accelerationTimestampNanos\":90,\"angularVelocityTimestampNanos\":95}}"
        )
    }

    fn loopback_target(listener: &AndroidGamepadListener) -> SocketAddrV4 {
        SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_address().port())
    }

    #[test]
    fn native_gamepad_accepts_motion_only_from_its_separate_recent_measurement_route() {
        let input = MotionInput::default();
        let mut receiver = ReceiverState::new();
        receiver.motion_input = Some(input.clone());
        let packet = packet(1, 1);
        let controls = || decode_packet(packet.as_bytes(), TOKEN).unwrap();
        assert!(!receiver.accept(controls()).motion_available);
        let mut record = Vec::new();
        for n in [12u64, 230, 235] {
            record.extend(n.to_le_bytes());
        }
        for axis in [1f32, 2., 3., 4., 5., 6.] {
            record.extend(axis.to_le_bytes());
        }
        assert_eq!(input.accept(&record, None), Some(12));
        assert_eq!(input.accept(&record, Some(12)), None);
        let joined = receiver.accept(controls());
        assert!(joined.motion_available);
        assert_eq!(joined.motion.payload.acceleration, [1., 2., 3.]);
        assert_eq!(joined.motion.payload.angular_velocity, [4., 5., 6.]);
        record[24..28].copy_from_slice(&f32::NAN.to_le_bytes());
        assert_eq!(input.accept(&record, None), None);
        assert_eq!(input.accept(&record[..47], None), None);
        input.clear();
        assert!(!receiver.accept(controls()).motion_available);
    }

    #[test]
    fn v2_controls_do_not_require_motion_and_motion_selection_is_independent() {
        let valid = packet(0, 1).replace(
            "\"version\":1",
            "\"version\":2,\"motionAvailable\":true,\"gamepadMotionEnabled\":false",
        );
        let decoded =
            decode_packet(valid.as_bytes(), TOKEN).expect("independent IMU without DS4 motion");
        assert!(decoded.motion_available);
        let absent = valid
            .replace("\"motionAvailable\":true", "\"motionAvailable\":false")
            .replace(
                "\"accelerationTimestampNanos\":90",
                "\"accelerationTimestampNanos\":0",
            )
            .replace(
                "\"angularVelocityTimestampNanos\":95",
                "\"angularVelocityTimestampNanos\":0",
            );
        let decoded = decode_packet(absent.as_bytes(), TOKEN).expect("controls only");
        assert!(!decoded.motion_available);
        assert_ne!(decoded.controls, GamepadControls::neutral());
        let stale = valid.replace("\"timestampNanos\":100", "\"timestampNanos\":400000100");
        assert!(decode_packet(stale.as_bytes(), TOKEN).is_err());
        let missing = valid.replace(",\"motionAvailable\":true", "");
        assert!(decode_packet(missing.as_bytes(), TOKEN).is_err());
        let legacy_missing = packet(0, 1).replace(
            "\"accelerationTimestampNanos\":90",
            "\"accelerationTimestampNanos\":1",
        );
        assert!(
            !decode_packet(legacy_missing.as_bytes(), TOKEN)
                .expect("legacy controls only")
                .motion_available
        );
    }

    #[test]
    fn packet_decoder_rejects_unknown_fields_and_reserved_axis() {
        assert!(decode_packet(packet(0, 1).as_bytes(), TOKEN).is_ok());
        let unknown = packet(0, 0).replace("{\"version\":1", "{\"extra\":1,\"version\":1");
        assert!(decode_packet(unknown.as_bytes(), TOKEN).is_err());
        let reserved = packet(0, 0).replace("\"leftX\":0", "\"leftX\":-32768");
        assert!(decode_packet(reserved.as_bytes(), TOKEN).is_err());
        assert!(decode_packet(packet(0, 0).as_bytes(), "deadbeef").is_err());
    }

    #[test]
    fn listener_accepts_packet_and_rejects_replay() {
        let mut listener = AndroidGamepadListener::start(0, TOKEN.to_owned()).expect("listener");
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("sender");
        sender
            .send_to(packet(7, 1).as_bytes(), loopback_target(&listener))
            .expect("first packet");
        sender
            .send_to(packet(7, 0).as_bytes(), loopback_target(&listener))
            .expect("replay packet");
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let snapshot = listener.snapshot();
            if snapshot.accepted_packets == 1 && snapshot.replayed_packets == 1 {
                let latest = snapshot.latest.expect("accepted state");
                assert!(
                    latest
                        .controls
                        .controls
                        .buttons
                        .contains(GamepadButton::South)
                );
                assert_eq!(latest.remote_sequence, 7);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "listener did not process packets"
            );
            thread::yield_now();
        }
        listener.stop().expect("stop listener");
    }

    #[test]
    fn peer_timeout_requests_neutral_state() {
        let mut listener = AndroidGamepadListener::start(0, TOKEN.to_owned()).expect("listener");
        let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).expect("sender");
        sender
            .send_to(packet(1, 1).as_bytes(), loopback_target(&listener))
            .expect("packet");
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let snapshot = listener.snapshot();
            if snapshot.peer_timeouts == 1 {
                assert!(!snapshot.peer_connected);
                assert_eq!(
                    snapshot.latest.expect("latest").controls.controls,
                    GamepadControls::neutral()
                );
                break;
            }
            assert!(Instant::now() < deadline, "peer did not time out");
            thread::sleep(Duration::from_millis(10));
        }
        listener.stop().expect("stop listener");
    }

    #[test]
    fn screen_imu_mapping_aligns_horizontal_flat_tablet_to_controller_rest() {
        let (flat_accel, flat_gyro) =
            screen_imu_to_controller([0.0, 0.0, 9.806_65], [0.25, -0.5, 1.25]);
        assert_eq!(flat_accel, [0.0, 9.806_65, 0.0]);
        assert_eq!(flat_gyro, [0.25, 1.25, 0.5]);

        let (upright_accel, _) = screen_imu_to_controller([0.0, 9.806_65, 0.0], [0.0; 3]);
        assert_eq!(upright_accel, [0.0, 0.0, -9.806_65]);
    }
}
