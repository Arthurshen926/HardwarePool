//! Per-session office display workers. Device acquisition, draining and joins happen outside the Node lock.
use super::*;
use capyio_control_link::media::Delivery;
use capyio_core::{Problem, ProblemCategory, ProblemId, ProblemSeverity, SessionState, StreamId};
use capyio_display_transport::office_mode::OfficeMode;
use capyio_windows_display::{
    IddMonitorIdentity, IddMonitorMode, SudoVdaConnectedMonitor,
    office_sender::{self, EncoderMode},
};

#[derive(Default)]
pub(super) struct Coordinator {
    entries: BTreeMap<RouteId, Entry>,
    tablet: Option<TabletDisplay>,
    pending: Option<capyio_protocol::v2::DisplayUseRequest>,
}
struct TabletDisplay {
    operation: Vec<u8>,
    cancel: Arc<AtomicBool>,
    worker: JoinHandle<()>,
    route: Arc<Mutex<Option<RouteId>>>,
}
struct Entry {
    epoch: u64,
    revoke: Arc<AtomicBool>,
    ready: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<(), String>>>,
    deadline: Instant,
}
type Node = Arc<Mutex<DesktopNodeState>>;
impl Coordinator {
    pub(super) fn adopt(&mut self, r: &Route) -> Result<(), String> {
        if self.entries.len() >= 8 || self.entries.contains_key(&r.id) {
            return Err("display worker capacity".into());
        }
        r.selected_format
            .as_ref()
            .and_then(|f| OfficeMode::parse(&r.profile, f))
            .ok_or("invalid negotiated display mode")?;
        self.entries.insert(
            r.id,
            Entry {
                epoch: r.epoch,
                revoke: Default::default(),
                ready: Default::default(),
                worker: None,
                deadline: Instant::now() + Duration::from_secs(20),
            },
        );
        Ok(())
    }
    pub(super) fn owns(&self, id: RouteId) -> bool {
        self.entries.contains_key(&id)
    }
    pub(super) fn drain(&mut self, id: RouteId, node: &Node) -> Result<(), String> {
        let Some(entry) = self.entries.get_mut(&id) else {
            return Ok(());
        };
        entry.revoke.store(true, Ordering::Release);
        if let Some(worker) = entry.worker.take() {
            let _ = worker.join();
        }
        let targets = {
            let mut n = node.lock().map_err(|_| "node lock poisoned")?;
            n.mirror_picks.remove(&id);
            n.display_targets.clone()
        };
        targets.release(id)?;
        self.entries.remove(&id);
        Ok(())
    }
    pub(super) fn shutdown(&mut self, link: &mut CatalogControlLink, node: &Node) {
        if let Some(job) = self.tablet.take() {
            job.cancel.store(true, Ordering::Release);
        }
        for id in self.entries.keys().copied().collect::<Vec<_>>() {
            link.fence_route_media(id);
            let _ = self.drain(id, node);
        }
    }
    pub(super) fn tick(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Node,
        dial: &ResolvedControlDial,
    ) {
        if let Some(request) = link.take_display_request() {
            if request.cancel {
                if self
                    .pending
                    .as_ref()
                    .is_some_and(|p| p.operation == request.operation)
                {
                    self.pending = None;
                }
                if let Some(job) = &mut self.tablet
                    && job.operation == request.operation
                {
                    job.cancel.store(true, Ordering::Release);
                    let route = job.route.lock().ok().and_then(|mut id| id.take());
                    if let Some(route) = route
                        && let Some(host) = node.lock().ok().and_then(|n| n.display_host.upgrade())
                    {
                        job.worker = thread::spawn(move || {
                            let _ = host.stop_display(Some(route));
                        });
                    }
                }
            } else {
                self.pending = Some(request);
            }
        }
        if self
            .tablet
            .as_ref()
            .is_none_or(|job| job.worker.is_finished())
            && let Some(r) = self.pending.take()
            && controller_permission::personal(dial)
            && let Some(host) = node.lock().ok().and_then(|n| n.display_host.upgrade())
        {
            let peer = link.peer_node_id();
            let session = link.session_id();
            let cancel = Arc::new(AtomicBool::new(false));
            let route = Arc::new(Mutex::new(None));
            let cancelled = cancel.clone();
            let created = route.clone();
            let worker = thread::Builder::new()
                .name("capyio-peer-display-request".into())
                .spawn(move || {
                    let request = display_workflow::DisplayIntent {
                        peer_node_id: peer,
                        width: r.width,
                        height: r.height,
                        refresh_millihertz: r.refresh_millihz,
                        bitrate_kbps: 48000,
                        automatic: Some(r.width == 0),
                        mirror: r.mirror,
                    };
                    if let Ok(id) = host.start_display_in_session(request, Some(session)) {
                        let mut slot = created.lock().unwrap();
                        if cancelled.load(Ordering::Acquire) {
                            drop(slot);
                            let _ = host.stop_display(Some(id));
                        } else {
                            *slot = Some(id);
                        }
                    }
                });
            if let Ok(worker) = worker {
                self.tablet = Some(TabletDisplay {
                    operation: r.operation,
                    cancel,
                    route,
                    worker,
                });
            }
        }
        while let Some((id, epoch, ack)) = link.take_display_turn() {
            if ack {
                continue;
            }
            let Some(e) = self.entries.get_mut(&id).filter(|e| e.epoch == epoch) else {
                continue;
            };
            let Ok(now) = unix_now_ms() else { continue };
            let rotated = {
                let Ok(mut state) = node.lock() else { return };
                if !state
                    .runtime
                    .route(id)
                    .is_ok_and(|r| r.sink.node_id == link.peer_node_id())
                {
                    continue;
                }
                state
                    .runtime
                    .rotate_personal_display(link.session_id(), id, epoch, now)
            };
            let Ok(route) = rotated else { continue };
            link.retire_display_epoch(id, epoch);
            e.revoke.store(true, Ordering::Release);
            if let Some(worker) = e.worker.take() {
                let _ = worker.join();
            }
            e.revoke = Default::default();
            e.ready = Default::default();
            e.epoch = route.epoch;
            e.deadline = Instant::now() + Duration::from_secs(20);
            if link.send_display_turn(&route, epoch, true).is_err() {
                e.deadline = Instant::now();
            }
        }
        for id in self.entries.keys().copied().collect::<Vec<_>>() {
            if let Err(reason) = self.step(id, link, node) {
                link.fence_route_media(id);
                if let Ok(mut state) = node.lock()
                    && state
                        .runtime
                        .route(id)
                        .is_ok_and(|r| matches!(r.state, RouteState::Active | RouteState::Starting))
                {
                    let _ = state.runtime.report_route_offline(
                        id,
                        Problem {
                            id: ProblemId::new(),
                            code: "CAPY.DISPLAY.STREAMING_FAILED".into(),
                            category: ProblemCategory::Adapter,
                            severity: ProblemSeverity::Error,
                            retryable: true,
                            related_node: None,
                            related_route: Some(id),
                            related_adapter: None,
                            human_message: "Display stream ended".into(),
                            technical_detail: Some(reason),
                        },
                    );
                }
                let _ = self.drain(id, node);
                let _ = link.send_route_command(id, RouteCommandAction::Stop);
            }
        }
    }
    fn step(
        &mut self,
        id: RouteId,
        link: &mut CatalogControlLink,
        node: &Node,
    ) -> Result<(), String> {
        let e = self.entries.get_mut(&id).ok_or("missing display worker")?;
        let now = unix_now_ms()?;
        let (route, source, targets, bitrate, secondary) = {
            let state = node.lock().map_err(|_| "node lock poisoned")?;
            let route = state.runtime.route(id).map_err(|x| x.to_string())?;
            let session = state
                .runtime
                .session(route.session_id)
                .map_err(|x| x.to_string())?;
            let source = session.local_node_id == route.source.node_id;
            let local = if source { route.source } else { route.sink };
            if route.session_id != link.session_id()
                || session.state != SessionState::Ready
                || e.epoch != route.epoch
                || !matches!(route.state, RouteState::Active | RouteState::Starting)
                || !matches!(route.authorization,AuthorizationState::Authorized{expires_at_ms:Some(t)} if t>now)
                || state
                    .runtime
                    .route_port_lease_claim(id, local)
                    .is_none_or(|c| c.expires_at_ms <= now)
            {
                return Err("display authority expired".into());
            }
            let bitrate = if e.worker.is_none() && source {
                state
                    .runtime
                    .snapshot()
                    .local_node
                    .capabilities
                    .get(&local.capability_id)
                    .and_then(|c| c.metadata.get("bitrate_bps"))
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(32_000_000)
            } else {
                0
            };
            (
                route.clone(),
                source,
                state.display_targets.clone(),
                bitrate,
                state.secondary_display.clone(),
            )
        };
        if e.worker.as_ref().is_some_and(|w| w.is_finished()) {
            return e
                .worker
                .take()
                .unwrap()
                .join()
                .map_err(|_| "display worker panicked")?
                .and(Err("display presentation closed".into()));
        }
        if e.ready.load(Ordering::Acquire) {
            if route.state == RouteState::Starting {
                let mut state = node.lock().map_err(|_| "node lock poisoned")?;
                state
                    .runtime
                    .activate_route(id)
                    .map_err(|x| x.to_string())?;
            }
            return Ok(());
        }
        if Instant::now() >= e.deadline {
            return Err("display startup timed out".into());
        }
        if e.worker.is_some() {
            return Ok(());
        }
        let m = route
            .selected_format
            .as_ref()
            .and_then(|f| OfficeMode::parse(&route.profile, f))
            .ok_or("display mode absent")?;
        let mode = IddMonitorMode {
            width: m.width,
            height: m.height,
            refresh_millihz: m.refresh_millihz,
        };
        let revoke = e.revoke.clone();
        let ready = e.ready.clone();
        if source {
            let mirror = capyio_display_transport::office_mode::mirror_projection(route.sink);
            let capture = if (route.source.capability_id, route.source.port_id) == mirror {
                let pick = node
                    .lock()
                    .map_err(|_| "node lock poisoned")?
                    .mirror_picks
                    .get(&id)
                    .cloned()
                    .ok_or("mirror requires an explicit local picker selection")?;
                office_sender::Source::Mirror(pick)
            } else {
                let Some(t) = targets.get(&route)? else {
                    return Ok(());
                };
                if (t.mode.width, t.mode.height, t.mode.refresh_millihz)
                    != (mode.width, mode.height, mode.refresh_millihz)
                {
                    return Err("display lease mode differs from route".into());
                }
                let monitor = SudoVdaConnectedMonitor {
                    identity: IddMonitorIdentity::new(t.identity).map_err(|x| x.to_string())?,
                    mode,
                    target_id: t.target_id,
                    adapter_luid_low: t.adapter_low,
                    adapter_luid_high: t.adapter_high,
                }
                .as_idd_monitor();
                office_sender::Source::Extended(monitor)
            };
            let video = link
                .open_stream(&route, StreamId::new(), Delivery::OrderedReliable, now)
                .map_err(|x| x.to_string())?;
            let cursor = link
                .open_stream(&route, StreamId::new(), Delivery::DeadlineDatagram, now)
                .map_err(|x| x.to_string())?;
            let encoder = EncoderMode {
                monitor: mode,
                codec: m.codec,
                chroma444: m.chroma444,
                bitrate,
            };
            e.worker = Some(
                thread::Builder::new()
                    .name("capyio-display-source".into())
                    .spawn(move || {
                        office_sender::run(capture, encoder, video, cursor, revoke, ready)
                    })
                    .map_err(|x| x.to_string())?,
            );
        } else if let Some((video, cursor)) = link
            .accept_display_streams(&route, now)
            .map_err(|x| x.to_string())?
        {
            e.worker = Some(
                thread::Builder::new()
                    .name("capyio-display-receiver".into())
                    .spawn(move || {
                        capyio_windows_display::receiver::run(
                            m, video, cursor, secondary, revoke, ready,
                        )
                    })
                    .map_err(|x| x.to_string())?,
            );
        }
        Ok(())
    }
}
