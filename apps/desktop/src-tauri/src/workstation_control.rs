//! Runs on the existing authenticated link worker. Device cleanup runs outside the Runtime lock.
use super::*;
use capyio_control_link::media::workstation::WorkstationMessage;
use capyio_core::workstation::{IntentTrigger, RouteIntent};
use capyio_runtime::{
    PersonalPolicy, PortLeasePolicy, PreemptOutcome, PreemptResult, PreemptRoute,
};
use desktop_host::workstation;

type Reply = mpsc::Sender<Result<PreemptResult, String>>;
struct Pending {
    request: PreemptRoute,
    intent: RouteIntent,
    observe: bool,
    reply: Reply,
    deadline: Instant,
}
#[derive(Default)]
pub(super) struct WorkstationLink {
    outgoing: BTreeMap<MessageId, Pending>,
    completed: std::collections::VecDeque<(PreemptRoute, RouteIntent, PreemptResult)>,
    awaiting: BTreeMap<MessageId, (PreemptRoute, RouteIntent)>,
}
fn local_ready(local: PortRef, i: &RouteIntent) -> bool {
    #[cfg(windows)]
    if capyio_edge_kvm::catalog::Kind::of(local, i.source == local, &i.profile).is_some() {
        return true;
    }
    let endpoint = (local.capability_id, local.port_id);
    if i.profile == capyio_core::ProfileId::audio_frames_v1() {
        endpoint
            == native_audio_route::endpoint(capyio_windows_service::AudioRouteDirection::Microphone)
            && i.sink == local
            || endpoint
                == native_audio_route::endpoint(
                    capyio_windows_service::AudioRouteDirection::Speaker,
                )
                && i.source == local
    } else if i.profile == capyio_core::ProfileId::display_frames_v1() {
        use capyio_display_transport::office_mode::{mirror_projection, projection, sink_ids};
        cfg!(windows)
            && (i.source == local
                && (endpoint == projection(i.sink) || endpoint == mirror_projection(i.sink))
                || i.sink == local && endpoint == sink_ids())
    } else if i.profile == capyio_core::ProfileId::touchpad_frames_v1() {
        i.sink == local
            && touchpad_data::is_workstation_sink(local)
            && touchpad_data::preflight_projection().is_ok()
    } else {
        i.profile == capyio_core::ProfileId::video_frames_v1()
            && i.sink == local
            && camera_route::is_workstation_sink(local)
    }
}
fn restore_policy(
    node: &Arc<Mutex<DesktopNodeState>>,
    dial: &ResolvedControlDial,
    i: &RouteIntent,
) -> capyio_core::workstation::RestorePolicy {
    #[cfg(windows)]
    {
        use capyio_core::workstation::RestorePolicy;
        use capyio_edge_kvm::catalog::Kind;
        let peer = dial.candidate.node_id;
        if i.sink.node_id == peer
            && matches!(
                Kind::of(i.source, true, &i.profile),
                Some(Kind::Pointer | Kind::Keyboard)
            )
            && node
                .lock()
                .ok()
                .and_then(|state| state.display_host.upgrade())
                .is_some_and(|host| host.workstation.wants_edge_flow(peer))
        {
            return RestorePolicy::OnTrustedReconnect;
        }
    }
    #[cfg(not(windows))]
    let _ = node;
    workstation::restore_policy(&dial.store, i)
}

impl WorkstationLink {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        dial: &ResolvedControlDial,
        selected: &Arc<Mutex<BTreeSet<CapabilityId>>>,
        intent: RouteIntent,
        fence: Option<u64>,
        operation: MessageId,
        trigger: IntentTrigger,
        reply: Reply,
    ) -> Result<(), String> {
        if let Some((r, i, out)) = self
            .completed
            .iter()
            .find(|(r, _, _)| r.operation_id == operation)
        {
            if i != &intent
                || r.trigger != trigger
                || fence.is_some_and(|f| f != r.expected_owner_fence)
            {
                return Err("operation id reused".into());
            }
            let _ = reply.send(Ok(*out));
            return Ok(());
        }
        if self.outgoing.len() >= 32
            || self.outgoing.contains_key(&operation)
            || !link.encrypted_media()
            || !controller_permission::personal(dial)
        {
            return Err("personal workstation session unavailable or busy".into());
        }
        let remote = if intent.source.node_id == link.peer_node_id() {
            intent.source
        } else {
            intent.sink
        };
        let local = if remote == intent.source {
            intent.sink
        } else {
            intent.source
        };
        if remote.node_id != link.peer_node_id() || !local_ready(local, &intent) {
            return Err("local workstation adapter unavailable".into());
        }
        if trigger != IntentTrigger::Manual
            && restore_policy(node, dial, &intent)
                != capyio_core::workstation::RestorePolicy::OnTrustedReconnect
        {
            return Err("restore opt-in changed".into());
        }
        let pin = dial.candidate.peer_certificate_sha256;
        if trigger == IntentTrigger::Manual {
            dial.store
                .record_displacement(pin, remote, false)
                .map_err(|e| e.to_string())?;
        } else if dial
            .store
            .auto_reclaim_suppressed(pin, remote)
            .map_err(|e| e.to_string())?
        {
            return Err("auto reclaim suppressed after preemption".into());
        }
        let now = unix_now_ms()?;
        let route_id = RouteId::from_uuid(operation.as_uuid());
        let request = PreemptRoute {
            operation_id: operation,
            new_route_id: route_id,
            owner_port: remote,
            expected_owner_fence: fence.unwrap_or(0),
            expected_new_route_epoch: 0,
            trigger,
        };
        let (catalog, prepared) = {
            let mut state = node.lock().map_err(|_| "Node lock poisoned")?;
            let mut staged = state.runtime.clone();
            let backend = staged
                .validate_workstation_intent(&intent, trigger)
                .map_err(|e| e.to_string())?;
            staged
                .create_route_with_id(
                    route_id,
                    link.session_id(),
                    intent.source,
                    intent.sink,
                    backend,
                )
                .and_then(|_| staged.authorize_route(route_id, Some(now + 3_600_000)))
                .and_then(|()| {
                    staged.set_local_port_lease_policy(local, PortLeasePolicy::Exclusive)
                })
                .and_then(|()| staged.acquire_route_port_lease(route_id, local, now + 30_000, now))
                .map_err(|e| e.to_string())?;
            let catalog = if intent.source == local {
                let mut published = selected.lock().map_err(|_| "publication lock poisoned")?;
                let mut next = published.clone();
                // A manual use or an explicitly selected restore intent confers
                // publication of this product source for the current connection.
                next.insert(local.capability_id);
                let catalog = link
                    .prepare_catalog(&staged, &next)
                    .map_err(|e| e.to_string())?;
                *published = next;
                Some(catalog)
            } else {
                None
            };
            let prepared = link
                .prepare_preempt(&staged, request, &intent)
                .map_err(|e| e.to_string())?;
            state.runtime = staged;
            (catalog, prepared)
        };
        if let Err(error) = catalog
            .map(|c| link.send_catalog(c))
            .transpose()
            .and_then(|_| link.send_preempt(prepared))
        {
            cancel(node, route_id)?;
            return Err(error.to_string());
        }
        self.outgoing.insert(
            operation,
            Pending {
                request,
                intent,
                observe: fence.is_none(),
                reply,
                deadline: Instant::now() + Duration::from_secs(15),
            },
        );
        Ok(())
    }
    pub(super) fn tick(
        &mut self,
        link: &mut CatalogControlLink,
        node: &Arc<Mutex<DesktopNodeState>>,
        dial: &ResolvedControlDial,
        selected: &Arc<Mutex<BTreeSet<CapabilityId>>>,
        routes: &mut route_use_coordinator::RouteUseCoordinator<'_>,
    ) -> Result<(), String> {
        let session = link.session_id();
        let drains = {
            let mut state = node.lock().unwrap();
            state.media_fences.observe(link);
            state.runtime.drains_for(session)
        };
        for (port, old, fence) in drains {
            let clean = routes.drain(link, old).is_ok();
            let mut state = node.lock().unwrap();
            state
                .runtime
                .acknowledge_drain(port, old, fence, clean)
                .map_err(|e| e.to_string())?;
            if let Ok(r) = state.runtime.route(old) {
                let _ = link.send_route_status(r);
            }
        }
        let clipboard_return_ready = routes.clipboard_return_ready();
        let policy = |link: &CatalogControlLink, port: PortRef, i: &RouteIntent| PersonalPolicy {
            trusted_personal: controller_permission::personal(dial),
            published: link.published_port(port)
                && local_ready(port, i)
                && (port == i.sink
                    || clipboard_return_ready
                        && capyio_edge_kvm::catalog::Kind::of(port, true, &i.profile)
                            == Some(capyio_edge_kvm::catalog::Kind::Clipboard)
                    || selected
                        .lock()
                        .is_ok_and(|set| set.contains(&port.capability_id))),
            restore: restore_policy(node, dial, i),
        };
        let grants = node.lock().unwrap().runtime.personal_routes(session);
        for (id, port, intent) in grants {
            let p = policy(link, port, &intent);
            let mut state = node.lock().unwrap();
            if state
                .runtime
                .maintain_personal(session, id, p, unix_now_ms()?)
                .is_err()
            {
                state
                    .media_fences
                    .revoke(session, id)
                    .map_err(|e| e.to_string())?;
                state
                    .runtime
                    .cancel_personal_route(id)
                    .map_err(|e| e.to_string())?;
                drop(state);
                routes.drain(link, id)?;
                link.send_route_command(id, RouteCommandAction::Stop)
                    .map_err(|e| e.to_string())?;
            }
        }
        while let Some(msg) = link.take_workstation_message() {
            match msg {
                WorkstationMessage::Request(r, i) => {
                    let p = policy(link, r.owner_port, &i);
                    let mut state = node.lock().unwrap();
                    let result =
                        state
                            .runtime
                            .prepare_personal_offer(session, r, &i, p, unix_now_ms()?);
                    if result.outcome == PreemptOutcome::Prepared
                        && let Some((id, old_session)) = state.runtime.displaced_owner(r.owner_port)
                    {
                        state
                            .media_fences
                            .revoke(old_session, id)
                            .map_err(|e| e.to_string())?;
                    }
                    drop(state);
                    if result.outcome == PreemptOutcome::Prepared {
                        self.awaiting.insert(r.operation_id, (r, i));
                    } else {
                        link.send_preempt_result(result)
                            .map_err(|e| e.to_string())?;
                    }
                }
                WorkstationMessage::Result(result) => {
                    let Some(mut pending) = self.outgoing.remove(&result.operation_id) else {
                        continue;
                    };
                    let mut r = pending.request;
                    if r.new_route_id != result.new_route_id || r.owner_port != result.owner_port {
                        return Err("workstation result binding mismatch".into());
                    }
                    if result.outcome == PreemptOutcome::Conflict
                        && pending.observe
                        && result.owner_fence != r.expected_owner_fence
                    {
                        r.expected_owner_fence = result.owner_fence;
                        pending.request = r;
                        pending.observe = false;
                        let prepared = link
                            .prepare_preempt(&node.lock().unwrap().runtime, r, &pending.intent)
                            .map_err(|e| e.to_string())?;
                        link.send_preempt(prepared).map_err(|e| e.to_string())?;
                        self.outgoing.insert(r.operation_id, pending);
                        continue;
                    }
                    if r.trigger != IntentTrigger::Manual
                        && result.outcome == PreemptOutcome::Conflict
                    {
                        dial.store
                            .record_displacement(
                                dial.candidate.peer_certificate_sha256,
                                r.owner_port,
                                true,
                            )
                            .map_err(|e| e.to_string())?;
                    }
                    let applied = if result.outcome == PreemptOutcome::Committed {
                        let route = node
                            .lock()
                            .unwrap()
                            .runtime
                            .accept_personal_commit(session, result, r.trigger, unix_now_ms()?)
                            .map_err(|e| e.to_string());
                        if !controller_permission::personal(dial) {
                            Err("stale personal activation".into())
                        } else {
                            route.and_then(|route| routes.adopt(link, &route, true))
                        }
                    } else {
                        Ok(())
                    };
                    if applied.is_err() || result.outcome != PreemptOutcome::Committed {
                        cancel(node, r.new_route_id)?;
                        if matches!(
                            result.outcome,
                            PreemptOutcome::Committed | PreemptOutcome::CleanupPending
                        ) {
                            let _ =
                                link.send_route_command(r.new_route_id, RouteCommandAction::Stop);
                        }
                    }
                    if applied.is_ok() {
                        if self.completed.len() == 64 {
                            self.completed.pop_front();
                        }
                        self.completed.push_back((r, pending.intent, result));
                    }
                    let _ = pending.reply.send(applied.map(|()| result));
                }
            }
        }
        let ready = node.lock().unwrap().runtime.pending_preempts(session);
        for r in ready {
            let Some((_, i)) = self.awaiting.remove(&r.operation_id) else {
                continue;
            };
            let p = policy(link, r.owner_port, &i);
            let mut result =
                node.lock()
                    .unwrap()
                    .runtime
                    .commit_preempt(session, r, p, unix_now_ms()?);
            if result.outcome == PreemptOutcome::Committed {
                let route = node
                    .lock()
                    .unwrap()
                    .runtime
                    .route(r.new_route_id)
                    .map_err(|e| e.to_string())?
                    .clone();
                // Initiators install their matching epoch before an interactive
                // input receiver waits for a peer data offer on this link.
                if route.profile == capyio_core::ProfileId::touchpad_frames_v1() {
                    link.send_preempt_result(result)
                        .map_err(|e| e.to_string())?;
                    if routes.adopt(link, &route, false).is_err() {
                        cancel(node, r.new_route_id)?;
                        let _ = link.send_route_command(r.new_route_id, RouteCommandAction::Stop);
                    }
                    continue;
                }
                if routes.adopt(link, &route, false).is_err() {
                    cancel(node, r.new_route_id)?;
                    result.outcome = PreemptOutcome::Failed;
                    result.new_route_epoch = None;
                    result.grant_expires_at_ms = None;
                }
            }
            link.send_preempt_result(result)
                .map_err(|e| e.to_string())?;
        }
        let expired: Vec<_> = self
            .outgoing
            .iter()
            .filter(|(_, p)| p.deadline <= Instant::now())
            .map(|(id, _)| *id)
            .collect();
        for id in expired {
            if let Some(p) = self.outgoing.remove(&id) {
                cancel(node, p.request.new_route_id)?;
                let _ = link.send_route_command(p.request.new_route_id, RouteCommandAction::Stop);
                let _ = p.reply.send(Err("preemption timed out".into()));
            }
        }
        Ok(())
    }
}
fn cancel(node: &Arc<Mutex<DesktopNodeState>>, id: RouteId) -> Result<(), String> {
    node.lock()
        .unwrap()
        .runtime
        .cancel_personal_route(id)
        .map_err(|e| e.to_string())
}
