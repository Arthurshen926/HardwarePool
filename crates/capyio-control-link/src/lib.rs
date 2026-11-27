#![forbid(unsafe_code)]

//! Platform composition for already-authenticated, host-authorized Sessions.
//! Prepare/apply touch Runtime but never sockets. Send/receive touch sockets
//! but never Runtime, so a platform need not hold its Runtime lock during I/O.

use std::collections::BTreeSet;

use capyio_control_host::{
    AdmittedPeerBinding, ControlHostError, PeerCatalogControlHost, PublicationError,
};
use capyio_control_tls::{
    AuthenticatedControlClientChannel, AuthenticatedControlServerChannel, ControlTlsBinding,
    ControlTlsError,
};
use capyio_core::{
    AuthorizationState, CapabilityId, MessageId, NodeDescriptor, NodeId, Platform, PortRef,
    ProtocolVersion, Route, RouteId, RouteState, SessionState,
};
use capyio_protocol::{
    PortLeaseAction, RouteCommandAction, ValidatedControlHeartbeat, ValidatedPortLeaseRequest,
    ValidatedPortLeaseResponse, ValidatedRouteCommand, ValidatedRouteStatus,
    decode_catalog_snapshot, decode_control_heartbeat, decode_envelope, decode_port_lease_request,
    decode_port_lease_response, decode_route_command, decode_route_status,
    encode_control_heartbeat, encode_port_lease_request, encode_route_command, encode_route_status,
    v1,
};
use capyio_runtime::{NodeRuntime, PortLeasePolicy, RuntimeError};
use thiserror::Error;

pub mod media;
enum Channel {
    Dialed(AuthenticatedControlClientChannel),
    Accepted(AuthenticatedControlServerChannel),
}

/// No global Node role: dialed/accepted describe this connection only.
pub struct CatalogControlLink {
    published: BTreeSet<PortRef>,
    media: Option<media::Streams>,
    mesh_owner: Option<mesh::CandidateTicket>,
    instance_id: MessageId,
    channel: Option<Channel>,
    binding: ControlTlsBinding,
    local_node_id: NodeId,
    peer_node_id: NodeId,
    host: PeerCatalogControlHost,
}

/// One bounded, publication-filtered snapshot. A host must serialize publication
/// changes with its send queue; preparing does not authorize hardware use.
pub struct PreparedCatalog {
    published: BTreeSet<PortRef>,
    instance_id: MessageId,
    binding: ControlTlsBinding,
    local_node_id: NodeId,
    bytes: Vec<u8>,
}

/// Authenticated incoming bytes, not yet admitted to a Runtime.
pub struct ReceivedCatalog {
    instance_id: MessageId,
    binding: ControlTlsBinding,
    peer_node_id: NodeId,
    bytes: Vec<u8>,
}

pub enum ReceivedControlMessage {
    DisplaySessionControl(v1::DisplaySessionControl),
    ControllerSettingsRequest(v1::ControllerSettingsRequest),
    ControllerSettingsState(v1::ControllerSettingsState),
    ControllerReceiverOffer(v1::ControllerReceiverOffer),
    Catalog(ReceivedCatalog),
    Heartbeat(ValidatedControlHeartbeat),
    RouteCommand(ValidatedRouteCommand),
    RouteStatus(Box<ValidatedRouteStatus>),
    PortLeaseRequest(ReceivedPortLeaseRequest),
    PortLeaseResponse(ValidatedPortLeaseResponse),
}

fn valid_controller_offer(offer: &v1::ControllerReceiverOffer) -> bool {
    if offer.port == 0 {
        return offer
            .host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| !ip.is_unspecified() && !ip.is_multicast())
            && offer.token.is_empty();
    }
    offer.port <= u16::MAX as u32
        && offer
            .host
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| !ip.is_unspecified() && !ip.is_multicast())
        && (8..=64).contains(&offer.token.len())
        && offer.token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

mod mesh;
pub use mesh::{MeshSessions, SelectedSession};
mod native_audio;
pub use native_audio::NativeAudioWorkerPreparation;

pub struct PreparedPortLeaseResponse {
    instance_id: MessageId,
    bytes: Vec<u8>,
}

pub struct ReceivedPortLeaseRequest {
    instance_id: MessageId,
    binding: ControlTlsBinding,
    request: ValidatedPortLeaseRequest,
    bytes: Vec<u8>,
}

impl ReceivedPortLeaseRequest {
    #[must_use]
    pub const fn request(&self) -> ValidatedPortLeaseRequest {
        self.request
    }
}

impl CatalogControlLink {
    pub fn export_keying_material(
        &self,
        output: &mut [u8],
        label: &[u8],
        context: &[u8],
    ) -> Result<(), CatalogLinkError> {
        match self.channel.as_ref().ok_or(CatalogLinkError::Closed)? {
            Channel::Dialed(c) => c.export_keying_material(output, label, context)?,
            Channel::Accepted(c) => c.export_keying_material(output, label, context)?,
        }
        Ok(())
    }
    #[must_use]
    pub const fn tls_binding(&self) -> ControlTlsBinding {
        self.binding
    }
    #[must_use]
    pub const fn session_id(&self) -> capyio_core::SessionId {
        self.binding.session_id
    }

    #[must_use]
    pub const fn peer_node_id(&self) -> NodeId {
        self.peer_node_id
    }
    /// Admits either the first connection or an explicit reconnect after every
    /// earlier Session for this peer is closed.
    pub fn admit_dialed_peer(
        runtime: &mut NodeRuntime,
        channel: AuthenticatedControlClientChannel,
        paired_display_name: String,
    ) -> Result<Self, CatalogLinkError> {
        Self::admit_peer(runtime, Channel::Dialed(channel), paired_display_name)
    }

    pub fn admit_accepted_peer(
        runtime: &mut NodeRuntime,
        channel: AuthenticatedControlServerChannel,
        paired_display_name: String,
    ) -> Result<Self, CatalogLinkError> {
        Self::admit_peer(runtime, Channel::Accepted(channel), paired_display_name)
    }

    /// Transactionally admits a first authenticated connection for a peer not
    /// yet present in this Runtime. Reconnect of an existing peer is a separate
    /// lifecycle operation and deliberately fails closed here.
    pub fn admit_dialed_new_peer(
        runtime: &mut NodeRuntime,
        channel: AuthenticatedControlClientChannel,
        paired_display_name: String,
    ) -> Result<Self, CatalogLinkError> {
        Self::admit_new_peer(runtime, Channel::Dialed(channel), paired_display_name)
    }

    /// Server-side counterpart to `admit_dialed_new_peer`.
    pub fn admit_accepted_new_peer(
        runtime: &mut NodeRuntime,
        channel: AuthenticatedControlServerChannel,
        paired_display_name: String,
    ) -> Result<Self, CatalogLinkError> {
        Self::admit_new_peer(runtime, Channel::Accepted(channel), paired_display_name)
    }

    pub fn from_dialed(channel: AuthenticatedControlClientChannel) -> Self {
        let binding = channel.binding();
        Self::new(
            Channel::Dialed(channel),
            binding,
            binding.client_node_id,
            binding.server_node_id,
        )
    }

    pub fn from_accepted(channel: AuthenticatedControlServerChannel) -> Self {
        let binding = channel.binding();
        Self::new(
            Channel::Accepted(channel),
            binding,
            binding.server_node_id,
            binding.client_node_id,
        )
    }

    fn new(channel: Channel, binding: ControlTlsBinding, local: NodeId, peer: NodeId) -> Self {
        Self {
            published: Default::default(),
            media: None,
            mesh_owner: None,
            instance_id: MessageId::new(),
            channel: Some(channel),
            binding,
            local_node_id: local,
            peer_node_id: peer,
            host: PeerCatalogControlHost::new(AdmittedPeerBinding::new(binding.session_id, peer)),
        }
    }

    fn admit_new_peer(
        runtime: &mut NodeRuntime,
        channel: Channel,
        paired_display_name: String,
    ) -> Result<Self, CatalogLinkError> {
        let binding = match &channel {
            Channel::Dialed(channel) => channel.binding(),
            Channel::Accepted(channel) => channel.binding(),
        };
        let (local_node_id, peer_node_id) = match &channel {
            Channel::Dialed(_) => (binding.client_node_id, binding.server_node_id),
            Channel::Accepted(_) => (binding.server_node_id, binding.client_node_id),
        };
        let snapshot = runtime.snapshot();
        if snapshot.local_node.id != local_node_id {
            return Err(CatalogLinkError::BindingMismatch);
        }
        if snapshot.peers.iter().any(|peer| peer.id == peer_node_id) {
            return Err(CatalogLinkError::PeerAlreadyPresent);
        }

        let mut candidate = runtime.clone();
        let provisional_peer = NodeDescriptor::new(
            peer_node_id,
            paired_display_name,
            Platform::Unknown("pending_authenticated_catalog".to_owned()),
            "pending",
            "pending",
            [ProtocolVersion::new(1, 1)],
        );
        candidate.register_peer(provisional_peer, true)?;
        candidate.open_session_with_id(binding.session_id, peer_node_id)?;
        let link = Self::new(channel, binding, local_node_id, peer_node_id);
        link.validate_runtime(&candidate)?;
        *runtime = candidate;
        Ok(link)
    }

    fn admit_peer(
        runtime: &mut NodeRuntime,
        channel: Channel,
        paired_display_name: String,
    ) -> Result<Self, CatalogLinkError> {
        let binding = match &channel {
            Channel::Dialed(channel) => channel.binding(),
            Channel::Accepted(channel) => channel.binding(),
        };
        let (local_node_id, peer_node_id) = match &channel {
            Channel::Dialed(_) => (binding.client_node_id, binding.server_node_id),
            Channel::Accepted(_) => (binding.server_node_id, binding.client_node_id),
        };
        let snapshot = runtime.snapshot();
        if snapshot.local_node.id != local_node_id {
            return Err(CatalogLinkError::BindingMismatch);
        }
        if !snapshot.peers.iter().any(|peer| peer.id == peer_node_id) {
            return Self::admit_new_peer(runtime, channel, paired_display_name);
        }
        if snapshot.sessions.iter().any(|session| {
            session.remote_node_id == peer_node_id && session.state != SessionState::Closed
        }) {
            return Err(CatalogLinkError::PeerAlreadyPresent);
        }

        let mut candidate = runtime.clone();
        candidate.set_peer_online(peer_node_id, true)?;
        candidate.open_session_with_id(binding.session_id, peer_node_id)?;
        let link = Self::new(channel, binding, local_node_id, peer_node_id);
        link.validate_runtime(&candidate)?;
        *runtime = candidate;
        Ok(link)
    }

    fn validate_runtime(&self, runtime: &NodeRuntime) -> Result<(), CatalogLinkError> {
        if self.channel.is_none() {
            return Err(CatalogLinkError::Closed);
        }
        let session = runtime.session(self.binding.session_id)?;
        if session.local_node_id != self.local_node_id
            || session.remote_node_id != self.peer_node_id
        {
            return Err(CatalogLinkError::BindingMismatch);
        }
        if session.state != SessionState::Ready {
            return Err(CatalogLinkError::SessionNotReady);
        }
        Ok(())
    }

    /// Call while observing Runtime, then release its lock before send_catalog.
    pub fn prepare_catalog(
        &self,
        runtime: &NodeRuntime,
        selected: &BTreeSet<CapabilityId>,
    ) -> Result<PreparedCatalog, CatalogLinkError> {
        self.validate_runtime(runtime)?;
        let local = runtime.snapshot().local_node;
        if local.id != self.local_node_id {
            return Err(CatalogLinkError::BindingMismatch);
        }
        let catalog = capyio_control_host::project_publication_catalog(&local, selected)?;
        let published = catalog
            .capabilities
            .values()
            .flat_map(|cap| {
                cap.ports.keys().map(move |&port_id| PortRef {
                    node_id: local.id,
                    capability_id: cap.id,
                    port_id,
                })
            })
            .collect();
        Ok(PreparedCatalog {
            published,
            instance_id: self.instance_id,
            binding: self.binding,
            local_node_id: local.id,
            bytes: capyio_protocol::encode_catalog_snapshot(self.session_id(), &catalog)?,
        })
    }

    /// Performs bounded framed I/O without borrowing Runtime. Dialer sends first;
    /// acceptor receives first, to avoid both sides blocking on large writes.
    pub fn send_catalog(&mut self, catalog: PreparedCatalog) -> Result<(), CatalogLinkError> {
        if catalog.instance_id != self.instance_id
            || catalog.binding != self.binding
            || catalog.local_node_id != self.local_node_id
        {
            return Err(CatalogLinkError::BindingMismatch);
        }
        let result = match self.channel.as_mut().ok_or(CatalogLinkError::Closed)? {
            Channel::Dialed(channel) => channel.send_envelope(&catalog.bytes),
            Channel::Accepted(channel) => channel.send_envelope(&catalog.bytes),
        };
        if result.is_err() {
            self.close();
        } else {
            self.published = catalog.published;
        }
        result.map_err(Into::into)
    }

    pub fn published_port(&self, port: PortRef) -> bool {
        self.published.contains(&port)
    }

    /// Receives exactly one CatalogSnapshot; unsupported payloads and wrong
    /// identities terminate this catalog-only connection before Runtime access.
    pub fn receive_catalog(&mut self) -> Result<ReceivedCatalog, CatalogLinkError> {
        match self.receive_control_message()? {
            ReceivedControlMessage::Catalog(catalog) => Ok(catalog),
            _ => {
                self.close();
                Err(CatalogLinkError::UnexpectedPeerControlMessage)
            }
        }
    }

    /// Receives one authenticated catalog or heartbeat frame and validates its
    /// exact Session/Node binding before exposing the typed message.
    pub fn receive_control_message(&mut self) -> Result<ReceivedControlMessage, CatalogLinkError> {
        let bytes = self.receive_message_bytes()?;
        let envelope =
            decode_envelope(&bytes).map_err(|_| CatalogLinkError::InvalidPeerControlMessage)?;
        let message = match envelope.payload {
            Some(v1::envelope::Payload::ControllerSettingsRequest(value)) => {
                if envelope.session_id != self.binding.session_id.to_string()
                    || value.request_id == 0
                    || value.expected_revision == 0
                    || value.haptics_strength > 100
                    || value
                        .touchpad_options
                        .is_some_and(|v| !capyio_protocol::valid_touchpad_options(v))
                {
                    return Err(CatalogLinkError::InvalidPeerControlMessage);
                }
                return Ok(ReceivedControlMessage::ControllerSettingsRequest(value));
            }
            Some(v1::envelope::Payload::ControllerSettingsState(value)) => {
                if envelope.session_id != self.binding.session_id.to_string()
                    || value.revision == 0
                    || value.haptics_strength > 100
                    || value
                        .touchpad_options
                        .is_some_and(|v| !capyio_protocol::valid_touchpad_options(v))
                    || value.error.len() > 128
                {
                    return Err(CatalogLinkError::InvalidPeerControlMessage);
                }
                return Ok(ReceivedControlMessage::ControllerSettingsState(value));
            }
            Some(v1::envelope::Payload::DisplaySessionControl(value)) => {
                if envelope.session_id != self.binding.session_id.to_string()
                    || capyio_protocol::validate_display_session_control(&value).is_err()
                {
                    self.close();
                    return Err(CatalogLinkError::InvalidPeerControlMessage);
                }
                return Ok(ReceivedControlMessage::DisplaySessionControl(value));
            }
            Some(v1::envelope::Payload::ControllerReceiverOffer(offer)) => {
                if envelope.session_id != self.binding.session_id.to_string()
                    || !valid_controller_offer(&offer)
                {
                    self.close();
                    return Err(CatalogLinkError::InvalidPeerControlMessage);
                }
                return Ok(ReceivedControlMessage::ControllerReceiverOffer(offer));
            }
            Some(v1::envelope::Payload::ControlHeartbeat(_)) => {
                ReceivedControlMessage::Heartbeat(decode_control_heartbeat(&bytes)?)
            }
            Some(v1::envelope::Payload::CatalogSnapshot(_)) => {
                let catalog = decode_catalog_snapshot(&bytes)?;
                if catalog.session_id != self.binding.session_id
                    || catalog.node.id != self.peer_node_id
                {
                    self.close();
                    return Err(CatalogLinkError::InvalidPeerCatalog);
                }
                return Ok(ReceivedControlMessage::Catalog(ReceivedCatalog {
                    instance_id: self.instance_id,
                    binding: self.binding,
                    peer_node_id: self.peer_node_id,
                    bytes,
                }));
            }
            Some(v1::envelope::Payload::RouteCommand(_)) => {
                ReceivedControlMessage::RouteCommand(decode_route_command(&bytes)?)
            }
            Some(v1::envelope::Payload::RouteStatus(_)) => {
                let status = match decode_route_status(&bytes) {
                    Ok(status) => status,
                    Err(error) => {
                        self.close();
                        return Err(error.into());
                    }
                };
                if (status.audio_failure.is_some() || status.audio_check.is_some())
                    && (status.session_id != self.binding.session_id
                        || !((status.route.source.node_id == self.local_node_id
                            && status.route.sink.node_id == self.peer_node_id)
                            || (status.route.sink.node_id == self.local_node_id
                                && status.route.source.node_id == self.peer_node_id)))
                {
                    self.close();
                    return Err(CatalogLinkError::InvalidPeerRoute);
                }
                if status.audio_level.is_some()
                    && (status.route.source.node_id != self.peer_node_id
                        || status.route.sink.node_id != self.local_node_id)
                {
                    return Err(CatalogLinkError::InvalidPeerRoute);
                }
                if let Some(offer) = status.native_audio_data.as_deref().copied() {
                    let other = match offer.endpoint {
                        capyio_protocol::NativeAudioEndpoint::Source => status.route.sink.node_id,
                        capyio_protocol::NativeAudioEndpoint::Sink => status.route.source.node_id,
                    };
                    if offer.owner(&status.route) != self.peer_node_id
                        || other != self.local_node_id
                    {
                        self.close();
                        return Err(CatalogLinkError::InvalidPeerRoute);
                    }
                }
                if status.camera_data.is_some()
                    && (status.route.sink.node_id != self.peer_node_id
                        || status.route.source.node_id != self.local_node_id)
                {
                    return Err(CatalogLinkError::InvalidPeerRoute);
                }
                ReceivedControlMessage::RouteStatus(Box::new(status))
            }
            Some(v1::envelope::Payload::PortLeaseRequest(_)) => {
                let request = decode_port_lease_request(&bytes)?;
                if request.session_id != self.binding.session_id {
                    self.close();
                    return Err(CatalogLinkError::BindingMismatch);
                }
                return Ok(ReceivedControlMessage::PortLeaseRequest(
                    ReceivedPortLeaseRequest {
                        instance_id: self.instance_id,
                        binding: self.binding,
                        request,
                        bytes,
                    },
                ));
            }
            Some(v1::envelope::Payload::PortLeaseResponse(_)) => {
                ReceivedControlMessage::PortLeaseResponse(decode_port_lease_response(&bytes)?)
            }
            _ => {
                self.close();
                return Err(CatalogLinkError::InvalidPeerControlMessage);
            }
        };
        let session_id = match &message {
            ReceivedControlMessage::Heartbeat(value) => value.session_id,
            ReceivedControlMessage::RouteCommand(value) => value.session_id,
            ReceivedControlMessage::RouteStatus(value) => value.session_id,
            ReceivedControlMessage::PortLeaseResponse(value) => value.session_id,
            ReceivedControlMessage::Catalog(_) | ReceivedControlMessage::PortLeaseRequest(_) => {
                unreachable!()
            }
            ReceivedControlMessage::DisplaySessionControl(_)
            | ReceivedControlMessage::ControllerReceiverOffer(_)
            | ReceivedControlMessage::ControllerSettingsRequest(_)
            | ReceivedControlMessage::ControllerSettingsState(_) => unreachable!(),
        };
        if session_id != self.binding.session_id {
            self.close();
            return Err(CatalogLinkError::BindingMismatch);
        }
        Ok(message)
    }

    fn send_bytes(&mut self, bytes: &[u8]) -> Result<(), CatalogLinkError> {
        self.media_tick()?;
        let result = match self.channel.as_mut().ok_or(CatalogLinkError::Closed)? {
            Channel::Dialed(channel) => channel.send_envelope(bytes),
            Channel::Accepted(channel) => channel.send_envelope(bytes),
        };
        if result.is_err() {
            self.close();
        }
        result.map_err(Into::into)
    }

    /// Called only for a new Route directly requested by the local user.
    pub fn send_manual_route_proposal(&mut self, route: &Route) -> Result<(), CatalogLinkError> {
        if !self.encrypted_media() {
            return self.send_route_status(route);
        }
        self.send_bytes(&capyio_protocol::encode_manual_route_proposal(
            self.binding.session_id,
            route,
        )?)
    }

    pub fn send_route_status(&mut self, route: &Route) -> Result<(), CatalogLinkError> {
        self.send_bytes(&encode_route_status(self.binding.session_id, route)?)
    }

    pub fn send_audio_failure(
        &mut self,
        route: &Route,
        failure: &capyio_protocol::AudioFailure,
    ) -> Result<(), CatalogLinkError> {
        if !((route.source.node_id == self.local_node_id
            && route.sink.node_id == self.peer_node_id)
            || (route.sink.node_id == self.local_node_id
                && route.source.node_id == self.peer_node_id))
        {
            return Err(CatalogLinkError::InvalidPeerRoute);
        }
        self.send_bytes(&capyio_protocol::encode_route_status_with_audio_failure(
            self.binding.session_id,
            route,
            failure,
        )?)
    }

    pub fn send_audio_check(
        &mut self,
        route: &Route,
        check: &capyio_protocol::v1::AudioCheck,
        now_ms: u64,
    ) -> Result<(), CatalogLinkError> {
        if route.session_id != self.binding.session_id
            || !((route.source.node_id == self.local_node_id
                && route.sink.node_id == self.peer_node_id)
                || (route.sink.node_id == self.local_node_id
                    && route.source.node_id == self.peer_node_id))
            || !matches!(route.authorization, AuthorizationState::Authorized {expires_at_ms: Some(expiry)} if expiry > now_ms)
        {
            return Err(CatalogLinkError::InvalidPeerRoute);
        }
        self.send_bytes(&capyio_protocol::encode_route_status_with_audio_check(
            self.binding.session_id,
            route,
            check,
        )?)
    }

    pub fn send_audio_level(
        &mut self,
        route: &Route,
        level: capyio_protocol::AudioLevel,
        now_ms: u64,
    ) -> Result<(), CatalogLinkError> {
        if route.source.node_id != self.local_node_id
            || route.sink.node_id != self.peer_node_id
            || !matches!(route.authorization, AuthorizationState::Authorized {expires_at_ms:Some(expiry)} if expiry > now_ms)
        {
            return Err(CatalogLinkError::InvalidPeerRoute);
        }
        self.send_bytes(&capyio_protocol::encode_route_status_with_audio_level(
            self.binding.session_id,
            route,
            level,
        )?)
    }

    pub fn send_touchpad_data_offer(
        &mut self,
        route: &Route,
        offer: capyio_protocol::TouchpadDataOffer,
    ) -> Result<(), CatalogLinkError> {
        self.send_bytes(&capyio_protocol::encode_route_status_with_touchpad_data(
            self.binding.session_id,
            route,
            Some(offer),
        )?)
    }

    pub fn send_haptics_data_offer(
        &mut self,
        route: &Route,
        offer: capyio_protocol::HapticsDataOffer,
    ) -> Result<(), CatalogLinkError> {
        self.send_bytes(&capyio_protocol::encode_route_status_with_haptics_data(
            self.binding.session_id,
            route,
            offer,
        )?)
    }

    /// Endpoint metadata for the explicitly insecure native audio lab backend.
    /// Caller must separately authorize that transport and hold current leases.
    pub fn send_native_audio_data_offer(
        &mut self,
        route: &Route,
        offer: capyio_protocol::NativeAudioDataOffer,
        now_ms: u64,
    ) -> Result<(), CatalogLinkError> {
        let other = match offer.endpoint {
            capyio_protocol::NativeAudioEndpoint::Source => route.sink.node_id,
            capyio_protocol::NativeAudioEndpoint::Sink => route.source.node_id,
        };
        if offer.owner(route) != self.local_node_id
            || other != self.peer_node_id
            || !matches!(route.authorization, AuthorizationState::Authorized {
                expires_at_ms: Some(expiry) } if expiry > now_ms)
        {
            return Err(CatalogLinkError::InvalidPeerRoute);
        }
        self.send_bytes(
            &capyio_protocol::encode_route_status_with_native_audio_data(
                self.binding.session_id,
                route,
                offer,
            )?,
        )
    }

    pub fn send_camera_data_offer(
        &mut self,
        route: &Route,
        offer: capyio_protocol::CameraDataOffer,
        now_ms: u64,
    ) -> Result<(), CatalogLinkError> {
        if route.sink.node_id != self.local_node_id
            || route.source.node_id != self.peer_node_id
            || !matches!(route.authorization, AuthorizationState::Authorized { expires_at_ms: Some(expiry) } if expiry > now_ms)
        {
            return Err(CatalogLinkError::InvalidPeerRoute);
        }
        self.send_bytes(&capyio_protocol::encode_route_status_with_camera_data(
            self.binding.session_id,
            route,
            offer,
        )?)
    }

    pub fn send_route_command(
        &mut self,
        route_id: RouteId,
        action: RouteCommandAction,
    ) -> Result<(), CatalogLinkError> {
        self.send_bytes(&encode_route_command(
            self.binding.session_id,
            route_id,
            action,
        )?)
    }

    pub fn send_port_lease_request(
        &mut self,
        route_id: RouteId,
        port: PortRef,
        action: PortLeaseAction,
        ttl_ms: u64,
    ) -> Result<MessageId, CatalogLinkError> {
        let bytes =
            encode_port_lease_request(self.binding.session_id, route_id, port, action, ttl_ms)?;
        let message_id = decode_port_lease_request(&bytes)?.message_id;
        self.send_bytes(&bytes)?;
        Ok(message_id)
    }

    pub fn answer_port_lease_request(
        &mut self,
        runtime: &mut NodeRuntime,
        received: ReceivedPortLeaseRequest,
        now_ms: u64,
    ) -> Result<(), CatalogLinkError> {
        let response = self.prepare_port_lease_response(runtime, received, now_ms)?;
        self.send_port_lease_response(response)
    }

    pub fn prepare_port_lease_response(
        &mut self,
        runtime: &mut NodeRuntime,
        received: ReceivedPortLeaseRequest,
        now_ms: u64,
    ) -> Result<PreparedPortLeaseResponse, CatalogLinkError> {
        if received.instance_id != self.instance_id || received.binding != self.binding {
            return Err(CatalogLinkError::BindingMismatch);
        }
        let response = self
            .host
            .handle_port_lease_request(runtime, &received.bytes, now_ms)?;
        Ok(PreparedPortLeaseResponse {
            instance_id: self.instance_id,
            bytes: response,
        })
    }
    pub fn send_port_lease_response(
        &mut self,
        response: PreparedPortLeaseResponse,
    ) -> Result<(), CatalogLinkError> {
        if response.instance_id != self.instance_id {
            return Err(CatalogLinkError::BindingMismatch);
        }
        self.send_bytes(&response.bytes)
    }

    /// Mirrors a peer Route proposal/status into this Runtime. A new proposal
    /// must be a Draft, unauthorized Route for this exact authenticated
    /// Session. `authorize_local_use` is a platform policy decision (for
    /// example an explicitly published Capability), never a transport default.
    pub fn apply_route_status(
        &self,
        runtime: &mut NodeRuntime,
        status: &ValidatedRouteStatus,
        authorize_local_use: bool,
    ) -> Result<Route, CatalogLinkError> {
        self.validate_runtime(runtime)?;
        if status.session_id != self.binding.session_id
            || status.route.session_id != self.binding.session_id
        {
            return Err(CatalogLinkError::BindingMismatch);
        }
        let incoming = &status.route;
        let local_endpoint = if incoming.source.node_id == self.local_node_id {
            incoming.source
        } else if incoming.sink.node_id == self.local_node_id {
            incoming.sink
        } else {
            return Err(CatalogLinkError::InvalidPeerRoute);
        };
        if let Ok(existing) = runtime.route(incoming.id) {
            if existing.session_id != incoming.session_id
                || existing.source != incoming.source
                || existing.sink != incoming.sink
                || existing.backend != incoming.backend
            {
                return Err(CatalogLinkError::InvalidPeerRoute);
            }
        } else {
            if incoming.state != RouteState::Draft
                || incoming.authorization != AuthorizationState::Pending
            {
                return Err(CatalogLinkError::InvalidPeerRoute);
            }
            runtime.create_route_with_id(
                incoming.id,
                incoming.session_id,
                incoming.source,
                incoming.sink,
                incoming.backend,
            )?;
        }
        if authorize_local_use {
            if runtime.route(incoming.id)?.authorization == AuthorizationState::Pending {
                runtime.authorize_route(incoming.id, None)?;
            }
            if runtime
                .route_port_lease_claim(incoming.id, local_endpoint)
                .is_none()
            {
                match runtime
                    .set_local_port_lease_policy(local_endpoint, PortLeasePolicy::Exclusive)
                {
                    Ok(())
                    | Err(RuntimeError::Lease(capyio_runtime::PortLeaseError::PolicyInUse(_))) => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        Ok(runtime.route(incoming.id)?.clone())
    }

    pub fn apply_route_command(
        &self,
        runtime: &mut NodeRuntime,
        command: &ValidatedRouteCommand,
        now_ms: u64,
    ) -> Result<Route, CatalogLinkError> {
        self.apply_route_command_mode(runtime, command, now_ms, false)
    }

    /// Starts only the staged Runtime lifecycle. A real Adapter must report
    /// readiness separately; receiving Start alone never proves data delivery.
    pub fn stage_route_command(
        &self,
        runtime: &mut NodeRuntime,
        command: &ValidatedRouteCommand,
        now_ms: u64,
    ) -> Result<Route, CatalogLinkError> {
        self.apply_route_command_mode(runtime, command, now_ms, true)
    }

    fn apply_route_command_mode(
        &self,
        runtime: &mut NodeRuntime,
        command: &ValidatedRouteCommand,
        now_ms: u64,
        staged: bool,
    ) -> Result<Route, CatalogLinkError> {
        self.validate_runtime(runtime)?;
        if command.session_id != self.binding.session_id
            || runtime.route(command.route_id)?.session_id != self.binding.session_id
        {
            return Err(CatalogLinkError::BindingMismatch);
        }
        if matches!(command.action, RouteCommandAction::Stop)
            && runtime.is_personal_route(command.route_id)
        {
            runtime.cancel_personal_route(command.route_id)?;
            return Ok(runtime.route(command.route_id)?.clone());
        }
        if matches!(command.action, RouteCommandAction::Start) {
            let route = runtime.route(command.route_id)?;
            let local_endpoint = if route.source.node_id == self.local_node_id {
                route.source
            } else if route.sink.node_id == self.local_node_id {
                route.sink
            } else {
                return Err(CatalogLinkError::InvalidPeerRoute);
            };
            let claim = runtime
                .route_port_lease_claim(command.route_id, local_endpoint)
                .ok_or(CatalogLinkError::RouteLeaseRequired)?;
            if claim.expires_at_ms <= now_ms {
                return Err(CatalogLinkError::RouteLeaseRequired);
            }
        }
        if staged && matches!(command.action, RouteCommandAction::Start) {
            let route = runtime.route(command.route_id)?.clone();
            if route.state == RouteState::Draft {
                let qos = route
                    .compatible_qos_modes
                    .iter()
                    .next()
                    .cloned()
                    .ok_or(CatalogLinkError::InvalidPeerRoute)?;
                runtime.prepare_route(
                    route.id,
                    route.compatible_formats.first().cloned(),
                    qos,
                    now_ms,
                )?;
            }
            if runtime.route(route.id)?.state == RouteState::Prepared {
                runtime.begin_route_start(route.id, now_ms)?;
            }
            if !matches!(
                runtime.route(route.id)?.state,
                RouteState::Starting | RouteState::Active
            ) {
                return Err(CatalogLinkError::InvalidPeerRoute);
            }
            return Ok(runtime.route(route.id)?.clone());
        }
        if matches!(command.action, RouteCommandAction::Stop)
            && runtime.route(command.route_id)?.state == RouteState::Draft
            && runtime.route(command.route_id)?.authorization == AuthorizationState::Pending
        {
            runtime.deny_pending_route(command.route_id)?;
            return Ok(runtime.route(command.route_id)?.clone());
        }
        runtime.set_route_active(
            command.route_id,
            matches!(command.action, RouteCommandAction::Start),
            now_ms,
        )?;
        Ok(runtime.route(command.route_id)?.clone())
    }

    pub fn send_heartbeat(
        &mut self,
        sequence: u64,
        acknowledgement: bool,
    ) -> Result<(), CatalogLinkError> {
        let bytes = encode_control_heartbeat(self.binding.session_id, sequence, acknowledgement)?;
        self.send_bytes(&bytes)
    }

    pub fn send_controller_receiver_offer(
        &mut self,
        offer: v1::ControllerReceiverOffer,
    ) -> Result<(), CatalogLinkError> {
        if !valid_controller_offer(&offer) {
            return Err(CatalogLinkError::InvalidPeerControlMessage);
        }
        let envelope = capyio_protocol::new_envelope(
            Some(self.binding.session_id),
            v1::envelope::Payload::ControllerReceiverOffer(offer),
        );
        let bytes = capyio_protocol::encode_envelope_checked(&envelope)?;
        self.send_bytes(&bytes)
    }

    /// Bounded launch/ack metadata over the already pinned node connection.
    /// Callers must never log the secret-bearing launch record or forward it
    /// to the UI. Receiving it does not itself grant hardware authorization.
    pub fn send_display_session_control(
        &mut self,
        value: v1::DisplaySessionControl,
    ) -> Result<(), CatalogLinkError> {
        capyio_protocol::validate_display_session_control(&value)?;
        let envelope = capyio_protocol::new_envelope(
            Some(self.binding.session_id),
            v1::envelope::Payload::DisplaySessionControl(value),
        );
        self.send_bytes(&capyio_protocol::encode_envelope_checked(&envelope)?)
    }

    pub fn send_controller_settings_request(
        &mut self,
        value: v1::ControllerSettingsRequest,
    ) -> Result<(), CatalogLinkError> {
        let envelope = capyio_protocol::new_envelope(
            Some(self.binding.session_id),
            v1::envelope::Payload::ControllerSettingsRequest(value),
        );
        self.send_bytes(&capyio_protocol::encode_envelope_checked(&envelope)?)
    }

    pub fn send_controller_settings_state(
        &mut self,
        value: v1::ControllerSettingsState,
    ) -> Result<(), CatalogLinkError> {
        let envelope = capyio_protocol::new_envelope(
            Some(self.binding.session_id),
            v1::envelope::Payload::ControllerSettingsState(value),
        );
        self.send_bytes(&capyio_protocol::encode_envelope_checked(&envelope)?)
    }

    pub fn receive_heartbeat(&mut self) -> Result<ValidatedControlHeartbeat, CatalogLinkError> {
        match self.receive_control_message()? {
            ReceivedControlMessage::Heartbeat(heartbeat) => Ok(heartbeat),
            _ => {
                self.close();
                Err(CatalogLinkError::UnexpectedPeerControlMessage)
            }
        }
    }

    /// Rechecks the current Runtime Session, then atomically admits the catalog.
    /// No socket I/O occurs, and no Route or hardware is started or authorized.
    pub fn apply_catalog(
        &mut self,
        runtime: &mut NodeRuntime,
        catalog: ReceivedCatalog,
    ) -> Result<MessageId, CatalogLinkError> {
        if catalog.instance_id != self.instance_id
            || catalog.binding != self.binding
            || catalog.peer_node_id != self.peer_node_id
        {
            return Err(CatalogLinkError::BindingMismatch);
        }
        if let Err(error) = self.validate_runtime(runtime) {
            self.close();
            return Err(error);
        }
        match self.host.admit_catalog(runtime, &catalog.bytes) {
            Ok(id) => Ok(id),
            Err(error) => {
                self.close();
                Err(error.into())
            }
        }
    }

    pub fn close(&mut self) {
        self.media.take();
        self.channel.take();
    }

    /// Drops transport ownership first, then atomically closes the exact bound
    /// Runtime Session. Repeated cleanup is safe.
    pub fn close_and_reconcile(
        &mut self,
        runtime: &mut NodeRuntime,
    ) -> Result<(), CatalogLinkError> {
        self.close();
        let session = runtime.session(self.binding.session_id)?;
        if session.local_node_id != self.local_node_id
            || session.remote_node_id != self.peer_node_id
        {
            return Err(CatalogLinkError::BindingMismatch);
        }
        runtime.close_session(self.binding.session_id)?;
        self.mesh_owner.take();
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.channel.is_none()
    }
}

#[derive(Debug, Error)]
pub enum CatalogLinkError {
    #[error(transparent)]
    DataPlane(#[from] capyio_transport::Error),
    #[error("native audio worker is not ready: {0}")]
    NativeAudioNotReady(&'static str),
    #[error("catalog control connection is closed")]
    Closed,
    #[error("catalog control Runtime/Session/Node binding does not match")]
    BindingMismatch,
    #[error("catalog control Session is not ready")]
    SessionNotReady,
    #[error("authenticated peer already exists; reconnect requires explicit reconciliation")]
    PeerAlreadyPresent,
    #[error("peer catalog is malformed, unsupported or belongs to another Session/Node")]
    InvalidPeerCatalog,
    #[error("peer Route is not a valid proposal/status for this authenticated Session")]
    InvalidPeerRoute,
    #[error("peer Route start requires an active owner-authoritative local Port lease")]
    RouteLeaseRequired,
    #[error("peer control message is malformed or unsupported")]
    InvalidPeerControlMessage,
    #[error("peer sent a valid control message that is not allowed in this exchange step")]
    UnexpectedPeerControlMessage,
    #[error(transparent)]
    Transport(#[from] ControlTlsError),
    #[error(transparent)]
    Runtime(#[from] RuntimeError),
    #[error(transparent)]
    Publication(#[from] PublicationError),
    #[error(transparent)]
    Protocol(#[from] capyio_protocol::ProtocolError),
    #[error(transparent)]
    Admission(#[from] ControlHostError),
}
