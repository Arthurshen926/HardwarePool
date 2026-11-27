use super::*;
use capyio_core::workstation::*;
use capyio_runtime::{PreemptOutcome, PreemptResult};
use std::sync::MutexGuard;

pub(crate) const ROUTE_COMMAND_TIMEOUT: Duration = Duration::from_secs(18);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    version: u8,
    #[serde(default)]
    input: BTreeMap<NodeId, crate::edge_preferences::EdgePreferences>,
    layouts: BTreeMap<LayoutId, DeskLayout>,
    presets: BTreeMap<PresetId, WorkstationPreset>,
    selected: Option<(PresetId, u64)>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            input: Default::default(),
            layouts: Default::default(),
            presets: Default::default(),
            selected: None,
        }
    }
}
impl Settings {
    fn selected_layout(&self) -> Option<DeskLayout> {
        let Some((id, rev)) = self.selected else {
            return self
                .layouts
                .values()
                .find(|l| l.id == l.anchor.node.as_uuid())
                .cloned();
        };
        let p = self.presets.get(&id).filter(|p| p.revision == rev)?;
        self.layouts.get(&p.layout).cloned()
    }
    fn load(store: &WindowsPairingStore) -> Result<Self, String> {
        let bytes = store.workstation_settings().map_err(|e| e.to_string())?;
        let Some(bytes) = bytes else {
            return Ok(Self::default());
        };
        let value: Self =
            serde_json::from_slice(&bytes).map_err(|_| "invalid workstation settings")?;
        if value.version != 1 || value.layouts.len() > 32 || value.presets.len() > 32 {
            return Err("unsupported workstation settings".into());
        }
        if value.input.len() > 64 {
            return Err("input preference capacity".into());
        }
        for settings in value.input.values() {
            settings.validate()?;
        }
        for (id, l) in &value.layouts {
            if l.id != *id || l.revision == 0 {
                return Err("invalid stored layout".into());
            }
            l.geometry()?;
        }
        for (id, p) in &value.presets {
            if p.id != *id || p.revision == 0 || !value.layouts.contains_key(&p.layout) {
                return Err("invalid stored preset".into());
            }
            p.validate()?;
        }
        Ok(value)
    }
}
pub(crate) fn selected_intents(store: &WindowsPairingStore, peer: NodeId) -> Vec<RouteIntent> {
    let Ok(settings) = Settings::load(store) else {
        return Vec::new();
    };
    let Some((id, rev)) = settings.selected else {
        return Vec::new();
    };
    settings
        .presets
        .get(&id)
        .filter(|p| p.revision == rev)
        .into_iter()
        .flat_map(|p| p.routes.iter())
        .filter(|i| {
            i.restore == RestorePolicy::OnTrustedReconnect
                && (i.source.node_id == peer || i.sink.node_id == peer)
        })
        .cloned()
        .collect()
}
pub(crate) fn restore_policy(store: &WindowsPairingStore, intent: &RouteIntent) -> RestorePolicy {
    Settings::load(store)
        .ok()
        .and_then(|v| {
            let (id, rev) = v.selected?;
            let p = v.presets.get(&id).filter(|p| p.revision == rev)?;
            p.routes
                .iter()
                .find(|i| {
                    i.source == intent.source
                        && i.sink == intent.sink
                        && i.profile == intent.profile
                })
                .map(|i| i.restore)
        })
        .unwrap_or(RestorePolicy::ManualOnly)
}
#[derive(Clone, Serialize)]
pub(crate) struct IntentResult {
    pub intent: RouteIntent,
    pub status: String,
    pub owner_fence: Option<u64>,
    pub route: Option<RouteId>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DeskState {
    presets: Vec<WorkstationPreset>,
    selected: Option<(PresetId, u64)>,
    layout: Option<DeskLayout>,
}

#[derive(Serialize)]
pub(crate) struct TrayState {
    #[cfg(windows)]
    mixer: Vec<audio_hub::MixRow>,
    online: usize,
    selected: Option<(PresetId, u64)>,
    presets: Vec<TrayPreset>,
}

#[derive(Serialize)]
struct TrayPreset {
    id: PresetId,
    revision: u64,
    name: String,
}
#[cfg(windows)]
pub(crate) mod monitors;
#[cfg(windows)]
pub(crate) mod power;

struct State {
    // Exact Route identities adopted or created by a preset during this daemon lifetime.
    managed: BTreeMap<RouteId, RouteIntent>,
    settings: Settings,
    completed:
        std::collections::VecDeque<(MessageId, PresetId, u64, IntentTrigger, Vec<IntentResult>)>,
}
#[cfg(windows)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct DesiredEdgeLanes {
    pub pointer: bool,
    pub keyboard: bool,
}

#[cfg(windows)]
impl DesiredEdgeLanes {
    pub(crate) fn any(self) -> bool {
        self.pointer || self.keyboard
    }
}

pub(crate) struct WorkstationStore {
    store: WindowsPairingStore,
    #[cfg(windows)]
    desired_edge_flow: Mutex<BTreeMap<NodeId, DesiredEdgeLanes>>,
    state: Arc<Mutex<State>>,
    selected_layout: Arc<Mutex<Option<DeskLayout>>>,
    input_preferences: Mutex<BTreeMap<NodeId, crate::edge_preferences::EdgePreferences>>,
    #[cfg(windows)]
    _monitors: monitors::Supervisor,
    #[cfg(windows)]
    _power: power::Subscription,
}
fn revision(previous: Option<u64>, expected: u64) -> Result<u64, String> {
    if previous.unwrap_or(0) != expected {
        return Err("workstation revision conflict".into());
    }
    expected
        .checked_add(1)
        .ok_or_else(|| "workstation revision exhausted".into())
}
impl WorkstationStore {
    pub(super) fn open(
        store: WindowsPairingStore,
        node: &Arc<Mutex<DesktopNodeState>>,
    ) -> Result<Self, String> {
        let settings = Settings::load(&store)?;
        let input_preferences = Mutex::new(settings.input.clone());
        let selected_layout = Arc::new(Mutex::new(settings.selected_layout()));
        let state = Arc::new(Mutex::new(State {
            managed: Default::default(),
            settings,
            completed: Default::default(),
        }));
        Ok(Self {
            #[cfg(windows)]
            _power: power::Subscription::register()?,
            #[cfg(windows)]
            _monitors: monitors::Supervisor::start(
                node.clone(),
                selected_layout.clone(),
                state.clone(),
                store.clone(),
            )?,
            selected_layout,
            #[cfg(windows)]
            desired_edge_flow: Mutex::new(BTreeMap::new()),
            input_preferences,
            state,
            store,
        })
    }
    fn lock(&self) -> Result<MutexGuard<'_, State>, String> {
        self.state
            .lock()
            .map_err(|_| "workstation store poisoned".into())
    }
    fn commit(&self, state: &mut State, next: Settings) -> Result<(), String> {
        self.store
            .save_workstation_settings(&serde_json::to_vec(&next).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        *self
            .selected_layout
            .lock()
            .map_err(|_| "layout coordinator poisoned")? = next.selected_layout();
        *self
            .input_preferences
            .lock()
            .map_err(|_| "input preferences poisoned")? = next.input.clone();
        state.settings = next;
        Ok(())
    }
    pub(crate) fn input_settings(
        &self,
        peer: NodeId,
    ) -> Result<crate::edge_preferences::EdgePreferences, String> {
        Ok(self
            .input_preferences
            .lock()
            .map_err(|_| "input preferences poisoned")?
            .get(&peer)
            .copied()
            .unwrap_or_default())
    }
    pub(crate) fn save_input_settings(
        &self,
        peer: NodeId,
        prefs: crate::edge_preferences::EdgePreferences,
    ) -> Result<(), String> {
        prefs.validate()?;
        let mut state = self.lock()?;
        let mut next = state.settings.clone();
        next.input.insert(peer, prefs);
        if next.input.len() > 64 {
            return Err("input preference capacity".into());
        }
        self.commit(&mut state, next)
    }
    #[cfg(windows)]
    pub(crate) fn desired_edge_lanes(&self, peer: NodeId) -> DesiredEdgeLanes {
        self.desired_edge_flow
            .lock()
            .ok()
            .and_then(|desired| desired.get(&peer).copied())
            .unwrap_or_default()
    }
    #[cfg(windows)]
    pub(crate) fn wants_edge_flow(&self, peer: NodeId) -> bool {
        self.desired_edge_lanes(peer).any()
    }
    pub(crate) fn active_layout(&self) -> Result<Option<DeskLayout>, String> {
        Ok(self
            .selected_layout
            .lock()
            .map_err(|_| "desk layout poisoned")?
            .clone())
    }
    pub(crate) fn layout(&self, id: LayoutId) -> Result<Option<DeskLayout>, String> {
        Ok(self.lock()?.settings.layouts.get(&id).cloned())
    }
    pub(crate) fn save_layout(
        &self,
        mut layout: DeskLayout,
        expected: u64,
    ) -> Result<DeskLayout, String> {
        layout.geometry()?;
        let mut state = self.lock()?;
        let mut next = state.settings.clone();
        layout.revision = revision(next.layouts.get(&layout.id).map(|x| x.revision), expected)?;
        next.layouts.insert(layout.id, layout.clone());
        if next.layouts.len() > 32 {
            return Err("layout capacity".into());
        }
        self.commit(&mut state, next)?;
        Ok(layout)
    }
    pub(crate) fn presets(&self) -> Result<Vec<WorkstationPreset>, String> {
        Ok(self.lock()?.settings.presets.values().cloned().collect())
    }
    pub(crate) fn desk_state(&self, id: LayoutId) -> Result<DeskState, String> {
        let state = self.lock()?;
        let settings = &state.settings;
        Ok(DeskState {
            presets: settings.presets.values().cloned().collect(),
            selected: settings.selected,
            layout: settings
                .selected_layout()
                .or_else(|| settings.layouts.get(&id).cloned()),
        })
    }
    pub(crate) fn tray_state(&self, online: usize) -> Result<TrayState, String> {
        let state = self
            .state
            .try_lock()
            .map_err(|_| "workstation operation pending")?;
        Ok(TrayState {
            #[cfg(windows)]
            mixer: audio_hub::rows(),
            online,
            selected: state.settings.selected,
            presets: state
                .settings
                .presets
                .values()
                .map(|preset| TrayPreset {
                    id: preset.id,
                    revision: preset.revision,
                    name: preset.name.clone(),
                })
                .collect(),
        })
    }
    pub(crate) fn save_preset(
        &self,
        mut p: WorkstationPreset,
        expected: u64,
        layout_draft: Option<DeskLayout>,
    ) -> Result<WorkstationPreset, String> {
        p.validate()?;
        let mut state = self.lock()?;
        let mut next = state.settings.clone();
        if let Some(mut layout) = layout_draft {
            if layout.id != p.layout
                || layout.revision != 0
                || next.layouts.contains_key(&layout.id)
            {
                return Err("preset layout revision conflict".into());
            }
            layout.geometry()?;
            if next.layouts.len() >= 32 {
                return Err("layout capacity".into());
            }
            layout.revision = 1;
            next.layouts.insert(layout.id, layout);
        }
        if !next.layouts.contains_key(&p.layout) {
            return Err("preset layout missing".into());
        }
        p.revision = revision(next.presets.get(&p.id).map(|v| v.revision), expected)?;
        next.presets.insert(p.id, p.clone());
        if next.presets.len() > 32 {
            return Err("preset capacity".into());
        }
        self.commit(&mut state, next)?;
        Ok(p)
    }
    pub(crate) fn delete(&self, id: PresetId, expected: u64) -> Result<(), String> {
        let mut state = self.lock()?;
        let mut next = state.settings.clone();
        let p = next.presets.remove(&id).ok_or("unknown preset")?;
        revision(Some(p.revision), expected)?;
        if next.selected.is_some_and(|(active, _)| active == id) {
            next.selected = None;
        }
        self.commit(&mut state, next)
    }
}
#[cfg(windows)]
fn set_desired_edge_lanes(
    desired: &mut BTreeMap<NodeId, DesiredEdgeLanes>,
    peer: NodeId,
    lanes: DesiredEdgeLanes,
) -> Result<(), String> {
    if lanes.any() {
        if desired.len() >= 64 && !desired.contains_key(&peer) {
            return Err("Edge Flow preference capacity reached".into());
        }
        desired.insert(peer, lanes);
    } else {
        desired.remove(&peer);
    }
    Ok(())
}

#[cfg(windows)]
fn edge_peer_mode(peer: &capyio_core::NodeDescriptor) -> SurfaceMode {
    use capyio_display_transport::office_mode::sink_ids;
    let mode = crate::display_workflow::modes(peer).into_iter().next();
    let provisional = if peer.platform == capyio_core::Platform::Android {
        (480, 800)
    } else {
        (1280, 720)
    };
    SurfaceMode {
        surface: SurfaceRef {
            node: peer.id,
            surface: mode.map_or(peer.id.as_uuid(), |_| sink_ids().0.as_uuid()),
        },
        width_px: mode.map_or(provisional.0, |m| m.width),
        height_px: mode.map_or(provisional.1, |m| m.height),
        dpi: mode.map_or(96, |m| (m.scale_percent * 96 + 50) / 100),
        refresh_millihz: mode.map_or(60_000, |m| m.refresh_millihz),
    }
}

#[cfg(windows)]
fn layout_for_edge_flow(
    saved: Option<DeskLayout>,
    mut local: SurfaceMode,
    remote: SurfaceMode,
) -> Result<DeskLayout, String> {
    let mut layout = saved.unwrap_or_else(|| DeskLayout {
        id: local.surface.node.as_uuid(),
        revision: 0,
        anchor: local.surface,
        placements: Vec::new(),
        modes: vec![local],
        mirrors: Vec::new(),
    });
    if layout.anchor.node != local.surface.node {
        return Err("layout belongs to another desktop".into());
    }
    local.surface = layout.anchor;
    let anchor = layout
        .modes
        .iter_mut()
        .find(|m| m.surface == layout.anchor)
        .ok_or("missing primary display in layout")?;
    let mut changed = *anchor != local;
    *anchor = local;
    if !layout
        .placements
        .iter()
        .any(|p| p.target.node == remote.surface.node)
    {
        let geometry = layout.geometry()?;
        let height = geometry.dip[&layout.anchor].height;
        let target_height = (remote.height_px * 96 + remote.dpi / 2) / remote.dpi;
        let center = (height - target_height as i32) / 2;
        layout.modes.push(remote);
        layout.placements.push(Placement {
            anchor: layout.anchor,
            target: remote.surface,
            side: Side::Right,
            offset_dip: center,
        });
        if layout.geometry().is_err() {
            layout.placements.last_mut().unwrap().offset_dip = 0;
            layout.geometry().map_err(|e| {
                format!("no available right edge for this peer ({e}); adjust the desk layout")
            })?;
        }
        changed = true;
    }
    if changed {
        layout.revision = revision(Some(layout.revision), layout.revision)?;
    }
    layout.geometry()?;
    Ok(layout)
}

impl DesktopHost {
    #[cfg(windows)]
    pub(crate) fn edge_flow_lanes(
        &self,
        peer: NodeId,
        start: bool,
        clipboard_only: bool,
        pointer: Option<bool>,
        keyboard: Option<bool>,
    ) -> Result<Vec<String>, String> {
        self.edge_flow_in_session(peer, start, clipboard_only, None, pointer, keyboard)
    }

    #[cfg(windows)]
    pub(crate) fn edge_link_ready(&self, peer: NodeId) -> bool {
        self.control_links.lock().is_ok_and(|links| {
            links
                .get(&peer)
                .is_some_and(ControlLinkController::is_active)
        })
    }

    #[cfg(windows)]
    pub(crate) fn restore_edge_flow(
        &self,
        peer: NodeId,
        session: capyio_core::SessionId,
    ) -> Result<Vec<String>, String> {
        self.edge_flow_in_session(peer, true, false, Some(session), None, None)
    }

    #[cfg(windows)]
    fn edge_flow_in_session(
        &self,
        peer: NodeId,
        start: bool,
        clipboard_only: bool,
        session: Option<capyio_core::SessionId>,
        pointer: Option<bool>,
        keyboard: Option<bool>,
    ) -> Result<Vec<String>, String> {
        use capyio_edge_kvm::catalog::Kind;
        let mut state = self.workstation.lock()?;
        let snapshot = self
            .node
            .lock()
            .map_err(|_| "node lock poisoned")?
            .runtime
            .snapshot();
        let local = snapshot.local_node.id;
        if peer == local {
            return Err("请选择远端设备".into());
        }
        let related = |r: &Route| {
            (r.source.node_id == local && r.sink.node_id == peer
                || r.sink.node_id == local && r.source.node_id == peer)
                && Kind::of(r.source, true, &r.profile)
                    .is_some_and(|kind| !clipboard_only || kind == Kind::Clipboard)
                && Kind::of(r.sink, false, &r.profile).is_some()
                && matches!(r.state, RouteState::Active | RouteState::Starting)
        };
        let outbound_live = |kind: Kind| {
            snapshot.routes.iter().any(|r| {
                r.source.node_id == local
                    && r.sink.node_id == peer
                    && Kind::of(r.source, true, &r.profile) == Some(kind)
                    && matches!(r.state, RouteState::Active | RouteState::Starting)
            })
        };
        let target_lanes = if clipboard_only {
            DesiredEdgeLanes::default()
        } else if session.is_some() {
            let desired = self.workstation.desired_edge_lanes(peer);
            if !desired.any() {
                return Ok(Vec::new());
            }
            desired
        } else if pointer.is_some() || keyboard.is_some() {
            let prev = self.workstation.desired_edge_lanes(peer);
            DesiredEdgeLanes {
                pointer: pointer.unwrap_or(prev.pointer || outbound_live(Kind::Pointer)),
                keyboard: keyboard.unwrap_or(prev.keyboard || outbound_live(Kind::Keyboard)),
            }
        } else {
            DesiredEdgeLanes {
                pointer: start,
                keyboard: start,
            }
        };
        if !clipboard_only && session.is_none() {
            let mut desired = self
                .workstation
                .desired_edge_flow
                .lock()
                .map_err(|_| "Edge Flow preference lock poisoned")?;
            set_desired_edge_lanes(&mut desired, peer, target_lanes)?;
        }
        if clipboard_only && !start {
            let mut failures = Vec::new();
            for r in snapshot.routes.iter().filter(|r| related(r)) {
                if let Err(e) = self.stop_bound_route(r) {
                    failures.push(e);
                }
            }
            return if failures.is_empty() {
                Ok(vec![])
            } else {
                Err(failures.join(", "))
            };
        }
        if !clipboard_only {
            let mut failures = Vec::new();
            for r in snapshot.routes.iter().filter(|r| {
                r.source.node_id == local
                    && r.sink.node_id == peer
                    && matches!(r.state, RouteState::Active | RouteState::Starting)
                    && match Kind::of(r.source, true, &r.profile) {
                        Some(Kind::Pointer) => !target_lanes.pointer,
                        Some(Kind::Keyboard) => !target_lanes.keyboard,
                        _ => false,
                    }
            }) {
                if let Err(e) = self.stop_bound_route(r) {
                    failures.push(e);
                }
            }
            if !failures.is_empty() {
                return Err(failures.join(", "));
            }
            if !target_lanes.any() {
                return Ok(vec![]);
            }
        }
        if clipboard_only {
            if !self
                .workstation
                .input_settings(peer)?
                .clipboard_sync_enabled
            {
                return Err("请先启用此设备的剪贴板同步".into());
            }
        } else {
            let peer_node = snapshot
                .peers
                .iter()
                .find(|n| n.id == peer)
                .ok_or("peer catalog unavailable")?;
            let (_, primary, _) =
                capyio_windows_display::receiver::primary_mode().map_err(|e| e.to_string())?;
            let bounds =
                capyio_windows_input::kvm::DesktopBounds::query().map_err(str::to_string)?;
            let surface = SurfaceRef {
                node: local,
                surface: local.as_uuid(),
            };
            let local_mode = SurfaceMode {
                surface,
                width_px: bounds.width(),
                height_px: bounds.height(),
                dpi: bounds.dpi,
                refresh_millihz: primary.refresh_millihz,
            };
            let prior = state.settings.selected_layout();
            let layout =
                layout_for_edge_flow(prior.clone(), local_mode, edge_peer_mode(peer_node))?;
            if prior.as_ref() != Some(&layout) {
                let mut next = state.settings.clone();
                if next.layouts.len() >= 32 && !next.layouts.contains_key(&layout.id) {
                    return Err("layout capacity".into());
                }
                next.layouts.insert(layout.id, layout.clone());
                self.workstation.commit(&mut state, next)?;
            }
            if layout.anchor.node != local
                || !layout.geometry()?.crossings.iter().any(|c| {
                    (c.anchor == layout.anchor && c.target.node == peer)
                        || (c.target == layout.anchor && c.anchor.node == peer)
                })
            {
                return Err("设备没有与本机相邻的可穿越边缘".into());
            }
            let missing_keyboard = target_lanes.keyboard
                && !peer_node
                    .capabilities
                    .contains_key(&Kind::Keyboard.ids(false).0);
            let missing_pointer = target_lanes.pointer
                && !peer_node
                    .capabilities
                    .contains_key(&Kind::Pointer.ids(false).0);
            if session.is_none()
                && peer_node.platform == capyio_core::Platform::Android
                && (missing_keyboard || missing_pointer)
            {
                self.ensure_android_helper(peer)?;
            }
        }
        let clipboard_enabled = self
            .workstation
            .input_settings(peer)?
            .clipboard_sync_enabled;
        let mut created = Vec::new();
        let mut notices = Vec::new();
        for (kind, outgoing) in [
            (Kind::Keyboard, true),
            (Kind::Pointer, true),
            (Kind::Clipboard, true),
            (Kind::Clipboard, false),
        ] {
            // Clipboard lanes retain their independent publication and consent policy.
            if clipboard_only && kind != Kind::Clipboard
                || kind == Kind::Keyboard && !target_lanes.keyboard
                || kind == Kind::Pointer && !target_lanes.pointer
                || kind == Kind::Clipboard && (session.is_some() || !clipboard_enabled)
            {
                continue;
            }
            let port = |src: bool| {
                let (capability_id, port_id) = kind.ids(src);
                PortRef {
                    node_id: if src == outgoing { local } else { peer },
                    capability_id,
                    port_id,
                }
            };
            let intent = RouteIntent {
                source: port(true),
                sink: port(false),
                profile: kind.profile(),
                restore: if session.is_some() {
                    RestorePolicy::OnTrustedReconnect
                } else {
                    RestorePolicy::ManualOnly
                },
            };
            let trigger = if session.is_some() {
                IntentTrigger::Reconnect
            } else {
                IntentTrigger::Manual
            };
            if snapshot.routes.iter().any(|r| {
                related(r)
                    && r.source == intent.source
                    && r.sink == intent.sink
                    && session.is_none_or(|s| r.session_id == s)
            }) {
                continue;
            }
            let operation = MessageId::new();
            // The peer may publish its return Source after accepting the first byte lane.
            if !outgoing {
                let until = Instant::now() + Duration::from_secs(8);
                while Instant::now() < until
                    && self.node.lock().is_ok_and(|n| {
                        n.runtime
                            .validate_workstation_intent(&intent, IntentTrigger::Manual)
                            .is_err()
                    })
                {
                    thread::sleep(Duration::from_millis(100));
                }
            }
            let result = self
                .bound_workstation_request(intent.clone(), None, operation, trigger, session)
                .and_then(|r| {
                    if r.outcome == PreemptOutcome::Committed {
                        Ok(())
                    } else {
                        Err(crate::edge_routes::edge_admission_error(r.outcome).into())
                    }
                });
            match result {
                Ok(()) => created.push((RouteId::from_uuid(operation.as_uuid()), intent)),
                Err(e) if kind == Kind::Clipboard => notices.push(format!(
                    "剪贴板{}不可用 · {e}",
                    if outgoing { "发送" } else { "接收" }
                )),
                Err(e) => {
                    let mut reason = crate::edge_routes::summarize_edge_error(&e);
                    for (id, prior) in created.iter().rev() {
                        if let Err(cleanup) = self.stop_preset_route(*id, prior) {
                            reason.push_str(&format!(
                                "; cleanup: {}",
                                crate::edge_routes::summarize_edge_error(&cleanup)
                            ));
                        }
                    }
                    return Err(reason);
                }
            }
        }
        Ok(notices)
    }
    #[cfg(windows)]
    fn ensure_android_helper(&self, peer: NodeId) -> Result<(), String> {
        use capyio_edge_kvm::catalog::Kind;
        let sender = self
            .control_links
            .lock()
            .map_err(|_| "connection lock poisoned")?
            .get(&peer)
            .filter(|l| l.is_active())
            .ok_or("设备未连接")?
            .commands
            .clone();
        let until = Instant::now() + Duration::from_secs(10);
        let target = loop {
            let (tx, rx) = mpsc::channel();
            sender
                .try_send(ControlLinkCommand::InputHelperTarget(tx))
                .map_err(|_| "连接忙")?;
            if let Some(target) = rx
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| "USB 路径验证超时")??
            {
                break target;
            }
            if Instant::now() >= until {
                return Err("Android 输入端未就绪。在平板的设备中枢打开无障碍设置，启用 CapyIO 跨屏键鼠。旧版 Android 可使用已授权的 USB 输入助手。".into());
            }
            thread::sleep(Duration::from_millis(150));
        };
        capyio_transport::usb::start_input_helper(&target)
            .map_err(|e| format!("无法启动 Android 输入助手 · {e}"))?;
        let until = Instant::now() + Duration::from_secs(12);
        while Instant::now() < until {
            if self.node.lock().is_ok_and(|n| {
                n.runtime.snapshot().peers.iter().any(|p| {
                    p.id == peer && p.capabilities.contains_key(&Kind::Keyboard.ids(false).0)
                })
            }) {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(150));
        }
        Err("Android 助手未报告可用，请检查系统对输入注入的支持".into())
    }
    pub(super) fn start_personal_capability(
        &self,
        peer: NodeId,
        cap: CapabilityId,
    ) -> Result<bool, String> {
        let trusted = self.workstation.store.load_v2().is_ok_and(|d| {
            d.peer(peer)
                .is_some_and(|p| p.active() && p.trusted_personal)
        });
        if !trusted {
            return Ok(false);
        }
        let intent = {
            let state = self.node.lock().map_err(|_| "node state lock poisoned")?;
            let snapshot = state.runtime.snapshot();
            let capability = snapshot
                .peers
                .iter()
                .find(|p| p.id == peer)
                .and_then(|p| p.capabilities.get(&cap))
                .ok_or("remote capability unavailable")?;
            if capability.class == capyio_core::CapabilityClass::Speaker {
                return Ok(false);
            }
            use capyio_windows_service::AudioRouteDirection;
            use remote_resource_contract::Kind;
            let (local_ids, remote_source, profile) =
                match remote_resource_contract::kind(capability) {
                    Some(Kind::Microphone) => (
                        native_audio_route::endpoint(AudioRouteDirection::Microphone),
                        true,
                        capyio_core::ProfileId::audio_frames_v1(),
                    ),
                    Some(Kind::Speaker) => (
                        native_audio_route::endpoint(AudioRouteDirection::Speaker),
                        false,
                        capyio_core::ProfileId::audio_frames_v1(),
                    ),
                    Some(Kind::Camera) => (
                        camera_route::sink(),
                        true,
                        capyio_core::ProfileId::video_frames_v1(),
                    ),
                    Some(Kind::Touchpad) => (
                        touchpad_data::sink(),
                        true,
                        capyio_core::ProfileId::touchpad_frames_v1(),
                    ),
                    None => return Ok(false),
                };
            let direction = if remote_source {
                PortDirection::Source
            } else {
                PortDirection::Sink
            };
            let mut ports = capability
                .ports
                .values()
                .filter(|p| p.profile == profile && p.direction == direction);
            let port = ports.next().ok_or("remote port unavailable")?;
            if ports.next().is_some() {
                return Err("choose an exact remote port".into());
            }
            let local = PortRef {
                node_id: snapshot.local_node.id,
                capability_id: local_ids.0,
                port_id: local_ids.1,
            };
            let remote = PortRef {
                node_id: peer,
                capability_id: cap,
                port_id: port.id,
            };
            let (source, sink) = if remote_source {
                (remote, local)
            } else {
                (local, remote)
            };
            let now = unix_now_ms()?;
            if snapshot.routes.iter().any(|r| {
                r.source == source
                    && r.sink == sink
                    && matches!(r.state, RouteState::Starting | RouteState::Active)
                    && state
                        .runtime
                        .route_port_lease_claim(r.id, local)
                        .is_some_and(|c| c.expires_at_ms > now)
            }) {
                return Ok(true);
            }
            RouteIntent {
                source,
                sink,
                profile,
                restore: RestorePolicy::ManualOnly,
            }
        };
        match self
            .workstation_request(intent, None, MessageId::new(), IntentTrigger::Manual)?
            .outcome
        {
            PreemptOutcome::Committed => Ok(true),
            // A peer without reciprocal personal trust keeps its explicit per-use consent flow.
            PreemptOutcome::Denied => Ok(false),
            outcome => Err(format!("personal route admission: {outcome:?}")),
        }
    }

    pub(crate) fn preempt_remote_capability(
        &self,
        intent: RouteIntent,
        expected: Option<u64>,
        operation: MessageId,
    ) -> Result<PreemptResult, String> {
        self.workstation_request(intent, expected, operation, IntentTrigger::Manual)
    }
    pub(crate) fn save_preset(
        &self,
        preset: WorkstationPreset,
        expected: u64,
        layout_draft: Option<DeskLayout>,
    ) -> Result<WorkstationPreset, String> {
        preset.validate()?;
        let previous = self
            .workstation
            .presets()?
            .into_iter()
            .find(|old| old.id == preset.id && old.revision == expected);
        {
            let state = self.node.lock().map_err(|_| "node lock poisoned")?;
            for intent in preset
                .routes
                .iter()
                .filter(|i| i.restore == RestorePolicy::OnTrustedReconnect)
            {
                if !previous
                    .as_ref()
                    .is_some_and(|old| old.routes.contains(intent))
                {
                    state
                        .runtime
                        .validate_workstation_intent(intent, IntentTrigger::Reconnect)
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        self.workstation.save_preset(preset, expected, layout_draft)
    }
    fn workstation_request(
        &self,
        intent: RouteIntent,
        fence: Option<u64>,
        operation: MessageId,
        trigger: IntentTrigger,
    ) -> Result<PreemptResult, String> {
        self.bound_workstation_request(intent, fence, operation, trigger, None)
    }
    pub(super) fn bound_workstation_request(
        &self,
        intent: RouteIntent,
        fence: Option<u64>,
        operation: MessageId,
        trigger: IntentTrigger,
        session: Option<capyio_core::SessionId>,
    ) -> Result<PreemptResult, String> {
        let local = {
            let state = self.node.lock().map_err(|_| "Node state lock poisoned")?;
            state
                .runtime
                .validate_workstation_intent(&intent, trigger)
                .map_err(|e| e.to_string())?;
            state.runtime.snapshot().local_node.id
        };
        let peer = if intent.source.node_id == local {
            intent.sink.node_id
        } else if intent.sink.node_id == local {
            intent.source.node_id
        } else {
            return Err("preset does not reference a local endpoint".into());
        };
        let commands = self
            .control_links
            .lock()
            .map_err(|_| "control links poisoned")?
            .get(&peer)
            .filter(|c| c.is_active())
            .ok_or("peer offline")?
            .commands
            .clone();
        let (reply, wait) = mpsc::channel();
        commands
            .try_send(ControlLinkCommand::Workstation {
                session,
                intent,
                fence,
                operation,
                trigger,
                reply,
            })
            .map_err(|_| "peer worker busy")?;
        wait.recv_timeout(ROUTE_COMMAND_TIMEOUT)
            .map_err(|_| "preemption response pending")?
    }
    fn stop_preset_route(&self, id: RouteId, intent: &RouteIntent) -> Result<(), String> {
        let node = self.node.lock().map_err(|_| "node lock poisoned")?;
        let r = node.runtime.route(id).map_err(|e| e.to_string())?;
        if r.source != intent.source || r.sink != intent.sink || r.profile != intent.profile {
            return Err("preset route identity changed".into());
        }
        let route = r.clone();
        drop(node);
        self.stop_bound_route(&route)
    }

    pub(super) fn stop_bound_route(&self, route: &Route) -> Result<(), String> {
        if matches!(
            route.state,
            RouteState::Stopped | RouteState::Offline | RouteState::Failed
        ) {
            return Ok(());
        }
        let peer = self
            .node
            .lock()
            .map_err(|_| "node lock poisoned")?
            .runtime
            .session(route.session_id)
            .map_err(|e| e.to_string())?
            .remote_node_id;
        let workers = self
            .control_links
            .lock()
            .map_err(|_| "control links poisoned")?;
        let worker = workers
            .get(&peer)
            .filter(|l| l.is_active())
            .ok_or("peer offline")?
            .commands
            .clone();
        drop(workers);
        let (reply, wait) = mpsc::channel();
        worker
            .try_send(ControlLinkCommand::StopBoundRoute {
                route: route.id,
                reply,
            })
            .map_err(|_| "peer worker busy")?;
        wait.recv_timeout(ROUTE_COMMAND_TIMEOUT)
            .map_err(|_| "stop pending")?
    }
    pub(crate) fn stop_all_media(&self) -> Result<(), String> {
        // Serialize with preset switches so a partially applied preset cannot
        // start another media Route after this command snapshots live bindings.
        let _operation = self.workstation.lock()?;
        let routes = self
            .node
            .lock()
            .map_err(|_| "node lock poisoned")?
            .runtime
            .snapshot()
            .routes;
        let mut errors = Vec::new();
        for route in routes.iter().filter(|route| {
            matches!(
                route.state,
                RouteState::Draft
                    | RouteState::Prepared
                    | RouteState::Starting
                    | RouteState::Active
                    | RouteState::Stopping
            ) && matches!(
                route.profile.name.as_str(),
                "capyio.audio.frames" | "capyio.video.frames" | "capyio.display.frames"
            )
        }) {
            if let Err(error) = self.stop_bound_route(route) {
                errors.push(error);
            }
        }
        let mut receivers = self
            .android_receivers
            .lock()
            .map_err(|_| "camera lock poisoned")?;
        for action in receivers.actions().into_iter().filter(|action| {
            matches!(
                action.id,
                "capyio.quick-action.android-camera-receiver"
                    | "capyio.quick-action.android-system-camera"
            ) && action.available_operations.contains(&"stop")
        }) {
            if let Err(error) =
                receivers.invoke(action.id, quick_actions::QuickActionOperation::Stop)
            {
                errors.push(error);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }
    pub(crate) fn apply_preset(
        &self,
        id: PresetId,
        expected: u64,
        operation: MessageId,
        trigger: IntentTrigger,
    ) -> Result<Vec<IntentResult>, String> {
        let mut state = self.workstation.lock()?;
        if let Some((_, prior, rev, t, result)) = state.completed.iter().find(|x| x.0 == operation)
        {
            return if (*prior, *rev, *t) == (id, expected, trigger) {
                Ok(result.clone())
            } else {
                Err("operation id reused".into())
            };
        }
        let p = state
            .settings
            .presets
            .get(&id)
            .filter(|p| p.revision == expected)
            .cloned()
            .ok_or("preset revision conflict")?;
        if trigger != IntentTrigger::Manual && state.settings.selected != Some((id, expected)) {
            return Err("automatic restore requires selected preset revision".into());
        }
        let mut results = Vec::new();
        // Automatic restore may add opted-in routes only. Manual preset switches
        // release exact previous bindings before reserving conflicting local endpoints.
        if trigger == IntentTrigger::Manual {
            // Rebuild ownership of routes restored by the connection worker after
            // a daemon restart, using the selected revision and exact live personal grants.
            if let Some((prior, rev)) = state.settings.selected
                && let Some(preset) = state
                    .settings
                    .presets
                    .get(&prior)
                    .filter(|p| p.revision == rev)
                    .cloned()
            {
                let node = self.node.lock().map_err(|_| "node state lock poisoned")?;
                for session in node.runtime.snapshot().sessions {
                    for (id, _, live) in node.runtime.personal_routes(session.id) {
                        if let Some(i) = preset.routes.iter().find(|i| {
                            i.source == live.source
                                && i.sink == live.sink
                                && i.profile == live.profile
                        }) {
                            state.managed.insert(id, i.clone());
                        }
                    }
                }
            }
            let obsolete: Vec<_> = state
                .managed
                .iter()
                .filter(|(_, prior)| {
                    !p.routes.iter().any(|i| {
                        i.source == prior.source
                            && i.sink == prior.sink
                            && i.profile == prior.profile
                    })
                })
                .map(|(id, i)| (*id, i.clone()))
                .collect();
            for (id, intent) in obsolete {
                let status = match self.stop_preset_route(id, &intent) {
                    Ok(()) => {
                        state.managed.remove(&id);
                        "removed".into()
                    }
                    Err(e) => e,
                };
                results.push(IntentResult {
                    intent,
                    status,
                    route: Some(id),
                    owner_fence: None,
                });
            }
        }
        for intent in p.routes {
            let mut result = IntentResult {
                intent: intent.clone(),
                status: String::new(),
                owner_fence: None,
                route: None,
            };
            let current = (|| {
                let node = self.node.lock().map_err(|_| "Node state lock poisoned")?;
                node.runtime
                    .validate_workstation_intent(&intent, trigger)
                    .map_err(|e| e.to_string())?;
                let now = unix_now_ms()?;
                let local = node.runtime.snapshot().local_node.id;
                Ok::<_, String>(node.runtime.snapshot().routes.into_iter().find(|r| {
                    r.source == intent.source
                        && r.sink == intent.sink
                        && r.profile == intent.profile
                        && matches!(r.state, RouteState::Starting | RouteState::Active)
                        && matches!(r.authorization,AuthorizationState::Authorized{expires_at_ms:Some(t)} if t>now)
                        && node.runtime.session(r.session_id).is_ok_and(|s|s.state==capyio_core::SessionState::Ready)
                        && node.runtime.route_port_lease_claim(r.id,if r.source.node_id==local {r.source}else{r.sink}).is_some_and(|c|c.expires_at_ms>now)
                }))
            })();
            match current {
                Ok(Some(route)) => {
                    result.status = "reused".into();
                    result.route = Some(route.id);
                }
                Err(e) => result.status = e,
                Ok(None) => match self.workstation_request(intent, None, MessageId::new(), trigger)
                {
                    Ok(r) => {
                        result.status = format!("{:?}", r.outcome);
                        result.owner_fence = Some(r.owner_fence);
                        if r.outcome == PreemptOutcome::Committed {
                            result.route = Some(r.new_route_id);
                        }
                    }
                    Err(e) => result.status = e,
                },
            }
            if let Some(id) = result.route {
                state.managed.insert(id, result.intent.clone());
            }
            results.push(result);
        }
        let mut next = state.settings.clone();
        next.selected = Some((id, expected));
        self.workstation.commit(&mut state, next)?;
        if state.completed.len() == 64 {
            state.completed.pop_front();
        }
        state
            .completed
            .push_back((operation, id, expected, trigger, results.clone()));
        Ok(results)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    fn mode(node: NodeId, width_px: u32, height_px: u32, dpi: u32) -> SurfaceMode {
        SurfaceMode {
            surface: SurfaceRef {
                node,
                surface: node.as_uuid(),
            },
            width_px,
            height_px,
            dpi,
            refresh_millihz: 60_000,
        }
    }

    #[test]
    fn enabling_edge_flow_creates_centered_right_placement_and_keeps_saved_sides() {
        let primary = mode(NodeId::new(), 5120, 2160, 240);
        let peer = mode(NodeId::new(), 3040, 1904, 192);
        let mut layout = layout_for_edge_flow(None, primary, peer).unwrap();
        assert_eq!(layout.revision, 1);
        assert_eq!(layout.placements[0].side, Side::Right);
        assert_eq!(layout.placements[0].offset_dip, -44);
        assert_eq!(layout.geometry().unwrap().pixels[&peer.surface].x, 5120);
        for side in [Side::Left, Side::Top, Side::Bottom, Side::Right] {
            layout.placements[0].side = side;
            assert_eq!(
                layout_for_edge_flow(Some(layout.clone()), primary, peer).unwrap(),
                layout
            );
        }
    }

    #[test]
    fn desired_edge_flow_survives_session_change_and_explicit_disable_removes_it() {
        let peer = NodeId::new();
        let mut desired = BTreeMap::new();
        set_desired_edge_lanes(
            &mut desired,
            peer,
            DesiredEdgeLanes {
                pointer: true,
                keyboard: false,
            },
        )
        .unwrap();
        let mut old = crate::edge_routes::RestoreAttempt::default();
        assert!(
            desired.get(&peer).is_some_and(|l| l.pointer && !l.keyboard) && old.claim(true, true)
        );
        let mut reconnect = crate::edge_routes::RestoreAttempt::default();
        assert!(desired.get(&peer).is_some_and(|l| l.any()) && reconnect.claim(true, true));
        set_desired_edge_lanes(&mut desired, peer, DesiredEdgeLanes::default()).unwrap();
        assert!(!desired.contains_key(&peer));
    }

    #[test]
    fn user_settings_survive_restart_and_reject_stale_revisions() {
        let root = std::env::temp_dir().join(format!("capyio-workstation-{}", LayoutId::new_v4()));
        let user = WindowsPairingStore::open_v2(&root).unwrap();
        let node = Arc::new(Mutex::new(DesktopNodeState::fixture().unwrap()));
        let a = SurfaceRef {
            node: NodeId::new(),
            surface: LayoutId::new_v4(),
        };
        let layout = DeskLayout {
            id: LayoutId::new_v4(),
            revision: 0,
            anchor: a,
            placements: vec![],
            mirrors: vec![],
            modes: vec![SurfaceMode {
                surface: a,
                width_px: 1920,
                height_px: 1080,
                dpi: 96,
                refresh_millihz: 60_000,
            }],
        };
        let desk = WorkstationStore::open(user.clone(), &node).unwrap();
        let layout = desk.save_layout(layout, 0).unwrap();
        assert!(desk.save_layout(layout.clone(), 0).is_err());
        let preset = WorkstationPreset {
            id: PresetId::new_v4(),
            revision: 0,
            name: "Desk".into(),
            layout: layout.id,
            routes: vec![],
        };
        let preset = desk.save_preset(preset, 0, None).unwrap();
        let mut captured = layout.clone();
        captured.id = LayoutId::new_v4();
        captured.revision = 0;
        let mut bundled = preset.clone();
        bundled.layout = captured.id;
        assert!(
            desk.save_preset(bundled.clone(), 0, Some(captured.clone()))
                .is_err()
        );
        assert!(desk.layout(captured.id).unwrap().is_none());
        bundled.id = PresetId::new_v4();
        bundled.revision = 0;
        let bundled = desk
            .save_preset(bundled, 0, Some(captured.clone()))
            .unwrap();
        captured.revision = 1;
        drop(desk);
        let reopened = WorkstationStore::open(user, &node).unwrap();
        assert_eq!(reopened.layout(layout.id).unwrap(), Some(layout));
        assert_eq!(reopened.layout(captured.id).unwrap(), Some(captured));
        assert!(reopened.presets().unwrap().contains(&bundled));
        reopened.delete(bundled.id, bundled.revision).unwrap();
        assert!(reopened.delete(preset.id, 0).is_err());
        reopened.delete(preset.id, preset.revision).unwrap();
        assert!(reopened.presets().unwrap().is_empty());
        drop(reopened);
        std::fs::remove_dir_all(root).unwrap();
    }
}
