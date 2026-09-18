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
    CapabilityId, MessageId, NodeDescriptor, NodeId, Platform, ProtocolVersion, SessionState,
};
use capyio_protocol::{
    ValidatedControlHeartbeat, decode_catalog_snapshot, decode_control_heartbeat,
    encode_control_heartbeat,
};
use capyio_runtime::{NodeRuntime, RuntimeError};
use thiserror::Error;

enum Channel {
    Dialed(AuthenticatedControlClientChannel),
    Accepted(AuthenticatedControlServerChannel),
}

/// No global Node role: dialed/accepted describe this connection only.
pub struct CatalogControlLink {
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
    Catalog(ReceivedCatalog),
    Heartbeat(ValidatedControlHeartbeat),
}

impl CatalogControlLink {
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
        Ok(PreparedCatalog {
            instance_id: self.instance_id,
            binding: self.binding,
            local_node_id: local.id,
            bytes: self.host.encode_local_catalog(&local, selected)?,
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
        }
        result.map_err(Into::into)
    }

    /// Receives exactly one CatalogSnapshot; unsupported payloads and wrong
    /// identities terminate this catalog-only connection before Runtime access.
    pub fn receive_catalog(&mut self) -> Result<ReceivedCatalog, CatalogLinkError> {
        match self.receive_control_message()? {
            ReceivedControlMessage::Catalog(catalog) => Ok(catalog),
            ReceivedControlMessage::Heartbeat(_) => {
                self.close();
                Err(CatalogLinkError::UnexpectedPeerControlMessage)
            }
        }
    }

    /// Receives one authenticated catalog or heartbeat frame and validates its
    /// exact Session/Node binding before exposing the typed message.
    pub fn receive_control_message(&mut self) -> Result<ReceivedControlMessage, CatalogLinkError> {
        let result = match self.channel.as_mut().ok_or(CatalogLinkError::Closed)? {
            Channel::Dialed(channel) => channel.receive_envelope(),
            Channel::Accepted(channel) => channel.receive_envelope(),
        };
        let bytes = match result {
            Ok(bytes) => bytes,
            Err(error) => {
                self.close();
                return Err(error.into());
            }
        };
        if let Ok(heartbeat) = decode_control_heartbeat(&bytes) {
            if heartbeat.session_id != self.binding.session_id {
                self.close();
                return Err(CatalogLinkError::BindingMismatch);
            }
            return Ok(ReceivedControlMessage::Heartbeat(heartbeat));
        }
        let Ok(catalog) = decode_catalog_snapshot(&bytes) else {
            self.close();
            return Err(CatalogLinkError::InvalidPeerControlMessage);
        };
        if catalog.session_id != self.binding.session_id || catalog.node.id != self.peer_node_id {
            self.close();
            return Err(CatalogLinkError::InvalidPeerCatalog);
        }
        Ok(ReceivedControlMessage::Catalog(ReceivedCatalog {
            instance_id: self.instance_id,
            binding: self.binding,
            peer_node_id: self.peer_node_id,
            bytes,
        }))
    }

    pub fn send_heartbeat(
        &mut self,
        sequence: u64,
        acknowledgement: bool,
    ) -> Result<(), CatalogLinkError> {
        let bytes = encode_control_heartbeat(self.binding.session_id, sequence, acknowledgement)?;
        let result = match self.channel.as_mut().ok_or(CatalogLinkError::Closed)? {
            Channel::Dialed(channel) => channel.send_envelope(&bytes),
            Channel::Accepted(channel) => channel.send_envelope(&bytes),
        };
        if result.is_err() {
            self.close();
        }
        result.map_err(Into::into)
    }

    pub fn receive_heartbeat(&mut self) -> Result<ValidatedControlHeartbeat, CatalogLinkError> {
        match self.receive_control_message()? {
            ReceivedControlMessage::Heartbeat(heartbeat) => Ok(heartbeat),
            ReceivedControlMessage::Catalog(_) => {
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
        Ok(())
    }

    pub fn is_closed(&self) -> bool {
        self.channel.is_none()
    }
}

#[derive(Debug, Error)]
pub enum CatalogLinkError {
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
