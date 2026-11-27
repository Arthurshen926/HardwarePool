//! Session-owned Edge Flow. Each lane has its own lease, encrypted stream and
//! watchdog. The interactive hooks exist only while both outbound lanes are ready.
use super::*;
use capyio_control_link::media::{Delivery, MediaChannel, TransportError};
use capyio_core::{Problem, ProblemCategory, ProblemSeverity, SessionState, StreamId};
use capyio_edge_kvm::{Event, Held, Lane, catalog::Kind, clipboard, transfer};
use capyio_windows_input::{
    clipboard as desktop_clip,
    kvm::{self, Capture, KvmConfig, KvmSwitchHotkey, PulseEvents},
};
use std::sync::{OnceLock, atomic::AtomicU64};

type Node = Arc<Mutex<DesktopNodeState>>;
type Job = JoinHandle<Result<(), String>>;
const WATCHDOG: Duration = Duration::from_secs(3);
const KEEPALIVE: Duration = Duration::from_millis(200);
const CLIPBOARD_POLL: Duration = Duration::from_millis(250);
static LAST_INBOUND_DIGEST: Mutex<Option<clipboard::ContentId>> = Mutex::new(None);

pub(super) fn summarize_edge_error(reason: &str) -> String {
    let clean: String = reason
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return "input adapter returned no diagnostic detail".into();
    }
    let mut summary: String = clean.chars().take(240).collect();
    if summary.len() < clean.len() {
        summary.push('…');
    }
    summary
}

pub(super) fn edge_admission_error(outcome: capyio_runtime::PreemptOutcome) -> &'static str {
    use capyio_runtime::PreemptOutcome::*;
    match outcome {
        Conflict => "input port is occupied or its owner changed (Conflict)",
        Denied => {
            "peer denied the input port grant; check its sharing and accessibility settings (Denied)"
        }
        CleanupPending => "the previous input owner is still closing (CleanupPending)",
        Failed => "peer failed to start the input port (Failed)",
        Prepared => "peer did not commit the input port grant (Prepared)",
        Committed => "input port grant committed",
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct EdgeLiveStatus {
    pub pointer_ready: bool,
    pub keyboard_ready: bool,
    pub pointer_remote: bool,
    pub keyboard_remote: bool,
}

#[derive(Default)]
struct PeerSignals {
    pointer_toggle_pulse: AtomicU64,
    touchpad_toggle_pulse: AtomicU64,
    keyboard_toggle_pulse: AtomicU64,
    state_epoch: AtomicU64,
    pointer_ready: AtomicBool,
    keyboard_ready: AtomicBool,
    pointer_remote: AtomicBool,
    keyboard_remote: AtomicBool,
}

static PEER_SIGNALS: OnceLock<Mutex<BTreeMap<NodeId, Arc<PeerSignals>>>> = OnceLock::new();

fn signals_for(peer: NodeId) -> Arc<PeerSignals> {
    let map = PEER_SIGNALS.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut guard = map.lock().expect("edge signals lock poisoned");
    guard.entry(peer).or_default().clone()
}

pub(crate) fn pulse_touchpad_pointer_toggle(peer: NodeId) {
    signals_for(peer)
        .touchpad_toggle_pulse
        .fetch_add(1, Ordering::AcqRel);
}

pub(crate) fn toggle_edge_target_and_wait(peer: NodeId, pointer: bool) -> EdgeLiveStatus {
    let signals = signals_for(peer);
    let before = signals.state_epoch.load(Ordering::Acquire);
    if pointer {
        signals.pointer_toggle_pulse.fetch_add(1, Ordering::AcqRel);
    } else {
        signals.keyboard_toggle_pulse.fetch_add(1, Ordering::AcqRel);
    }
    let lane_ready = if pointer {
        signals.pointer_ready.load(Ordering::Acquire)
    } else {
        signals.keyboard_ready.load(Ordering::Acquire)
    };
    if lane_ready {
        let deadline = Instant::now() + Duration::from_millis(80);
        while signals.state_epoch.load(Ordering::Acquire) == before && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
    }
    live_status(peer)
}

pub(crate) fn live_status(peer: NodeId) -> EdgeLiveStatus {
    let Some(map) = PEER_SIGNALS.get() else {
        return EdgeLiveStatus::default();
    };
    let Ok(guard) = map.lock() else {
        return EdgeLiveStatus::default();
    };
    let Some(signals) = guard.get(&peer) else {
        return EdgeLiveStatus::default();
    };
    let pointer_ready = signals.pointer_ready.load(Ordering::Acquire);
    let keyboard_ready = signals.keyboard_ready.load(Ordering::Acquire);
    EdgeLiveStatus {
        pointer_ready,
        keyboard_ready,
        pointer_remote: pointer_ready && signals.pointer_remote.load(Ordering::Acquire),
        keyboard_remote: keyboard_ready && signals.keyboard_remote.load(Ordering::Acquire),
    }
}

pub(super) fn input_sinks_ready(
    peer: &capyio_core::NodeDescriptor,
    want_pointer: bool,
    want_keyboard: bool,
) -> bool {
    if !want_pointer && !want_keyboard {
        return false;
    }
    [
        (want_pointer, Kind::Pointer),
        (want_keyboard, Kind::Keyboard),
    ]
    .into_iter()
    .filter(|(want, _)| *want)
    .all(|(_, kind)| {
        let (cap, port) = kind.ids(false);
        peer.capabilities.get(&cap).is_some_and(|c| {
            c.availability == capyio_core::Availability::Available
                && c.ports.get(&port).is_some_and(|p| {
                    p.availability == capyio_core::Availability::Available
                        && p.profile == kind.profile()
                })
        })
    })
}

#[derive(Default)]
pub(super) struct RestoreAttempt(bool);
impl RestoreAttempt {
    pub(super) fn attempted(&self) -> bool {
        self.0
    }

    pub(super) fn claim(&mut self, trusted: bool, published: bool) -> bool {
        if self.0 || !trusted || !published {
            return false;
        }
        self.0 = true;
        true
    }
}

#[derive(Default)]
struct ClipboardGate {
    enabled: AtomicBool,
    input: AtomicBool,
    sync: AtomicU64,
    applied: AtomicU64,
    focus_generation: AtomicU64,
    sender_ready: AtomicBool,
    manual: Mutex<Option<mpsc::Sender<Result<(), String>>>>,
}
impl ClipboardGate {
    fn allowed(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }
    fn trigger(&self) -> u64 {
        if self.allowed() {
            self.sync.fetch_add(1, Ordering::AcqRel) + 1
        } else {
            0
        }
    }
}
#[derive(Clone, Copy)]
struct Outbound {
    event: Event,
    paste: u64,
    generation: u64,
}
impl From<Event> for Outbound {
    fn from(event: Event) -> Self {
        Self {
            event,
            paste: 0,
            generation: 0,
        }
    }
}
struct Entry {
    route: Route,
    source: bool,
    kind: Kind,
    ready: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    worker: Option<Job>,
    send: Option<SyncSender<Outbound>>,
    started: Instant,
    held: Arc<Mutex<Held>>,
}
#[derive(Default)]
pub(super) struct Coordinator {
    entries: BTreeMap<RouteId, Entry>,
    hook: Option<(Arc<AtomicBool>, Job)>,
    capture_config: Option<(capyio_core::workstation::DeskLayout, KvmConfig)>,
    capture_peer: Option<NodeId>,
    bounds_cache: Option<(Instant, kvm::DesktopBounds)>,
    clipboard: Arc<ClipboardGate>,
}
fn live(node: &Node, r: &Route, source: bool) -> bool {
    let Ok(now) = unix_now_ms() else { return false };
    let Ok(state) = node.lock() else { return false };
    let port = if source { r.source } else { r.sink };
    state.runtime.route(r.id).is_ok_and(|current|current.epoch==r.epoch && current.session_id==r.session_id &&
        matches!(current.state,RouteState::Active|RouteState::Starting) &&
        matches!(current.authorization, AuthorizationState::Authorized{expires_at_ms:Some(t)} if t>now))
        && state.runtime.session(r.session_id).is_ok_and(|s|s.state==SessionState::Ready)
        && state.runtime.route_port_lease_claim(r.id,port).is_some_and(|c|c.expires_at_ms>now)
}
impl Coordinator {
    pub(super) fn sync_clipboard(&self, reply: mpsc::Sender<Result<(), String>>) {
        if let Ok(mut pending) = self.clipboard.manual.lock()
            && self.clipboard.allowed()
            && self.clipboard.sender_ready.load(Ordering::Acquire)
            && pending.is_none()
        {
            *pending = Some(reply);
            return;
        }
        let _ = reply.send(Err("剪贴板发送连接未就绪或正在同步".into()));
    }
    pub(super) fn clipboard_return_ready(&self) -> bool {
        self.clipboard.input.load(Ordering::Acquire)
            || (self.clipboard.allowed()
                && self.entries.values().any(|entry| {
                    !entry.source
                        && entry.kind == Kind::Clipboard
                        && entry.ready.load(Ordering::Acquire)
                }))
    }
    pub(super) fn adopt(&mut self, r: &Route, source: bool) -> Result<bool, String> {
        let Some(kind) = Kind::of(if source { r.source } else { r.sink }, source, &r.profile)
        else {
            return Ok(false);
        };
        if r.backend != RouteBackend::CapyDataPlane
            || r.selected_format
                .as_ref()
                .is_none_or(|f| f.id != kind.format())
            || self
                .entries
                .values()
                .any(|e| e.source == source && e.kind == kind)
        {
            return Err("invalid or occupied Edge Flow lane".into());
        }
        self.entries.insert(
            r.id,
            Entry {
                route: r.clone(),
                source,
                kind,
                ready: Default::default(),
                stop: Default::default(),
                worker: None,
                send: None,
                started: Instant::now(),
                held: Default::default(),
            },
        );
        Ok(true)
    }
    fn desktop_bounds(&mut self) -> Result<kvm::DesktopBounds, &'static str> {
        if self.hook.is_some()
            && let Some((at, bounds)) = self.bounds_cache
            && at.elapsed() < Duration::from_secs(5)
        {
            return Ok(bounds);
        }
        let bounds = kvm::DesktopBounds::query()?;
        self.bounds_cache = Some((Instant::now(), bounds));
        Ok(bounds)
    }
    fn unhook(&mut self) {
        self.capture_config = None;
        self.bounds_cache = None;
        if let Some(peer) = self.capture_peer.take() {
            let signals = signals_for(peer);
            signals.pointer_remote.store(false, Ordering::Release);
            signals.keyboard_remote.store(false, Ordering::Release);
            signals.pointer_ready.store(false, Ordering::Release);
            signals.keyboard_ready.store(false, Ordering::Release);
            signals.state_epoch.fetch_add(1, Ordering::AcqRel);
        }
        if let Some((stop, j)) = self.hook.take() {
            stop.store(true, Ordering::Release);
            let _ = j.join();
        }
    }
    pub(super) fn drain(
        &mut self,
        link: &mut CatalogControlLink,
        id: RouteId,
    ) -> Result<(), String> {
        let Some(mut e) = self.entries.remove(&id) else {
            return Ok(());
        };
        if e.kind != Kind::Clipboard {
            self.clipboard.input.store(false, Ordering::Release);
            if e.source {
                self.unhook();
                let peer = e.route.sink.node_id;
                let signals = signals_for(peer);
                if e.kind == Kind::Pointer {
                    signals.pointer_ready.store(false, Ordering::Release);
                    signals.pointer_remote.store(false, Ordering::Release);
                } else if e.kind == Kind::Keyboard {
                    signals.keyboard_ready.store(false, Ordering::Release);
                    signals.keyboard_remote.store(false, Ordering::Release);
                }
                for entry in self
                    .entries
                    .values()
                    .filter(|other| other.source && other.kind != Kind::Clipboard)
                {
                    if let Some(tx) = &entry.send {
                        let _ = tx.try_send(Event::Reset.into());
                    }
                }
            }
        }
        e.stop.store(true, Ordering::Release);
        link.fence_route_media(id);
        if let Some(j) = e.worker.take() {
            let _ = j.join();
        }
        let clean = e
            .held
            .lock()
            .map_err(|_| "input projection poisoned")?
            .release(kvm::inject);
        if let Err(error) = clean {
            self.entries.insert(id, e);
            return Err(format!("CleanupPending: {error}"));
        }
        Ok(())
    }
    pub(super) fn shutdown(&mut self, link: &mut CatalogControlLink) {
        self.clipboard.input.store(false, Ordering::Release);
        self.unhook();
        for id in self.entries.keys().copied().collect::<Vec<_>>() {
            let _ = self.drain(link, id);
        }
    }
    fn fail(&mut self, link: &mut CatalogControlLink, node: &Node, id: RouteId, msg: String) {
        if self.drain(link, id).is_err() {
            return;
        }
        if let Ok(mut n) = node.lock() {
            let _ = n.runtime.report_route_offline(
                id,
                Problem {
                    id: Default::default(),
                    code: "CAPY.KVM.UNAVAILABLE".into(),
                    category: ProblemCategory::Adapter,
                    severity: ProblemSeverity::Warning,
                    retryable: true,
                    related_node: None,
                    related_adapter: None,
                    related_route: Some(id),
                    human_message: "Edge Flow 已停止".into(),
                    technical_detail: Some(summarize_edge_error(&msg)),
                },
            );
        }
        let _ = link.send_route_command(id, RouteCommandAction::Stop);
    }
    pub(super) fn tick(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Node,
        dial: &ResolvedControlDial,
        selected: &Arc<Mutex<BTreeSet<CapabilityId>>>,
    ) {
        if self.entries.is_empty() {
            return;
        }
        let Some(host) = node.lock().ok().and_then(|n| n.display_host.upgrade()) else {
            self.shutdown(link);
            return;
        };
        let peer = link.peer_node_id();
        let Ok(prefs) = host.workstation.input_settings(peer) else {
            self.shutdown(link);
            return;
        };
        self.clipboard
            .enabled
            .store(prefs.clipboard_sync_enabled, Ordering::Release);
        let trusted = controller_permission::personal(dial);
        for id in self.entries.keys().copied().collect::<Vec<_>>() {
            if let Err(e) = self.prepare(id, link, node, trusted) {
                self.fail(link, node, id, e);
            }
        }
        let ready = |source, kind| {
            self.entries
                .values()
                .find(|e| e.source == source && e.kind == kind && e.ready.load(Ordering::Acquire))
        };
        let pointer_out =
            ready(true, Kind::Pointer).and_then(|p| Some((p.send.clone()?, p.ready.clone())));
        let keyboard_out =
            ready(true, Kind::Keyboard).and_then(|k| Some((k.send.clone()?, k.ready.clone())));
        let outgoing = pointer_out.is_some() || keyboard_out.is_some();
        let signals = signals_for(peer);
        signals
            .pointer_ready
            .store(pointer_out.is_some(), Ordering::Release);
        signals
            .keyboard_ready
            .store(keyboard_out.is_some(), Ordering::Release);
        let receiving =
            ready(false, Kind::Pointer).is_some() || ready(false, Kind::Keyboard).is_some();
        self.clipboard
            .input
            .store(outgoing || receiving, Ordering::Release);
        let (capability_id, port_id) = Kind::Clipboard.ids(true);
        let port = PortRef {
            node_id: self
                .entries
                .values()
                .next()
                .map(|e| {
                    if e.source {
                        e.route.source.node_id
                    } else {
                        e.route.sink.node_id
                    }
                })
                .unwrap_or(peer),
            capability_id,
            port_id,
        };
        if (receiving || ready(false, Kind::Clipboard).is_some() && prefs.clipboard_sync_enabled)
            && !link.published_port(port)
            && let Ok(mut published) = selected.lock().map(|s| s.clone())
            && let Ok(n) = node.lock()
        {
            published.insert(capability_id);
            let catalog = link.prepare_catalog(&n.runtime, &published);
            drop(n);
            if let Ok(catalog) = catalog {
                let _ = link.send_catalog(catalog);
            }
        }
        if self.hook.as_ref().is_some_and(|(_, j)| j.is_finished()) {
            let reason = self
                .hook
                .take()
                .unwrap()
                .1
                .join()
                .ok()
                .and_then(Result::err)
                .unwrap_or_else(|| "input capture ended".into());
            let ids = self
                .entries
                .iter()
                .filter(|(_, e)| e.source && e.kind != Kind::Clipboard)
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            for id in ids {
                self.fail(link, node, id, reason.clone());
            }
            return;
        }
        if outgoing {
            let Ok(Some(mut layout)) = host.workstation.active_layout() else {
                self.unhook();
                return;
            };
            if let Ok(bounds) = self.desktop_bounds()
                && let Some(anchor_mode) =
                    layout.modes.iter_mut().find(|m| m.surface == layout.anchor)
                && (anchor_mode.width_px != bounds.width()
                    || anchor_mode.height_px != bounds.height())
            {
                let mut candidate = layout.clone();
                if let Some(m) = candidate
                    .modes
                    .iter_mut()
                    .find(|m| m.surface == candidate.anchor)
                {
                    m.width_px = bounds.width();
                    m.height_px = bounds.height();
                    m.dpi = bounds.dpi;
                }
                if candidate.geometry().is_err() {
                    for placement in &mut candidate.placements {
                        placement.offset_dip = 0;
                    }
                }
                if candidate.geometry().is_ok() {
                    layout = candidate;
                }
            }
            let hotkey = match prefs.keyboard_switch_hotkey {
                crate::edge_preferences::KeyboardSwitchHotkey::Off => KvmSwitchHotkey::Off,
                crate::edge_preferences::KeyboardSwitchHotkey::CtrlAltK => {
                    KvmSwitchHotkey::CtrlAltK
                }
                crate::edge_preferences::KeyboardSwitchHotkey::CtrlAltSpace => {
                    KvmSwitchHotkey::CtrlAltSpace
                }
                crate::edge_preferences::KeyboardSwitchHotkey::ScrollLock => {
                    KvmSwitchHotkey::ScrollLock
                }
            };
            let kvm_config = KvmConfig {
                policy: capyio_input::edge::EdgePolicy {
                    corner_px: prefs.corner_px,
                    dwell_ms: prefs.dwell_ms,
                },
                has_pointer: pointer_out.is_some(),
                has_keyboard: keyboard_out.is_some(),
                lock_with_l: prefs.lock_with_l,
                win_l_locks_host: prefs.win_l_locks_host,
                keyboard_follows_pointer: prefs.keyboard_follows_pointer,
                mouse_lr_chord_switch: prefs.mouse_lr_chord_switch,
                touchpad_five_finger_tap_switch: prefs.touchpad_five_finger_tap_switch,
                keyboard_switch_hotkey: hotkey,
                alpha_hold_switch_ms: prefs.alpha_hold_switch_ms,
            };
            let config = (layout.clone(), kvm_config);
            if self.capture_config.as_ref() == Some(&config) && self.hook.is_some() {
                return;
            }
            self.unhook();
            self.capture_config = Some(config);
            self.capture_peer = Some(peer);
            let clipboard = self.clipboard.clone();
            let stop = Arc::new(AtomicBool::new(false));
            let cancel = stop.clone();
            let (pointer, pointer_ready) = pointer_out.unzip();
            let (key, key_ready) = keyboard_out.unzip();
            let hook_signals = signals.clone();
            let pulse_ack = Arc::new(AtomicBool::new(false));
            let out_pulse_ack = pulse_ack.clone();
            let mut last_ptr_pulse = hook_signals.pointer_toggle_pulse.load(Ordering::Acquire);
            let mut last_tp_pulse = hook_signals.touchpad_toggle_pulse.load(Ordering::Acquire);
            let mut last_kbd_pulse = hook_signals.keyboard_toggle_pulse.load(Ordering::Acquire);
            let job = thread::spawn(move || {
                let mut paste = 0;
                kvm::capture(
                    layout,
                    peer,
                    kvm_config,
                    || {
                        cancel.load(Ordering::Acquire)
                            || pointer_ready
                                .as_ref()
                                .is_some_and(|r| !r.load(Ordering::Acquire))
                            || key_ready
                                .as_ref()
                                .is_some_and(|r| !r.load(Ordering::Acquire))
                    },
                    || {
                        if pulse_ack.swap(false, Ordering::AcqRel) {
                            hook_signals.state_epoch.fetch_add(1, Ordering::AcqRel);
                        }
                        let ptr_now = hook_signals.pointer_toggle_pulse.load(Ordering::Acquire);
                        let tp_now = hook_signals.touchpad_toggle_pulse.load(Ordering::Acquire);
                        let kbd_now = hook_signals.keyboard_toggle_pulse.load(Ordering::Acquire);
                        let ui_ptr = ptr_now != last_ptr_pulse;
                        let tp_ptr = tp_now != last_tp_pulse;
                        let kbd = kbd_now != last_kbd_pulse;
                        last_ptr_pulse = ptr_now;
                        last_tp_pulse = tp_now;
                        last_kbd_pulse = kbd_now;
                        if ui_ptr || tp_ptr || kbd {
                            pulse_ack.store(true, Ordering::Release);
                        }
                        PulseEvents {
                            toggle_pointer: ui_ptr || tp_ptr,
                            toggle_keyboard: kbd,
                            from_touchpad: tp_ptr && !ui_ptr,
                        }
                    },
                    |event| match event {
                        Capture::Record(Lane::Pointer, event) => pointer
                            .as_ref()
                            .is_none_or(|tx| tx.try_send(event.into()).is_ok()),
                        Capture::Record(Lane::Keyboard, event) => key.as_ref().is_none_or(|tx| {
                            tx.try_send(Outbound {
                                event,
                                paste: std::mem::take(&mut paste),
                                generation: clipboard.focus_generation.load(Ordering::Acquire),
                            })
                            .is_ok()
                        }),
                        Capture::Focus(true) => {
                            clipboard.trigger();
                            true
                        }
                        Capture::Paste => {
                            paste = if clipboard.sender_ready.load(Ordering::Acquire) {
                                clipboard.trigger()
                            } else {
                                0
                            };
                            true
                        }
                        Capture::Focus(false) => {
                            clipboard.focus_generation.fetch_add(1, Ordering::AcqRel);
                            true
                        }
                        Capture::State {
                            pointer_remote,
                            keyboard_remote,
                        } => {
                            hook_signals
                                .pointer_remote
                                .store(pointer_remote, Ordering::Release);
                            hook_signals
                                .keyboard_remote
                                .store(keyboard_remote, Ordering::Release);
                            out_pulse_ack.store(false, Ordering::Release);
                            hook_signals.state_epoch.fetch_add(1, Ordering::AcqRel);
                            true
                        }
                    },
                )
                .map_err(String::from)
            });
            self.hook = Some((stop, job));
        } else {
            self.unhook();
        }
    }
    fn prepare(
        &mut self,
        id: RouteId,
        link: &mut CatalogControlLink,
        node: &Node,
        trusted: bool,
    ) -> Result<(), String> {
        let entry = self.entries.get_mut(&id).ok_or("input lane missing")?;
        if !trusted || !live(node, &entry.route, entry.source) {
            return Err("input grant ended".into());
        }
        if entry.worker.as_ref().is_some_and(|j| j.is_finished()) {
            return Err(entry
                .worker
                .take()
                .unwrap()
                .join()
                .map_err(|_| "worker panicked")?
                .err()
                .unwrap_or_else(|| "input lane ended".into()));
        }
        if entry.ready.load(Ordering::Acquire) {
            let mut n = node.lock().map_err(|_| "node lock poisoned")?;
            if n.runtime
                .route(id)
                .is_ok_and(|r| r.state == RouteState::Starting)
            {
                n.runtime.activate_route(id).map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        if entry.started.elapsed() > Duration::from_secs(20) {
            return Err("input lane startup timed out".into());
        }
        if entry.worker.is_some() {
            return Ok(());
        }
        let now = unix_now_ms()?;
        let media = if entry.source {
            Some(
                link.open_stream(
                    &entry.route,
                    StreamId::new(),
                    Delivery::OrderedReliable,
                    now,
                )
                .map_err(|e| e.to_string())?,
            )
        } else {
            link.accept_ordered_stream(&entry.route, now)
                .map_err(|e| e.to_string())?
        };
        let Some(media) = media else { return Ok(()) };
        let (tx, rx) = mpsc::sync_channel(256);
        entry.send = Some(tx);
        let held = entry.held.clone();
        let ready = entry.ready.clone();
        let stop = entry.stop.clone();
        let gate = self.clipboard.clone();
        let node = node.clone();
        let r = entry.route.clone();
        let source = entry.source;
        let kind = entry.kind;
        entry.worker = Some(thread::spawn(move || {
            let mut channel = media
                .activate(Duration::from_secs(10))
                .map_err(|e| e.to_string())?;
            let allowed = || !stop.load(Ordering::Acquire) && live(&node, &r, source);
            if !allowed() {
                return Err("input grant ended".into());
            }
            let result = if kind == Kind::Clipboard {
                ready.store(true, Ordering::Release);
                clip_loop(&mut channel, source, &gate, allowed, || {
                    clipboard_enabled(
                        &node,
                        if source {
                            r.sink.node_id
                        } else {
                            r.source.node_id
                        },
                    )
                })
            } else {
                let lane = if kind == Kind::Pointer {
                    Lane::Pointer
                } else {
                    Lane::Keyboard
                };
                if source {
                    channel
                        .network_send(
                            &Event::Alive.encode(),
                            Instant::now() + Duration::from_secs(2),
                        )
                        .map_err(|e| e.to_string())?;
                    let confirm = channel
                        .network_receive(Instant::now() + Duration::from_secs(8))
                        .map_err(|e| e.to_string())?;
                    if confirm != Event::Alive.encode() {
                        return Err("input sink did not confirm readiness".into());
                    }
                    ready.store(true, Ordering::Release);
                    source_loop(&mut channel, lane, rx, &gate, allowed)
                } else {
                    sink_loop(&mut channel, lane, &gate, &ready, &held, allowed)
                }
            };
            ready.store(false, Ordering::Release);
            result
        }));
        Ok(())
    }
}
fn source_loop(
    channel: &mut MediaChannel,
    lane: Lane,
    rx: mpsc::Receiver<Outbound>,
    gate: &ClipboardGate,
    allowed: impl Fn() -> bool,
) -> Result<(), String> {
    while allowed() {
        let first = match rx.recv_timeout(KEEPALIVE) {
            Ok(e) => e,
            Err(mpsc::RecvTimeoutError::Timeout) => Event::Alive.into(),
            Err(_) => break,
        };
        if first.paste > 0 && first.generation != gate.focus_generation.load(Ordering::Acquire) {
            continue;
        }
        if first.paste > 0 {
            let limit = Instant::now() + Duration::from_secs(20);
            while allowed()
                && gate.allowed()
                && gate.sender_ready.load(Ordering::Acquire)
                && gate.focus_generation.load(Ordering::Acquire) == first.generation
                && gate.applied.load(Ordering::Acquire) < first.paste
            {
                if Instant::now() >= limit {
                    return Err("clipboard paste confirmation timed out".into());
                }
                channel
                    .network_send(&Event::Alive.encode(), Instant::now() + WATCHDOG)
                    .map_err(|e| e.to_string())?;
                thread::sleep(Duration::from_millis(50));
            }
            if gate.focus_generation.load(Ordering::Acquire) != first.generation
                || (gate.allowed() && gate.applied.load(Ordering::Acquire) < first.paste)
            {
                continue;
            }
        }
        let batch: Vec<_> = std::iter::once(first)
            .chain(
                rx.try_iter()
                    .take(if lane == Lane::Pointer { 31 } else { 0 }),
            )
            .map(|o| o.event.encode())
            .collect();
        if !allowed() {
            break;
        }
        channel
            .send_batch(
                batch.iter().map(|b| b.as_slice()),
                Instant::now() + WATCHDOG,
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}
fn receive(channel: &mut MediaChannel) -> Result<Option<Vec<u8>>, String> {
    match channel.network_receive(Instant::now() + Duration::from_millis(40)) {
        Ok(b) => Ok(Some(b)),
        Err(TransportError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}
fn sink_loop(
    channel: &mut MediaChannel,
    lane: Lane,
    gate: &ClipboardGate,
    ready: &AtomicBool,
    held: &Mutex<Held>,
    allowed: impl Fn() -> bool,
) -> Result<(), String> {
    let mut pointer = capyio_edge_kvm::PointerPosition::default();
    let mut held = held.lock().map_err(|_| "input projection poisoned")?;
    let result = (|| {
        let mut deadline = Instant::now() + Duration::from_secs(10);
        while allowed() {
            if Instant::now() > deadline {
                return Err("input watchdog expired".into());
            }
            if let Some(b) = receive(channel)? {
                let event = Event::decode(&b, lane).ok_or("malformed input unit")?;
                if !allowed() {
                    break;
                }
                if !ready.load(Ordering::Acquire) {
                    if event != Event::Alive {
                        return Err("missing initial input heartbeat".into());
                    }
                    channel
                        .network_send(&Event::Alive.encode(), Instant::now() + WATCHDOG)
                        .map_err(|e| e.to_string())?;
                }
                if event == Event::Leave {
                    gate.trigger();
                }
                if let Some(projected) = pointer.project(event)? {
                    held.apply(projected, kvm::inject)?;
                }
                ready.store(true, Ordering::Release);
                deadline = Instant::now() + WATCHDOG;
            }
        }
        Ok(())
    })();
    held.release(kvm::inject)?;
    result
}
fn clipboard_enabled(node: &Node, peer: NodeId) -> bool {
    node.lock()
        .ok()
        .and_then(|n| n.display_host.upgrade())
        .and_then(|host| host.workstation.input_settings(peer).ok())
        .is_some_and(|prefs| prefs.clipboard_sync_enabled)
}
fn clip_loop(
    channel: &mut MediaChannel,
    source: bool,
    gate: &ClipboardGate,
    live: impl Fn() -> bool,
    enabled: impl Fn() -> bool,
) -> Result<(), String> {
    let allowed = || live() && gate.allowed() && enabled();
    let mut seen = gate.applied.load(Ordering::Acquire);
    let mut sequence = desktop_clip::sequence_number();
    let mut poll_at = Instant::now() + CLIPBOARD_POLL;
    if source {
        gate.sender_ready.store(true, Ordering::Release);
    }
    let result = (|| {
        while live() {
            if source {
                let next = gate.sync.load(Ordering::Acquire);
                let manual = gate
                    .manual
                    .lock()
                    .map_err(|_| "clipboard request lock poisoned")?
                    .take();
                let changed = if Instant::now() >= poll_at {
                    poll_at = Instant::now() + CLIPBOARD_POLL;
                    desktop_clip::sequence_number() != sequence
                } else {
                    false
                };
                let requested = next != seen || manual.is_some();
                if requested || changed {
                    seen = next;
                    let snapshot = (|| -> Result<_, &str> {
                        if !allowed() {
                            sequence = desktop_clip::sequence_number();
                            return Err("clipboard disabled");
                        }
                        // Serialize snapshot and digest observation with the inbound write.
                        let inbound = LAST_INBOUND_DIGEST
                            .lock()
                            .map_err(|_| "clipboard digest lock poisoned")?;
                        let sampled_sequence = desktop_clip::sequence_number();
                        let item = desktop_clip::read()?;
                        sequence = sampled_sequence;
                        let digest = clipboard::digest(&item.encode()?);
                        Ok((requested || *inbound != Some(digest)).then_some(item))
                    })();
                    match snapshot {
                        Ok(Some(item)) => {
                            let result = transfer::send(channel, &item, allowed);
                            if let Some(reply) = manual {
                                let _ = reply.send(result.clone());
                            }
                            result?;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            if let Some(reply) = manual {
                                let _ = reply.send(Err(e.into()));
                            }
                        }
                    }
                    gate.applied.store(next, Ordering::Release);
                }
                thread::sleep(Duration::from_millis(12));
            } else if let Some(header) = receive(channel)? {
                if !allowed() {
                    channel
                        .network_send(&[0], Instant::now() + WATCHDOG)
                        .map_err(|e| e.to_string())?;
                    continue;
                }
                let current = desktop_clip::read()
                    .ok()
                    .and_then(|i| i.encode().ok())
                    .map(|b| clipboard::digest(&b));
                transfer::receive(channel, &header, current, allowed, |item| {
                    let digest = clipboard::digest(&item.encode()?);
                    let mut last = LAST_INBOUND_DIGEST
                        .lock()
                        .map_err(|_| "clipboard digest lock poisoned")?;
                    desktop_clip::write(&item)?;
                    *last = Some(digest);
                    Ok(())
                })?;
            }
        }
        Ok(())
    })();
    if source {
        gate.sender_ready.store(false, Ordering::Release);
        if let Ok(mut pending) = gate.manual.lock()
            && let Some(reply) = pending.take()
        {
            let _ = reply.send(Err("剪贴板发送连接已关闭".into()));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_attempt_waits_for_personal_trust_and_input_publication() {
        let mut session = RestoreAttempt::default();
        assert!(!session.claim(false, true));
        assert!(!session.claim(true, false));
        assert!(session.claim(true, true));
        assert!(!session.claim(true, true));
        assert!(RestoreAttempt::default().claim(true, true));
    }

    #[test]
    fn edge_errors_keep_the_concrete_cause() {
        assert_eq!(
            summarize_edge_error("  handshake failed:\r\n input lease expired  "),
            "handshake failed: input lease expired"
        );
        assert!(
            edge_admission_error(capyio_runtime::PreemptOutcome::Denied).contains("accessibility")
        );
        let long = summarize_edge_error(&"屏".repeat(260));
        assert_eq!(long.chars().count(), 241);
        assert!(long.ends_with('…'));
    }
}
