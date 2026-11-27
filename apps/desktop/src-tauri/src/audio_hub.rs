//! Route control and physical WASAPI workers run in the logged-in node process.
use super::*;
use capyio_audio::mixer::{AudioBearer, MIXER_INPUTS, MixControls, PacketInput, SinkMixer};
use capyio_core::{PortId, PortRef};
use capyio_windows_audio_hub::Capture;
use std::sync::{
    LazyLock,
    atomic::{AtomicBool, AtomicU64},
};

#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Source {
    Virtual { default_output: bool },
    VirtualInput { default_input: bool },
    Microphone,
    Include { pid: std::num::NonZeroU32 },
    Exclude { pid: std::num::NonZeroU32 },
    Listen,
}
impl Source {
    pub fn is_virtual(self) -> bool {
        matches!(self, Self::Virtual { .. } | Self::VirtualInput { .. })
    }
    #[cfg(windows)]
    pub fn start_defaults(self) -> Option<virtual_mix::Change> {
        let mut change = virtual_mix::Change::default();
        match self {
            Self::Virtual {
                default_output: true,
            } => change.default_output = Some(true),
            Self::VirtualInput {
                default_input: true,
            } => change.default_input = Some(true),
            _ => return None,
        }
        Some(change)
    }
    pub fn capture(self) -> Option<Capture> {
        match self {
            Self::Microphone => Some(Capture::Microphone),
            Self::Include { pid } => Some(Capture::Include(pid)),
            Self::Exclude { pid } => Some(Capture::Exclude(pid)),
            _ => None,
        }
    }
}
pub(super) fn ids(n: u8) -> (CapabilityId, PortId) {
    (
        format!("d41251b3-63ed-4e83-807e-4c4ab9b20d2{n}")
            .parse()
            .unwrap(),
        format!("d41251b3-63ed-4e83-807e-4c4ab9b20d3{n}")
            .parse()
            .unwrap(),
    )
}
pub(super) fn is(port: PortRef, n: u8) -> bool {
    (port.capability_id, port.port_id) == ids(n)
}
pub(super) fn windows_port(port: PortRef) -> bool {
    (1..=5).any(|n| is(port, n))
}
#[cfg(windows)]
pub(crate) mod virtual_mix;
#[cfg(windows)]
pub(super) use windows::*;
#[cfg(windows)]
mod windows {
    use super::*;
    use capyio_windows_audio_hub::{AudioStream, SystemPolicy};

    fn journal() -> Result<std::path::PathBuf, String> {
        let base = std::env::var_os("LOCALAPPDATA").ok_or("missing current user profile")?;
        let dir = std::path::Path::new(&base).join("CapyIO");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(dir.join("audio-default-roles.json"))
    }
    pub(crate) fn recover() -> Result<(), String> {
        capyio_windows_audio_hub::recover_default(&mut SystemPolicy, &journal()?)
    }
    use capyio_windows_audio_hub::EndpointFlow;

    static SWITCHED: Mutex<[bool; 2]> = Mutex::new([false; 2]);
    pub(crate) struct DefaultEndpoint {
        flow: EndpointFlow,
        armed: bool,
    }
    fn endpoint_slot(active: &mut [bool; 2], flow: EndpointFlow) -> &mut bool {
        &mut active[usize::from(matches!(flow, EndpointFlow::Capture))]
    }
    impl DefaultEndpoint {
        pub fn activate(flow: EndpointFlow) -> Result<Self, String> {
            let mut active = SWITCHED.lock().map_err(|_| "endpoint switch unavailable")?;
            let selected = endpoint_slot(&mut active, flow);
            if *selected {
                return Err("another route owns this default endpoint".into());
            }
            capyio_windows_audio_hub::activate_default(&mut SystemPolicy, &journal()?, flow)?;
            *selected = true;
            Ok(Self { flow, armed: true })
        }
        pub(crate) fn restore(&mut self) -> Result<(), String> {
            if self.armed {
                let mut active = SWITCHED.lock().map_err(|_| "endpoint switch unavailable")?;
                capyio_windows_audio_hub::restore_default_flow(
                    &mut SystemPolicy,
                    &journal()?,
                    self.flow,
                )?;
                *endpoint_slot(&mut active, self.flow) = false;
                self.armed = false;
            }
            Ok(())
        }
    }
    impl Drop for DefaultEndpoint {
        fn drop(&mut self) {
            if let Err(e) = self.restore() {
                eprintln!("Windows default endpoint restore pending: {e}");
                if let Ok(mut active) = SWITCHED.lock() {
                    *endpoint_slot(&mut active, self.flow) = false;
                }
            }
        }
    }

    #[derive(Clone, serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    pub(crate) struct MixRow {
        route_id: RouteId,
        peer_node_id: NodeId,
        name: String,
        gain: f32,
        muted: bool,
        peak: f32,
        rms: f32,
    }
    struct Entry {
        peer: NodeId,
        name: String,
        controls: Arc<MixControls>,
        alive: Arc<AtomicBool>,
    }
    static ENTRIES: Mutex<BTreeMap<RouteId, Entry>> = Mutex::new(BTreeMap::new());
    pub(crate) fn rows() -> Vec<MixRow> {
        ENTRIES
            .lock()
            .map(|entries| {
                entries
                    .iter()
                    .map(|(&route, e)| {
                        let (peak, rms) = e.controls.levels();
                        MixRow {
                            route_id: route,
                            peer_node_id: e.peer,
                            name: e.name.clone(),
                            gain: e.controls.gain(),
                            muted: e.controls.muted(),
                            peak,
                            rms,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
    pub(crate) fn change(
        route: RouteId,
        gain: Option<f32>,
        muted: Option<bool>,
    ) -> Result<(), String> {
        let entries = ENTRIES.lock().map_err(|_| "mixer unavailable")?;
        let e = entries
            .get(&route)
            .filter(|e| e.alive.load(Ordering::Acquire))
            .ok_or("mixer route ended")?;
        if gain.is_some_and(|g| !e.controls.set_gain(g)) {
            return Err("invalid route gain".into());
        }
        if let Some(mute) = muted {
            e.controls.set_muted(mute);
        }
        Ok(())
    }
    struct Attach {
        clock: Arc<AtomicU64>,
        alive: Arc<AtomicBool>,
        deadline: Arc<AtomicU64>,
        played: Arc<AtomicU64>,
        bearer: AudioBearer,
        reply: mpsc::Sender<Result<(PacketInput, Arc<MixControls>), String>>,
    }
    static WRITER: LazyLock<Mutex<Option<SyncSender<Attach>>>> = LazyLock::new(|| Mutex::new(None));
    struct Owner {
        clock: Arc<AtomicU64>,
        slot: usize,
        alive: Arc<AtomicBool>,
        deadline: Arc<AtomicU64>,
        played: Arc<AtomicU64>,
        controls: Arc<MixControls>,
    }
    impl Drop for Owner {
        fn drop(&mut self) {
            self.alive.store(false, Ordering::Release);
        }
    }
    fn playback(first: Attach, requests: mpsc::Receiver<Attach>) -> Result<(), String> {
        let mut device = match AudioStream::open_render(&journal()?) {
            Ok(d) => d,
            Err(e) => {
                let _ = first.reply.send(Err(e.clone()));
                return Err(e);
            }
        };
        let mut mixer = SinkMixer::default();
        let mut owners = Vec::<Owner>::with_capacity(MIXER_INPUTS);
        let mut pending = Some(first);
        let mut block = [[0.0; 2]; 240];
        let mut pcm = [[0; 2]; 240];
        loop {
            let now = unix_now_ms()?;
            owners.retain(|o| {
                let live =
                    o.alive.load(Ordering::Acquire) && o.deadline.load(Ordering::Acquire) > now;
                if !live {
                    mixer.detach(o.slot);
                }
                live
            });
            while let Some(req) = pending.take().or_else(|| requests.try_recv().ok()) {
                if let Some((slot, input, controls)) = mixer.attach(req.bearer) {
                    if req.reply.send(Ok((input, controls.clone()))).is_err() {
                        mixer.detach(slot);
                        continue;
                    }
                    owners.push(Owner {
                        clock: req.clock,
                        slot,
                        alive: req.alive,
                        deadline: req.deadline,
                        played: req.played,
                        controls,
                    });
                } else {
                    let _ = req.reply.send(Err("speaker mixer is full".into()));
                }
            }
            if owners.is_empty() {
                // Serialize retirement against the next registration so a fresh request cannot
                // be queued to a retiring writer.
                let mut sender = WRITER.lock().map_err(|_| "speaker writer unavailable")?;
                if let Ok(req) = requests.try_recv() {
                    pending = Some(req);
                    continue;
                }
                *sender = None;
                return Ok(());
            }
            if device.space()? < block.len() {
                thread::sleep(Duration::from_millis(1));
                continue;
            }
            mixer.render(&mut block);
            for (out, pair) in pcm.iter_mut().zip(block) {
                *out = pair.map(|v| (v * 32768.0).round() as i16);
            }
            device.write(&pcm)?;
            let clock = device.playback_clock()?;
            for owner in &owners {
                owner.clock.store(clock, Ordering::Release);
                owner
                    .played
                    .store(owner.controls.played_frames(), Ordering::Release);
            }
        }
    }
    pub(crate) struct Ingress {
        pub clock: Arc<AtomicU64>,
        pub input: PacketInput,
        pub deadline: Arc<AtomicU64>,
        alive: Arc<AtomicBool>,
        route: RouteId,
    }
    impl Ingress {
        pub fn new(
            route: RouteId,
            peer: NodeId,
            name: String,
            bearer: AudioBearer,
            expiry: u64,
            played: Arc<AtomicU64>,
        ) -> Result<Self, String> {
            let alive = Arc::new(AtomicBool::new(true));
            let deadline = Arc::new(AtomicU64::new(expiry));
            let (tx, rx) = mpsc::channel();
            let clock = Arc::new(AtomicU64::new(0));
            let req = Attach {
                clock: clock.clone(),
                reply: tx,
                alive: alive.clone(),
                deadline: deadline.clone(),
                played,
                bearer,
            };
            {
                let mut writer = WRITER.lock().map_err(|_| "speaker writer unavailable")?;
                let req = if let Some(sender) = writer.as_ref() {
                    match sender.try_send(req) {
                        Ok(()) => None,
                        Err(mpsc::TrySendError::Disconnected(req)) => Some(req),
                        Err(_) => return Err("speaker mixer is busy".into()),
                    }
                } else {
                    Some(req)
                };
                if let Some(req) = req {
                    let (send, recv) = mpsc::sync_channel(MIXER_INPUTS);
                    thread::Builder::new()
                        .name("capyio-wasapi-mixer".into())
                        .spawn(move || {
                            let _ = playback(req, recv);
                        })
                        .map_err(|e| e.to_string())?;
                    *writer = Some(send);
                }
            }
            let (input, controls) = rx
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| "WASAPI mixer unavailable")??;
            ENTRIES.lock().map_err(|_| "mixer unavailable")?.insert(
                route,
                Entry {
                    peer,
                    name,
                    controls,
                    alive: alive.clone(),
                },
            );
            Ok(Self {
                clock,
                input,
                deadline,
                alive,
                route,
            })
        }
        pub fn live(&self) -> bool {
            self.alive.load(Ordering::Acquire)
        }
    }
    impl Drop for Ingress {
        fn drop(&mut self) {
            self.alive.store(false, Ordering::Release);
            if let Ok(mut entries) = ENTRIES.lock()
                && entries
                    .get(&self.route)
                    .is_some_and(|e| Arc::ptr_eq(&e.alive, &self.alive))
            {
                entries.remove(&self.route);
            }
        }
    }
}
