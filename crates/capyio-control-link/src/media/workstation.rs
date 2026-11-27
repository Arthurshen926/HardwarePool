use super::*;
use capyio_core::{
    NodeId, ProfileId, RouteId,
    workstation::{IntentTrigger, RestorePolicy, RouteIntent},
};
use capyio_runtime::{PreemptOutcome, PreemptResult, PreemptRoute};

type Gates = std::sync::Mutex<BTreeMap<RouteId, Arc<AtomicBool>>>;
#[derive(Default)]
pub(super) struct RouteFences(Arc<Gates>);
impl RouteFences {
    fn gate(gates: &Gates, id: RouteId) -> Result<Arc<AtomicBool>, Error> {
        let mut slots = gates.lock().map_err(|_| Error::Closed)?;
        if slots.len() >= 4096 && !slots.contains_key(&id) {
            return Err(capyio_transport::Error::Capacity.into());
        }
        Ok(slots.entry(id).or_default().clone())
    }
    pub(super) fn rotations(&self, id: RouteId) -> Result<Arc<capyio_transport::Rotations>, Error> {
        let gate = Self::gate(&self.0, id)?;
        if gate.load(Ordering::Acquire) {
            return Err(Error::Closed);
        }
        Ok(Arc::new(capyio_transport::Rotations::with_route_fence(
            gate,
        )))
    }
}

/// Node-local directory. A transfer can invalidate every stream on A's link
/// under the same owner lock as the Port CAS, including streams opened later.
#[derive(Clone, Debug, Default)]
pub struct MediaFenceDirectory(BTreeMap<capyio_core::SessionId, std::sync::Weak<Gates>>);
impl MediaFenceDirectory {
    pub fn observe(&mut self, link: &CatalogControlLink) {
        if let Some(m) = &link.media {
            self.0.retain(|_, g| g.strong_count() > 0);
            self.0
                .insert(link.session_id(), Arc::downgrade(&m.fences.0));
        }
    }
    pub fn revoke(&self, session: capyio_core::SessionId, route: RouteId) -> Result<(), Error> {
        if let Some(gates) = self.0.get(&session).and_then(std::sync::Weak::upgrade) {
            RouteFences::gate(&gates, route)?.store(true, Ordering::Release);
        }
        Ok(())
    }
}

pub struct PreparedPreempt(MessageId, v2::PreemptRoute);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WorkstationMessage {
    Request(PreemptRoute, RouteIntent),
    Result(PreemptResult),
}
fn port(v: Option<v2::Endpoint>) -> Result<PortRef, Error> {
    let p = v.ok_or(Error::BindingMismatch)?;
    Ok(PortRef {
        node_id: id(p.node)?,
        capability_id: id(p.capability)?,
        port_id: id(p.port)?,
    })
}
fn id<T: std::str::FromStr>(bytes: Vec<u8>) -> Result<T, Error> {
    let value = capyio_protocol::parse_wire_uuid(&bytes).ok_or(Error::BindingMismatch)?;
    value
        .to_string()
        .parse()
        .map_err(|_| Error::BindingMismatch)
}
const TRIGGERS: [IntentTrigger; 5] = [
    IntentTrigger::Manual,
    IntentTrigger::Reconnect,
    IntentTrigger::Wake,
    IntentTrigger::Startup,
    IntentTrigger::AutomaticPreset,
];
const OUTCOMES: [PreemptOutcome; 6] = [
    PreemptOutcome::Prepared,
    PreemptOutcome::Committed,
    PreemptOutcome::Conflict,
    PreemptOutcome::Denied,
    PreemptOutcome::CleanupPending,
    PreemptOutcome::Failed,
];

pub(super) fn decode(
    t: Transport,
    local: NodeId,
    peer: NodeId,
) -> Result<WorkstationMessage, Error> {
    match t {
        Transport::PreemptRoute(r) => {
            let owner_port = port(r.owner_port)?;
            let source = port(r.source)?;
            let sink = port(r.sink)?;
            if owner_port.node_id != local
                || !(source == owner_port && sink.node_id == peer
                    || sink == owner_port && source.node_id == peer)
            {
                return Err(Error::BindingMismatch);
            }
            let trigger = *TRIGGERS
                .get((r.trigger - 1) as usize)
                .ok_or(Error::BindingMismatch)?;
            Ok(WorkstationMessage::Request(
                PreemptRoute {
                    operation_id: id(r.operation)?,
                    new_route_id: id(r.new_route)?,
                    owner_port,
                    expected_owner_fence: r.expected_owner_fence,
                    expected_new_route_epoch: r.expected_new_route_epoch,
                    trigger,
                },
                RouteIntent {
                    source,
                    sink,
                    profile: ProfileId::new(r.profile, r.profile_major as u16),
                    restore: RestorePolicy::ManualOnly,
                },
            ))
        }
        Transport::PreemptResult(r) => {
            let owner_port = port(r.owner_port)?;
            if owner_port.node_id != peer {
                return Err(Error::BindingMismatch);
            }
            Ok(WorkstationMessage::Result(PreemptResult {
                operation_id: id(r.operation)?,
                new_route_id: id(r.new_route)?,
                owner_port,
                owner_fence: r.owner_fence,
                grant_expires_at_ms: r.grant_expires_at_ms,
                new_route_epoch: r.new_route_epoch,
                outcome: *OUTCOMES
                    .get((r.outcome - 1) as usize)
                    .ok_or(Error::BindingMismatch)?,
            }))
        }
        _ => Err(Error::InvalidPeerControlMessage),
    }
}
impl CatalogControlLink {
    pub fn route_revocation(&self, route: RouteId) -> Result<Arc<AtomicBool>, Error> {
        let m = self.media.as_ref().ok_or(Error::Closed)?;
        RouteFences::gate(&m.fences.0, route)
    }
    pub fn take_workstation_message(&mut self) -> Option<WorkstationMessage> {
        self.media.as_mut()?.workstation.pop_front()
    }
    pub fn prepare_preempt(
        &self,
        runtime: &capyio_runtime::NodeRuntime,
        r: PreemptRoute,
        intent: &RouteIntent,
    ) -> Result<PreparedPreempt, Error> {
        self.validate_runtime(runtime)?;
        runtime.validate_workstation_intent(intent, r.trigger)?;
        if !self.encrypted_media() || r.owner_port.node_id != self.peer_node_id {
            return Err(Error::BindingMismatch);
        }
        Ok(PreparedPreempt(
            self.instance_id,
            v2::PreemptRoute {
                operation: r.operation_id.as_uuid().as_bytes().to_vec(),
                new_route: r.new_route_id.as_uuid().as_bytes().to_vec(),
                owner_port: endpoint(r.owner_port),
                expected_owner_fence: r.expected_owner_fence,
                expected_new_route_epoch: r.expected_new_route_epoch,
                trigger: 1 + TRIGGERS.iter().position(|t| *t == r.trigger).unwrap() as i32,
                source: endpoint(intent.source),
                sink: endpoint(intent.sink),
                profile: intent.profile.name.clone(),
                profile_major: intent.profile.major.into(),
            },
        ))
    }
    pub fn send_preempt(&mut self, prepared: PreparedPreempt) -> Result<(), Error> {
        if self.instance_id != prepared.0 {
            return Err(Error::BindingMismatch);
        }
        self.send_negotiation(Transport::PreemptRoute(prepared.1))
    }
    pub fn send_preempt_result(&mut self, r: PreemptResult) -> Result<(), Error> {
        if !self.encrypted_media() || r.owner_port.node_id != self.local_node_id {
            return Err(Error::BindingMismatch);
        }
        self.send_negotiation(Transport::PreemptResult(v2::PreemptResult {
            operation: r.operation_id.as_uuid().as_bytes().to_vec(),
            new_route: r.new_route_id.as_uuid().as_bytes().to_vec(),
            owner_port: endpoint(r.owner_port),
            owner_fence: r.owner_fence,
            grant_expires_at_ms: r.grant_expires_at_ms,
            outcome: 1 + OUTCOMES.iter().position(|o| *o == r.outcome).unwrap() as i32,
            new_route_epoch: r.new_route_epoch,
        }))
    }
    pub fn fence_route_media(&mut self, id: RouteId) {
        let Some(m) = self.media.as_mut() else {
            return;
        };
        if let Ok(gate) = RouteFences::gate(&m.fences.0, id) {
            gate.store(true, Ordering::Release);
        }
        m.incoming.retain(|_, o| {
            !o.binding
                .as_ref()
                .is_some_and(|b| b.route == id.as_uuid().as_bytes())
        });
        m.outgoing.retain(|_, p| p.ctx.route != id);
        m.bindings.retain(|_, b| {
            if b.binding.route == id.as_uuid().as_bytes() {
                b.revoke();
                false
            } else {
                true
            }
        });
    }
}
