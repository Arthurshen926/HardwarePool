use capyio_core::{AuthorizationState, CapabilityClass, Route, RouteId, RouteState, SessionState};
use capyio_runtime::{NodeRuntime, PortLeasePolicy};
use serde::Serialize;
use std::collections::BTreeMap;

const REQUEST_TTL_MS: u64 = 60_000;
// A single visible approval covers ordinary use; short Port leases are renewed
// separately by the authenticated control owner and never extend this grant.
const GRANT_TTL_MS: u64 = 8 * 60 * 60 * 1_000;
const MAX_PENDING: usize = 16;

#[derive(Clone, Debug, Default)]
pub(crate) struct TouchpadConsentGate {
    pending: BTreeMap<RouteId, u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use capyio_core::{PortRef, RouteBackend};

    fn setup() -> (NodeRuntime, RouteId) {
        let android = capyio_testkit::android_node();
        let windows = capyio_testkit::windows_node();
        let endpoint = |node: &capyio_core::NodeDescriptor| {
            let cap = node
                .capabilities
                .values()
                .find(|c| c.class == CapabilityClass::Touchpad)
                .unwrap();
            PortRef {
                node_id: node.id,
                capability_id: cap.id,
                port_id: *cap.ports.keys().next().unwrap(),
            }
        };
        let source = endpoint(&android);
        let sink = endpoint(&windows);
        let mut runtime = NodeRuntime::new(android).unwrap();
        runtime.register_peer(windows, true).unwrap();
        let session = runtime.open_session(sink.node_id).unwrap();
        let route = runtime
            .create_route(session, source, sink, RouteBackend::CapyDataPlane)
            .unwrap();
        (runtime, route)
    }

    #[test]
    fn pending_cannot_lease_and_allow_is_finite_and_single_use() {
        let (mut runtime, id) = setup();
        let mut gate = TouchpadConsentGate::default();
        gate.enqueue(&mut runtime, id, 100).unwrap();
        let source = runtime.route(id).unwrap().source;
        assert!(
            runtime
                .acquire_route_port_lease(id, source, 1000, 101)
                .is_err()
        );
        assert_eq!(gate.requests(&mut runtime, 102).len(), 1);
        gate.resolve(&mut runtime, id, true, 103).unwrap();
        assert_eq!(
            runtime.route(id).unwrap().authorization,
            AuthorizationState::Authorized {
                expires_at_ms: Some(103 + GRANT_TTL_MS)
            }
        );
        assert!(
            runtime
                .acquire_route_port_lease(id, source, 1000, 104)
                .is_ok()
        );
        assert!(gate.resolve(&mut runtime, id, false, 105).is_err());
        assert!(runtime.deny_pending_route(id).is_err());
        // Longer use does not increase the original grant or persist consent.
        for now in (60_000..=420_000).step_by(60_000) {
            runtime
                .acquire_route_port_lease(id, source, now + 300_000, now)
                .unwrap();
        }
        assert_eq!(
            runtime.route(id).unwrap().authorization,
            AuthorizationState::Authorized {
                expires_at_ms: Some(103 + GRANT_TTL_MS)
            }
        );
        assert!(
            runtime
                .acquire_route_port_lease(id, source, GRANT_TTL_MS + 104, GRANT_TTL_MS + 103)
                .is_err()
        );
    }

    #[test]
    fn denial_and_expiry_never_become_grants_and_retries_do_not_extend_timeout() {
        for deny in [true, false] {
            let (mut runtime, id) = setup();
            let mut gate = TouchpadConsentGate::default();
            gate.enqueue(&mut runtime, id, 100).unwrap();
            gate.enqueue(&mut runtime, id, 200).unwrap();
            assert_eq!(gate.requests(&mut runtime, 201)[0].expires_at_ms, 60_100);
            if deny {
                gate.resolve(&mut runtime, id, false, 300).unwrap();
            } else {
                gate.expire(&mut runtime, 60_100);
            }
            assert_eq!(
                runtime.route(id).unwrap().authorization,
                AuthorizationState::Denied
            );
            assert!(gate.resolve(&mut runtime, id, true, 60_101).is_err());
            assert!(gate.requests(&mut runtime, 60_101).is_empty());
            let before = runtime.snapshot().events.len();
            runtime.deny_pending_route(id).unwrap();
            assert_eq!(runtime.snapshot().events.len(), before);
        }
    }

    #[test]
    fn disconnected_requests_cannot_be_approved_and_queue_is_bounded() {
        let (mut runtime, id) = setup();
        let route = runtime.route(id).unwrap().clone();
        let mut gate = TouchpadConsentGate::default();
        gate.enqueue(&mut runtime, id, 100).unwrap();
        for index in 1..=MAX_PENDING {
            let next = runtime
                .create_route(route.session_id, route.source, route.sink, route.backend)
                .unwrap();
            gate.enqueue(&mut runtime, next, 100).unwrap();
            if index == MAX_PENDING {
                assert_eq!(
                    runtime.route(next).unwrap().authorization,
                    AuthorizationState::Denied
                );
                assert!(!gate.pending.contains_key(&next));
            } else {
                assert_eq!(
                    runtime.route(next).unwrap().authorization,
                    AuthorizationState::Pending
                );
            }
        }
        assert_eq!(gate.requests(&mut runtime, 101).len(), MAX_PENDING);
        runtime.set_peer_online(route.sink.node_id, false).unwrap();
        assert!(gate.resolve(&mut runtime, id, true, 102).is_err());
        assert!(gate.requests(&mut runtime, 103).is_empty());
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ConsentRequest {
    route_id: String,
    peer_node_id: String,
    peer_name: String,
    capability_name: String,
    expires_at_ms: u64,
}

fn is_local_touchpad(runtime: &NodeRuntime, route: &Route) -> bool {
    let snapshot = runtime.snapshot();
    route.source.node_id == snapshot.local_node.id
        && snapshot
            .local_node
            .capabilities
            .get(&route.source.capability_id)
            .is_some_and(|cap| cap.class == CapabilityClass::Touchpad)
}

impl TouchpadConsentGate {
    pub(crate) fn requires_confirmation(runtime: &NodeRuntime, route: &Route) -> bool {
        is_local_touchpad(runtime, route)
    }

    pub(crate) fn expire(&mut self, runtime: &mut NodeRuntime, now_ms: u64) {
        self.pending.retain(|id, expires| {
            let Ok(route) = runtime.route(*id) else {
                return false;
            };
            let ready = runtime
                .session(route.session_id)
                .is_ok_and(|s| s.state == SessionState::Ready);
            if !ready || *expires <= now_ms || !is_local_touchpad(runtime, route) {
                let _ = runtime.deny_pending_route(*id);
                return false;
            }
            route.authorization == AuthorizationState::Pending && route.state == RouteState::Draft
        });
    }

    // Called only after CatalogControlLink has validated and admitted the exact proposal.
    pub(crate) fn enqueue(
        &mut self,
        runtime: &mut NodeRuntime,
        route_id: RouteId,
        now_ms: u64,
    ) -> Result<(), String> {
        self.expire(runtime, now_ms);
        let route = runtime.route(route_id).map_err(|e| e.to_string())?;
        if !is_local_touchpad(runtime, route) {
            return Err("not a local touchpad request".into());
        }
        if route.authorization != AuthorizationState::Pending {
            return Ok(());
        }
        if self.pending.contains_key(&route_id) {
            return Ok(());
        }
        if self.pending.len() >= MAX_PENDING {
            runtime
                .deny_pending_route(route_id)
                .map_err(|e| e.to_string())?;
            return Ok(());
        }
        self.pending
            .insert(route_id, now_ms.saturating_add(REQUEST_TTL_MS));
        Ok(())
    }

    pub(crate) fn requests(
        &mut self,
        runtime: &mut NodeRuntime,
        now_ms: u64,
    ) -> Vec<ConsentRequest> {
        self.expire(runtime, now_ms);
        let snapshot = runtime.snapshot();
        self.pending
            .iter()
            .filter_map(|(id, expires)| {
                let route = runtime.route(*id).ok()?;
                let session = runtime.session(route.session_id).ok()?;
                let peer = snapshot
                    .peers
                    .iter()
                    .find(|p| p.id == session.remote_node_id)?;
                let capability = snapshot
                    .local_node
                    .capabilities
                    .get(&route.source.capability_id)?;
                Some(ConsentRequest {
                    route_id: id.to_string(),
                    peer_node_id: peer.id.to_string(),
                    peer_name: peer.display_name.clone(),
                    capability_name: capability.display_name.clone(),
                    expires_at_ms: *expires,
                })
            })
            .collect()
    }

    pub(crate) fn resolve(
        &mut self,
        runtime: &mut NodeRuntime,
        route_id: RouteId,
        allow: bool,
        now_ms: u64,
    ) -> Result<(), String> {
        self.expire(runtime, now_ms);
        if !self.pending.contains_key(&route_id) {
            return Err("request expired or already resolved".into());
        }
        let route = runtime.route(route_id).map_err(|e| e.to_string())?.clone();
        if allow {
            // Independent owner policy must be established before granting authority.
            runtime
                .set_local_port_lease_policy(route.source, PortLeasePolicy::Exclusive)
                .map_err(|e| e.to_string())?;
            runtime
                .authorize_route(route_id, Some(now_ms.saturating_add(GRANT_TTL_MS)))
                .map_err(|e| e.to_string())?;
        } else {
            runtime
                .deny_pending_route(route_id)
                .map_err(|e| e.to_string())?;
        }
        self.pending.remove(&route_id);
        Ok(())
    }
}
