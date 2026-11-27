use super::*;
use capyio_pairing::{PairedPeerDirectoryV2, PairedPeerV2};
use capyio_protocol::v2::{Admission, Envelope, Message, admission::Kind};
use rustls::{
    Connection, DigitallySignedStruct, DistinguishedName, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerifier},
    },
    pki_types::UnixTime,
    server::danger::{ClientCertVerified, ClientCertVerifier},
    sign::{CertifiedKey, SingleCertAndKey},
};
use std::{
    fmt, io,
    net::IpAddr,
    thread::{self, JoinHandle},
    time::Instant,
};
use uuid::Uuid;

pub const MESH_ALPN: &[u8] = b"capyio-control/2";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_HANDSHAKES: usize = 8;

pub trait MeshTrust: Send + Sync {
    fn directory(&self) -> Result<PairedPeerDirectoryV2, ControlTlsError>;
    fn issuer(&self, reference: CertificateFingerprint) -> Result<Vec<u8>, ControlTlsError>;
}

#[derive(Clone)]
pub struct MeshEndpoint {
    pub local: NodeId,
    pub boot: Uuid,
    pub certificate: Arc<CertifiedKey>,
    pub trust: Arc<dyn MeshTrust>,
}

impl MeshEndpoint {
    fn directory(&self) -> Result<PairedPeerDirectoryV2, ControlTlsError> {
        let dir = self.trust.directory()?;
        if dir.local_node() != self.local || self.boot.is_nil() {
            return Err(ControlTlsError::InvalidBinding);
        }
        Ok(dir)
    }
    fn resolve(&self, leaf: &CertificateDer<'_>) -> Result<PairedPeerV2, ControlTlsError> {
        let pin = CertificateFingerprint::from_certificate_der(leaf.as_ref())
            .ok_or(ControlTlsError::InvalidCredential)?;
        self.directory()?
            .active_by_leaf(pin)
            .cloned()
            .ok_or(ControlTlsError::PeerCertificateMismatch)
    }
    fn roots(&self, peer: &PairedPeerV2) -> Result<RootCertStore, ControlTlsError> {
        let der = self.trust.issuer(peer.issuer_ref)?;
        if der.len() > 4096
            || CertificateFingerprint::from_certificate_der(&der) != Some(peer.issuer_ref)
        {
            return Err(ControlTlsError::InvalidCredential);
        }
        let mut roots = RootCertStore::empty();
        roots
            .add(CertificateDer::from(der))
            .map_err(|_| ControlTlsError::InvalidCredential)?;
        Ok(roots)
    }
}

struct PoolVerifier(MeshEndpoint);
impl fmt::Debug for PoolVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PoolVerifier")
    }
}
fn reject() -> rustls::Error {
    rustls::Error::InvalidCertificate(rustls::CertificateError::ApplicationVerificationFailure)
}
impl ClientCertVerifier for PoolVerifier {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        if leaf.len() > 4096 {
            return Err(reject());
        }
        let peer = self.0.resolve(leaf).map_err(|_| reject())?;
        let roots = Arc::new(self.0.roots(&peer).map_err(|_| reject())?);
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let name = ServerName::try_from(peer.server_name()).map_err(|_| reject())?;
        WebPkiServerVerifier::builder_with_provider(roots.clone(), provider.clone())
            .build()
            .map_err(|_| reject())?
            .verify_server_cert(leaf, chain, &name, &[], now)?;
        WebPkiClientVerifier::builder_with_provider(roots, provider)
            .build()
            .map_err(|_| reject())?
            .verify_client_cert(leaf, chain, now)
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(reject())
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            msg,
            cert,
            sig,
            &rustls::crypto::ring::default_provider().signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

#[derive(Debug)]
struct PinnedServer {
    verifier: Arc<WebPkiServerVerifier>,
    pin: CertificateFingerprint,
}
impl ServerCertVerifier for PinnedServer {
    fn verify_server_cert(
        &self,
        leaf: &CertificateDer<'_>,
        chain: &[CertificateDer<'_>],
        name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        if leaf.len() > 4096
            || CertificateFingerprint::from_certificate_der(leaf.as_ref()) != Some(self.pin)
        {
            return Err(reject());
        }
        self.verifier
            .verify_server_cert(leaf, chain, name, ocsp, now)
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &CertificateDer<'_>,
        _: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Err(reject())
    }
    fn verify_tls13_signature(
        &self,
        msg: &[u8],
        cert: &CertificateDer<'_>,
        sig: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.verifier.verify_tls13_signature(msg, cert, sig)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![SignatureScheme::ECDSA_NISTP256_SHA256]
    }
}

// Recompute the remaining budget on every underlying syscall, including rustls partial reads.
struct DeadlineSocket {
    socket: TcpStream,
    deadline: Instant,
}
impl DeadlineSocket {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}
impl Read for DeadlineSocket {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(b)
    }
}
impl Write for DeadlineSocket {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

fn frame_read(io: &mut impl Read, max: usize) -> Result<Vec<u8>, ControlTlsError> {
    let mut size = [0; 4];
    io.read_exact(&mut size)?;
    let len = u32::from_be_bytes(size) as usize;
    if len == 0 || len > max {
        return Err(ControlTlsError::RecordTooLarge);
    }
    let mut data = vec![0; len];
    io.read_exact(&mut data)?;
    Ok(data)
}
fn frame_write(io: &mut impl Write, data: &[u8], max: usize) -> Result<(), ControlTlsError> {
    if data.is_empty() || data.len() > max {
        return Err(ControlTlsError::RecordTooLarge);
    }
    io.write_all(&(data.len() as u32).to_be_bytes())?;
    io.write_all(data)?;
    io.flush()?;
    Ok(())
}
pub(super) fn send_payload(io: &mut impl Write, payload: &[u8]) -> Result<(), ControlTlsError> {
    frame_write(
        io,
        &Envelope {
            major: 2,
            control_payload: payload.to_vec(),
            ..Default::default()
        }
        .encode_to_vec(),
        MAX_CONTROL_ENVELOPE_BYTES,
    )
}
pub(super) fn send_transport(io: &mut impl Write, msg: &Envelope) -> Result<(), ControlTlsError> {
    capyio_protocol::validate_transport(msg).map_err(|_| ControlTlsError::InvalidBinding)?;
    frame_write(io, &msg.encode_to_vec(), 8192)
}
pub(super) fn receive_ready(io: &mut impl Read) -> Result<Envelope, ControlTlsError> {
    let envelope = Envelope::decode(frame_read(io, MAX_CONTROL_ENVELOPE_BYTES)?.as_slice())
        .map_err(|_| ControlTlsError::InvalidBinding)?;
    if envelope.major != 2 {
        return Err(ControlTlsError::WrongApplicationProtocol);
    }
    if envelope.transport.is_some() {
        capyio_protocol::validate_transport(&envelope)
            .map_err(|_| ControlTlsError::InvalidBinding)?;
    } else {
        validate_envelope_bytes(&envelope.control_payload)?;
    }
    Ok(envelope)
}

pub struct MultiPeerControlServer {
    listener: TcpListener,
    endpoint: MeshEndpoint,
    config: Arc<ServerConfig>,
    workers: Vec<(IpAddr, JoinHandle<()>)>,
}
impl MultiPeerControlServer {
    pub fn new(listener: TcpListener, endpoint: MeshEndpoint) -> Result<Self, ControlTlsError> {
        listener.set_nonblocking(true)?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&TLS13])?
            .with_client_cert_verifier(Arc::new(PoolVerifier(endpoint.clone())))
            .with_cert_resolver(Arc::new(SingleCertAndKey::from(
                endpoint.certificate.clone(),
            )));
        cfg.alpn_protocols = vec![MESH_ALPN.to_vec()];
        cfg.send_tls13_tickets = 0;
        cfg.max_early_data_size = 0;
        cfg.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
        Ok(Self {
            listener,
            endpoint,
            config: Arc::new(cfg),
            workers: vec![],
        })
    }
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }
    /// Poll from the native accept loop. The callback receives only authenticated candidates.
    pub fn poll(
        &mut self,
        accepted: impl FnOnce(VerifiedCandidate) + Send + 'static,
    ) -> Result<bool, ControlTlsError> {
        self.workers.retain(|(_, w)| !w.is_finished());
        let (socket, addr) = match self.listener.accept() {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        if self.workers.len() >= MAX_HANDSHAKES
            || self
                .workers
                .iter()
                .filter(|(ip, _)| *ip == addr.ip())
                .count()
                >= 4
        {
            return Ok(true);
        }
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let cfg = self.config.clone();
        let endpoint = self.endpoint.clone();
        let w = thread::Builder::new()
            .name("capyio-mesh-accept".into())
            .spawn(move || {
                let result = ServerConnection::new(cfg)
                    .map_err(ControlTlsError::from)
                    .and_then(|tls| {
                        VerifiedCandidate::handshake(
                            endpoint,
                            Connection::Server(tls),
                            socket,
                            deadline,
                            None,
                        )
                    });
                if let Ok(candidate) = result {
                    accepted(candidate);
                }
            })?;
        self.workers.push((addr.ip(), w));
        Ok(true)
    }
}
impl Drop for MultiPeerControlServer {
    fn drop(&mut self) {
        for (_, w) in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

pub struct MultiPeerControlClient;
impl MultiPeerControlClient {
    pub fn connect(
        endpoint: &MeshEndpoint,
        peer: NodeId,
        address: SocketAddr,
    ) -> Result<VerifiedCandidate, ControlTlsError> {
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        let dir = endpoint.directory()?;
        let record = dir
            .peer(peer)
            .filter(|p| p.active())
            .ok_or(ControlTlsError::PeerCertificateMismatch)?;
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let verifier = WebPkiServerVerifier::builder_with_provider(
            Arc::new(endpoint.roots(record)?),
            provider.clone(),
        )
        .build()
        .map_err(|_| ControlTlsError::InvalidCredential)?;
        let mut cfg = ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&TLS13])?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(PinnedServer {
                verifier,
                pin: record.leaf_sha256,
            }))
            .with_client_cert_resolver(Arc::new(SingleCertAndKey::from(
                endpoint.certificate.clone(),
            )));
        cfg.alpn_protocols = vec![MESH_ALPN.to_vec()];
        cfg.resumption = rustls::client::Resumption::disabled();
        cfg.enable_early_data = false;
        let name = ServerName::try_from(record.server_name())
            .map_err(|_| ControlTlsError::InvalidCredential)?;
        let tls = ClientConnection::new(Arc::new(cfg), name)?;
        let socket = TcpStream::connect_timeout(&address, HANDSHAKE_TIMEOUT)?;
        VerifiedCandidate::handshake(
            endpoint.clone(),
            Connection::Client(tls),
            socket,
            deadline,
            Some(peer),
        )
    }
}

struct AdmissionIo {
    conn: Connection,
    sock: DeadlineSocket,
}
impl Read for AdmissionIo {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match &mut self.conn {
            Connection::Client(c) => rustls::Stream::new(c, &mut self.sock).read(b),
            Connection::Server(s) => rustls::Stream::new(s, &mut self.sock).read(b),
        }
    }
}
impl Write for AdmissionIo {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match &mut self.conn {
            Connection::Client(c) => rustls::Stream::new(c, &mut self.sock).write(b),
            Connection::Server(s) => rustls::Stream::new(s, &mut self.sock).write(b),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match &mut self.conn {
            Connection::Client(c) => rustls::Stream::new(c, &mut self.sock).flush(),
            Connection::Server(s) => rustls::Stream::new(s, &mut self.sock).flush(),
        }
    }
}
pub struct MeshStop(std::net::TcpStream);
impl MeshStop {
    pub fn stop(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}
pub struct VerifiedCandidate {
    io: AdmissionIo,
    endpoint: MeshEndpoint,
    peer: PairedPeerV2,
    peer_boot: Uuid,
    connection: Uuid,
    dialer: NodeId,
}

impl VerifiedCandidate {
    fn handshake(
        endpoint: MeshEndpoint,
        mut tls: Connection,
        socket: TcpStream,
        deadline: Instant,
        expected: Option<NodeId>,
    ) -> Result<Self, ControlTlsError> {
        socket.set_nonblocking(false)?;
        socket.set_nodelay(true)?;
        let mut sock = DeadlineSocket { socket, deadline };
        while tls.is_handshaking() {
            tls.complete_io(&mut sock)?;
        }
        if tls.alpn_protocol() != Some(MESH_ALPN)
            || tls.protocol_version() != Some(rustls::ProtocolVersion::TLSv1_3)
        {
            return Err(ControlTlsError::WrongApplicationProtocol);
        }
        let leaf = tls
            .peer_certificates()
            .and_then(|c| c.first())
            .ok_or(ControlTlsError::InvalidCredential)?;
        let peer = endpoint.resolve(leaf)?;
        // Re-bind the verified chain to the live record after CertificateVerify.
        // The directory may have changed while the socket was handshaking.
        let issuer = endpoint.trust.issuer(peer.issuer_ref)?;
        if CertificateFingerprint::from_certificate_der(&issuer) != Some(peer.issuer_ref) {
            return Err(ControlTlsError::InvalidCredential);
        }
        capyio_control_credentials::validate_node_certificate(peer.node_id, leaf.as_ref(), &issuer)
            .map_err(|_| ControlTlsError::InvalidCredential)?;
        if expected.is_some_and(|id| id != peer.node_id) {
            return Err(ControlTlsError::PeerCertificateMismatch);
        }
        let mut c = Self {
            io: AdmissionIo { conn: tls, sock },
            dialer: if expected.is_some() {
                endpoint.local
            } else {
                peer.node_id
            },
            endpoint,
            peer,
            peer_boot: Uuid::nil(),
            connection: Uuid::nil(),
        };
        if expected.is_some() {
            c.connection = Uuid::new_v4();
            c.send(Kind::Bind, None)?;
            let m = c.read()?;
            c.peer_boot = parse_uuid(&m.sender_boot)?;
            c.check(&m, Kind::Bound, None)?;
        } else {
            let m = c.read()?;
            c.connection = parse_uuid(&m.connection)?;
            c.peer_boot = parse_uuid(&m.sender_boot)?;
            c.check(&m, Kind::Bind, None)?;
            c.send(Kind::Bound, None)?;
        }
        c.recheck()?;
        Ok(c)
    }
    pub fn peer_pin(&self) -> CertificateFingerprint {
        self.peer.leaf_sha256
    }
    pub fn peer(&self) -> NodeId {
        self.peer.node_id
    }
    pub fn local(&self) -> NodeId {
        self.endpoint.local
    }
    pub fn connection(&self) -> Uuid {
        self.connection
    }
    pub fn dialer(&self) -> NodeId {
        self.dialer
    }
    pub fn stop_handle(&self) -> io::Result<MeshStop> {
        self.io.sock.socket.try_clone().map(MeshStop)
    }
    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.io.sock.socket.peer_addr()
    }
    pub fn recheck(&self) -> Result<(), ControlTlsError> {
        let dir = self.endpoint.directory()?;
        if !dir
            .active_by_leaf(self.peer.leaf_sha256)
            .is_some_and(|p| p.node_id == self.peer() && p.issuer_ref == self.peer.issuer_ref)
        {
            return Err(ControlTlsError::PeerCertificateMismatch);
        }
        Ok(())
    }
    fn message(&self, kind: Kind, session: Option<SessionId>, sending: bool) -> Admission {
        let (sender, recipient, boot, remote_boot) = if sending {
            (
                self.local(),
                self.peer(),
                self.endpoint.boot,
                self.peer_boot,
            )
        } else {
            (
                self.peer(),
                self.local(),
                self.peer_boot,
                self.endpoint.boot,
            )
        };
        Admission {
            major: 2,
            kind: kind as i32,
            sender: sender.as_uuid().as_bytes().to_vec(),
            recipient: recipient.as_uuid().as_bytes().to_vec(),
            connection: self.connection.as_bytes().to_vec(),
            sender_boot: boot.as_bytes().to_vec(),
            recipient_boot: if kind == Kind::Bind {
                vec![]
            } else {
                remote_boot.as_bytes().to_vec()
            },
            session: session
                .map(|id| id.as_uuid().as_bytes().to_vec())
                .unwrap_or_default(),
            generation: u64::from(session.is_some()),
        }
    }
    fn send(&mut self, kind: Kind, session: Option<SessionId>) -> Result<(), ControlTlsError> {
        let bytes = self.message(kind, session, true).encode_to_vec();
        frame_write(&mut self.io, &bytes, 512)
    }
    fn read(&mut self) -> Result<Admission, ControlTlsError> {
        Admission::decode(frame_read(&mut self.io, 512)?.as_slice())
            .map_err(|_| ControlTlsError::InvalidBinding)
    }
    fn check(
        &self,
        m: &Admission,
        kind: Kind,
        session: Option<SessionId>,
    ) -> Result<(), ControlTlsError> {
        if *m != self.message(kind, session, false) {
            return Err(ControlTlsError::UnauthorizedBinding);
        }
        Ok(())
    }
    pub fn select(&mut self, id: SessionId) -> Result<(), ControlTlsError> {
        self.send(Kind::Select, Some(id))?;
        let m = self.read()?;
        self.check(&m, Kind::Selected, Some(id))?;
        self.recheck()?;
        self.send(Kind::Commit, Some(id))
    }
    pub fn await_selection(
        &mut self,
        reserve: impl FnOnce() -> Result<(), ControlTlsError>,
    ) -> Result<SessionId, ControlTlsError> {
        let m = self.read()?;
        let id = SessionId::from_uuid(parse_uuid(&m.session)?);
        self.check(&m, Kind::Select, Some(id))?;
        self.recheck()?;
        reserve()?;
        self.send(Kind::Selected, Some(id))?;
        let m = self.read()?;
        self.check(&m, Kind::Commit, Some(id))?;
        self.recheck()?;
        Ok(id)
    }
    pub fn into_channel(self, id: SessionId) -> Result<MeshChannel, ControlTlsError> {
        self.recheck()?;
        let binding = ControlTlsBinding::new(
            id,
            if self.local() == self.dialer {
                self.peer()
            } else {
                self.local()
            },
            self.dialer,
        )?;
        let socket = self.io.sock.socket;
        socket.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        socket.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
        Ok(match self.io.conn {
            Connection::Client(c) => MeshChannel::Dialed(AuthenticatedControlClientChannel {
                stream: FramedControl {
                    io: StreamOwned::new(c, socket),
                    failed: false,
                    mesh: true,
                },
                binding,
            }),
            Connection::Server(s) => MeshChannel::Accepted(AuthenticatedControlServerChannel {
                stream: FramedControl {
                    io: StreamOwned::new(s, socket),
                    failed: false,
                    mesh: true,
                },
                binding,
            }),
        })
    }
}
fn parse_uuid(b: &[u8]) -> Result<Uuid, ControlTlsError> {
    Uuid::from_slice(b)
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or(ControlTlsError::InvalidBinding)
}
pub enum MeshChannel {
    Dialed(AuthenticatedControlClientChannel),
    Accepted(AuthenticatedControlServerChannel),
}
