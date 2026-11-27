use crate::delivery::WINDOW;
use crate::{
    Carrier, Delivery, Error, Kind, MediaPort, Opened, RecordReceiver, RecordSender, UnitReceiver,
    UnitSender,
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const READY_LIMIT: usize = 4096;
const ACK_INTERVAL: usize = 16;

#[derive(Default)]
pub struct Rotations {
    revoked: Arc<AtomicBool>,
    retired: AtomicBool,
    receiver: Mutex<Option<(Instant, RecordReceiver)>>,
    sender: Mutex<Option<RecordSender>>,
    needed: AtomicBool,
}
impl Rotations {
    pub fn with_route_fence(revoked: Arc<AtomicBool>) -> Self {
        Self {
            revoked,
            ..Self::default()
        }
    }
    /// Retire this stream without revoking other epochs of its route.
    pub fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }
    fn fenced(&self) -> bool {
        self.retired.load(Ordering::Acquire) || self.revoked.load(Ordering::Acquire)
    }
    pub fn revoke(&self) {
        self.revoked.store(true, Ordering::Release);
    }
    pub(crate) fn take_receiver(&self) -> Option<(Instant, RecordReceiver)> {
        self.receiver.lock().unwrap().take()
    }
    pub(crate) fn take_sender(&self) -> Option<RecordSender> {
        self.sender.lock().unwrap().take()
    }
    pub fn install_receiver(&self, key: RecordReceiver) {
        *self.receiver.lock().unwrap() = Some((Instant::now(), key));
    }
    pub fn install_sender(&self, key: RecordSender) {
        *self.sender.lock().unwrap() = Some(key);
        self.needed.store(false, Ordering::Release);
    }
    pub fn request(&self) {
        self.needed.store(true, Ordering::Release);
    }
    pub fn needed(&self) -> bool {
        self.needed.load(Ordering::Acquire)
    }
}

pub struct PreparedMedia {
    pub receiver: RecordReceiver,
    pub sender: mpsc::Receiver<RecordSender>,
    pub session_live: Arc<AtomicBool>,
    pub mode: Delivery,
    pub port: MediaPort,
    pub rotations: Arc<Rotations>,
}
pub struct MediaChannel {
    tx: RecordSender,
    rx: RecordReceiver,
    previous: Option<(Instant, RecordReceiver)>,
    outbound: UnitSender,
    inbound: UnitReceiver,
    ready: VecDeque<Vec<u8>>,
    pending_ack: usize,
    gap_ack: Option<u64>,
    retry_since: Option<Instant>,
    mode: Delivery,
    live: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    port: MediaPort,
    rotations: Arc<Rotations>,
}
impl PreparedMedia {
    pub fn activate(self, timeout: Duration) -> Result<MediaChannel, Error> {
        let tx = self
            .sender
            .recv_timeout(timeout)
            .map_err(|_| Error::Expired)?;
        if self.rotations.fenced() || !self.session_live.load(Ordering::Acquire) {
            return Err(Error::Expired);
        }
        Ok(MediaChannel {
            tx,
            rx: self.receiver,
            previous: None,
            outbound: UnitSender::new(self.mode),
            inbound: UnitReceiver::new(self.mode),
            ready: VecDeque::new(),
            pending_ack: 0,
            gap_ack: None,
            retry_since: None,
            mode: self.mode,
            live: self.session_live,
            stopped: Default::default(),
            port: self.port,
            rotations: self.rotations,
        })
    }
}
impl MediaChannel {
    fn refresh(&mut self) -> Result<(), Error> {
        if self.rotations.fenced()
            || !self.port.live()
            || self.stopped.load(Ordering::Acquire)
            || !self.live.load(Ordering::Acquire)
        {
            return Err(Error::Expired);
        }
        if let Some((time, key)) = self.rotations.take_receiver() {
            self.previous = Some((
                time + Duration::from_secs(2),
                std::mem::replace(&mut self.rx, key),
            ));
        }
        if self
            .previous
            .as_ref()
            .is_some_and(|(deadline, _)| Instant::now() >= *deadline)
        {
            self.previous = None;
        }
        if let Some(key) = self.rotations.take_sender() {
            self.tx = key;
        }
        if self.tx.needs_rotation() {
            self.rotations.needed.store(true, Ordering::Release);
        }
        Ok(())
    }
    fn open<'b>(&mut self, carrier: Carrier, b: &'b mut [u8]) -> Result<Opened<'b>, Error> {
        let g = b.get(16..20).ok_or(Error::Invalid)?;
        if g == self.rx.generation().to_be_bytes() {
            self.rx.open(carrier, b)
        } else {
            self.previous
                .as_mut()
                .filter(|(until, k)| Instant::now() < *until && g == k.generation().to_be_bytes())
                .ok_or(Error::Invalid)?
                .1
                .open(carrier, b)
        }
    }
    fn receive_record(
        &mut self,
        carrier: Carrier,
        b: &mut [u8],
        deadline: Instant,
    ) -> Result<(), Error> {
        let Ok(record) = self.open(carrier, b) else {
            return Ok(());
        };
        match record.kind {
            Kind::DeliveryAck => {
                let before = self.outbound.outstanding();
                self.outbound.acknowledge(&record)?;
                let after = self.outbound.outstanding();
                if after < before {
                    self.retry_since = (after != 0).then(Instant::now);
                }
            }
            Kind::Data => {
                if record.body.len() > Carrier::Datagram.max_plaintext() {
                    return Err(Error::Invalid);
                }
                let expected = self.inbound.next_expected();
                if self.ready.len() + self.inbound.buffered_units() < READY_LIMIT {
                    self.inbound
                        .receive(&record, |body| self.ready.push_back(body.to_vec()))?;
                }
                if self.mode == Delivery::OrderedReliable {
                    self.pending_ack += 1;
                    let gap = self.inbound.next_expected() == expected;
                    let new_gap = gap && self.gap_ack != Some(expected);
                    self.gap_ack = gap.then_some(expected);
                    if self.pending_ack >= ACK_INTERVAL || new_gap {
                        self.send_ack(deadline)?;
                    }
                }
            }
            _ => return Err(Error::Invalid),
        }
        Ok(())
    }
    fn send_ack(&mut self, deadline: Instant) -> Result<(), Error> {
        if self.pending_ack != 0 {
            self.port
                .send_reliable(self.inbound.ack(&mut self.tx, Carrier::Datagram)?, deadline)?;
            self.pending_ack = 0;
        }
        Ok(())
    }

    fn drain(&mut self, deadline: Instant) -> Result<(), Error> {
        // Bound a busy peer's turn so delivery, expiry and timers still make progress.
        for _ in 0..WINDOW {
            let Some((carrier, mut bytes)) = self.port.try_receive()? else {
                break;
            };
            self.receive_record(carrier, &mut bytes, deadline)?;
        }
        self.send_ack(deadline)
    }

    fn retry_at(&self) -> Option<Instant> {
        self.retry_since.map(|since| {
            let rto = self.active_rtt().map_or(Duration::from_millis(30), |rtt| {
                (rtt * 2).clamp(Duration::from_millis(20), Duration::from_millis(100))
            });
            since + rto
        })
    }

    pub fn has_outstanding(&self) -> bool {
        self.outbound.outstanding() != 0
    }

    /// Service the reliable window during a producer's idle tick.
    pub fn poll_outbound(&mut self, deadline: Instant) -> Result<(), Error> {
        self.refresh()?;
        self.drain(deadline)?;
        if self.retry_at().is_some_and(|t| Instant::now() >= t) {
            // Repair the oldest prefix. A cumulative ACK may then cover the entire
            // buffered suffix, avoiding a repeat burst of up to 512 datagrams.
            for packet in self
                .outbound
                .retries(&mut self.tx, Carrier::Datagram)
                .take(ACK_INTERVAL)
            {
                self.port.send_reliable(packet?, deadline)?;
            }
            self.retry_since = Some(Instant::now());
        }
        Ok(())
    }

    fn wait_for_ack(&mut self, deadline: Instant) -> Result<(), Error> {
        let now = Instant::now();
        if now >= deadline {
            return Err(Error::Expired);
        }
        let until = self.retry_at().unwrap_or(deadline).min(deadline);
        match self.port.receive(until.saturating_duration_since(now)) {
            Ok((carrier, mut bytes)) => self.receive_record(carrier, &mut bytes, deadline)?,
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e),
        }
        self.poll_outbound(deadline)
    }

    /// Confirm that the peer accepted every queued reliable unit before clean close.
    pub fn flush(&mut self, deadline: Instant) -> Result<(), Error> {
        self.poll_outbound(deadline)?;
        while self.outbound.outstanding() != 0 {
            self.wait_for_ack(deadline)?;
        }
        Ok(())
    }

    pub fn stop_handle(&self) -> Arc<AtomicBool> {
        self.stopped.clone()
    }
    pub fn active_rtt(&self) -> Option<Duration> {
        self.port.active_rtt()
    }
    pub fn active_path(&self) -> Option<crate::Candidate> {
        self.port.active()
    }
    /// Request a new traffic generation on the next authenticated control heartbeat.
    pub fn request_rekey(&self) {
        self.rotations.request();
    }
    pub fn send_generation(&mut self) -> Result<u32, Error> {
        self.refresh()?;
        Ok(self.tx.generation())
    }
    /// Returns false when a deadline unit is dropped due to lateness, queue pressure or path loss.
    pub fn send_deadline(&mut self, unit: &[u8], deadline: Instant) -> Result<bool, Error> {
        self.refresh()?;
        if self.mode != Delivery::DeadlineDatagram {
            return Err(Error::Invalid);
        }
        if Instant::now() >= deadline {
            return Ok(false);
        }
        let record = match self
            .outbound
            .send(&mut self.tx, Carrier::Datagram, unit, deadline)
        {
            Err(Error::Expired) => return Ok(false),
            result => result?,
        };
        if self.port.active().is_none() {
            return Ok(false);
        }
        match self.port.send(record, deadline) {
            Ok(()) => Ok(true),
            Err(Error::Capacity) => Ok(false),
            Err(error) => Err(error),
        }
    }
    pub fn network_send(&mut self, bytes: &[u8], deadline: Instant) -> Result<(), Error> {
        self.send_batch(std::iter::once(bytes), deadline)
    }
    /// Stream a frame into the reliable window, retaining its tail across calls.
    pub fn send_batch<'a>(
        &mut self,
        units: impl IntoIterator<Item = &'a [u8]>,
        deadline: Instant,
    ) -> Result<(), Error> {
        self.poll_outbound(deadline)?;
        while self.port.active().is_none() {
            self.refresh()?;
            if Instant::now() >= deadline {
                return Err(Error::Expired);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        for (i, unit) in units.into_iter().enumerate() {
            if i != 0 && i % ACK_INTERVAL == 0 {
                self.poll_outbound(deadline)?;
            }
            while self.outbound.outstanding() >= WINDOW {
                self.wait_for_ack(deadline)?;
            }
            self.refresh()?;
            if Instant::now() >= deadline {
                return Err(Error::Expired);
            }
            let b = self
                .outbound
                .send(&mut self.tx, Carrier::Datagram, unit, deadline)?;
            if self.mode == Delivery::OrderedReliable {
                self.retry_since.get_or_insert_with(Instant::now);
                self.port.send_reliable(b, deadline)?;
            } else {
                self.port.send(b, deadline)?;
            }
        }
        Ok(())
    }
    /// Service the reliable window and return an available unit without waiting for one.
    pub fn try_network_receive(&mut self, deadline: Instant) -> Result<Option<Vec<u8>>, Error> {
        self.refresh()?;
        self.poll_outbound(deadline)?;
        Ok(self.ready.pop_front())
    }

    pub fn network_receive(&mut self, deadline: Instant) -> Result<Vec<u8>, Error> {
        loop {
            self.refresh()?;
            if self.retry_since.is_some() {
                self.poll_outbound(deadline)?;
            }
            if let Some(unit) = self.ready.pop_front() {
                return Ok(unit);
            }
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| Error::Io(std::io::ErrorKind::TimedOut.into()))?;
            let (carrier, mut b) = match self.port.receive(remaining.min(Duration::from_millis(20)))
            {
                Ok(packet) => packet,
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => continue,
                Err(error) => return Err(error),
            };
            self.receive_record(carrier, &mut b, deadline)?;
            self.drain(deadline)?;
        }
    }
}
