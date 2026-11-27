//! SID-scoped native audio ownership (ADR 1501 and ADR 1600).
//! Caller metadata is NOT cryptographic evidence: the configured principal's
//! Node Runtime owns consent, authenticated peer admission and Port leases.
use crate::{
    local_pipe::{NamedPipe, invoke_broker, wake},
    native_workers::{NativeAudioWorkers, Worker},
    security::BrokerPrincipal,
};
use capyio_audio::{AudioMediaStreamBinding, AudioStreamSpec};
use capyio_core::{Route, RouteId, Session, SessionId, StreamId};
use capyio_native_audio_lan::NativeLanRouteBinding;
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddrV4,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[cfg(not(test))]
const PIPE: &str = r"\\.\pipe\CapyIO.Audio.Route.Control.v1";
#[cfg(test)]
const PIPE: &str = r"\\.\pipe\CapyIO.Audio.Route.Control.v1.test";
const OWNER_BUDGET: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum AudioRouteDirection {
    Microphone,
    Speaker,
}
impl AudioRouteDirection {
    fn index(self) -> usize {
        match self {
            Self::Microphone => 0,
            Self::Speaker => 1,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AudioRouteKey {
    pub direction: AudioRouteDirection,
    pub session_id: SessionId,
    pub route_id: RouteId,
    pub stream_id: StreamId,
    pub epoch: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AudioRouteStart {
    #[serde(default)]
    pub inherited_media_pipe: bool,
    pub direction: AudioRouteDirection,
    pub route: Route,
    pub session: Session,
    pub media: AudioMediaStreamBinding,
    pub local: SocketAddrV4,
    pub peer: SocketAddrV4,
}
impl AudioRouteStart {
    pub fn key(&self) -> AudioRouteKey {
        AudioRouteKey {
            direction: self.direction,
            session_id: self.media.session_id,
            route_id: self.media.route_id,
            stream_id: self.media.stream_id,
            epoch: self.media.stream_epoch,
        }
    }
    fn validate(&self, now_ms: u64) -> Result<NativeLanRouteBinding, String> {
        if u32::try_from(self.route.epoch) != Ok(self.media.stream_epoch) {
            return Err("CAPY.AUDIO_ROUTE.INVALID_BINDING".into());
        }
        let binding = NativeLanRouteBinding::from_live_context(
            self.media.clone(),
            &self.route,
            &self.session,
            now_ms,
        )
        .map_err(|_| "CAPY.AUDIO_ROUTE.INVALID_BINDING")?;
        let (source, sink, preset) = match self.direction {
            AudioRouteDirection::Microphone => (
                self.session.remote_node_id,
                self.session.local_node_id,
                AudioStreamSpec::voice_interactive(),
            ),
            AudioRouteDirection::Speaker => (
                self.session.local_node_id,
                self.session.remote_node_id,
                AudioStreamSpec::media_balanced(),
            ),
        };
        if self.route.source.node_id != source
            || self.route.sink.node_id != sink
            || source == sink
            || self.media.selected_spec != preset
        {
            return Err("CAPY.AUDIO_ROUTE.DIRECTION_OR_PRESET".into());
        }
        let args = match self.direction {
            AudioRouteDirection::Microphone => {
                capyio_native_audio_lan::NativeMicrophoneLaunch::route_arguments(
                    self.local, self.peer, &binding,
                )
            }
            AudioRouteDirection::Speaker => {
                capyio_native_audio_lan::NativeMicrophoneLaunch::speaker_route_arguments(
                    self.local, self.peer, &binding,
                )
            }
        }
        .map_err(|_| "CAPY.AUDIO_ROUTE.INVALID_ENDPOINT")?;
        match self.direction {
            AudioRouteDirection::Microphone => {
                capyio_native_audio_lan::NativeMicrophoneLaunch::parse(&args, now_ms)
            }
            AudioRouteDirection::Speaker => {
                capyio_native_audio_lan::NativeMicrophoneLaunch::parse_speaker(&args, now_ms)
            }
        }
        .map_err(|_| "CAPY.AUDIO_ROUTE.INVALID_ENDPOINT")?;
        Ok(binding)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(
    tag = "operation",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum AudioRouteOperation {
    /// Repeating exactly the same validated Start renews the 15-second owner
    /// lease, but never changes the worker's original finite grant deadline.
    Start(Box<AudioRouteStart>),
    Status(AudioRouteKey),
    Stop(AudioRouteKey),
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    schema_version: u8,
    request_id: u64,
    command: AudioRouteOperation,
}
#[derive(Clone, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AudioRouteSnapshot {
    pub key: AudioRouteKey,
    /// Readiness only, never proof of received or rendered audio.
    pub worker_ready: bool,
    pub owner_lease_remaining_ms: u64,
}
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Response {
    schema_version: u8,
    request_id: u64,
    snapshot: Option<AudioRouteSnapshot>,
    problem_code: Option<String>,
}

#[derive(Default)]
pub struct AudioRouteServiceClient {
    next_id: AtomicU64,
}
impl AudioRouteServiceClient {
    pub fn invoke(&self, command: AudioRouteOperation) -> Result<AudioRouteSnapshot, String> {
        let id = self
            .next_id
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |id| id.checked_add(1))
            .map_err(|_| "CAPY.AUDIO_ROUTE.REQUEST_EXHAUSTED")?
            + 1;
        let response: Response = invoke_broker(
            PIPE,
            &Request {
                schema_version: 1,
                request_id: id,
                command,
            },
        )?;
        if response.schema_version != 1 || response.request_id != id {
            return Err("CAPY.AUDIO_ROUTE.INVALID_RESPONSE".into());
        }
        if let Some(problem) = response.problem_code {
            return Err(problem);
        }
        response
            .snapshot
            .ok_or_else(|| "CAPY.AUDIO_ROUTE.INVALID_RESPONSE".into())
    }
}

// A distinct closed diagnostics envelope keeps the v1 lifecycle messages unchanged.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ObservationRequest {
    observation_version: u8,
    query: Query,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Query {
    Readiness,
    CaptureFrames {
        session: SessionId,
        route: RouteId,
        epoch: u64,
    },
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Incoming {
    Lifecycle(Request),
    Observation(ObservationRequest),
}

impl AudioRouteServiceClient {
    fn observe(query: Query) -> Result<Option<u64>, String> {
        invoke_broker::<_, Result<Option<u64>, String>>(
            PIPE,
            &ObservationRequest {
                observation_version: 1,
                query,
            },
        )?
    }
    pub fn check_readiness() -> Result<(), String> {
        Self::observe(Query::Readiness).map(|_| ())
    }
    pub fn capture_frames(route: &Route) -> Result<u64, String> {
        Self::observe(Query::CaptureFrames {
            session: route.session_id,
            route: route.id,
            epoch: route.epoch,
        })?
        .ok_or_else(|| "CAPY.AUDIO_ROUTE.NO_CAPTURE_OWNER".into())
    }
}

struct Owner {
    spec: AudioRouteStart,
    worker: Box<dyn Worker>,
    heartbeat: Instant,
    grant: Instant,
}
#[derive(Default)]
struct Owners {
    slots: [Option<Owner>; 2],
}
impl Owners {
    fn stop(slot: &mut Option<Owner>) -> Result<(), String> {
        if let Some(owner) = slot {
            owner.worker.stop()?;
            *slot = None;
        }
        Ok(())
    }
    fn poll(slot: &mut Option<Owner>, now_ms: u64, now: Instant) -> Result<(), String> {
        if let Some(owner) = slot
            && (now >= owner.heartbeat
                || now >= owner.grant
                || owner.spec.validate(now_ms).is_err()
                || !owner.worker.ready().unwrap_or(false))
        {
            Self::stop(slot)?;
        }
        Ok(())
    }
    fn invoke(
        &mut self,
        command: AudioRouteOperation,
        now_ms: u64,
        now: Instant,
        launch: impl FnOnce(
            &AudioRouteStart,
            &NativeLanRouteBinding,
            u64,
        ) -> Result<Box<dyn Worker>, String>,
    ) -> Result<AudioRouteSnapshot, String> {
        let key = match &command {
            AudioRouteOperation::Start(s) => s.key(),
            AudioRouteOperation::Status(k) | AudioRouteOperation::Stop(k) => k.clone(),
        };
        let slot = &mut self.slots[key.direction.index()];
        Self::poll(slot, now_ms, now)?;
        if slot.as_ref().is_some_and(|o| o.spec.key() != key) {
            return Err("CAPY.AUDIO_ROUTE.BUSY".into());
        }
        match command {
            AudioRouteOperation::Start(spec) => {
                let binding = spec.validate(now_ms)?;
                if let Some(owner) = slot {
                    if owner.spec != *spec {
                        return Err("CAPY.AUDIO_ROUTE.BINDING_CHANGED".into());
                    }
                    owner.heartbeat = now + OWNER_BUDGET;
                } else {
                    let grant = now
                        .checked_add(Duration::from_millis(binding.expires_at_ms() - now_ms))
                        .ok_or("CAPY.AUDIO_ROUTE.INVALID_DEADLINE")?;
                    let worker = launch(&spec, &binding, now_ms)?;
                    *slot = Some(Owner {
                        spec: *spec,
                        worker,
                        heartbeat: now + OWNER_BUDGET,
                        grant,
                    });
                }
            }
            AudioRouteOperation::Stop(_) => Self::stop(slot)?,
            AudioRouteOperation::Status(_) => {}
        }
        Ok(AudioRouteSnapshot {
            key,
            worker_ready: slot.is_some(),
            owner_lease_remaining_ms: slot.as_ref().map_or(0, |o| {
                o.heartbeat
                    .min(o.grant)
                    .saturating_duration_since(now)
                    .as_millis() as u64
            }),
        })
    }

    fn observe(&mut self, req: ObservationRequest) -> Result<Option<u64>, String> {
        if req.observation_version != 1 {
            return Err("CAPY.AUDIO_ROUTE.INVALID_REQUEST".into());
        }
        match req.query {
            Query::Readiness => Ok(None),
            Query::CaptureFrames {
                session,
                route,
                epoch,
            } => {
                let slot = &mut self.slots[AudioRouteDirection::Microphone.index()];
                Self::poll(slot, wall_ms(), Instant::now())?;
                if !slot.as_ref().is_some_and(|o| {
                    o.spec.route.id == route
                        && o.spec.route.session_id == session
                        && o.spec.route.epoch == epoch
                }) {
                    return Ok(None);
                }
                let ring = capyio_windows_capture_ring::CaptureRingObserver::attach()
                    .map_err(|e| e.to_string())?;
                Ok(Some(ring.metrics().produced_frames))
            }
        }
    }
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

pub(crate) struct ControlledAudioRoutes {
    owners: Arc<Mutex<Owners>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<(), String>>>,
}
impl ControlledAudioRoutes {
    pub(crate) fn open(
        principal: BrokerPrincipal,
        workers: NativeAudioWorkers,
    ) -> Result<Self, String> {
        let owners = Arc::new(Mutex::new(Owners::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let state = owners.clone();
        let (ready, rx) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("capyio-audio-route-control".into())
            .spawn(move || {
                let pipe = match NamedPipe::create_exclusive(PIPE, &principal.pipe_sddl()) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = ready.send(Err(e.clone()));
                        return Err(e);
                    }
                };
                let _ = ready.send(Ok(()));
                while !stopping.load(Ordering::Acquire) && pipe.wait_for_client(&stopping)? {
                    if let Ok(message) = pipe.read_json::<Incoming>()
                        && !stopping.load(Ordering::Acquire)
                    {
                        match message {
                            Incoming::Lifecycle(req) => {
                                let result = if req.schema_version != 1 || req.request_id == 0 {
                                    Err("CAPY.AUDIO_ROUTE.INVALID_REQUEST".into())
                                } else {
                                    state
                                        .lock()
                                        .map_err(|_| "audio owner lock poisoned")?
                                        .invoke(
                                            req.command,
                                            wall_ms(),
                                            Instant::now(),
                                            |s, b, t| {
                                                let media = if s.inherited_media_pipe {
                                                    Some(pipe.open_audio_worker_pipe(
                                                        s.media.stream_id,
                                                    )?)
                                                } else {
                                                    None
                                                };
                                                workers.launch(s, b, t, media)
                                            },
                                        )
                                };
                                let (snapshot, problem_code) = match result {
                                    Ok(s) => (Some(s), None),
                                    Err(e) => (None, Some(e)),
                                };
                                let _ = pipe.write_acknowledged_response(&Response {
                                    schema_version: 1,
                                    request_id: req.request_id,
                                    snapshot,
                                    problem_code,
                                });
                            }
                            Incoming::Observation(req) => {
                                let result = state
                                    .lock()
                                    .map_err(|_| "audio owner lock poisoned")?
                                    .observe(req);
                                let _ = pipe.write_acknowledged_response(&result);
                            }
                        }
                    }
                    pipe.disconnect();
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
        let listener = Self {
            owners,
            stop,
            thread: Some(thread),
        };
        rx.recv_timeout(Duration::from_secs(2))
            .map_err(|_| "audio listener readiness timed out")??;
        Ok(listener)
    }
    pub(crate) fn poll(&mut self) -> Result<(), String> {
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return Err("audio route listener exited".into());
        }
        let mut owners = self
            .owners
            .lock()
            .map_err(|_| "audio owner lock poisoned")?;
        for slot in &mut owners.slots {
            let _ = Owners::poll(slot, wall_ms(), Instant::now());
        }
        Ok(())
    }
    pub(crate) fn fence(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub(crate) fn shutdown(&mut self) -> Result<(), String> {
        self.fence();
        let mut result = Ok(());
        if let Some(thread) = self.thread.take() {
            wake(PIPE);
            result = thread
                .join()
                .unwrap_or_else(|_| Err("audio listener panicked".into()));
        }
        let mut owners = self
            .owners
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for slot in &mut owners.slots {
            result = result.and(Owners::stop(slot));
        }
        result
    }
}
impl Drop for ControlledAudioRoutes {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use capyio_core::*;
    fn spec(direction: AudioRouteDirection) -> AudioRouteStart {
        let session = Session::new(NodeId::new(), NodeId::new());
        let endpoint = |node_id| PortRef {
            node_id,
            capability_id: CapabilityId::new(),
            port_id: PortId::new(),
        };
        let mut route = Route {
            id: RouteId::new(),
            session_id: session.id,
            source: endpoint(session.remote_node_id),
            sink: endpoint(session.local_node_id),
            profile: ProfileId::audio_frames_v1(),
            backend: RouteBackend::AdapterManaged,
            compatible_formats: vec![],
            compatible_qos_modes: Default::default(),
            selected_format: None,
            selected_qos_mode: None,
            state: RouteState::Starting,
            authorization: AuthorizationState::Authorized {
                expires_at_ms: Some(60_000),
            },
            epoch: 7,
            diagnostic_ids: vec![],
        };
        if direction == AudioRouteDirection::Speaker {
            std::mem::swap(&mut route.source, &mut route.sink);
        }
        let media = AudioMediaStreamBinding {
            session_id: session.id,
            route_id: route.id,
            stream_id: StreamId::new(),
            stream_epoch: 7,
            selected_spec: match direction {
                AudioRouteDirection::Microphone => AudioStreamSpec::voice_interactive(),
                AudioRouteDirection::Speaker => AudioStreamSpec::media_balanced(),
            },
        };
        AudioRouteStart {
            inherited_media_pipe: false,
            direction,
            route,
            session,
            media,
            local: "100.64.0.1:46001".parse().unwrap(),
            peer: "100.64.0.2:46000".parse().unwrap(),
        }
    }
    #[test]
    fn directional_presets_finite_grants_and_identity_are_required() {
        for direction in [
            AudioRouteDirection::Microphone,
            AudioRouteDirection::Speaker,
        ] {
            let mut value = spec(direction);
            assert!(value.validate(1).is_ok());
            assert!(value.validate(60_000).is_err());
            value.route.epoch += 1;
            assert!(value.validate(1).is_err());
            value.route.epoch -= 1;
            value.session.state = SessionState::Suspended;
            assert!(value.validate(1).is_err());
            value.session.state = SessionState::Ready;
            value.direction = if direction == AudioRouteDirection::Microphone {
                AudioRouteDirection::Speaker
            } else {
                AudioRouteDirection::Microphone
            };
            assert!(value.validate(1).is_err());
            value.direction = direction;
            value.route.authorization = AuthorizationState::Authorized {
                expires_at_ms: None,
            };
            assert!(value.validate(1).is_err());
        }
    }

    struct Fake;
    impl Worker for Fake {
        fn ready(&mut self) -> Result<bool, String> {
            Ok(true)
        }
        fn stop(&mut self) -> Result<(), String> {
            Ok(())
        }
    }
    #[test]
    fn keys_heartbeats_and_grants_are_direction_scoped() {
        let mut owners = Owners::default();
        let now = Instant::now();
        let mut mic = spec(AudioRouteDirection::Microphone);
        mic.route.authorization = AuthorizationState::Authorized {
            expires_at_ms: Some(10_001),
        };
        let speaker = spec(AudioRouteDirection::Speaker);
        let start = |s: &AudioRouteStart| AudioRouteOperation::Start(Box::new(s.clone()));
        let invoke = |owners: &mut Owners, cmd, ms| {
            owners.invoke(cmd, 1 + ms, now + Duration::from_millis(ms), |_, _, _| {
                Ok(Box::new(Fake))
            })
        };
        assert!(invoke(&mut owners, start(&mic), 0).unwrap().worker_ready);
        assert!(
            invoke(&mut owners, start(&speaker), 0)
                .unwrap()
                .worker_ready
        );
        let key = mic.key();
        for wrong in [
            AudioRouteKey {
                epoch: key.epoch + 1,
                ..key.clone()
            },
            AudioRouteKey {
                route_id: RouteId::new(),
                ..key.clone()
            },
            AudioRouteKey {
                session_id: SessionId::new(),
                ..key.clone()
            },
            AudioRouteKey {
                stream_id: StreamId::new(),
                ..key.clone()
            },
        ] {
            assert_eq!(
                invoke(&mut owners, AudioRouteOperation::Stop(wrong), 1).unwrap_err(),
                "CAPY.AUDIO_ROUTE.BUSY"
            );
        }
        let mut changed = mic.clone();
        changed.peer.set_port(47000);
        assert_eq!(
            invoke(&mut owners, start(&changed), 2).unwrap_err(),
            "CAPY.AUDIO_ROUTE.BINDING_CHANGED"
        );
        assert_eq!(
            owners
                .invoke(
                    start(&mic),
                    5001,
                    now + Duration::from_secs(5),
                    |_, _, _| panic!("duplicate launch")
                )
                .unwrap()
                .owner_lease_remaining_ms,
            5000
        );
        assert!(
            !invoke(&mut owners, AudioRouteOperation::Status(mic.key()), 10_000)
                .unwrap()
                .worker_ready
        );
        assert!(
            invoke(
                &mut owners,
                AudioRouteOperation::Status(speaker.key()),
                10_000
            )
            .unwrap()
            .worker_ready
        );
        assert!(
            !invoke(
                &mut owners,
                AudioRouteOperation::Status(speaker.key()),
                15_000
            )
            .unwrap()
            .worker_ready
        );
        for _ in 0..2 {
            assert!(
                !invoke(&mut owners, AudioRouteOperation::Stop(mic.key()), 15_001)
                    .unwrap()
                    .worker_ready
            );
        }
    }
    #[test]
    fn listener_acknowledges_readiness_and_rejects_invalid_frames_before_launch() {
        use crate::local_pipe::{MAX_CONTROL_BYTES, try_invoke};
        use std::io::Write;
        let principal =
            BrokerPrincipal::parse(&crate::current_process_user_sid().unwrap()).unwrap();
        let workers = NativeAudioWorkers::test_fixture;
        let mut listener = ControlledAudioRoutes::open(principal.clone(), workers()).unwrap();
        let request = |version, id| Request {
            schema_version: version,
            request_id: id,
            command: AudioRouteOperation::Status(spec(AudioRouteDirection::Speaker).key()),
        };
        for (version, id) in [(2, 1), (1, 0)] {
            let reply: Response = try_invoke(PIPE, &request(version, id)).unwrap();
            assert_eq!(
                reply.problem_code.as_deref(),
                Some("CAPY.AUDIO_ROUTE.INVALID_REQUEST")
            );
        }
        assert!(ControlledAudioRoutes::open(principal.clone(), workers()).is_err());
        let invalid = serde_json::json!({"observationVersion":1,"query":"readiness","extra":true});
        assert!(try_invoke::<_, Response>(PIPE, &invalid).is_err());
        // Write just the oversized length. The server must reject it before reading a body.
        let mut pipe = crate::local_pipe::open_client_pipe(PIPE, Duration::from_secs(2)).unwrap();
        pipe.write_all(&((MAX_CONTROL_BYTES + 1) as u32).to_le_bytes())
            .unwrap();
        drop(pipe);
        let state: Result<Option<u64>, String> = try_invoke(
            PIPE,
            &ObservationRequest {
                observation_version: 1,
                query: Query::Readiness,
            },
        )
        .unwrap();
        assert_eq!(state.unwrap(), None);
        listener.shutdown().unwrap();
        listener.shutdown().unwrap();
        ControlledAudioRoutes::open(principal, workers())
            .unwrap()
            .shutdown()
            .unwrap();
    }

    #[test]
    fn failed_direction_does_not_displace_another_worker() {
        let mut owners = Owners::default();
        let speaker = spec(AudioRouteDirection::Speaker);
        let now = Instant::now();
        owners
            .invoke(
                AudioRouteOperation::Start(Box::new(speaker.clone())),
                1,
                now,
                |_, _, _| Ok(Box::new(Fake)),
            )
            .unwrap();
        let mic = spec(AudioRouteDirection::Microphone);
        assert!(
            owners
                .invoke(
                    AudioRouteOperation::Start(Box::new(mic)),
                    1,
                    now,
                    |_, _, _| Err("fixture launch failure".into())
                )
                .is_err()
        );
        let reply = owners
            .invoke(
                AudioRouteOperation::Status(speaker.key()),
                1,
                now,
                |_, _, _| panic!("status must not launch"),
            )
            .unwrap();
        assert!(reply.worker_ready);
        assert!(owners.slots[0].is_none());
    }

    #[test]
    fn closed_request_and_epoch_width_are_checked() {
        let mut start = spec(AudioRouteDirection::Microphone);
        start.route.epoch += 1u64 << 32;
        assert!(start.validate(1).is_err());
        let mut value = serde_json::to_value(Request {
            schema_version: 1,
            request_id: 1,
            command: AudioRouteOperation::Status(start.key()),
        })
        .unwrap();
        value["executable"] = "untrusted".into();
        assert!(serde_json::from_value::<Incoming>(value).is_err());
    }
}
