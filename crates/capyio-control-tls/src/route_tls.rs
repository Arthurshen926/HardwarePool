// Shared pinned TLS 1.3 Route transport. Profile-specific modules supply distinct
// ALPN, binding magic and Profile; existing touchpad wire behavior is unchanged.
macro_rules! route_tls {
    ($binding:ident, $listener:ident, $channel:ident, $stop:ident,
     $alpn_name:ident, $max_name:ident, $alpn:expr, $magic:expr, $profile:expr) => {
        // Separate private touchpad data stream, never a control Envelope carrier.
        // A binding is lifecycle metadata, not authority: hosts must derive it from
        // current Runtime state and enforce local leases before opening any Sink.

        use std::{
            sync::atomic::{AtomicBool, Ordering},
            time::{Instant, SystemTime, UNIX_EPOCH},
        };

        use capyio_core::{
            AuthorizationState, PortRef, Route, RouteBackend, RouteId, RouteState, StreamId,
        };

        use super::*;

        pub const $alpn_name: &[u8] = $alpn;
        pub const $max_name: usize = 176;
        const BIND_BYTES: usize = 208;

        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub struct $binding {
            pub session: ControlTlsBinding,
            pub route_id: RouteId,
            pub source: PortRef,
            pub sink: PortRef,
            pub stream_id: StreamId,
            pub epoch: u64,
            pub expires_at_ms: u64,
        }

        impl $binding {
            pub fn from_route(
                session: ControlTlsBinding,
                route: &Route,
                stream_id: StreamId,
                now_ms: u64,
            ) -> Result<Self, ControlTlsError> {
                let AuthorizationState::Authorized {
                    expires_at_ms: Some(expires_at_ms),
                } = route.authorization
                else {
                    return Err(ControlTlsError::UnauthorizedBinding);
                };
                if route.session_id != session.session_id
                    || route.backend != RouteBackend::AdapterManaged
                    || route.profile.name != $profile
                    || route.profile.major != 1
                    || !matches!(route.state, RouteState::Starting | RouteState::Active)
                {
                    return Err(ControlTlsError::UnauthorizedBinding);
                }
                let value = Self {
                    session,
                    route_id: route.id,
                    source: route.source,
                    sink: route.sink,
                    stream_id,
                    epoch: route.epoch,
                    expires_at_ms,
                };
                value.validate(now_ms)?;
                Ok(value)
            }

            fn validate(self, now_ms: u64) -> Result<(), ControlTlsError> {
                ControlTlsBinding::new(
                    self.session.session_id,
                    self.session.server_node_id,
                    self.session.client_node_id,
                )?;
                if self.route_id.as_uuid().is_nil()
                    || self.stream_id.as_uuid().is_nil()
                    || self.epoch == 0
                    || self.expires_at_ms <= now_ms
                    || self.source.node_id == self.sink.node_id
                    || [self.source, self.sink].iter().any(|port| {
                        port.capability_id.as_uuid().is_nil()
                            || port.port_id.as_uuid().is_nil()
                            || (port.node_id != self.session.server_node_id
                                && port.node_id != self.session.client_node_id)
                    })
                {
                    return Err(ControlTlsError::UnauthorizedBinding);
                }
                Ok(())
            }

            fn encode(self, acknowledgement: bool) -> [u8; BIND_BYTES] {
                let mut bytes = [0; BIND_BYTES];
                bytes[..8].copy_from_slice($magic);
                bytes[8] = u8::from(acknowledgement);
                let ids = [
                    self.session.session_id.as_uuid(),
                    self.session.server_node_id.as_uuid(),
                    self.session.client_node_id.as_uuid(),
                    self.route_id.as_uuid(),
                    self.stream_id.as_uuid(),
                    self.source.node_id.as_uuid(),
                    self.source.capability_id.as_uuid(),
                    self.source.port_id.as_uuid(),
                    self.sink.node_id.as_uuid(),
                    self.sink.capability_id.as_uuid(),
                    self.sink.port_id.as_uuid(),
                ];
                for (index, id) in ids.iter().enumerate() {
                    bytes[16 + index * 16..32 + index * 16].copy_from_slice(id.as_bytes());
                }
                bytes[192..200].copy_from_slice(&self.epoch.to_be_bytes());
                bytes[200..208].copy_from_slice(&self.expires_at_ms.to_be_bytes());
                bytes
            }
        }

        fn now_ms() -> Result<u64, ControlTlsError> {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|time| time.as_millis() as u64)
                .map_err(|_| ControlTlsError::UnauthorizedBinding)
        }

        fn require_protocol(
            version: Option<rustls::ProtocolVersion>,
            alpn: Option<&[u8]>,
        ) -> Result<(), ControlTlsError> {
            if version == Some(rustls::ProtocolVersion::TLSv1_3) && alpn == Some($alpn_name) {
                Ok(())
            } else {
                Err(ControlTlsError::WrongApplicationProtocol)
            }
        }

        /// A single Route listener. The platform polls accept and drops it on Stop,
        /// revocation, control disconnect or lease loss; no accept thread is hidden here.
        pub struct $listener {
            listener: TcpListener,
            security: ListenerSecurity,
            binding: $binding,
            timeout: Duration,
        }

        enum ListenerSecurity {
            Tls(Arc<ServerConfig>, CertificateFingerprint),
            Cdp(std::sync::Mutex<Option<Box<capyio_transport::PreparedMedia>>>),
        }
        impl $listener {
            pub fn from_cdp(
                listener: TcpListener,
                media: capyio_transport::PreparedMedia,
                binding: $binding,
                timeout: Duration,
            ) -> Result<Self, ControlTlsError> {
                validate_timeout(timeout)?;
                binding.validate(now_ms()?)?;
                listener.set_nonblocking(true)?;
                Ok(Self {
                    listener,
                    binding,
                    timeout,
                    security: ListenerSecurity::Cdp(std::sync::Mutex::new(Some(Box::new(media)))),
                })
            }
            pub fn from_listener(
                listener: TcpListener,
                identity: ControlTlsServerIdentity,
                binding: $binding,
                timeout: Duration,
            ) -> Result<Self, ControlTlsError> {
                let pin = identity.expected_peer_certificate;
                Self::configured(
                    listener,
                    build_server_config(identity)?,
                    pin,
                    binding,
                    timeout,
                )
            }

            pub fn from_signer(
                listener: TcpListener,
                key: Arc<rustls::sign::CertifiedKey>,
                issuer: Vec<u8>,
                pin: CertificateFingerprint,
                binding: $binding,
                timeout: Duration,
            ) -> Result<Self, ControlTlsError> {
                Self::configured(
                    listener,
                    crate::server_config_for_signer(key, issuer)?,
                    pin,
                    binding,
                    timeout,
                )
            }

            fn configured(
                listener: TcpListener,
                mut config: Arc<ServerConfig>,
                pin: CertificateFingerprint,
                binding: $binding,
                timeout: Duration,
            ) -> Result<Self, ControlTlsError> {
                validate_timeout(timeout)?;
                binding.validate(now_ms()?)?;
                Arc::make_mut(&mut config).alpn_protocols = vec![$alpn_name.to_vec()];
                listener.set_nonblocking(true)?;
                Ok(Self {
                    listener,
                    security: ListenerSecurity::Tls(config, pin),
                    binding,
                    timeout,
                })
            }

            pub fn local_addr(&self) -> Result<SocketAddr, ControlTlsError> {
                Ok(self.listener.local_addr()?)
            }

            pub fn try_accept(&self) -> Result<Option<$channel>, ControlTlsError> {
                self.binding.validate(now_ms()?)?;
                let (config, pin) = match &self.security {
                    ListenerSecurity::Cdp(slot) => {
                        let media = slot
                            .lock()
                            .map_err(|_| ControlTlsError::ChannelFailed)?
                            .take()
                            .ok_or(ControlTlsError::ChannelFailed)?;
                        return $channel::from_cdp(*media, self.binding, self.timeout).map(Some);
                    }
                    ListenerSecurity::Tls(config, pin) => (config.clone(), *pin),
                };
                let (socket, _) = match self.listener.accept() {
                    Ok(accepted) => accepted,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        return Ok(None);
                    }
                    Err(error) => return Err(error.into()),
                };
                let socket = BoundedSocket::new(socket, self.timeout)?;
                let connection = ServerConnection::new(config)?;
                let mut stream = StreamOwned::new(connection, socket);
                while stream.conn.is_handshaking() {
                    stream.conn.complete_io(&mut stream.sock)?;
                }
                require_protocol(stream.conn.protocol_version(), stream.conn.alpn_protocol())?;
                verify_peer_certificate(stream.conn.peer_certificates(), pin)?;
                let mut bytes = [0; BIND_BYTES];
                stream.read_exact(&mut bytes)?;
                if bytes != self.binding.encode(false) {
                    return Err(ControlTlsError::UnauthorizedBinding);
                }
                self.binding.validate(now_ms()?)?;
                stream.write_all(&self.binding.encode(true))?;
                stream.flush()?;
                Ok(Some($channel {
                    io: DataIo::Accepted(stream),
                    binding: self.binding,
                    failed: false,
                    partial_record: Vec::new(),
                }))
            }
        }

        enum DataIo {
            Cdp(
                Arc<AtomicBool>,
                Duration,
                Box<capyio_transport::MediaChannel>,
            ),
            Accepted(StreamOwned<ServerConnection, BoundedSocket>),
            Dialed(StreamOwned<ClientConnection, BoundedSocket>),
        }

        impl DataIo {
            fn control(&self) -> (&Arc<AtomicBool>, Option<&TcpStream>) {
                let s = match self {
                    Self::Cdp(stop, ..) => return (stop, None),
                    Self::Accepted(s) => &s.sock,
                    Self::Dialed(s) => &s.sock,
                };
                (&s.stopped, Some(&s.socket))
            }
            fn socket_mut(&mut self) -> Option<&mut BoundedSocket> {
                match self {
                    Self::Cdp(..) => None,
                    Self::Accepted(stream) => Some(&mut stream.sock),
                    Self::Dialed(stream) => Some(&mut stream.sock),
                }
            }
            fn begin_record(&mut self) {
                if let Some(socket) = self.socket_mut() {
                    socket.deadline = Instant::now() + socket.timeout;
                }
            }
        }
        impl Read for DataIo {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                match self {
                    Self::Cdp(..) => Err(std::io::ErrorKind::InvalidInput.into()),
                    Self::Accepted(stream) => stream.read(bytes),
                    Self::Dialed(stream) => stream.read(bytes),
                }
            }
        }
        impl Write for DataIo {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                match self {
                    Self::Cdp(..) => Err(std::io::ErrorKind::InvalidInput.into()),
                    Self::Accepted(stream) => stream.write(bytes),
                    Self::Dialed(stream) => stream.write(bytes),
                }
            }
            fn flush(&mut self) -> std::io::Result<()> {
                match self {
                    Self::Cdp(..) => Err(std::io::ErrorKind::InvalidInput.into()),
                    Self::Accepted(stream) => stream.flush(),
                    Self::Dialed(stream) => stream.flush(),
                }
            }
        }

        /// Nonblocking syscalls make cancellation portable, including Windows where
        /// shutdown on a cloned socket need not interrupt an already-blocked recv.
        /// One absolute deadline covers all TLS fragments of a record/handshake.
        struct BoundedSocket {
            socket: TcpStream,
            stopped: Arc<AtomicBool>,
            timeout: Duration,
            deadline: Instant,
            poll_read: bool,
        }
        impl BoundedSocket {
            fn new(socket: TcpStream, timeout: Duration) -> std::io::Result<Self> {
                socket.set_nodelay(true)?;
                socket.set_nonblocking(true)?;
                Ok(Self {
                    socket,
                    stopped: Arc::new(AtomicBool::new(false)),
                    timeout,
                    deadline: Instant::now() + timeout,
                    poll_read: false,
                })
            }
            fn check(&self) -> std::io::Result<()> {
                if self.stopped.load(Ordering::Acquire) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::ConnectionAborted,
                        "Route data stopped",
                    ));
                }
                if Instant::now() >= self.deadline {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "Route data record deadline",
                    ));
                }
                Ok(())
            }
        }
        impl Read for BoundedSocket {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                loop {
                    self.check()?;
                    match self.socket.read(bytes) {
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && !self.poll_read => {
                            std::thread::sleep(Duration::from_millis(2))
                        }
                        result => return result,
                    }
                }
            }
        }
        impl Write for BoundedSocket {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                loop {
                    self.check()?;
                    match self.socket.write(bytes) {
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(2))
                        }
                        result => return result,
                    }
                }
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.check()
            }
        }

        /// Only shutdown authority crosses to the lifecycle owner, never plaintext I/O.
        pub struct $stop {
            socket: Option<TcpStream>,
            stopped: Arc<AtomicBool>,
        }
        impl $stop {
            pub fn stop(&self) {
                self.stopped.store(true, Ordering::Release);
                if let Some(s) = &self.socket {
                    let _ = s.shutdown(Shutdown::Both);
                }
            }
        }

        pub struct $channel {
            io: DataIo,
            binding: $binding,
            failed: bool,
            partial_record: Vec<u8>,
        }

        impl $channel {
            fn from_cdp(
                media: capyio_transport::PreparedMedia,
                binding: $binding,
                timeout: Duration,
            ) -> Result<Self, ControlTlsError> {
                let channel = media
                    .activate(timeout)
                    .map_err(|_| ControlTlsError::UnauthorizedBinding)?;
                Ok(Self {
                    io: DataIo::Cdp(channel.stop_handle(), timeout, Box::new(channel)),
                    binding,
                    failed: false,
                    partial_record: Vec::new(),
                })
            }
            pub fn connect_cdp(
                endpoint: ControlTlsEndpoint,
                media: capyio_transport::PreparedMedia,
                binding: $binding,
            ) -> Result<Self, ControlTlsError> {
                endpoint.validate()?;
                binding.validate(now_ms()?)?;
                Self::from_cdp(media, binding, endpoint.io_timeout)
            }
            pub fn connect(
                endpoint: ControlTlsEndpoint,
                server_name: &str,
                identity: ControlTlsClientIdentity,
                binding: $binding,
            ) -> Result<Self, ControlTlsError> {
                endpoint.validate()?;
                binding.validate(now_ms()?)?;
                if server_name.is_empty() || server_name.len() > 253 {
                    return Err(ControlTlsError::InvalidEndpoint);
                }
                let name = ServerName::try_from(server_name.to_owned())
                    .map_err(|_| ControlTlsError::InvalidEndpoint)?;
                let pin = identity.expected_peer_certificate;
                let mut config = build_client_config(identity)?;
                Arc::make_mut(&mut config).alpn_protocols = vec![$alpn_name.to_vec()];
                let socket = TcpStream::connect_timeout(&endpoint.address, endpoint.io_timeout)?;
                let socket = BoundedSocket::new(socket, endpoint.io_timeout)?;
                let mut stream = StreamOwned::new(ClientConnection::new(config, name)?, socket);
                while stream.conn.is_handshaking() {
                    stream.conn.complete_io(&mut stream.sock)?;
                }
                require_protocol(stream.conn.protocol_version(), stream.conn.alpn_protocol())?;
                verify_peer_certificate(stream.conn.peer_certificates(), pin)?;
                stream.write_all(&binding.encode(false))?;
                stream.flush()?;
                let mut bytes = [0; BIND_BYTES];
                stream.read_exact(&mut bytes)?;
                if bytes != binding.encode(true) {
                    return Err(ControlTlsError::UnauthorizedBinding);
                }
                binding.validate(now_ms()?)?;
                Ok(Self {
                    io: DataIo::Dialed(stream),
                    binding,
                    failed: false,
                    partial_record: Vec::new(),
                })
            }

            pub const fn binding(&self) -> $binding {
                self.binding
            }

            pub fn stop_handle(&self) -> Result<$stop, ControlTlsError> {
                Ok($stop {
                    socket: self.io.control().1.map(TcpStream::try_clone).transpose()?,
                    stopped: self.io.control().0.clone(),
                })
            }

            /// Refresh a committed CDP channel from a current local Runtime Route.
            /// The Session, endpoints, stream and epoch must still match the handshake.
            pub fn refresh_from_route(
                &mut self,
                route: &Route,
                now: u64,
            ) -> Result<(), ControlTlsError> {
                let current =
                    $binding::from_route(self.binding.session, route, self.binding.stream_id, now)?;
                if current == self.binding {
                    return Ok(());
                }
                if self.failed
                    || !matches!(self.io, DataIo::Cdp(..))
                    || current.expires_at_ms < self.binding.expires_at_ms
                    || ($binding {
                        expires_at_ms: current.expires_at_ms,
                        ..self.binding
                    }) != current
                {
                    return Err(ControlTlsError::UnauthorizedBinding);
                }
                self.binding = current;
                Ok(())
            }
            fn preflight(&mut self) -> Result<(), ControlTlsError> {
                if self.failed || self.io.control().0.load(Ordering::Acquire) {
                    return Err(ControlTlsError::ChannelFailed);
                }
                if let Err(error) = now_ms().and_then(|now| self.binding.validate(now)) {
                    self.close();
                    return Err(error);
                }
                Ok(())
            }

            pub fn send_record(&mut self, bytes: &[u8]) -> Result<(), ControlTlsError> {
                self.preflight()?;
                if !(24..=$max_name).contains(&bytes.len()) {
                    return Err(ControlTlsError::RecordTooLarge);
                }
                self.io.begin_record();
                if let DataIo::Cdp(_, timeout, media) = &mut self.io {
                    let deadline = Instant::now() + *timeout;
                    if media
                        .network_send(bytes, deadline)
                        .and_then(|()| media.flush(deadline))
                        .is_err()
                    {
                        self.close();
                        return Err(ControlTlsError::ChannelFailed);
                    }
                    return self.preflight();
                }
                let result = (|| {
                    self.io.write_all(&(bytes.len() as u16).to_be_bytes())?;
                    self.io.write_all(bytes)?;
                    self.io.flush()
                })();
                if result.is_err() {
                    self.close();
                }
                result.map_err(ControlTlsError::Io)?;
                self.preflight()
            }

            /// Queue a record without waiting for CDP delivery confirmation.
            pub fn send_record_pipelined(&mut self, bytes: &[u8]) -> Result<(), ControlTlsError> {
                self.preflight()?;
                if !(24..=$max_name).contains(&bytes.len()) {
                    return Err(ControlTlsError::RecordTooLarge);
                }
                let DataIo::Cdp(_, timeout, media) = &mut self.io else {
                    return self.send_record(bytes);
                };
                if media
                    .network_send(bytes, Instant::now() + *timeout)
                    .is_err()
                {
                    self.close();
                    return Err(ControlTlsError::ChannelFailed);
                }
                self.preflight()
            }

            /// Poll for a complete record, retaining any partial TLS frame for the next read.
            pub fn try_receive_record(&mut self) -> Result<Option<Vec<u8>>, ControlTlsError> {
                self.preflight()?;
                self.io.begin_record();
                let result = if let DataIo::Cdp(_, timeout, media) = &mut self.io {
                    media
                        .try_network_receive(Instant::now() + *timeout)
                        .map_err(|_| ControlTlsError::ChannelFailed)
                        .and_then(|record| {
                            if record
                                .as_ref()
                                .is_some_and(|b| !(24..=$max_name).contains(&b.len()))
                            {
                                Err(ControlTlsError::RecordTooLarge)
                            } else {
                                Ok(record)
                            }
                        })
                } else {
                    self.io.socket_mut().expect("TLS socket").poll_read = true;
                    let result = self.read_partial_record();
                    self.io.socket_mut().expect("TLS socket").poll_read = false;
                    result
                };
                if result.is_err() {
                    self.close();
                }
                let record = result?;
                self.preflight()?;
                Ok(record)
            }

            fn read_partial_record(&mut self) -> Result<Option<Vec<u8>>, ControlTlsError> {
                let mut chunk = [0; $max_name];
                loop {
                    let target = if self.partial_record.len() < 2 {
                        2
                    } else {
                        let length = usize::from(u16::from_be_bytes([
                            self.partial_record[0],
                            self.partial_record[1],
                        ]));
                        if !(24..=$max_name).contains(&length) {
                            return Err(ControlTlsError::RecordTooLarge);
                        }
                        2 + length
                    };
                    let remaining = target - self.partial_record.len();
                    if remaining == 0 {
                        let mut record = std::mem::take(&mut self.partial_record);
                        record.drain(..2);
                        return Ok(Some(record));
                    }
                    match self.io.read(&mut chunk[..remaining]) {
                        Ok(0) => {
                            return Err(ControlTlsError::Io(
                                std::io::ErrorKind::UnexpectedEof.into(),
                            ));
                        }
                        Ok(n) => self.partial_record.extend_from_slice(&chunk[..n]),
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            return Ok(None);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(error) => return Err(ControlTlsError::Io(error)),
                    }
                }
            }

            pub fn flush_records(&mut self) -> Result<(), ControlTlsError> {
                self.preflight()?;
                self.io.begin_record();
                let result = match &mut self.io {
                    DataIo::Cdp(_, timeout, media) => media
                        .flush(Instant::now() + *timeout)
                        .map_err(|_| ControlTlsError::ChannelFailed),
                    _ => self.io.flush().map_err(ControlTlsError::Io),
                };
                if result.is_err() {
                    self.close();
                }
                result?;
                self.preflight()
            }

            pub fn receive_record(&mut self) -> Result<Vec<u8>, ControlTlsError> {
                self.preflight()?;
                self.io.begin_record();
                let result = match &mut self.io {
                    DataIo::Cdp(_, timeout, media) => media
                        .network_receive(Instant::now() + *timeout)
                        .map_err(|_| ControlTlsError::ChannelFailed)
                        .and_then(|b| {
                            if (24..=$max_name).contains(&b.len()) {
                                Ok(b)
                            } else {
                                Err(ControlTlsError::RecordTooLarge)
                            }
                        }),
                    _ if self.partial_record.is_empty() => read_record(&mut self.io),
                    _ => self.read_partial_record().and_then(|record| {
                        record.ok_or_else(|| {
                            ControlTlsError::Io(std::io::ErrorKind::WouldBlock.into())
                        })
                    }),
                };
                if result.is_err() {
                    self.close();
                }
                let bytes = result?;
                self.preflight()?;
                Ok(bytes)
            }

            pub fn close(&mut self) {
                self.failed = true;
                let (stop, socket) = self.io.control();
                stop.store(true, Ordering::Release);
                if let Some(s) = socket {
                    let _ = s.shutdown(Shutdown::Both);
                }
            }
        }

        impl Drop for $channel {
            fn drop(&mut self) {
                self.close();
            }
        }

        fn read_record(io: &mut impl Read) -> Result<Vec<u8>, ControlTlsError> {
            let mut length = [0; 2];
            io.read_exact(&mut length)?;
            let length = usize::from(u16::from_be_bytes(length));
            if !(24..=$max_name).contains(&length) {
                return Err(ControlTlsError::RecordTooLarge);
            }
            let mut bytes = vec![0; length];
            io.read_exact(&mut bytes)?;
            Ok(bytes)
        }

        #[cfg(test)]
        mod tests {
            use super::*;
            use capyio_core::{CapabilityId, PortId};
            use std::{io::Cursor, thread, time::Instant};

            fn binding() -> $binding {
                let session =
                    ControlTlsBinding::new(SessionId::new(), NodeId::new(), NodeId::new()).unwrap();
                $binding {
                    session,
                    route_id: RouteId::new(),
                    source: PortRef {
                        node_id: session.server_node_id,
                        capability_id: CapabilityId::new(),
                        port_id: PortId::new(),
                    },
                    sink: PortRef {
                        node_id: session.client_node_id,
                        capability_id: CapabilityId::new(),
                        port_id: PortId::new(),
                    },
                    stream_id: StreamId::new(),
                    epoch: 1,
                    expires_at_ms: now_ms().unwrap() + 60_000,
                }
            }

            fn server(identity: ControlTlsServerIdentity, binding: $binding) -> $listener {
                $listener::from_listener(
                    TcpListener::bind("127.0.0.1:0").unwrap(),
                    identity,
                    binding,
                    Duration::from_secs(2),
                )
                .unwrap()
            }

            fn accept(server: $listener) -> Result<$channel, ControlTlsError> {
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline {
                    if let Some(channel) = server.try_accept()? {
                        return Ok(channel);
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                panic!("test accept deadline exceeded")
            }

            fn connect(
                address: SocketAddr,
                identity: ControlTlsClientIdentity,
                binding: $binding,
            ) -> Result<$channel, ControlTlsError> {
                $channel::connect(
                    ControlTlsEndpoint {
                        address,
                        io_timeout: Duration::from_secs(2),
                    },
                    "localhost",
                    identity,
                    binding,
                )
            }

            #[test]
            fn encrypted_profile_roundtrip_and_prompt_local_revocation() {
                use capyio_transport::StreamContext;
                let b = binding();
                let (_planes, [a, z]) = crate::route_tls::test_data_plane(
                    b.session,
                    StreamContext {
                        route: b.route_id,
                        stream: b.stream_id,
                        epoch: b.epoch,
                    },
                );
                let listener = $listener::from_cdp(
                    TcpListener::bind("127.0.0.1:0").unwrap(),
                    a,
                    b,
                    Duration::from_secs(2),
                )
                .unwrap();
                let endpoint = ControlTlsEndpoint {
                    address: listener.local_addr().unwrap(),
                    io_timeout: Duration::from_secs(2),
                };
                let worker = thread::spawn(move || {
                    let mut peer = accept(listener).unwrap();
                    assert_eq!(peer.receive_record().unwrap(), vec![7; 176]);
                    peer.send_record(&[8; 24]).unwrap();
                    let stop = peer.stop_handle().unwrap();
                    let cancel = thread::spawn(move || {
                        thread::sleep(Duration::from_millis(50));
                        stop.stop();
                    });
                    let before = Instant::now();
                    assert!(peer.receive_record().is_err());
                    assert!(before.elapsed() < Duration::from_secs(1));
                    cancel.join().unwrap();
                });
                let mut initiator = $channel::connect_cdp(endpoint, z, b).unwrap();
                initiator.send_record(&[7; 176]).unwrap();
                assert_eq!(initiator.receive_record().unwrap(), vec![8; 24]);
                worker.join().unwrap();
            }
            #[test]
            fn pipelined_cdp_sends_eight_records_before_ack_and_flushes_before_close() {
                let b = binding();
                let (_planes, [local, remote]) = crate::route_tls::test_data_plane(
                    b.session,
                    capyio_transport::StreamContext {
                        route: b.route_id,
                        stream: b.stream_id,
                        epoch: b.epoch,
                    },
                );
                let timeout = Duration::from_secs(2);
                let listener = $listener::from_cdp(
                    TcpListener::bind("127.0.0.1:0").unwrap(),
                    local,
                    b,
                    timeout,
                )
                .unwrap();
                let endpoint = ControlTlsEndpoint {
                    address: listener.local_addr().unwrap(),
                    io_timeout: timeout,
                };
                let (allow_ack, after_batch) = std::sync::mpsc::channel();
                let worker = thread::spawn(move || {
                    let mut channel = accept(listener).unwrap();
                    after_batch.recv_timeout(timeout).unwrap();
                    for sequence in 0..8 {
                        assert_eq!(channel.receive_record().unwrap(), vec![sequence; 32]);
                        channel.send_record_pipelined(&[sequence; 24]).unwrap();
                    }
                    assert_eq!(channel.receive_record().unwrap(), vec![99; 24]);
                });
                let mut channel = $channel::connect_cdp(endpoint, remote, b).unwrap();
                assert!(channel.try_receive_record().unwrap().is_none());
                for sequence in 0..8 {
                    channel.send_record_pipelined(&[sequence; 32]).unwrap();
                }
                allow_ack.send(()).unwrap();
                channel.flush_records().unwrap();
                let deadline = Instant::now() + timeout;
                for sequence in 0..8 {
                    loop {
                        if let Some(ack) = channel.try_receive_record().unwrap() {
                            assert_eq!(ack, vec![sequence; 24]);
                            break;
                        }
                        assert!(Instant::now() < deadline);
                        thread::sleep(Duration::from_millis(1));
                    }
                }
                channel.send_record_pipelined(&[99; 24]).unwrap();
                channel.flush_records().unwrap();
                worker.join().unwrap();
            }

            #[test]
            fn tls_poll_preserves_split_header_for_blocking_receive() {
                let b = binding();
                let (identity, client) = crate::tests::test_identities();
                let server = server(identity, b);
                let address = server.local_addr().unwrap();
                let (release, wait) = std::sync::mpsc::channel();
                let worker = thread::spawn(move || {
                    let mut channel = accept(server).unwrap();
                    channel.io.begin_record();
                    channel.io.write_all(&[0]).unwrap();
                    channel.io.flush().unwrap();
                    wait.recv_timeout(Duration::from_secs(2)).unwrap();
                    let mut suffix = [42; 25];
                    suffix[0] = 24;
                    channel.io.begin_record();
                    channel.io.write_all(&suffix).unwrap();
                    channel.io.flush().unwrap();
                });
                let mut channel = connect(address, client, b).unwrap();
                let deadline = Instant::now() + Duration::from_secs(2);
                while channel.partial_record.is_empty() {
                    assert!(channel.try_receive_record().unwrap().is_none());
                    assert!(Instant::now() < deadline);
                    thread::yield_now();
                }
                assert_eq!(channel.partial_record, [0]);
                release.send(()).unwrap();
                assert_eq!(channel.receive_record().unwrap(), vec![42; 24]);
                worker.join().unwrap();
            }

            #[test]
            fn dedicated_tls_roundtrip_and_stop_interrupts_blocked_read() {
                let binding = binding();
                let (identity, client) = crate::tests::test_identities();
                let server = server(identity, binding);
                let address = server.local_addr().unwrap();
                let worker = thread::spawn(move || {
                    let mut channel = accept(server).unwrap();
                    assert_eq!(channel.receive_record().unwrap(), vec![7; 176]);
                    channel.send_record(&[8; 24]).unwrap();
                    let stop = channel.stop_handle().unwrap();
                    let stopper = thread::spawn(move || {
                        thread::sleep(Duration::from_millis(50));
                        stop.stop();
                    });
                    let before = Instant::now();
                    assert!(channel.receive_record().is_err());
                    assert!(before.elapsed() < Duration::from_secs(1));
                    assert!(matches!(
                        channel.receive_record(),
                        Err(ControlTlsError::ChannelFailed)
                    ));
                    stopper.join().unwrap();
                });
                let mut channel = connect(address, client, binding).unwrap();
                assert!(channel.send_record(&[0; 177]).is_err()); // No wire mutation.
                channel.send_record(&[7; 176]).unwrap();
                assert_eq!(channel.receive_record().unwrap(), vec![8; 24]);
                worker.join().unwrap();
            }

            #[test]
            fn every_binding_field_is_exact_and_ack_is_directional() {
                let original = binding();
                let mut alternatives = Vec::new();
                macro_rules! changed {
                    ($field:ident, $value:expr) => {{
                        let mut value = original;
                        value.$field = $value;
                        alternatives.push(value);
                    }};
                }
                changed!(route_id, RouteId::new());
                changed!(stream_id, StreamId::new());
                changed!(epoch, 2);
                changed!(expires_at_ms, original.expires_at_ms + 1);
                let mut value = original;
                value.source.port_id = PortId::new();
                alternatives.push(value);
                let mut value = original;
                value.sink.capability_id = CapabilityId::new();
                alternatives.push(value);
                let mut value = original;
                value.session.session_id = SessionId::new();
                alternatives.push(value);
                for value in alternatives {
                    assert_ne!(original.encode(false), value.encode(false));
                }
                assert_ne!(original.encode(false), original.encode(true));
                assert!(
                    $binding {
                        expires_at_ms: 1,
                        ..original
                    }
                    .validate(1)
                    .is_err()
                );
                assert!(
                    $binding {
                        epoch: 0,
                        ..original
                    }
                    .validate(0)
                    .is_err()
                );
            }

            #[test]
            fn valid_certificate_cannot_substitute_a_different_route_or_epoch() {
                for change_epoch in [false, true] {
                    let expected = binding();
                    let mut wrong = expected;
                    if change_epoch {
                        wrong.epoch += 1;
                    } else {
                        wrong.route_id = RouteId::new();
                    }
                    let (identity, client) = crate::tests::test_identities();
                    let server = server(identity, expected);
                    let address = server.local_addr().unwrap();
                    let worker = thread::spawn(move || accept(server));
                    assert!(connect(address, client, wrong).is_err());
                    assert!(matches!(
                        worker.join().unwrap(),
                        Err(ControlTlsError::UnauthorizedBinding)
                    ));
                }
            }

            #[test]
            fn certificate_pins_are_checked_on_both_data_endpoints() {
                for wrong_server_pin in [true, false] {
                    let expected = binding();
                    let (mut identity, mut client) = crate::tests::test_identities();
                    let (other, other_client) = crate::tests::test_identities();
                    if wrong_server_pin {
                        client.expected_peer_certificate = other_client.expected_peer_certificate;
                    } else {
                        identity.expected_peer_certificate = other.expected_peer_certificate;
                    }
                    let server = server(identity, expected);
                    let address = server.local_addr().unwrap();
                    let worker = thread::spawn(move || accept(server));
                    assert!(connect(address, client, expected).is_err());
                    assert!(worker.join().unwrap().is_err());
                }
            }

            #[test]
            fn control_and_touchpad_alpn_cannot_be_confused() {
                let expected = binding();
                let (identity, client) = crate::tests::test_identities();
                let server = server(identity, expected);
                let address = server.local_addr().unwrap();
                let worker = thread::spawn(move || accept(server));
                assert!(
                    AuthenticatedControlClientChannel::connect(
                        ControlTlsEndpoint {
                            address,
                            io_timeout: Duration::from_secs(2)
                        },
                        "localhost",
                        client,
                        expected.session
                    )
                    .is_err()
                );
                assert!(worker.join().unwrap().is_err());
            }

            #[test]
            fn malformed_lengths_and_partial_records_are_rejected() {
                for size in [0_u16, 23, 177, u16::MAX] {
                    assert!(matches!(
                        read_record(&mut Cursor::new(size.to_be_bytes())),
                        Err(ControlTlsError::RecordTooLarge)
                    ));
                }
                let mut partial = vec![0, 24];
                partial.extend_from_slice(&[0; 23]);
                assert!(read_record(&mut Cursor::new(partial)).is_err());
            }

            #[test]
            fn expired_channel_fails_closed_without_more_payload() {
                let expected = binding();
                let (identity, client) = crate::tests::test_identities();
                let server = server(identity, expected);
                let address = server.local_addr().unwrap();
                let worker = thread::spawn(move || {
                    let mut channel = accept(server).unwrap();
                    channel.binding.expires_at_ms = 1;
                    assert!(matches!(
                        channel.send_record(&[0; 24]),
                        Err(ControlTlsError::UnauthorizedBinding)
                    ));
                    assert!(matches!(
                        channel.receive_record(),
                        Err(ControlTlsError::ChannelFailed)
                    ));
                });
                let _channel = connect(address, client, expected).unwrap();
                worker.join().unwrap();
            }
        }
    };
}
pub(crate) use route_tls;

#[cfg(test)]
pub(crate) fn test_data_plane(
    session: crate::ControlTlsBinding,
    ctx: capyio_transport::StreamContext,
) -> (
    [capyio_transport::CapyDataPlane; 2],
    [capyio_transport::PreparedMedia; 2],
) {
    use capyio_transport::*;
    use std::{
        num::NonZeroU64,
        sync::{Arc, atomic::AtomicBool, mpsc},
    };
    let id = |n| NonZeroU64::new(n).unwrap();
    let node = |local, peer, rx, tx| {
        let mut keys = SessionKeys::new(&[0x76; 32], session.session_id, local, peer);
        let mut set = CarrierSet::new();
        set.bind(Address {
            id: id(4),
            bearer: Bearer::Lan,
            carrier: Carrier::Datagram,
            interface: 1,
            addr: "127.0.0.1:0".parse().unwrap(),
        })
        .unwrap();
        let plane = CapyDataPlane::new();
        let (ready, sender) = mpsc::sync_channel(1);
        ready
            .send(keys.sender(Some(ctx), 1, id(tx)).unwrap())
            .unwrap();
        let media = PreparedMedia {
            receiver: keys.receiver(Some(ctx), 1, id(rx)).unwrap(),
            sender,
            mode: Delivery::OrderedReliable,
            port: plane.register(id(rx)).unwrap(),
            rotations: Default::default(),
            session_live: Arc::new(AtomicBool::new(true)),
        };
        (
            plane,
            media,
            set,
            (
                keys.sender(None, 1, id(tx + 2)).unwrap(),
                keys.receiver(None, 1, id(rx + 2)).unwrap(),
            ),
        )
    };
    let (mut a, ma, sa, (txa, rxa)) = node(session.server_node_id, session.client_node_id, 1, 2);
    let (mut b, mb, sb, (txb, rxb)) = node(session.client_node_id, session.server_node_id, 2, 1);
    let targets = sa.addresses().collect();
    a.start(sa, sb.addresses().collect(), true, true, txa, rxa)
        .unwrap();
    b.start(sb, targets, false, false, txb, rxb).unwrap();
    ([a, b], [ma, mb])
}
