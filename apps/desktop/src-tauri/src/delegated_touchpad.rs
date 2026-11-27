use capyio_core::NodeId;
use capyio_input::{
    InputStreamDescriptor, TouchpadButtonState, TouchpadButtonType, TouchpadDescriptor,
    TouchpadFrame, TouchpadFrameKind,
};
use capyio_remote_touchpad_adapter::{
    PrivateTouchpadSink, PrivateTouchpadSinkFactory, TapDragButtonLatch,
};
use capyio_windows_input::{
    VHF_BROKER_MAX_CONTACTS, VhfBrokerContact, VhfBrokerRecordEncoder, VhfBrokerSnapshot,
    VhfBrokerSnapshotProjector,
};
use capyio_windows_service::delegation::{BrokerBinding, InputClient};
use std::{
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE, WAIT_FAILED},
    System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateEventW, CreateWaitableTimerExW, SetEvent,
        SetWaitableTimer, TIMER_ALL_ACCESS, WaitForMultipleObjects,
    },
};

const ACTIVE_PACER_TICK_US: u64 = 8_000;
const IDLE_PACER_TICK_US: u64 = 250_000;
const MIN_BURST_INTERVAL_US: u64 = 4_000;
const MAX_HOLD_SILENCE_MS: u64 = 2_500;
const RENEW_IDLE_THRESHOLD_MS: u64 = 1_500;
const FIVE_FINGER_TAP_MIN_MS: u128 = 15;
const FIVE_FINGER_TAP_MAX_MS: u128 = 380;
const FIVE_FINGER_TAP_MAX_TRAVEL_SQ_HIMETRIC: i64 = 360 * 360;

fn should_renew_lease(now_ms: u64, last_submit_ms: u64) -> bool {
    now_ms.saturating_sub(last_submit_ms) >= RENEW_IDLE_THRESHOLD_MS
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PacerTickAction {
    Submit(VhfBrokerSnapshot),
    Renew,
    Idle,
}

#[derive(Default)]
struct FiveFingerTapDetector {
    started_at: Option<Instant>,
    max_contacts: usize,
    origins: [(u32, u32, u32); VHF_BROKER_MAX_CONTACTS],
    origin_count: usize,
    disqualified: bool,
}

impl FiveFingerTapDetector {
    fn reset(&mut self) {
        self.started_at = None;
        self.max_contacts = 0;
        self.origin_count = 0;
        self.disqualified = false;
    }

    fn observe(&mut self, frame: &TouchpadFrame, now: Instant) -> bool {
        if frame.kind == TouchpadFrameKind::CancelAll {
            self.reset();
            return false;
        }
        if frame.contacts.is_empty() {
            let triggered = !self.disqualified
                && self.max_contacts == VHF_BROKER_MAX_CONTACTS
                && self.origin_count == VHF_BROKER_MAX_CONTACTS
                && self.started_at.is_some_and(|start| {
                    let elapsed = now.saturating_duration_since(start).as_millis();
                    (FIVE_FINGER_TAP_MIN_MS..=FIVE_FINGER_TAP_MAX_MS).contains(&elapsed)
                });
            self.reset();
            return triggered;
        }
        if self.started_at.is_none() {
            self.started_at = Some(now);
        }
        if frame.button == TouchpadButtonState::Pressed
            || self.started_at.is_some_and(|start| {
                now.saturating_duration_since(start).as_millis() > FIVE_FINGER_TAP_MAX_MS
            })
        {
            self.disqualified = true;
        }
        self.max_contacts = self.max_contacts.max(frame.contacts.len());
        if frame.contacts.len() == VHF_BROKER_MAX_CONTACTS && self.origin_count == 0 {
            for (slot, contact) in self.origins.iter_mut().zip(frame.contacts.iter()) {
                *slot = (
                    contact.contact_id,
                    contact.position.x_himetric,
                    contact.position.y_himetric,
                );
            }
            self.origin_count = VHF_BROKER_MAX_CONTACTS;
        } else if self.origin_count == VHF_BROKER_MAX_CONTACTS {
            for contact in &frame.contacts {
                if let Some(&(_, ox, oy)) = self
                    .origins
                    .iter()
                    .find(|&&(id, _, _)| id == contact.contact_id)
                {
                    let dx = i64::from(contact.position.x_himetric) - i64::from(ox);
                    let dy = i64::from(contact.position.y_himetric) - i64::from(oy);
                    if dx * dx + dy * dy > FIVE_FINGER_TAP_MAX_TRAVEL_SQ_HIMETRIC {
                        self.disqualified = true;
                        break;
                    }
                }
            }
        }
        false
    }
}

#[derive(Default)]
struct PacedBrokerCore {
    scan_time: u16,
    last_emit_us: Option<u64>,
    last_submit_ms: u64,
    last_upstream_ms: u64,
    buttons: u8,
    contacts: [VhfBrokerContact; VHF_BROKER_MAX_CONTACTS],
    contact_count: u8,
    queued_motion: bool,
}

impl PacedBrokerCore {
    fn snapshot(&self) -> VhfBrokerSnapshot {
        let mut record = [0u8; capyio_windows_input::VHF_BROKER_RECORD_SIZE];
        let mut encoder = VhfBrokerRecordEncoder::new(1).expect("generation 1");
        let _ = encoder.hello();
        if let Ok(bytes) = encoder.data(
            self.scan_time,
            self.buttons,
            &self.contacts[..usize::from(self.contact_count)],
        ) {
            record = bytes;
        }
        VhfBrokerSnapshot::decode_data(&record, 1).expect("valid encoded snapshot")
    }

    fn prepare_emit(&mut self, now_us: u64) -> VhfBrokerSnapshot {
        self.scan_time = match self.last_emit_us {
            Some(prev_us) => {
                let delta = ((now_us.saturating_sub(prev_us)) / 100).clamp(1, 500) as u16;
                self.scan_time.wrapping_add(delta)
            }
            None => 0,
        };
        self.last_emit_us = Some(now_us);
        self.last_submit_ms = now_us / 1_000;
        self.queued_motion = false;
        self.snapshot()
    }

    fn on_upstream_snapshot(
        &mut self,
        now_us: u64,
        buttons: u8,
        contacts: &[VhfBrokerContact],
    ) -> (Option<VhfBrokerSnapshot>, bool) {
        let now_ms = now_us / 1_000;
        let prev_count = usize::from(self.contact_count);
        let transition = buttons != self.buttons
            || contacts.len() != prev_count
            || self.contacts[..prev_count]
                .iter()
                .zip(contacts.iter())
                .any(|(a, b)| a.contact_id != b.contact_id);
        let was_idle = self.contact_count == 0 && self.buttons == 0;
        self.buttons = buttons;
        self.contact_count = contacts.len() as u8;
        self.contacts = [VhfBrokerContact::default(); VHF_BROKER_MAX_CONTACTS];
        self.contacts[..contacts.len()].copy_from_slice(contacts);
        self.last_upstream_ms = now_ms;

        if transition
            || self
                .last_emit_us
                .is_none_or(|prev| now_us.saturating_sub(prev) >= MIN_BURST_INTERVAL_US)
        {
            let wake_pacer = was_idle && (self.contact_count > 0 || self.buttons != 0);
            (Some(self.prepare_emit(now_us)), wake_pacer)
        } else {
            self.queued_motion = true;
            (None, true)
        }
    }

    fn on_pacer_tick(&mut self, now_us: u64) -> (PacerTickAction, Duration) {
        let now_ms = now_us / 1_000;
        let active_contacts = self.contact_count > 0 || self.buttons != 0;
        let active_hold =
            active_contacts && now_ms.saturating_sub(self.last_upstream_ms) < MAX_HOLD_SILENCE_MS;

        if self.queued_motion {
            let snapshot = self.prepare_emit(now_us);
            let wait = if active_hold {
                ACTIVE_PACER_TICK_US
            } else {
                IDLE_PACER_TICK_US
            };
            return (
                PacerTickAction::Submit(snapshot),
                Duration::from_micros(wait),
            );
        }

        if active_hold {
            let elapsed = self
                .last_emit_us
                .map_or(ACTIVE_PACER_TICK_US, |prev| now_us.saturating_sub(prev));
            if elapsed >= ACTIVE_PACER_TICK_US {
                let snapshot = self.prepare_emit(now_us);
                return (
                    PacerTickAction::Submit(snapshot),
                    Duration::from_micros(ACTIVE_PACER_TICK_US),
                );
            }
            return (
                PacerTickAction::Idle,
                Duration::from_micros(ACTIVE_PACER_TICK_US - elapsed),
            );
        }

        if active_contacts {
            self.buttons = 0;
            self.contact_count = 0;
            self.contacts = [VhfBrokerContact::default(); VHF_BROKER_MAX_CONTACTS];
            let snapshot = self.prepare_emit(now_us);
            return (
                PacerTickAction::Submit(snapshot),
                Duration::from_micros(IDLE_PACER_TICK_US),
            );
        }

        if should_renew_lease(now_ms, self.last_submit_ms) {
            self.last_submit_ms = now_ms;
            return (
                PacerTickAction::Renew,
                Duration::from_micros(IDLE_PACER_TICK_US),
            );
        }
        (
            PacerTickAction::Idle,
            Duration::from_micros(IDLE_PACER_TICK_US),
        )
    }
}

struct PacerWaiter {
    wake_event: OwnedHandle,
    timer: Option<OwnedHandle>,
}

impl PacerWaiter {
    fn new() -> Result<Self, String> {
        // SAFETY: creates an unnamed auto-reset event uniquely owned by Self.
        let wake = unsafe { CreateEventW(ptr::null(), 0, 0, ptr::null()) };
        if wake.is_null() || wake == INVALID_HANDLE_VALUE {
            return Err("unable to create touchpad pacer wake event".into());
        }
        // SAFETY: wake is a valid uniquely owned handle.
        let wake_event = unsafe { OwnedHandle::from_raw_handle(wake.cast()) };
        // SAFETY: creates a high-resolution waitable timer when supported by Windows.
        let timer_raw = unsafe {
            CreateWaitableTimerExW(
                ptr::null(),
                ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        let timer = if timer_raw.is_null() || timer_raw == INVALID_HANDLE_VALUE {
            None
        } else {
            // SAFETY: timer_raw is freshly created and uniquely owned here.
            Some(unsafe { OwnedHandle::from_raw_handle(timer_raw.cast()) })
        };
        Ok(Self { wake_event, timer })
    }

    fn signal(&self) {
        // SAFETY: wake_event is an owned event handle kept alive until all users drop it.
        unsafe {
            SetEvent(self.wake_event.as_raw_handle() as HANDLE);
        }
    }

    fn wait(&self, duration: Duration) {
        let micros = duration.as_micros().clamp(1, i64::MAX as u128) as u64;
        if let Some(timer) = &self.timer {
            let due_time = -((micros as i64).saturating_mul(10));
            let timer_handle = timer.as_raw_handle() as HANDLE;
            let wake_handle = self.wake_event.as_raw_handle() as HANDLE;
            // SAFETY: handles are valid for the duration of this synchronous wait.
            if unsafe { SetWaitableTimer(timer_handle, &due_time, 0, None, ptr::null(), 0) } != 0 {
                let handles = [wake_handle, timer_handle];
                let timeout_ms = (micros / 1_000).saturating_add(50).min(u32::MAX as u64) as u32;
                let res = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) };
                if res != WAIT_FAILED {
                    return;
                }
            }
        }
        let wake_handle = self.wake_event.as_raw_handle() as HANDLE;
        let timeout_ms = (micros / 1_000).clamp(1, u32::MAX as u64) as u32;
        // SAFETY: wake_handle is a valid Win32 event handle.
        unsafe {
            windows_sys::Win32::System::Threading::WaitForSingleObject(wake_handle, timeout_ms);
        }
    }
}

struct SharedPacer {
    client: InputClient,
    encoder: VhfBrokerRecordEncoder,
    core: PacedBrokerCore,
    stopping: bool,
}

impl SharedPacer {
    fn submit_snapshot(&mut self, s: &VhfBrokerSnapshot) -> Result<(), String> {
        let record = self
            .encoder
            .data(s.scan_time, s.buttons, s.contacts())
            .map_err(|e| e.to_string())?;
        self.client.submit(&record)
    }
}

pub(super) struct Factory(pub BrokerBinding, pub NodeId);
pub(super) struct Sink {
    peer: NodeId,
    shared: Arc<Mutex<SharedPacer>>,
    waiter: Arc<PacerWaiter>,
    projector: VhfBrokerSnapshotProjector,
    latch: TapDragButtonLatch,
    tap_detector: FiveFingerTapDetector,
    started_at: Instant,
    pacer: Option<thread::JoinHandle<()>>,
}

impl PrivateTouchpadSinkFactory for Factory {
    type Sink = Sink;
    type Error = String;
    fn open(
        &mut self,
        stream: &InputStreamDescriptor,
        mut descriptor: TouchpadDescriptor,
        _first_sequence: u64,
    ) -> Result<Sink, String> {
        if stream.stream_id != self.0.stream
            || stream.stream_epoch != self.0.epoch
            || descriptor.max_contacts > 5
        {
            return Err("VHF stream or contact limit mismatch".into());
        }
        descriptor.button_type = TouchpadButtonType::ClickPad;
        let limits = capyio_windows_service::delegation::TouchpadLimits {
            max_contacts: descriptor.max_contacts,
        };
        let projector = VhfBrokerSnapshotProjector::new(descriptor).map_err(|e| e.to_string())?;
        let mut encoder = VhfBrokerRecordEncoder::new(self.0.epoch).map_err(|e| e.to_string())?;
        encoder.hello().map_err(|e| e.to_string())?;
        let client = InputClient::open(self.0, limits)?;
        let started_at = Instant::now();
        let waiter = Arc::new(PacerWaiter::new()?);
        let shared = Arc::new(Mutex::new(SharedPacer {
            client,
            encoder,
            core: PacedBrokerCore::default(),
            stopping: false,
        }));
        let pacer_shared = shared.clone();
        let pacer_waiter = waiter.clone();
        let worker = thread::Builder::new()
            .name("capyio-vhf-pacer".into())
            .spawn(move || {
                loop {
                    let next_wait = {
                        let Ok(mut state) = pacer_shared.lock() else {
                            break;
                        };
                        if state.stopping {
                            break;
                        }
                        let now_us = started_at.elapsed().as_micros() as u64;
                        let (action, wait) = state.core.on_pacer_tick(now_us);
                        match action {
                            PacerTickAction::Submit(snapshot) => {
                                if state.submit_snapshot(&snapshot).is_err() {
                                    break;
                                }
                            }
                            PacerTickAction::Renew => {
                                if state.client.renew().is_err() {
                                    break;
                                }
                            }
                            PacerTickAction::Idle => {}
                        }
                        wait
                    };
                    pacer_waiter.wait(next_wait);
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Sink {
            peer: self.1,
            shared,
            waiter,
            projector,
            latch: Default::default(),
            tap_detector: FiveFingerTapDetector::default(),
            started_at,
            pacer: Some(worker),
        })
    }
}

impl PrivateTouchpadSink for Sink {
    type Error = String;
    fn submit_frame(&mut self, frame: &TouchpadFrame) -> Result<(), String> {
        let now = Instant::now();
        if self.tap_detector.observe(frame, now)
            && crate::edge_routes::live_status(self.peer).pointer_ready
        {
            crate::edge_routes::pulse_touchpad_pointer_toggle(self.peer);
        }
        let s = self
            .projector
            .project(&self.latch.project(frame))
            .map_err(|e| e.to_string())?;
        let now_us = self.started_at.elapsed().as_micros() as u64;
        let wake = {
            let mut state = self.shared.lock().map_err(|_| "broker client poisoned")?;
            let (immediate, wake) =
                state
                    .core
                    .on_upstream_snapshot(now_us, s.buttons, s.contacts());
            if let Some(snapshot) = immediate {
                state.submit_snapshot(&snapshot)?;
            }
            wake
        };
        if wake {
            self.waiter.signal();
        }
        Ok(())
    }
    fn advance_epoch(&mut self, _epoch: u64, _first: u64) -> Result<(), String> {
        self.close()?;
        Err("new epoch requires a fresh broker lease".into())
    }
    fn close(&mut self) -> Result<(), String> {
        if let Some(worker) = self.pacer.take() {
            if let Ok(mut state) = self.shared.lock() {
                state.stopping = true;
            }
            self.waiter.signal();
            let _ = worker.join();
            return self
                .shared
                .lock()
                .map_err(|_| "broker client poisoned")?
                .client
                .close();
        }
        Ok(())
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capyio_core::StreamId;
    use capyio_input::{InputFrameHeader, TouchpadContact, TouchpadPosition};

    #[test]
    fn active_frame_submissions_suppress_redundant_broker_renew() {
        assert!(!should_renew_lease(2_000, 1_992));
        assert!(!should_renew_lease(2_000, 501));
        assert!(should_renew_lease(2_000, 500));
        assert!(should_renew_lease(4_000, 0));
    }

    fn broker_contact(id: u8, x: u16, y: u16) -> VhfBrokerContact {
        VhfBrokerContact {
            contact_id: id,
            confidence: true,
            x,
            y,
        }
    }

    #[test]
    fn pacer_sustains_8ms_hold_reports_and_coalesces_wifi_bursts() {
        let mut core = PacedBrokerCore::default();
        let contacts = [
            broker_contact(0, 1000, 1000),
            broker_contact(1, 1500, 1000),
            broker_contact(2, 2000, 1000),
        ];

        // First 3-finger touchdown submits immediately and wakes pacer.
        let (first, wake) = core.on_upstream_snapshot(10_000, 0, &contacts);
        assert!(wake);
        assert_eq!(first.unwrap().scan_time, 0);

        // Two Wi-Fi burst updates within 1 ms coalesce without hammering the broker.
        let moved = [
            broker_contact(0, 1020, 1000),
            broker_contact(1, 1520, 1000),
            broker_contact(2, 2020, 1000),
        ];
        let (burst, wake) = core.on_upstream_snapshot(11_000, 0, &moved);
        assert!(burst.is_none() && wake);

        // Pacer emits the coalesced motion at 18 ms with monotonic 8.0 ms (80) scan_time.
        let (tick, wait) = core.on_pacer_tick(18_000);
        assert_eq!(wait, Duration::from_micros(ACTIVE_PACER_TICK_US));
        let PacerTickAction::Submit(emitted) = tick else {
            panic!("expected coalesced submit");
        };
        assert_eq!(emitted.scan_time, 80);
        assert_eq!(emitted.contacts()[0].x, 1020);

        // Simulated 120 ms Tailscale network silence: local pacer keeps emitting every 8 ms!
        let mut t = 26_000;
        let mut expected_scan = 160u16;
        for _ in 0..15 {
            let (action, wait) = core.on_pacer_tick(t);
            assert_eq!(wait, Duration::from_micros(ACTIVE_PACER_TICK_US));
            let PacerTickAction::Submit(snap) = action else {
                panic!("expected stationary hold refresh at t={t}");
            };
            assert_eq!(snap.scan_time, expected_scan);
            assert_eq!(snap.contacts().len(), 3);
            t += 8_000;
            expected_scan = expected_scan.wrapping_add(80);
        }

        // Upstream lift (0 contacts) submits immediately regardless of MIN_BURST_INTERVAL_US.
        let (lift, _) = core.on_upstream_snapshot(141_000, 0, &[]);
        assert_eq!(lift.unwrap().contacts().len(), 0);
    }

    #[test]
    fn pacer_releases_stuck_contacts_if_upstream_goes_silent_past_failsafe() {
        let mut core = PacedBrokerCore::default();
        let contacts = [broker_contact(0, 500, 500)];
        assert!(core.on_upstream_snapshot(0, 0, &contacts).0.is_some());
        let (action, wait) = core.on_pacer_tick(MAX_HOLD_SILENCE_MS * 1_000 + 8_000);
        assert_eq!(wait, Duration::from_micros(IDLE_PACER_TICK_US));
        let PacerTickAction::Submit(release) = action else {
            panic!("expected failsafe contact release");
        };
        assert_eq!(release.contacts().len(), 0);
        assert_eq!(release.buttons, 0);
    }

    fn raw_frame(seq: u64, ids: &[(u32, u32, u32)]) -> TouchpadFrame {
        TouchpadFrame {
            header: InputFrameHeader {
                stream_id: StreamId::new(),
                stream_epoch: 1,
                sequence: seq,
                source_timestamp_nanos: (seq + 1) * 8_000_000,
            },
            kind: TouchpadFrameKind::Update,
            contacts: ids
                .iter()
                .map(|&(id, x, y)| TouchpadContact {
                    contact_id: id,
                    position: TouchpadPosition {
                        x_himetric: x,
                        y_himetric: y,
                    },
                    confidence: true,
                    size: None,
                    pressure: None,
                })
                .collect(),
            button: TouchpadButtonState::Released,
        }
    }

    #[test]
    fn five_finger_tap_triggers_only_on_quick_stationary_release() {
        let mut detector = FiveFingerTapDetector::default();
        let t0 = Instant::now();
        let five = [
            (0, 1000, 2000),
            (1, 2000, 2000),
            (2, 3000, 2000),
            (3, 4000, 2000),
            (4, 5000, 2000),
        ];
        assert!(!detector.observe(&raw_frame(0, &five), t0));
        assert!(!detector.observe(&raw_frame(1, &five), t0 + Duration::from_millis(80)));
        assert!(detector.observe(&raw_frame(2, &[]), t0 + Duration::from_millis(120)));

        // Holding 5 fingers past 380 ms (e.g. towards 2000 ms exit hold) does NOT pulse pointer toggle.
        assert!(!detector.observe(&raw_frame(3, &five), t0));
        assert!(!detector.observe(&raw_frame(4, &[]), t0 + Duration::from_millis(1_900)));

        // 3-finger or 4-finger tap does NOT pulse pointer toggle.
        assert!(!detector.observe(&raw_frame(5, &five[..3]), t0));
        assert!(!detector.observe(&raw_frame(6, &[]), t0 + Duration::from_millis(90)));
    }
}
