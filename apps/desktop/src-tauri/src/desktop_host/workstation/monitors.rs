use super::*;
use capyio_core::{
    AuthorizationState, Problem, ProblemCategory, ProblemId, ProblemSeverity, ProfileId, StreamId,
};
use capyio_windows_service::delegation::{
    BrokerBinding, MonitorClient, MonitorMode, MonitorOp, MonitorTarget, STALE_MONITOR_LEASE,
};

pub(super) struct Supervisor {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}
type Desired = (BrokerBinding, MonitorMode, Rect);
struct Target {
    binding: BrokerBinding,
    target: MonitorTarget,
    rect: Rect,
}
#[derive(Default)]
struct Desktop {
    pipe: Option<MonitorClient>,
    live: BTreeMap<RouteId, Target>,
    uncertain: BTreeMap<RouteId, BrokerBinding>,
}
#[derive(Clone, Default)]
pub(crate) struct DisplayTargets(Arc<Mutex<Desktop>>);
impl DisplayTargets {
    pub(crate) fn get(&self, route: &Route) -> Result<Option<MonitorTarget>, String> {
        let desktop = self
            .0
            .lock()
            .map_err(|_| "display topology lock poisoned")?;
        Ok(desktop
            .live
            .get(&route.id)
            .filter(|h| h.binding.epoch == route.epoch && h.binding.session == route.session_id)
            .map(|h| h.target))
    }
    pub(crate) fn release(&self, id: RouteId) -> Result<(), String> {
        let mut desktop = self
            .0
            .lock()
            .map_err(|_| "display topology lock poisoned")?;
        let op = if let Some(h) = desktop.live.get(&id) {
            MonitorOp::Remove {
                lease: h.target.lease,
            }
        } else if let Some(&binding) = desktop.uncertain.get(&id) {
            MonitorOp::RemoveBinding { binding }
        } else {
            return Ok(());
        };
        if desktop.pipe.as_ref().is_none_or(|p| !p.connected()) {
            desktop.pipe = Some(MonitorClient::connect()?);
        }
        let result = desktop
            .pipe
            .as_mut()
            .expect("connected monitor broker")
            .apply(op);
        match result {
            Err(e) if e != STALE_MONITOR_LEASE => Err(e),
            _ => {
                desktop.live.remove(&id);
                desktop.uncertain.remove(&id);
                Ok(())
            }
        }
    }
}
impl Desktop {
    fn desired(&self, state: &DesktopNodeState, layout: &DeskLayout) -> BTreeMap<RouteId, Desired> {
        let mut desired = BTreeMap::new();
        let mut layout = layout.clone();
        let snapshot = state.runtime.snapshot();
        update_display_modes(&mut layout, &snapshot.routes);
        let Ok(geometry) = layout.geometry() else {
            return desired;
        };
        let local = &snapshot.local_node;
        let now = unix_now_ms().unwrap_or(u64::MAX);
        if layout.anchor.node != local.id {
            return desired;
        }
        for route in &snapshot.routes {
            if route.profile != ProfileId::display_frames_v1()
                || route.source.node_id != local.id
                || !matches!(route.state, RouteState::Starting | RouteState::Active)
                || !matches!(route.authorization, AuthorizationState::Authorized{expires_at_ms:Some(t)} if t>now)
                || state
                    .runtime
                    .route_port_lease_claim(route.id, route.source)
                    .is_none_or(|c| c.expires_at_ms <= now)
                || local
                    .capabilities
                    .get(&route.source.capability_id)
                    .is_none_or(|c| {
                        c.class != CapabilityClass::Display
                            || c.adapter_instance_id
                                != capyio_display_transport::office_mode::adapter().id
                    })
            {
                continue;
            }
            let surface = SurfaceRef {
                node: route.sink.node_id,
                surface: route.sink.capability_id.as_uuid(),
            };
            let Some(&rect) = geometry.pixels.get(&surface) else {
                continue;
            };
            let Some(mode) = layout.modes.iter().find(|m| m.surface == surface) else {
                continue;
            };
            let fence = state.runtime.owner_fence(route.source);
            if fence == 0 {
                continue;
            }
            let stream = self
                .live
                .get(&route.id)
                .filter(|h| h.binding.epoch == route.epoch && h.binding.owner_fence == fence)
                .map_or_else(StreamId::new, |h| h.binding.stream);
            let binding = BrokerBinding {
                session: route.session_id,
                route: route.id,
                stream,
                epoch: route.epoch,
                owner_fence: fence,
            };
            let mode = MonitorMode {
                width: rect.width as u32,
                height: rect.height as u32,
                refresh_millihz: mode.refresh_millihz,
            };
            desired.insert(route.id, (binding, mode, rect));
        }
        desired
    }

    fn reconcile(&mut self, desired: &BTreeMap<RouteId, Desired>) -> BTreeMap<RouteId, String> {
        if desired.is_empty() && self.live.is_empty() && self.uncertain.is_empty() {
            self.pipe = None;
            return BTreeMap::new();
        }
        if self.pipe.is_none() {
            match MonitorClient::connect() {
                Ok(pipe) => self.pipe = Some(pipe),
                Err(error) => return desired.keys().map(|&id| (id, error.clone())).collect(),
            }
        }
        let pipe = self.pipe.as_mut().expect("connected monitor broker");
        let mut failures = BTreeMap::new();
        for (&id, &binding) in &self.uncertain.clone() {
            // An ambiguous add may own a driver slot even though the client never got its lease.
            match pipe.apply(MonitorOp::RemoveBinding { binding }) {
                Err(e) if e != STALE_MONITOR_LEASE => {
                    failures.insert(id, e);
                }
                _ => {
                    self.uncertain.remove(&id);
                }
            }
        }
        for id in self.live.keys().copied().collect::<Vec<_>>() {
            let held = &self.live[&id];
            if desired.get(&id).is_none_or(|(binding, _, _)| {
                binding != &held.binding
                    && !(binding.session == held.binding.session
                        && binding.owner_fence == held.binding.owner_fence
                        && held.binding.epoch.checked_add(1) == Some(binding.epoch))
            }) {
                match pipe.apply(MonitorOp::Remove {
                    lease: held.target.lease,
                }) {
                    Ok(_) => {
                        self.live.remove(&id);
                    }
                    Err(error) if error == STALE_MONITOR_LEASE => {
                        // The broker owns cleanup of expired leases independently of this connection.
                        self.live.remove(&id);
                    }
                    Err(error) => {
                        failures.insert(id, error);
                    }
                }
            }
        }
        let mut changes = Vec::new();
        for (&id, &(binding, mode, rect)) in desired {
            if failures.contains_key(&id) {
                continue;
            }
            let previous = self.live.get(&id);
            let op = match previous {
                Some(held) if held.target.mode == mode && held.binding == binding => {
                    MonitorOp::Renew {
                        lease: held.target.lease,
                    }
                }
                Some(held) => MonitorOp::Reconfigure {
                    next_binding: (held.binding != binding).then_some(binding),
                    lease: held.target.lease,
                    mode,
                },
                None => MonitorOp::Create { binding, mode },
            };
            if previous.is_none() {
                self.uncertain.insert(id, binding);
            }
            match pipe.apply(op) {
                Ok(target) => {
                    self.uncertain.remove(&id);
                    if previous.is_none_or(|h| h.rect != rect || h.target.mode != mode)
                        || target.recreated
                    {
                        changes.push((id, target.lease, rect));
                    }
                    self.live.insert(
                        id,
                        Target {
                            binding,
                            target,
                            rect,
                        },
                    );
                }
                Err(error) => {
                    failures.insert(id, error);
                }
            }
        }
        // Submit only changed surfaces. CCD reads untouched targets from the
        // current desktop so an independent Windows layout edit is preserved.
        if !changes.is_empty() {
            let positions: Vec<_> = changes
                .iter()
                .map(|&(_, lease, rect)| (lease, rect))
                .collect();
            if let Err(error) = pipe.position(&positions) {
                failures.extend(changes.iter().map(|(id, _, _)| (*id, error.clone())));
            }
        }
        if !pipe.connected() {
            for &id in desired.keys() {
                failures
                    .entry(id)
                    .or_insert_with(|| "monitor broker disconnected".into());
            }
            self.pipe = None;
        }
        failures
    }
}

fn update_display_modes(layout: &mut DeskLayout, routes: &[Route]) -> bool {
    use capyio_display_transport::office_mode::OfficeMode;
    let mut changed = false;
    for r in routes.iter().filter(|r| {
        r.source.node_id == layout.anchor.node
            && matches!(r.state, RouteState::Starting | RouteState::Active)
    }) {
        let Some(mode) = r
            .selected_format
            .as_ref()
            .and_then(|f| OfficeMode::parse(&r.profile, f))
        else {
            continue;
        };
        let surface = SurfaceRef {
            node: r.sink.node_id,
            surface: r.sink.capability_id.as_uuid(),
        };
        if let Some(m) = layout.modes.iter_mut().find(|m| m.surface == surface) {
            let next = SurfaceMode {
                surface,
                width_px: mode.width,
                height_px: mode.height,
                dpi: (mode.scale_percent * 96 + 50) / 100,
                refresh_millihz: mode.refresh_millihz,
            };
            if *m != next {
                *m = next;
                changed = true;
            }
        }
    }
    changed
}

fn supervise(
    node: Arc<Mutex<DesktopNodeState>>,
    layout: Arc<Mutex<Option<DeskLayout>>>,
    channel: mpsc::Receiver<()>,
    state_store: Arc<Mutex<State>>,
    user: WindowsPairingStore,
) {
    let Ok(targets) = node.lock().map(|state| state.display_targets.clone()) else {
        return;
    };
    while matches!(
        channel.recv_timeout(Duration::from_secs(1)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ) {
        // Commit the latest oriented geometry with the same revision/CAS lock as UI edits.
        if let Ok(mut store) = state_store.lock()
            && let Ok(n) = node.lock()
            && let Some(mut l) = store.settings.selected_layout()
        {
            let routes = n.runtime.snapshot().routes;
            drop(n);
            if update_display_modes(&mut l, &routes)
                && l.geometry().is_ok()
                && let Some(rev) = l.revision.checked_add(1)
            {
                l.revision = rev;
                let mut next = store.settings.clone();
                next.layouts.insert(l.id, l.clone());
                if serde_json::to_vec(&next)
                    .is_ok_and(|b| user.save_workstation_settings(&b).is_ok())
                {
                    store.settings = next;
                    if let Ok(mut active) = layout.lock() {
                        *active = Some(l);
                    }
                }
            }
        }
        let Ok(committed) = layout.lock().map(|l| l.clone()) else {
            break;
        };
        let Ok(mut desktop) = targets.0.lock() else {
            break;
        };
        let desired = match committed {
            Some(l) => match node.lock() {
                Ok(state) => desktop.desired(&state, &l),
                Err(_) => break,
            },
            None => BTreeMap::new(),
        };
        for (id, reason) in desktop.reconcile(&desired) {
            let Some((binding, _, _)) = desired.get(&id) else {
                continue;
            };
            let Ok(mut state) = node.lock() else { return };
            if state
                .runtime
                .route(id)
                .is_ok_and(|r| r.epoch == binding.epoch)
            {
                let _ = state.runtime.report_route_offline(
                    id,
                    Problem {
                        id: ProblemId::new(),
                        code: "CAPY.DISPLAY.LAYOUT_FAILED".into(),
                        category: ProblemCategory::Adapter,
                        severity: ProblemSeverity::Error,
                        retryable: true,
                        related_node: None,
                        related_route: Some(id),
                        related_adapter: None,
                        human_message: "The interactive display layout could not be applied".into(),
                        technical_detail: Some(reason),
                    },
                );
            }
        }
    }
    if let Ok(mut desktop) = targets.0.lock() {
        desktop.reconcile(&BTreeMap::new());
        desktop.pipe.take();
    }
}
impl Supervisor {
    pub(super) fn start(
        node: Arc<Mutex<DesktopNodeState>>,
        layout: Arc<Mutex<Option<DeskLayout>>>,
        state_store: Arc<Mutex<State>>,
        user: WindowsPairingStore,
    ) -> Result<Self, String> {
        let (stop, channel) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("capyio-desktop-topology".into())
            .spawn(move || supervise(node, layout, channel, state_store, user))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}
impl Drop for Supervisor {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(worker) = self.thread.take() {
            let _ = worker.join();
        }
    }
}
