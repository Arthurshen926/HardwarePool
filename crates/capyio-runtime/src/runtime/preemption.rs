use super::*;
use capyio_core::{
    Availability, MessageId,
    workstation::{IntentTrigger, RestorePolicy},
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreemptRoute {
    pub operation_id: MessageId,
    pub new_route_id: RouteId,
    pub owner_port: PortRef,
    pub expected_owner_fence: u64,
    pub expected_new_route_epoch: u64,
    pub trigger: IntentTrigger,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreemptOutcome {
    Prepared,
    Committed,
    Conflict,
    Denied,
    CleanupPending,
    Failed,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreemptResult {
    pub operation_id: MessageId,
    pub new_route_id: RouteId,
    pub owner_port: PortRef,
    pub owner_fence: u64,
    pub outcome: PreemptOutcome,
    pub new_route_epoch: Option<u64>,
    pub grant_expires_at_ms: Option<u64>,
}
/// Supplied by the local authenticated host after resolving the pin and current publication.
#[derive(Debug, Clone, Copy)]
pub struct PersonalPolicy {
    pub trusted_personal: bool,
    pub published: bool,
    pub restore: RestorePolicy,
}
#[derive(Debug, Clone, Copy)]
pub(super) struct Transfer {
    request: PreemptRoute,
    session: SessionId,
    old: Option<(RouteId, SessionId)>,
    drained: bool,
    failed: bool,
    failure_reported: bool,
}
impl NodeRuntime {
    pub(super) fn abandon_personal_session(&mut self, s: SessionId) {
        self.transfers.retain(|_, t| t.session != s || !t.drained);
        self.replay.retain(|(session, _, _)| *session != s);
        self.personal.retain(|_, (session, _, _, _)| *session != s);
    }
    pub fn is_personal_route(&self, id: RouteId) -> bool {
        self.personal.contains_key(&id)
            || self
                .transfers
                .values()
                .any(|t| t.request.new_route_id == id)
    }
    pub fn personal_routes(
        &self,
        session: SessionId,
    ) -> Vec<(RouteId, PortRef, capyio_core::workstation::RouteIntent)> {
        self.personal
            .iter()
            .filter(|(_, v)| v.0 == session)
            .filter_map(|(id, (_, port, _, _))| {
                let route = self.routes.get(id)?;
                Some((
                    *id,
                    *port,
                    capyio_core::workstation::RouteIntent {
                        source: route.source,
                        sink: route.sink,
                        profile: route.profile.clone(),
                        restore: RestorePolicy::ManualOnly,
                    },
                ))
            })
            .collect()
    }
    /// Renewal is limited to the existing Session, claim, fence and running Route.
    /// Peers cannot extend an expired grant or use this operation to create a Route.
    pub fn maintain_personal(
        &mut self,
        session: SessionId,
        id: RouteId,
        p: PersonalPolicy,
        now: u64,
    ) -> Result<(), RuntimeError> {
        let &(s, port, fence, trigger) = self
            .personal
            .get(&id)
            .ok_or(RuntimeError::PersonalAuthorityDenied)?;
        let route = self.route(id)?;
        let AuthorizationState::Authorized {
            expires_at_ms: Some(expiry),
        } = route.authorization
        else {
            return Err(RuntimeError::PersonalAuthorityDenied);
        };
        let claim = self
            .route_port_lease_claim(id, port)
            .ok_or(RuntimeError::OwnerFenceChanged)?
            .expires_at_ms;
        if s != session
            || self.session(s)?.state != SessionState::Ready
            || self.owner_fence(port) != fence
            || claim <= now
            || expiry <= now
            || !p.trusted_personal
            || !p.published
            || !matches!(route.state, RouteState::Starting | RouteState::Active)
        {
            return Err(RuntimeError::PersonalAuthorityDenied);
        }
        self.validate_workstation_intent(
            &capyio_core::workstation::RouteIntent {
                source: route.source,
                sink: route.sink,
                profile: route.profile.clone(),
                restore: p.restore,
            },
            trigger,
        )?;
        let expiry = if expiry - now <= 120_000 {
            let deadline = expiry
                .checked_add(3_600_000)
                .ok_or(RuntimeError::PersonalAuthorityDenied)?;
            self.renew_route_authorization(id, deadline, now)?;
            deadline
        } else {
            expiry
        };
        if claim - now <= 30_000 {
            self.acquire_route_port_lease(id, port, expiry.min(now.saturating_add(120_000)), now)?;
        }
        Ok(())
    }
    pub fn cancel_personal_route(&mut self, id: RouteId) -> Result<(), RuntimeError> {
        let r = self
            .routes
            .get_mut(&id)
            .ok_or(RuntimeError::UnknownRoute(id))?;
        if r.state != RouteState::Stopped && r.state != RouteState::Failed {
            r.fence_owner()?;
            self.emit(RuntimeEventKind::RouteChanged {
                route_id: id,
                state: RouteState::Stopped,
            });
        }
        self.release_route_leases(id);
        for (_, request, result) in &mut self.replay {
            if request.new_route_id == id && result.outcome == PreemptOutcome::Committed {
                result.outcome = PreemptOutcome::Failed;
                result.new_route_epoch = None;
                result.grant_expires_at_ms = None;
            }
        }
        Ok(())
    }
    /// Match the authenticated owner's finite grant to B's still-live local reservation.
    pub fn accept_personal_commit(
        &mut self,
        session: SessionId,
        result: PreemptResult,
        trigger: IntentTrigger,
        now: u64,
    ) -> Result<Route, RuntimeError> {
        let id = result.new_route_id;
        let route = self.route(id)?.clone();
        let local = if route.source.node_id == self.local_node.id {
            route.source
        } else {
            route.sink
        };
        let AuthorizationState::Authorized {
            expires_at_ms: Some(local_deadline),
        } = route.authorization
        else {
            return Err(RuntimeError::PersonalAuthorityDenied);
        };
        let expiry = committed_expiry(result.grant_expires_at_ms, local_deadline, now)
            .ok_or(RuntimeError::PersonalAuthorityDenied)?;
        if result.outcome != PreemptOutcome::Committed
            || session != route.session_id
            || self.session(session)?.state != SessionState::Ready
            || self
                .route_port_lease_claim(id, local)
                .is_none_or(|c| c.expires_at_ms <= now || c.expires_at_ms > expiry)
            || route.state != RouteState::Draft
            || result.owner_port == local
            || ![route.source, route.sink].contains(&result.owner_port)
            || result.new_route_epoch != route.epoch.checked_add(1)
        {
            return Err(RuntimeError::OwnerFenceChanged);
        }
        let mut staged = self.clone();
        staged
            .routes
            .get_mut(&id)
            .expect("checked route")
            .authorization = AuthorizationState::Authorized {
            expires_at_ms: Some(expiry),
        };
        staged.prepare_route(
            id,
            route.compatible_formats.first().cloned(),
            route
                .compatible_qos_modes
                .first()
                .cloned()
                .ok_or(RuntimeError::PersonalAuthorityDenied)?,
            now,
        )?;
        staged.begin_route_start(id, now)?;
        let out = staged.route(id)?.clone();
        staged
            .personal
            .insert(id, (session, local, staged.owner_fence(local), trigger));
        *self = staged;
        Ok(out)
    }
    /// Narrow live-mode transition for a trusted display Route. Its identity, grant,
    /// negotiated QoS and exclusive local Port claim survive the quarter turn.
    pub fn rotate_personal_display(
        &mut self,
        session: SessionId,
        id: RouteId,
        epoch: u64,
        now: u64,
    ) -> Result<Route, RuntimeError> {
        let &(s, port, fence, _) = self
            .personal
            .get(&id)
            .ok_or(RuntimeError::PersonalAuthorityDenied)?;
        let r = self.route(id)?;
        if s != session
            || r.session_id != s
            || self.session(s)?.state != SessionState::Ready
            || self.owner_fence(port) != fence
            || self
                .route_port_lease_claim(id, port)
                .is_none_or(|c| c.expires_at_ms <= now)
            || r.epoch != epoch
            || !matches!(r.state, RouteState::Active | RouteState::Starting)
            || !matches!(r.authorization,AuthorizationState::Authorized{expires_at_ms:Some(t)} if t>now)
            || r.profile != capyio_core::ProfileId::display_frames_v1()
        {
            return Err(RuntimeError::PersonalAuthorityDenied);
        }
        let mut next = r
            .selected_format
            .clone()
            .filter(|f| f.id == "office-display-v1")
            .ok_or(RuntimeError::PersonalAuthorityDenied)?;
        let w = next
            .parameters
            .get("width")
            .cloned()
            .ok_or(RuntimeError::PersonalAuthorityDenied)?;
        let h = next
            .parameters
            .insert("height".into(), w.clone())
            .ok_or(RuntimeError::PersonalAuthorityDenied)?;
        if w == h {
            return Err(RuntimeError::PersonalAuthorityDenied);
        }
        next.parameters.insert("width".into(), h);
        if !r.compatible_formats.contains(&next) {
            return Err(RuntimeError::PersonalAuthorityDenied);
        }
        let next_epoch = epoch
            .checked_add(1)
            .ok_or(RuntimeError::OwnerFenceChanged)?;
        let r = self.routes.get_mut(&id).expect("validated display route");
        r.selected_format = Some(next);
        r.epoch = next_epoch;
        r.state = RouteState::Starting;
        let result = r.clone();
        self.emit(RuntimeEventKind::RouteChanged {
            route_id: id,
            state: RouteState::Starting,
        });
        Ok(result)
    }
    pub fn owner_fence(&self, port: PortRef) -> u64 {
        self.fences.get(&port).copied().unwrap_or(0)
    }
    fn response(&self, r: PreemptRoute, outcome: PreemptOutcome) -> PreemptResult {
        PreemptResult {
            operation_id: r.operation_id,
            new_route_id: r.new_route_id,
            owner_port: r.owner_port,
            owner_fence: self.owner_fence(r.owner_port),
            outcome,
            new_route_epoch: None,
            grant_expires_at_ms: None,
        }
    }
    pub fn validate_workstation_intent(
        &self,
        intent: &capyio_core::workstation::RouteIntent,
        trigger: IntentTrigger,
    ) -> Result<RouteBackend, RuntimeError> {
        use capyio_core::{InteroperabilityMode, PortDirection};
        let check = |reference: PortRef, direction: PortDirection| {
            let node = self.node(reference.node_id)?;
            if node.online_state != OnlineState::Online {
                return Err(RuntimeError::PersonalAuthorityDenied);
            }
            let cap = node
                .capabilities
                .get(&reference.capability_id)
                .ok_or(RuntimeError::PersonalAuthorityDenied)?;
            let port = cap
                .ports
                .get(&reference.port_id)
                .ok_or(RuntimeError::PersonalAuthorityDenied)?;
            if port.direction != direction
                || port.profile != intent.profile
                || !matches!(
                    cap.availability,
                    Availability::Available | Availability::Busy
                )
                || !matches!(
                    port.availability,
                    Availability::Available | Availability::Busy
                )
            {
                return Err(RuntimeError::PersonalAuthorityDenied);
            }
            Ok((&cap.class, port))
        };
        let (source, a) = check(intent.source, PortDirection::Source)?;
        let (sink, b) = check(intent.sink, PortDirection::Sink)?;
        if intent.source.node_id == intent.sink.node_id
            || a.interoperability_mode != b.interoperability_mode
            || !trigger.permits(intent.restore, source, sink)
        {
            return Err(RuntimeError::PersonalAuthorityDenied);
        }
        Ok(
            if a.interoperability_mode == InteroperabilityMode::AdapterManaged {
                RouteBackend::AdapterManaged
            } else {
                RouteBackend::CapyDataPlane
            },
        )
    }
    /// Validate a new mirrored proposal before publishing it or its finite grant.
    pub fn prepare_personal_offer(
        &mut self,
        s: SessionId,
        r: PreemptRoute,
        intent: &capyio_core::workstation::RouteIntent,
        p: PersonalPolicy,
        now: u64,
    ) -> PreemptResult {
        let mut intent = intent.clone();
        intent.restore = p.restore;
        if !p.trusted_personal
            || !p.published
            || r.owner_port.node_id != self.local_node.id
            || ![intent.source, intent.sink].contains(&r.owner_port)
        {
            return self.response(r, PreemptOutcome::Denied);
        }
        let Ok(backend) = self.validate_workstation_intent(&intent, r.trigger) else {
            return self.response(r, PreemptOutcome::Denied);
        };
        if let Ok(existing) = self.route(r.new_route_id) {
            if existing.source != intent.source
                || existing.sink != intent.sink
                || existing.profile != intent.profile
            {
                return self.response(r, PreemptOutcome::Denied);
            }
            return self.prepare_preempt(s, r, p, now);
        }
        if self.owner_fence(r.owner_port) != r.expected_owner_fence {
            return self.response(r, PreemptOutcome::Conflict);
        }
        let Some(expiry) = personal_offer_expiry(now) else {
            return self.response(r, PreemptOutcome::Failed);
        };
        let mut candidate = self.clone();
        let prepare = candidate
            .create_route_with_id(r.new_route_id, s, intent.source, intent.sink, backend)
            .and_then(|_| {
                candidate.set_local_port_lease_policy(r.owner_port, PortLeasePolicy::Exclusive)
            })
            .and_then(|()| candidate.authorize_route(r.new_route_id, Some(expiry)));
        if prepare.is_err() {
            return self.response(r, PreemptOutcome::Denied);
        }
        let result = candidate.prepare_preempt(s, r, p, now);
        if result.outcome == PreemptOutcome::Prepared {
            *self = candidate;
        }
        result
    }
    pub fn pending_preempts(&self, s: SessionId) -> Vec<PreemptRoute> {
        self.transfers
            .values()
            .filter(|t| t.session == s && (t.drained || (t.failed && !t.failure_reported)))
            .map(|t| t.request)
            .collect()
    }
    fn personal_admission(
        &self,
        s: SessionId,
        r: PreemptRoute,
        p: PersonalPolicy,
        now: u64,
    ) -> Result<(), RuntimeError> {
        let denied = RuntimeError::PersonalAuthorityDenied;
        let route = self.route(r.new_route_id)?;
        let session = self.session(s)?;
        if !p.trusted_personal
            || !p.published
            || session.state != SessionState::Ready
            || route.session_id != s
            || route.epoch != r.expected_new_route_epoch
            || route.epoch == u64::MAX
            || !matches!(route.state, RouteState::Draft | RouteState::Prepared)
            || !matches!(route.authorization,AuthorizationState::Authorized{expires_at_ms:Some(t)} if t>now)
            || r.owner_port.node_id != self.local_node.id
            || ![route.source, route.sink].contains(&r.owner_port)
            || route.source.node_id == route.sink.node_id
            || self.port_leases.policy(r.owner_port) != Some(PortLeasePolicy::Exclusive)
        {
            return Err(denied);
        }
        let class = |port: PortRef| {
            let c = self
                .node(port.node_id)?
                .capabilities
                .get(&port.capability_id)
                .ok_or(RuntimeError::PersonalAuthorityDenied)?;
            let endpoint = c
                .ports
                .get(&port.port_id)
                .ok_or(RuntimeError::PersonalAuthorityDenied)?;
            if !matches!(c.availability, Availability::Available | Availability::Busy)
                || !matches!(
                    endpoint.availability,
                    Availability::Available | Availability::Busy
                )
                || endpoint.profile != route.profile
            {
                return Err(RuntimeError::PersonalAuthorityDenied);
            }
            Ok(&c.class)
        };
        if !r
            .trigger
            .permits(p.restore, class(route.source)?, class(route.sink)?)
        {
            return Err(denied);
        }
        Ok(())
    }
    /// All callers share this owner actor. Duplicate operations replay the same result.
    pub fn prepare_preempt(
        &mut self,
        s: SessionId,
        r: PreemptRoute,
        p: PersonalPolicy,
        now: u64,
    ) -> PreemptResult {
        if let Some((_, prior, result)) = self
            .replay
            .iter()
            .find(|(session, q, _)| *session == s && q.operation_id == r.operation_id)
        {
            return if *prior == r {
                *result
            } else {
                self.response(r, PreemptOutcome::Denied)
            };
        }
        if let Some(t) = self
            .transfers
            .values()
            .find(|t| t.session == s && t.request.operation_id == r.operation_id)
        {
            return self.response(
                r,
                if t.request != r {
                    PreemptOutcome::Denied
                } else if t.failed {
                    PreemptOutcome::CleanupPending
                } else {
                    PreemptOutcome::Prepared
                },
            );
        }
        if self.personal_admission(s, r, p, now).is_err() {
            return self.response(r, PreemptOutcome::Denied);
        }
        if self.owner_fence(r.owner_port) != r.expected_owner_fence
            || self.transfers.contains_key(&r.owner_port)
            || r.expected_owner_fence > u64::MAX - 2
        {
            return self.response(r, PreemptOutcome::Conflict);
        }
        let old = self
            .port_leases
            .claims()
            .find(|c| c.port == r.owner_port)
            .map(|c| (c.route_id, c.session_id));
        if old.is_some_and(|(id, _)| id == r.new_route_id)
            || old.is_some() && r.trigger != IntentTrigger::Manual
        {
            return self.response(r, PreemptOutcome::Conflict);
        }
        // Stage the replacement against the actual catalogs before invalidating A.
        if self
            .reconcile_route_before_activation(r.new_route_id)
            .is_err()
        {
            return self.response(r, PreemptOutcome::Denied);
        }
        if let Some((id, _)) = old {
            if self
                .routes
                .get_mut(&id)
                .is_none_or(|route| route.fence_owner().is_err())
            {
                return self.response(r, PreemptOutcome::Failed);
            }
            self.release_route_leases(id);
            self.emit(RuntimeEventKind::RouteChanged {
                route_id: id,
                state: RouteState::Stopped,
            });
        }
        let owner_fence = r.expected_owner_fence + 1;
        self.fences.insert(r.owner_port, owner_fence);
        self.transfers.insert(
            r.owner_port,
            Transfer {
                request: r,
                session: s,
                old,
                drained: old.is_none(),
                failed: false,
                failure_reported: false,
            },
        );
        self.emit(RuntimeEventKind::OwnerFenceChanged {
            port: r.owner_port,
            owner_fence,
            displaced: old.map(|v| v.0),
        });
        self.response(r, PreemptOutcome::Prepared)
    }

    pub fn disconnected_drains_for(&self, requester: SessionId) -> Vec<(PortRef, RouteId, u64)> {
        self.transfers
            .iter()
            .filter(|(_, t)| t.session == requester && !t.drained && !t.failed)
            .filter_map(|(p, t)| {
                let (id, s) = t.old?;
                (self.session(s).ok()?.state == SessionState::Closed).then_some((
                    *p,
                    id,
                    self.owner_fence(*p),
                ))
            })
            .collect()
    }
    /// Only owner-local adapter completions may acknowledge the old Session's resources.
    pub fn displaced_owner(&self, port: PortRef) -> Option<(RouteId, SessionId)> {
        self.transfers.get(&port)?.old
    }

    pub fn drains_for(&self, session: SessionId) -> Vec<(PortRef, RouteId, u64)> {
        self.transfers
            .iter()
            .filter_map(|(port, t)| {
                t.old
                    .filter(|(_, s)| *s == session && !t.drained && !t.failed)
                    .map(|(id, _)| (*port, id, self.owner_fence(*port)))
            })
            .collect()
    }
    pub fn acknowledge_drain(
        &mut self,
        port: PortRef,
        old: RouteId,
        fence: u64,
        success: bool,
    ) -> Result<(), RuntimeError> {
        if self.owner_fence(port) != fence {
            return Err(RuntimeError::OwnerFenceChanged);
        }
        let t = self
            .transfers
            .get_mut(&port)
            .filter(|t| t.old.is_some_and(|(id, _)| id == old))
            .ok_or(RuntimeError::OwnerFenceChanged)?;
        t.drained = success;
        t.failed = !success;
        t.failure_reported = false;
        let requester = t.session;
        if success && self.session(requester)?.state != SessionState::Ready {
            self.transfers.remove(&port);
        }
        self.emit(RuntimeEventKind::OwnerFenceChanged {
            port,
            owner_fence: fence,
            displaced: Some(old),
        });
        Ok(())
    }
    pub fn commit_preempt(
        &mut self,
        s: SessionId,
        r: PreemptRoute,
        p: PersonalPolicy,
        now: u64,
    ) -> PreemptResult {
        let Some(t) = self.transfers.get(&r.owner_port).copied() else {
            return self
                .replay
                .iter()
                .find(|(session, q, _)| *session == s && *q == r)
                .map(|(_, _, v)| *v)
                .unwrap_or_else(|| self.response(r, PreemptOutcome::Conflict));
        };
        if t.session != s || t.request != r {
            return self.response(r, PreemptOutcome::Conflict);
        }
        if !t.drained {
            if t.failed {
                self.transfers
                    .get_mut(&r.owner_port)
                    .expect("checked transfer")
                    .failure_reported = true;
            }
            return self.response(
                r,
                if t.failed {
                    PreemptOutcome::CleanupPending
                } else {
                    PreemptOutcome::Prepared
                },
            );
        }
        self.transfers.remove(&r.owner_port);
        let mut result = self.response(r, PreemptOutcome::Denied);
        if self.personal_admission(s, r, p, now).is_ok() {
            let mut staged = self.clone();
            let start = (|| {
                let route = staged.route(r.new_route_id)?.clone();
                let AuthorizationState::Authorized {
                    expires_at_ms: Some(expiry),
                } = route.authorization
                else {
                    return Err(RuntimeError::PersonalAuthorityDenied);
                };
                let lease = expiry.min(now.saturating_add(60_000));
                staged.acquire_route_port_lease(route.id, r.owner_port, lease, now)?;
                if route.state == RouteState::Draft {
                    staged.prepare_route(
                        route.id,
                        route.compatible_formats.first().cloned(),
                        route
                            .compatible_qos_modes
                            .first()
                            .cloned()
                            .ok_or(RuntimeError::PersonalAuthorityDenied)?,
                        now,
                    )?;
                }
                staged.begin_route_start(route.id, now)?;
                Ok((staged.route(route.id)?.epoch, expiry))
            })();
            if let Ok((epoch, expiry)) = start {
                *self = staged;
                result = self.response(r, PreemptOutcome::Committed);
                result.new_route_epoch = Some(epoch);
                result.grant_expires_at_ms = Some(expiry);
                self.personal.insert(
                    r.new_route_id,
                    (s, r.owner_port, result.owner_fence, r.trigger),
                );
            } else {
                result.outcome = PreemptOutcome::Failed;
            }
        }
        if self.replay.len() == 256 {
            self.replay.pop_front();
        }
        self.replay.push_back((s, r, result));
        result
    }
}

// Both media endpoints bind the exact absolute expiry. Reserve five seconds
// within the one-hour local grant for peer clock lead and handshake time.
fn personal_offer_expiry(now: u64) -> Option<u64> {
    now.checked_add(3_600_000 - 5_000)
}

fn committed_expiry(remote: Option<u64>, local: u64, now: u64) -> Option<u64> {
    remote.filter(|t| *t > now && *t <= local && *t <= now.saturating_add(3_600_000))
}

#[cfg(test)]
mod expiry_tests {
    use super::{committed_expiry, personal_offer_expiry};
    #[test]
    fn clock_lead_preserves_the_exact_peer_deadline_within_the_local_grant() {
        let now = 40_000;
        let local = now + 3_600_000;
        let remote = personal_offer_expiry(now + 1800);
        assert_eq!(committed_expiry(remote, local, now), remote);
        assert_eq!(committed_expiry(Some(local + 1), local, now), None);
        assert_eq!(committed_expiry(Some(now), local, now), None);
        assert_eq!(committed_expiry(remote, now, now), None);
    }
}
