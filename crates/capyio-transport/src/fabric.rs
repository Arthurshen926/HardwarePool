//! A Session owns its carrier sockets. The worker demultiplexes sealed records
//! by public receiver handle; media owners authenticate them before delivery.
use crate::{
    Bearer, Candidate, Carrier, Error, Kind, MAX_DATAGRAM, MAX_STREAM_PLAINTEXT, OVERHEAD,
    PathManager, RecordReceiver, RecordSender,
};
use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream, UdpSocket},
    num::NonZeroU64,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Address {
    pub id: NonZeroU64,
    pub bearer: Bearer,
    pub carrier: Carrier,
    pub addr: SocketAddr,
    pub interface: u32,
}
enum Bound {
    Udp(UdpSocket),
    Tcp(TcpListener),
}
pub struct CarrierSet {
    entries: Vec<(Address, Bound)>,
}
impl CarrierSet {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
    pub fn bind(&mut self, mut a: Address) -> Result<(), Error> {
        if self.entries.len() >= 8 || self.entries.iter().any(|(b, _)| b.id == a.id) {
            return Err(Error::Capacity);
        }
        let io = match a.carrier {
            Carrier::Datagram => {
                let s = UdpSocket::bind(a.addr)?;
                s.set_nonblocking(true)?;
                a.addr = s.local_addr()?;
                Bound::Udp(s)
            }
            Carrier::FramedStream => {
                let l = TcpListener::bind(a.addr)?;
                l.set_nonblocking(true)?;
                a.addr = l.local_addr()?;
                Bound::Tcp(l)
            }
        };
        self.entries.push((a, io));
        Ok(())
    }
    pub fn addresses(&self) -> impl Iterator<Item = Address> + '_ {
        self.entries.iter().map(|(a, _)| *a)
    }
}
impl Default for CarrierSet {
    fn default() -> Self {
        Self::new()
    }
}

const DEFAULT_OUTAGE: Duration = Duration::from_secs(2);
pub const EDGE_OUTAGE: Duration = Duration::from_secs(3);
type Packet = (Carrier, Vec<u8>);
struct Ingress {
    owner: Weak<SyncSender<Packet>>,
    max_record: usize,
    outage: Duration,
    expired: Arc<AtomicBool>,
}
fn expire_receivers(shared: &Shared, elapsed: Duration) {
    if elapsed < DEFAULT_OUTAGE {
        return;
    }
    shared.receivers.lock().unwrap().retain(|_, ingress| {
        let keep = elapsed < ingress.outage;
        if !keep {
            ingress.expired.store(true, Ordering::Release);
        }
        keep
    });
}

struct Outgoing {
    record: Vec<u8>,
    deadline: Instant,
    owner: Weak<SyncSender<Packet>>,
}
struct Shared {
    replacements: Mutex<BTreeMap<NonZeroU64, Option<(Address, Bound)>>>,
    probes: crate::Rotations,
    changes: Mutex<BTreeMap<NonZeroU64, Option<Address>>>,
    down_since: Mutex<Option<Instant>>,
    receivers: Mutex<BTreeMap<u64, Ingress>>,
    outgoing: SyncSender<Outgoing>,
    active: Mutex<(u64, Option<Candidate>, Option<Duration>)>,
    stopped: AtomicBool,
}
pub struct CapyDataPlane {
    shared: Arc<Shared>,
    input: Option<Receiver<Outgoing>>,
}
impl Default for CapyDataPlane {
    fn default() -> Self {
        Self::new()
    }
}
impl CapyDataPlane {
    pub fn new() -> Self {
        let (outgoing, input) = mpsc::sync_channel(crate::delivery::WINDOW);
        Self {
            shared: Arc::new(Shared {
                probes: Default::default(),
                replacements: Default::default(),
                changes: Default::default(),
                down_since: Default::default(),
                receivers: Mutex::new(BTreeMap::new()),
                outgoing,
                active: Mutex::new((0, None, None)),
                stopped: AtomicBool::new(false),
            }),
            input: Some(input),
        }
    }
    pub fn active_rtt(&self) -> Option<Duration> {
        self.shared.active.lock().unwrap().2
    }
    pub fn active(&self) -> (u64, Option<Candidate>) {
        let (revision, candidate, _) = *self.shared.active.lock().unwrap();
        (revision, candidate)
    }
    pub fn active_observation(&self) -> Option<(Candidate, Option<Duration>)> {
        let (_, candidate, rtt) = *self.shared.active.lock().unwrap();
        candidate.map(|path| (path, rtt))
    }
    /// Replace only the local sockets supplied by a trusted native interface inventory.
    pub fn replace_local(&self, set: CarrierSet) -> Result<(), Error> {
        let mut pending = self.shared.replacements.lock().unwrap();
        for (a, io) in set.entries {
            if pending.len() >= 8 && !pending.contains_key(&a.id) {
                return Err(Error::Capacity);
            }
            pending.insert(a.id, Some((a, io)));
        }
        Ok(())
    }
    pub fn remove_local(&self, id: NonZeroU64) -> Result<(), Error> {
        let mut pending = self.shared.replacements.lock().unwrap();
        if pending.len() >= 8 && !pending.contains_key(&id) {
            return Err(Error::Capacity);
        }
        pending.insert(id, None);
        Ok(())
    }
    pub fn probe_rotations(&self) -> &crate::Rotations {
        &self.shared.probes
    }
    pub fn withdraw(&self, id: NonZeroU64) -> Result<(), Error> {
        self.change(id, None)
    }
    pub fn offer_target(&self, target: Address) -> Result<(), Error> {
        self.change(target.id, Some(target))
    }
    fn change(&self, id: NonZeroU64, target: Option<Address>) -> Result<(), Error> {
        let mut changes = self.shared.changes.lock().unwrap();
        if !changes.contains_key(&id) && changes.len() >= 8 {
            return Err(Error::Capacity);
        }
        changes.insert(id, target);
        Ok(())
    }
    pub fn register(&self, handle: NonZeroU64) -> Result<MediaPort, Error> {
        self.register_bounded(handle, 64, MAX_STREAM_PLAINTEXT + OVERHEAD, DEFAULT_OUTAGE)
    }

    /// Migrating reliable units fit datagrams on every carrier. Reserve a full
    /// window in the demultiplexer while keeping the raw framed-port byte bound.
    pub fn register_media(
        &self,
        handle: NonZeroU64,
        mode: crate::Delivery,
    ) -> Result<MediaPort, Error> {
        self.register_media_with_outage(handle, mode, DEFAULT_OUTAGE)
    }

    pub fn register_edge_media(&self, handle: NonZeroU64) -> Result<MediaPort, Error> {
        self.register_media_with_outage(handle, crate::Delivery::OrderedReliable, EDGE_OUTAGE)
    }

    fn register_media_with_outage(
        &self,
        handle: NonZeroU64,
        mode: crate::Delivery,
        outage: Duration,
    ) -> Result<MediaPort, Error> {
        let slots = match mode {
            crate::Delivery::OrderedReliable => crate::delivery::WINDOW,
            crate::Delivery::DeadlineDatagram => 64,
        };
        self.register_bounded(handle, slots, MAX_DATAGRAM, outage)
    }

    fn register_bounded(
        &self,
        handle: NonZeroU64,
        slots: usize,
        max_record: usize,
        outage: Duration,
    ) -> Result<MediaPort, Error> {
        let down = self.shared.down_since.lock().unwrap();
        if down.is_some_and(|t| t.elapsed() >= outage) {
            return Err(Error::Expired);
        }
        let mut table = self.shared.receivers.lock().unwrap();
        table.retain(|_, r| r.owner.strong_count() > 0);
        if table.len() >= 64 || table.contains_key(&handle.get()) {
            return Err(Error::Capacity);
        }
        let (tx, rx) = mpsc::sync_channel(slots);
        let tx = Arc::new(tx);
        let expired = Arc::new(AtomicBool::new(false));
        table.insert(
            handle.get(),
            Ingress {
                owner: Arc::downgrade(&tx),
                max_record,
                outage,
                expired: expired.clone(),
            },
        );
        Ok(MediaPort {
            shared: self.shared.clone(),
            outage,
            expired,
            owner: tx,
            rx,
        })
    }
    pub fn start(
        &mut self,
        local: CarrierSet,
        remote: Vec<Address>,
        dial: bool,
        usb_dial: bool,
        tx: RecordSender,
        rx: RecordReceiver,
    ) -> Result<(), Error> {
        let input = self.input.take().ok_or(Error::Invalid)?;
        let shared = self.shared.clone();
        thread::Builder::new()
            .name("capyio-cdp-paths".into())
            .spawn(move || {
                let _ = run(
                    shared.clone(),
                    input,
                    local,
                    remote,
                    (dial, usb_dial),
                    tx,
                    rx,
                );
                shared.stopped.store(true, Ordering::Release);
            })?;
        Ok(())
    }
}
impl Drop for CapyDataPlane {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
    }
}
pub struct MediaPort {
    outage: Duration,
    expired: Arc<AtomicBool>,
    shared: Arc<Shared>,
    owner: Arc<SyncSender<Packet>>,
    rx: Receiver<Packet>,
}
impl MediaPort {
    pub(crate) fn live(&self) -> bool {
        !self.shared.stopped.load(Ordering::Acquire) && !self.expired.load(Ordering::Acquire)
    }
    pub fn send(&self, record: Vec<u8>, deadline: Instant) -> Result<(), Error> {
        self.enqueue(record, deadline, false)
    }
    pub(crate) fn send_reliable(&self, record: Vec<u8>, deadline: Instant) -> Result<(), Error> {
        self.enqueue(record, deadline, true)
    }
    fn enqueue(&self, record: Vec<u8>, deadline: Instant, wait: bool) -> Result<(), Error> {
        if !self.live() {
            return Err(Error::Expired);
        }
        if record.len() > MAX_STREAM_PLAINTEXT + OVERHEAD
            || record.len() > MAX_DATAGRAM
                && !self
                    .active()
                    .is_some_and(|c| c.carrier == Carrier::FramedStream)
        {
            return Err(Error::Capacity);
        }
        let mut item = Outgoing {
            record,
            deadline,
            owner: Arc::downgrade(&self.owner),
        };
        loop {
            match self.shared.outgoing.try_send(item) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Disconnected(_)) => return Err(Error::Expired),
                Err(mpsc::TrySendError::Full(pending)) => {
                    if !wait {
                        return Err(Error::Capacity);
                    }
                    if !self.live() || Instant::now() >= deadline {
                        return Err(Error::Expired);
                    }
                    item = pending;
                    thread::sleep(Duration::from_millis(1));
                }
            }
        }
    }
    pub(crate) fn try_receive(&self) -> Result<Option<Packet>, Error> {
        if !self.live() {
            return Err(Error::Expired);
        }
        match self.rx.try_recv() {
            Ok(packet) => Ok(Some(packet)),
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(Error::Expired),
        }
    }
    pub fn receive(&self, wait: Duration) -> Result<Packet, Error> {
        if !self.live() {
            return Err(Error::Expired);
        }
        let remaining = self
            .shared
            .down_since
            .lock()
            .unwrap()
            .map(|t| self.outage.saturating_sub(t.elapsed()));
        if remaining == Some(Duration::ZERO) {
            return Err(Error::Expired);
        }
        self.rx
            .recv_timeout(remaining.map_or(wait, |r| r.min(wait)))
            .map_err(|_| {
                if self
                    .shared
                    .down_since
                    .lock()
                    .unwrap()
                    .is_some_and(|t| t.elapsed() >= self.outage)
                {
                    Error::Expired
                } else {
                    Error::Io(io::ErrorKind::TimedOut.into())
                }
            })
    }
    pub fn active_rtt(&self) -> Option<Duration> {
        self.shared.active.lock().unwrap().2
    }
    pub fn active(&self) -> Option<Candidate> {
        self.shared.active.lock().unwrap().1
    }
}

struct StreamIo {
    io: TcpStream,
    buffer: Vec<u8>,
    partial: Option<Instant>,
    writes: Vec<u8>,
    offset: usize,
}
impl StreamIo {
    fn new(io: TcpStream) -> io::Result<Self> {
        io.set_nonblocking(true)?;
        io.set_nodelay(true)?;
        Ok(Self {
            io,
            buffer: Vec::new(),
            partial: None,
            writes: Vec::new(),
            offset: 0,
        })
    }
    fn drain(&mut self) -> io::Result<()> {
        while self.offset < self.writes.len() {
            match self.io.write(&self.writes[self.offset..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => self.offset += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
        }
        self.offset = 0;
        self.writes.clear();
        Ok(())
    }
    fn write(&mut self, b: &[u8]) -> io::Result<()> {
        if self.writes.len() + 4 + b.len() > 4 + MAX_STREAM_PLAINTEXT + OVERHEAD {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        self.writes.extend((b.len() as u32).to_be_bytes());
        self.writes.extend(b);
        self.drain()
    }
    fn read(&mut self, now: Instant) -> io::Result<Option<Vec<u8>>> {
        self.drain()?;
        if self
            .partial
            .is_some_and(|t| now.saturating_duration_since(t) > Duration::from_secs(2))
        {
            return Err(io::ErrorKind::TimedOut.into());
        }
        if let Some(record) = self.take_frame(now)? {
            return Ok(Some(record));
        }
        let mut buf = [0; 4096];
        let room = (MAX_STREAM_PLAINTEXT + OVERHEAD + 4 - self.buffer.len()).min(buf.len());
        match self.io.read(&mut buf[..room]) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                self.partial.get_or_insert(now);
                self.buffer.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(e) => return Err(e),
        }
        self.take_frame(now)
    }
    fn take_frame(&mut self, now: Instant) -> io::Result<Option<Vec<u8>>> {
        if self.buffer.len() < 4 {
            return Ok(None);
        }
        let n = u32::from_be_bytes(self.buffer[..4].try_into().unwrap()) as usize;
        if !(OVERHEAD..=MAX_STREAM_PLAINTEXT + OVERHEAD).contains(&n) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if self.buffer.len() >= 4 + crate::HEADER {
            crate::record::parsed(&self.buffer[4..4 + crate::HEADER], Carrier::FramedStream, n)
                .map_err(|_| io::ErrorKind::InvalidData)?;
        }
        if self.buffer.len() < 4 + n {
            return Ok(None);
        }
        let record = self.buffer[4..4 + n].to_vec();
        self.buffer.drain(..4 + n);
        self.partial = (!self.buffer.is_empty()).then_some(now);
        Ok(Some(record))
    }
}
struct Lane {
    local: Address,
    remote: Address,
    enabled: bool,
    bound: Bound,
    tcp: Option<StreamIo>,
    candidate: Option<Candidate>,
    next_dial: Instant,
}
impl Lane {
    fn connect(
        &mut self,
        dial: bool,
        serial: &mut u64,
        manager: &mut PathManager,
        now: Instant,
    ) -> Result<(), Error> {
        if self.candidate.is_some() {
            return Ok(());
        }
        let (local, remote) = match &self.bound {
            Bound::Udp(io) => {
                io.connect(self.remote.addr)?;
                (self.local.addr, self.remote.addr)
            }
            Bound::Tcp(listener) => {
                let io = if dial {
                    if now < self.next_dial {
                        return Ok(());
                    }
                    self.next_dial = now + Duration::from_secs(2);
                    match TcpStream::connect_timeout(&self.remote.addr, Duration::from_millis(30)) {
                        Ok(io) => io,
                        Err(_) => return Ok(()),
                    }
                } else {
                    match listener.accept() {
                        Ok((io, a)) if a.ip() == self.remote.addr.ip() => io,
                        Ok(_) => return Ok(()),
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                        Err(e) => return Err(e.into()),
                    }
                };
                let pair = (io.local_addr()?, io.peer_addr()?);
                if pair.0.ip() != self.local.addr.ip() {
                    return Ok(());
                }
                self.tcp = Some(StreamIo::new(io)?);
                pair
            }
        };
        *serial = serial.checked_add(1).ok_or(Error::Capacity)?;
        let candidate = Candidate {
            id: self.local.id,
            bearer: self.local.bearer,
            carrier: self.local.carrier,
            local,
            remote,
            interface: self.local.interface,
            connection: NonZeroU64::new(*serial).unwrap(),
        };
        manager.offer(candidate, now)?;
        self.candidate = Some(candidate);
        Ok(())
    }
    fn send(&mut self, b: &[u8]) -> io::Result<()> {
        match (&self.bound, &mut self.tcp) {
            (Bound::Udp(s), _) => s.send(b).map(|_| ()),
            (_, Some(io)) => io.write(b),
            _ => Err(io::ErrorKind::NotConnected.into()),
        }
    }
    fn read(&mut self, now: Instant) -> io::Result<Option<Vec<u8>>> {
        match (&self.bound, &mut self.tcp) {
            (Bound::Udp(s), _) => {
                let mut b = [0; MAX_DATAGRAM + 1];
                match s.recv(&mut b) {
                    Ok(n) if n <= MAX_DATAGRAM => Ok(Some(b[..n].to_vec())),
                    Ok(_) => Ok(None),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
                    Err(e) => Err(e),
                }
            }
            (_, Some(io)) => io.read(now),
            _ => Ok(None),
        }
    }
    fn lost(&mut self, manager: &mut PathManager, now: Instant) {
        if let Some(c) = self.candidate.take() {
            manager.disconnected(c, now);
        }
        self.tcp = None;
    }
}
fn run(
    shared: Arc<Shared>,
    input: Receiver<Outgoing>,
    local: CarrierSet,
    remote: Vec<Address>,
    roles: (bool, bool),
    mut tx: RecordSender,
    mut rx: RecordReceiver,
) -> Result<(), Error> {
    let mut lanes: BTreeMap<_, _> = local
        .entries
        .into_iter()
        .map(|(a, io)| {
            let r = remote
                .iter()
                .find(|r| r.id == a.id && r.carrier == a.carrier && r.bearer == a.bearer);
            (
                a.id,
                Lane {
                    local: a,
                    enabled: r.is_some(),
                    remote: r.copied().unwrap_or(a),
                    bound: io,
                    tcp: None,
                    candidate: None,
                    next_dial: Instant::now(),
                },
            )
        })
        .collect();
    let mut manager = PathManager::default();
    let mut serial = 0;
    let mut previous_probe = None;
    let mut last_active = None;
    let mut overlap = None;
    while !shared.stopped.load(Ordering::Acquire) {
        let now = Instant::now();
        if let Some((when, key)) = shared.probes.take_receiver() {
            previous_probe = Some((
                when + Duration::from_secs(2),
                std::mem::replace(&mut rx, key),
            ));
        }
        if let Some(key) = shared.probes.take_sender() {
            tx = key;
        }
        if tx.needs_rotation() {
            shared.probes.request();
        }
        if previous_probe
            .as_ref()
            .is_some_and(|(until, _)| now >= *until)
        {
            previous_probe = None;
        }
        for (id, replacement) in std::mem::take(&mut *shared.replacements.lock().unwrap()) {
            if let Some(mut old) = lanes.remove(&id) {
                old.lost(&mut manager, now);
            }
            if let Some((a, io)) = replacement
                && lanes.len() < 8
            {
                lanes.insert(
                    id,
                    Lane {
                        local: a,
                        remote: a,
                        enabled: false,
                        bound: io,
                        tcp: None,
                        candidate: None,
                        next_dial: now,
                    },
                );
            }
        }
        for (id, change) in std::mem::take(&mut *shared.changes.lock().unwrap()) {
            if let Some(l) = lanes.get_mut(&id) {
                if let Some(t) = change
                    && (t.carrier != l.local.carrier || t.bearer != l.local.bearer)
                {
                    continue;
                }
                if l.enabled && change == Some(l.remote) {
                    continue;
                }
                l.lost(&mut manager, now);
                l.enabled = change.is_some();
                if let Some(t) = change {
                    l.remote = t;
                    l.next_dial = now;
                }
            }
        }
        let mut ingress_busy = false;
        for lane in lanes.values_mut().filter(|l| l.enabled) {
            if lane
                .connect(
                    if lane.local.bearer == Bearer::AdbUsb {
                        roles.1
                    } else {
                        roles.0
                    },
                    &mut serial,
                    &mut manager,
                    now,
                )
                .is_err()
            {
                lane.lost(&mut manager, now);
                continue;
            }
            let Some(c) = lane.candidate else { continue };
            for i in 0..128 {
                let mut b = match lane.read(now) {
                    Ok(Some(b)) => b,
                    Ok(None) => break,
                    Err(_) => {
                        lane.lost(&mut manager, now);
                        break;
                    }
                };
                ingress_busy |= i == 127;
                if b.len() < OVERHEAD || b.get(..5) != Some(b"CDP1\x01") {
                    continue;
                }
                if matches!(b[5], 3 | 4) {
                    let generation = u32::from_be_bytes(b[16..20].try_into().unwrap());
                    let key = if generation == rx.generation() {
                        &mut rx
                    } else if let Some((_, old)) = previous_probe.as_mut() {
                        old
                    } else {
                        continue;
                    };
                    let Ok(record) = key.open(c.carrier, &mut b) else {
                        continue;
                    };
                    if record.kind == Kind::PathChallenge {
                        if let Ok(echo) = PathManager::echo(c, &record, &mut tx) {
                            let _ = lane.send(&echo);
                        }
                    } else {
                        let _ = manager.response(c, &record, now);
                    }
                } else if manager.validated(c)
                    && (c.carrier == Carrier::FramedStream || b.len() <= MAX_DATAGRAM)
                {
                    let handle = u64::from_be_bytes(b[8..16].try_into().unwrap());
                    if let Some(port) = shared
                        .receivers
                        .lock()
                        .unwrap()
                        .get(&handle)
                        .filter(|r| b.len() <= r.max_record)
                        .and_then(|r| r.owner.upgrade())
                    {
                        let _ = port.try_send((c.carrier, b));
                    }
                }
            }
        }
        for c in manager.poll(now) {
            if let Ok(b) = manager.challenge(c, &mut tx, now) {
                let l = lanes.get_mut(&c.id).unwrap();
                if l.send(&b).is_err() {
                    l.lost(&mut manager, now);
                }
            }
        }
        if manager.active() != last_active {
            overlap = last_active
                .filter(|&old| manager.validated(old))
                .map(|old| (old, now + Duration::from_millis(100)));
            last_active = manager.active();
        }
        if let Some(c) = manager.active() {
            for _ in 0..64 {
                let Ok(Outgoing {
                    record: b,
                    deadline: until,
                    owner,
                }) = input.try_recv()
                else {
                    break;
                };
                if (b.get(5) == Some(&(Kind::Data as u8)) && owner.strong_count() == 0)
                    || now >= until
                    || c.carrier == Carrier::Datagram && b.len() > MAX_DATAGRAM
                {
                    continue;
                }
                // Identical ciphertext shares the packet number and replay window on both paths.
                if let Some((old, until)) = overlap
                    && now < until
                    && manager.validated(old)
                    && (old.carrier == Carrier::FramedStream || b.len() <= MAX_DATAGRAM)
                {
                    let previous = lanes.get_mut(&old.id).unwrap();
                    if previous.send(&b).is_err() {
                        previous.lost(&mut manager, now);
                    }
                }
                let selected = lanes.get_mut(&c.id).unwrap();
                if selected.send(&b).is_err() {
                    selected.lost(&mut manager, now);
                    break;
                }
            }
        }
        {
            let mut down = shared.down_since.lock().unwrap();
            if let Some(since) = *down {
                expire_receivers(&shared, now.saturating_duration_since(since));
            }
            if manager.active().is_some() {
                *down = None;
            } else {
                down.get_or_insert(now);
            }
        }
        *shared.active.lock().unwrap() =
            (manager.revision(), manager.active(), manager.active_rtt());
        if !ingress_busy {
            thread::sleep(Duration::from_millis(1));
        }
    }
    Ok(())
}

#[cfg(test)]
mod window_tests;
