mod audio;
pub use audio::AudioPrefix;
pub use capyio_transport::Error as TransportError;
mod carriers;
mod rotation;
mod usb_watch;
use super::{CatalogControlLink, CatalogLinkError as Error, Channel};
use capyio_core::{AuthorizationState, MessageId, PortRef, QosMode, Route, RouteState, StreamId};
use capyio_protocol::v2::{self, Message, envelope::Transport};
pub use capyio_transport::{Bearer, Carrier, Delivery, MediaChannel, PreparedMedia};
use capyio_transport::{
    EXPORTER_LABEL, RecordSender, SessionKeys, StreamContext, allocate_handle, exporter_context,
};
pub use carriers::{Interface, InterfaceInventory};
use rotation::BindingState;
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    num::NonZeroU64,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

pub mod workstation;

/// Current carrier and measured round-trip time for the local UI. Addresses
/// and route credentials stay in the connection worker.
#[derive(Clone, Copy)]
pub struct TransportObservation {
    pub bearer: Option<&'static str>,
    pub rtt_micros: Option<u64>,
    pub plane: &'static str,
}

fn bearer_label(bearer: Bearer) -> &'static str {
    match bearer {
        Bearer::AdbUsb | Bearer::UsbRndis => "USB",
        Bearer::Lan => "LAN",
        Bearer::Tailscale => "Tailscale",
    }
}
struct Pending {
    open: v2::StreamOpen,
    ctx: StreamContext,
    reply: mpsc::SyncSender<RecordSender>,
}
pub(super) struct Streams {
    fences: workstation::RouteFences,
    keys: SessionKeys,
    live: Arc<AtomicBool>,
    handles: BTreeSet<NonZeroU64>,
    incoming: BTreeMap<Vec<u8>, v2::StreamOpen>,
    outgoing: BTreeMap<Vec<u8>, Pending>,
    seen: BTreeMap<Vec<u8>, Vec<u8>>,
    network: carriers::Network,
    paths: Option<v2::PathOffer>,
    known_paths: BTreeSet<u64>,
    workstation: std::collections::VecDeque<workstation::WorkstationMessage>,
    camera_control: Option<v2::CameraControl>,
    touchpad_requests: std::collections::VecDeque<v2::TouchpadUse>,
    display_request: std::collections::VecDeque<v2::DisplayUseRequest>,
    turns: std::collections::VecDeque<(capyio_core::RouteId, u64, bool)>,
    bindings: BTreeMap<Vec<u8>, BindingState>,
}
impl Drop for Streams {
    fn drop(&mut self) {
        self.live.store(false, Ordering::Release);
    }
}
impl Streams {
    fn handle(&mut self) -> Result<NonZeroU64, Error> {
        if self.handles.len() >= 4096 {
            return Err(capyio_transport::Error::Capacity.into());
        }
        let h = allocate_handle(&self.handles)?;
        self.handles.insert(h);
        Ok(h)
    }
}
fn register_media_port(
    m: &Streams,
    r: &Route,
    handle: NonZeroU64,
    mode: Delivery,
) -> Result<capyio_transport::MediaPort, Error> {
    let edge = mode == Delivery::OrderedReliable
        && r.selected_format
            .as_ref()
            .is_some_and(|f| match f.id.as_str() {
                "edge-key-v1" => r.profile == capyio_core::ProfileId::key_events_v1(),
                "edge-pointer-v1" => r.profile == capyio_core::ProfileId::pointer_events_v1(),
                "clipboard-v1" => r.profile == capyio_core::ProfileId::new("capyio.data.bytes", 1),
                _ => false,
            });
    let fabric = &m.network.fabric;
    Ok(if edge {
        fabric.register_edge_media(handle)?
    } else {
        fabric.register_media(handle, mode)?
    })
}

fn endpoint(p: PortRef) -> Option<v2::Endpoint> {
    Some(v2::Endpoint {
        node: p.node_id.as_uuid().as_bytes().to_vec(),
        capability: p.capability_id.as_uuid().as_bytes().to_vec(),
        port: p.port_id.as_uuid().as_bytes().to_vec(),
    })
}
fn binding(r: &Route, s: StreamId, mode: Delivery) -> Result<v2::StreamBinding, Error> {
    let f = r
        .selected_format
        .as_ref()
        .filter(|f| {
            f.parameters.is_empty() || r.profile == capyio_core::ProfileId::display_frames_v1()
        })
        .ok_or(Error::InvalidPeerRoute)?;
    let qos = match &r.selected_qos_mode {
        Some(QosMode::Interactive) => "interactive",
        Some(QosMode::Basic) => "basic",
        Some(QosMode::Measurement) => "measurement",
        _ => return Err(Error::InvalidPeerRoute),
    };
    Ok(v2::StreamBinding {
        route: r.id.as_uuid().as_bytes().to_vec(),
        stream: s.as_uuid().as_bytes().to_vec(),
        epoch: r.epoch,
        source: endpoint(r.source),
        sink: endpoint(r.sink),
        profile: r.profile.name.clone(),
        profile_major: r.profile.major.into(),
        format: f.id.clone(),
        format_parameters: f
            .parameters
            .iter()
            .map(|(key, value)| v2::FormatParameter {
                key: key.clone(),
                value: value.clone(),
            })
            .collect(),
        qos: qos.into(),
        delivery: match mode {
            Delivery::OrderedReliable => 1,
            Delivery::DeadlineDatagram => 2,
        },
    })
}
impl CatalogControlLink {
    pub(super) fn init_media(&mut self, connection: [u8; 16]) -> Result<(), Error> {
        let ctx = exporter_context(
            self.local_node_id,
            self.peer_node_id,
            self.session_id(),
            connection,
        );
        let mut root = [0; 32];
        self.export_keying_material(&mut root, EXPORTER_LABEL, &ctx)?;
        self.media = Some(Streams {
            fences: Default::default(),
            keys: SessionKeys::new(
                &root,
                self.session_id(),
                self.local_node_id,
                self.peer_node_id,
            ),
            live: Arc::new(AtomicBool::new(true)),
            handles: Default::default(),
            incoming: Default::default(),
            outgoing: Default::default(),
            seen: Default::default(),
            network: carriers::Network::new(self.socket_addresses()?),
            paths: None,
            known_paths: Default::default(),
            workstation: Default::default(),
            bindings: Default::default(),
            turns: Default::default(),
            camera_control: None,
            touchpad_requests: Default::default(),
            display_request: Default::default(),
        });
        root.fill(0);
        Ok(())
    }
    pub fn encrypted_media(&self) -> bool {
        self.media.is_some()
    }

    pub fn take_camera_control(&mut self) -> Option<v2::CameraControl> {
        self.media.as_mut()?.camera_control.take()
    }
    pub fn send_camera_control(&mut self, control: v2::CameraControl) -> Result<(), Error> {
        if !control.valid() {
            return Err(Error::InvalidPeerControlMessage);
        }
        self.send_negotiation(Transport::CameraControl(control))
    }

    pub fn take_touchpad_use(&mut self) -> Option<v2::TouchpadUse> {
        self.media.as_mut()?.touchpad_requests.pop_front()
    }
    pub fn send_touchpad_use(&mut self, request: v2::TouchpadUse) -> Result<(), Error> {
        self.send_negotiation(Transport::TouchpadUse(request))
    }
    pub fn take_display_request(&mut self) -> Option<v2::DisplayUseRequest> {
        self.media.as_mut()?.display_request.pop_front()
    }
    pub fn request_display(&mut self, request: v2::DisplayUseRequest) -> Result<(), Error> {
        self.send_negotiation(Transport::DisplayUseRequest(request))
    }
    pub fn take_display_turn(&mut self) -> Option<(capyio_core::RouteId, u64, bool)> {
        self.media.as_mut()?.turns.pop_front()
    }
    pub fn send_display_turn(&mut self, route: &Route, prior: u64, ack: bool) -> Result<(), Error> {
        if route.session_id != self.session_id()
            || route.profile != capyio_core::ProfileId::display_frames_v1()
            || ((if ack { route.source } else { route.sink }).node_id != self.local_node_id)
            || if ack {
                prior.checked_add(1) != Some(route.epoch)
            } else {
                route.epoch != prior
            }
        {
            return Err(Error::BindingMismatch);
        }
        self.send_negotiation(Transport::DisplayQuarterTurn(v2::DisplayQuarterTurn {
            route: route.id.as_uuid().as_bytes().to_vec(),
            prior_epoch: prior,
            acknowledged: ack,
        }))
    }
    pub fn retire_display_epoch(&mut self, id: capyio_core::RouteId, epoch: u64) {
        let Some(m) = self.media.as_mut() else { return };
        let old = |b: &v2::StreamBinding| b.route == id.as_uuid().as_bytes() && b.epoch == epoch;
        m.incoming
            .retain(|_, o| !o.binding.as_ref().is_some_and(old));
        m.outgoing
            .retain(|_, p| !(p.ctx.route == id && p.ctx.epoch == epoch));
        m.bindings.retain(|_, b| {
            if old(&b.binding) {
                if let Some(s) = b.slot.upgrade() {
                    s.retire();
                }
                false
            } else {
                true
            }
        });
    }
    /// Resolve the two pending office-display offers against the receiver's own live Route.
    /// Requiring both prevents exposure of a half-open presentation.
    /// Accept exactly one ordered stream for the admitted local sink and epoch.
    pub fn accept_ordered_stream(
        &mut self,
        route: &Route,
        now: u64,
    ) -> Result<Option<PreparedMedia>, Error> {
        if route.sink.node_id != self.local_node_id {
            return Err(Error::InvalidPeerRoute);
        }
        self.check_stream(route, now)?;
        let mut offers = self
            .media
            .as_ref()
            .ok_or(Error::Closed)?
            .incoming
            .values()
            .filter_map(|o| o.binding.as_ref())
            .filter(|b| b.route == route.id.as_uuid().as_bytes() && b.epoch == route.epoch);
        let Some(b) = offers.next() else {
            return Ok(None);
        };
        if offers.next().is_some() {
            return Err(Error::BindingMismatch);
        }
        let stream = StreamId::from(
            capyio_protocol::parse_wire_uuid(&b.stream).ok_or(Error::BindingMismatch)?,
        );
        self.accept_stream(route, stream, Delivery::OrderedReliable, now)
            .map(Some)
    }
    pub fn accept_display_streams(
        &mut self,
        route: &Route,
        now: u64,
    ) -> Result<Option<(PreparedMedia, PreparedMedia)>, Error> {
        if route.profile != capyio_core::ProfileId::display_frames_v1()
            || route.sink.node_id != self.local_node_id
        {
            return Err(Error::InvalidPeerRoute);
        }
        self.check_stream(route, now)?;
        let mut video = None;
        let mut cursor = None;
        for offer in self.media.as_ref().ok_or(Error::Closed)?.incoming.values() {
            let b = offer.binding.as_ref().ok_or(Error::InvalidPeerRoute)?;
            if b.route != route.id.as_uuid().as_bytes() || b.epoch != route.epoch {
                continue;
            }
            let stream = StreamId::from(
                capyio_protocol::parse_wire_uuid(&b.stream).ok_or(Error::BindingMismatch)?,
            );
            let (slot, delivery) = match b.delivery {
                1 => (&mut video, Delivery::OrderedReliable),
                2 => (&mut cursor, Delivery::DeadlineDatagram),
                _ => return Err(Error::BindingMismatch),
            };
            if slot.replace(stream).is_some() || *b != binding(route, stream, delivery)? {
                return Err(Error::BindingMismatch);
            }
        }
        let (Some(v), Some(c)) = (video, cursor) else {
            return Ok(None);
        };
        Ok(Some((
            self.accept_stream(route, v, Delivery::OrderedReliable, now)?,
            self.accept_stream(route, c, Delivery::DeadlineDatagram, now)?,
        )))
    }

    pub fn transport_observation(
        &self,
        control_rtt: Option<std::time::Duration>,
    ) -> Option<TransportObservation> {
        let network = &self.media.as_ref()?.network;
        let micros = |rtt: std::time::Duration| u64::try_from(rtt.as_micros()).unwrap_or(u64::MAX);
        if let Some((path, rtt)) = network.fabric.active_observation() {
            return Some(TransportObservation {
                bearer: Some(bearer_label(path.bearer)),
                rtt_micros: rtt.map(micros),
                plane: "data",
            });
        }
        Some(TransportObservation {
            bearer: network.control_bearer().map(bearer_label),
            rtt_micros: control_rtt.map(micros),
            plane: "control",
        })
    }
    pub fn socket_addresses(&self) -> Result<(SocketAddr, SocketAddr), Error> {
        Ok(match self.channel.as_ref().ok_or(Error::Closed)? {
            Channel::Dialed(c) => c.socket_addrs()?,
            Channel::Accepted(c) => c.socket_addrs()?,
        })
    }
    fn send_negotiation(&mut self, t: Transport) -> Result<(), Error> {
        let msg = v2::Envelope {
            major: 2,
            session_id: self.session_id().as_uuid().as_bytes().to_vec(),
            message_id: MessageId::new().as_uuid().as_bytes().to_vec(),
            transport: Some(t),
            ..Default::default()
        };
        match self.channel.as_mut().ok_or(Error::Closed)? {
            Channel::Dialed(c) => c.send_transport(&msg)?,
            Channel::Accepted(c) => c.send_transport(&msg)?,
        };
        Ok(())
    }
    pub(super) fn receive_message_bytes(&mut self) -> Result<Vec<u8>, Error> {
        for _ in 0..256 {
            let msg = match self.channel.as_mut().ok_or(Error::Closed)? {
                Channel::Dialed(c) => c.receive_ready(),
                Channel::Accepted(c) => c.receive_ready(),
            };
            let msg = match msg {
                Ok(v) => v,
                Err(e) => {
                    self.close();
                    return Err(e.into());
                }
            };
            if msg.transport.is_none() {
                return Ok(msg.control_payload);
            }
            self.apply_negotiation(msg)?;
        }
        Err(Error::InvalidPeerControlMessage)
    }
    fn apply_negotiation(&mut self, e: v2::Envelope) -> Result<(), Error> {
        if e.session_id != self.session_id().as_uuid().as_bytes() {
            return Err(Error::BindingMismatch);
        }
        let m = self.media.as_mut().ok_or(Error::Closed)?;
        let bytes = e.encode_to_vec();
        if let Some(old) = m.seen.get(&e.message_id) {
            return if old == &bytes {
                Ok(())
            } else {
                Err(Error::InvalidPeerControlMessage)
            };
        }
        if m.seen.len() >= 4096 {
            return Err(capyio_transport::Error::Capacity.into());
        }
        m.seen.insert(e.message_id, bytes);
        match e.transport.ok_or(Error::InvalidPeerControlMessage)? {
            Transport::CameraControl(c) => {
                m.camera_control = Some(c);
            }
            Transport::TouchpadUse(r) => {
                if m.touchpad_requests.len() >= 8 {
                    return Err(Error::InvalidPeerControlMessage);
                }
                m.touchpad_requests.push_back(r);
            }
            Transport::DisplayUseRequest(r) => {
                if m.display_request.len() >= 8 {
                    return Err(Error::InvalidPeerControlMessage);
                }
                m.display_request.push_back(r);
            }
            Transport::DisplayQuarterTurn(t) => {
                let route = capyio_core::RouteId::from(
                    capyio_protocol::parse_wire_uuid(&t.route).ok_or(Error::BindingMismatch)?,
                );
                if m.turns.len() >= 32 {
                    return Err(Error::InvalidPeerControlMessage);
                }
                m.turns.push_back((route, t.prior_epoch, t.acknowledged));
            }
            t @ (Transport::PreemptRoute(_) | Transport::PreemptResult(_)) => {
                if m.workstation.len() >= 32 {
                    return Err(Error::InvalidPeerControlMessage);
                }
                m.workstation.push_back(workstation::decode(
                    t,
                    self.local_node_id,
                    self.peer_node_id,
                )?);
            }
            Transport::StreamOpen(open) => {
                let b = open.binding.as_ref().ok_or(Error::InvalidPeerRoute)?;
                let a = &b.source.as_ref().ok_or(Error::InvalidPeerRoute)?.node;
                let z = &b.sink.as_ref().ok_or(Error::InvalidPeerRoute)?.node;
                let local = self.local_node_id.as_uuid();
                let peer = self.peer_node_id.as_uuid();
                if !(a == local.as_bytes() && z == peer.as_bytes()
                    || a == peer.as_bytes() && z == local.as_bytes())
                    || m.incoming.len() >= 64
                    || m.bindings.contains_key(&b.stream)
                    || m.incoming.contains_key(&b.stream)
                {
                    return Err(Error::BindingMismatch);
                }
                m.incoming.insert(b.stream.clone(), open);
            }
            Transport::StreamAccept(a) => {
                let open = a.open.ok_or(Error::BindingMismatch)?;
                let stream = &open.binding.as_ref().ok_or(Error::BindingMismatch)?.stream;
                let p = m
                    .outgoing
                    .remove(stream)
                    .filter(|p| p.open == open)
                    .ok_or(Error::BindingMismatch)?;
                let peer_handle =
                    NonZeroU64::new(a.receive_handle).ok_or(Error::BindingMismatch)?;
                let Some(binding) = m.bindings.get_mut(stream) else {
                    return Ok(());
                };
                binding.peer = Some(peer_handle);
                let tx = m.keys.sender(Some(p.ctx), 1, peer_handle)?;
                let _ = p.reply.send(tx);
            }
            Transport::PathOffer(p) => {
                m.known_paths.extend(p.paths.iter().map(|c| c.id));
                if m.known_paths.len() > 8 {
                    return Err(Error::BindingMismatch);
                }
                if let Some(old) = &m.paths {
                    m.network.peer_update(old, &p)?;
                }
                m.paths = Some(p);
                if m.network.in_use() {
                    self.prepare_carriers(None)?;
                }
            }
            Transport::PathSwitch(p) => self.path_switch(p)?,
            Transport::KeyUpdate(k) => self.key_update(k)?,
        }
        Ok(())
    }
    fn check_stream(&self, r: &Route, now: u64) -> Result<(), Error> {
        let nodes = (r.source.node_id, r.sink.node_id);
        if r.session_id != self.session_id()
            || !(nodes == (self.local_node_id, self.peer_node_id)
                || nodes == (self.peer_node_id, self.local_node_id))
            || !matches!(r.state, RouteState::Starting | RouteState::Active)
            || !matches!(r.authorization,AuthorizationState::Authorized{expires_at_ms:Some(t)} if t>now)
        {
            return Err(Error::InvalidPeerRoute);
        }
        Ok(())
    }
    /// Called by the native Route owner after acquiring its hardware lease.
    pub fn open_stream(
        &mut self,
        r: &Route,
        s: StreamId,
        mode: Delivery,
        now: u64,
    ) -> Result<PreparedMedia, Error> {
        self.check_stream(r, now)?;
        self.prepare_carriers(Some(r.source.node_id == self.local_node_id))?;
        let b = binding(r, s, mode)?;
        let m = self.media.as_mut().ok_or(Error::Closed)?;
        if m.outgoing.len() >= 64
            || m.outgoing.contains_key(&b.stream)
            || m.bindings.contains_key(&b.stream)
        {
            return Err(Error::InvalidPeerRoute);
        }
        let ctx = StreamContext {
            route: r.id,
            stream: s,
            epoch: r.epoch,
        };
        let handle = m.handle()?;
        let (reply, sender) = mpsc::sync_channel(1);
        let rotations = m.fences.rotations(r.id)?;
        m.bindings.insert(
            b.stream.clone(),
            BindingState::new(b.clone(), ctx, handle, None, &rotations),
        );
        let ready = PreparedMedia {
            rotations,
            port: register_media_port(m, r, handle, mode)?,
            receiver: m.keys.receiver(Some(ctx), 1, handle)?,
            sender,
            mode,
            session_live: m.live.clone(),
        };
        let id = b.stream.clone();
        let open = v2::StreamOpen {
            binding: Some(b),
            receive_handle: handle.get(),
        };
        m.outgoing.insert(
            id,
            Pending {
                open: open.clone(),
                ctx,
                reply,
            },
        );
        self.send_negotiation(Transport::StreamOpen(open))?;
        Ok(ready)
    }
    pub fn accept_stream(
        &mut self,
        r: &Route,
        s: StreamId,
        mode: Delivery,
        now: u64,
    ) -> Result<PreparedMedia, Error> {
        self.check_stream(r, now)?;
        self.prepare_carriers(Some(r.source.node_id == self.local_node_id))?;
        let b = binding(r, s, mode)?;
        let m = self.media.as_mut().ok_or(Error::Closed)?;
        let open = m
            .incoming
            .remove(&b.stream)
            .filter(|o| o.binding.as_ref() == Some(&b))
            .ok_or(Error::BindingMismatch)?;
        let ctx = StreamContext {
            route: r.id,
            stream: s,
            epoch: r.epoch,
        };
        let handle = m.handle()?;
        let (s, sender) = mpsc::sync_channel(1);
        let tx = m.keys.sender(
            Some(ctx),
            1,
            NonZeroU64::new(open.receive_handle).ok_or(Error::BindingMismatch)?,
        )?;
        s.send(tx).map_err(|_| Error::Closed)?;
        let rotations = m.fences.rotations(r.id)?;
        m.bindings.insert(
            b.stream.clone(),
            BindingState::new(
                b,
                ctx,
                handle,
                NonZeroU64::new(open.receive_handle),
                &rotations,
            ),
        );
        let ready = PreparedMedia {
            rotations,
            port: register_media_port(m, r, handle, mode)?,
            receiver: m.keys.receiver(Some(ctx), 1, handle)?,
            sender,
            mode,
            session_live: m.live.clone(),
        };
        self.send_negotiation(Transport::StreamAccept(v2::StreamAccept {
            open: Some(open),
            receive_handle: handle.get(),
        }))?;
        Ok(ready)
    }
}
