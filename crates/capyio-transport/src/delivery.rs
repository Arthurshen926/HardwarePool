use crate::{Carrier, Error, Kind, MAX_STREAM_PLAINTEXT, Opened, RecordSender};
use std::{collections::BTreeMap, time::Instant};

pub(crate) const WINDOW: usize = 512;
const BUDGET: usize = 4 << 20;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    OrderedReliable,
    DeadlineDatagram,
}

pub struct UnitSender {
    mode: Delivery,
    next: u64,
    retained: BTreeMap<u64, Vec<u8>>,
    bytes: usize,
}
impl UnitSender {
    pub fn new(mode: Delivery) -> Self {
        Self {
            mode,
            next: 0,
            retained: BTreeMap::new(),
            bytes: 0,
        }
    }
    pub fn send(
        &mut self,
        key: &mut RecordSender,
        carrier: Carrier,
        unit: &[u8],
        deadline: Instant,
    ) -> Result<Vec<u8>, Error> {
        if self.mode == Delivery::DeadlineDatagram && Instant::now() >= deadline {
            return Err(Error::Expired);
        }
        if unit.len() > carrier.max_plaintext() - 8 {
            return Err(Error::Capacity);
        }
        let seq = self.next;
        let next = seq.checked_add(1).ok_or(Error::Capacity)?;
        if self.mode == Delivery::OrderedReliable
            && (self.retained.len() >= WINDOW || self.bytes + 8 + unit.len() > BUDGET)
        {
            return Err(Error::Capacity);
        }
        let mut body = seq.to_be_bytes().to_vec();
        body.extend_from_slice(unit);
        let sealed = key.seal(carrier, Kind::Data, &body)?;
        if self.mode == Delivery::OrderedReliable {
            self.bytes += body.len();
            self.retained.insert(seq, body);
        }
        self.next = next;
        Ok(sealed)
    }
    pub fn outstanding(&self) -> usize {
        self.retained.len()
    }
    pub fn acknowledge(&mut self, ack: &Opened<'_>) -> Result<(), Error> {
        if self.mode != Delivery::OrderedReliable || ack.kind != Kind::DeliveryAck {
            return Err(Error::Invalid);
        }
        let end = u64::from_be_bytes(ack.body.try_into().map_err(|_| Error::Invalid)?);
        if end > self.next {
            return Err(Error::Invalid);
        }
        while self
            .retained
            .first_key_value()
            .is_some_and(|(seq, _)| *seq < end)
        {
            self.bytes -= self.retained.pop_first().unwrap().1.len();
        }
        Ok(())
    }
    /// Re-encode each outstanding unit under a fresh packet number on the replacement carrier.
    pub fn retries<'a>(
        &'a self,
        key: &'a mut RecordSender,
        carrier: Carrier,
    ) -> impl Iterator<Item = Result<Vec<u8>, Error>> + 'a {
        self.retained
            .values()
            .map(move |body| key.seal(carrier, Kind::Data, body))
    }
}

pub struct UnitReceiver {
    mode: Delivery,
    next: u64,
    queued: BTreeMap<u64, Vec<u8>>,
    bytes: usize,
    pub gaps: u64,
}
impl UnitReceiver {
    pub fn new(mode: Delivery) -> Self {
        Self {
            mode,
            next: 0,
            queued: BTreeMap::new(),
            bytes: 0,
            gaps: 0,
        }
    }
    pub(crate) fn buffered_units(&self) -> usize {
        self.queued.len()
    }
    pub fn next_expected(&self) -> u64 {
        self.next
    }
    pub fn ack(&self, key: &mut RecordSender, carrier: Carrier) -> Result<Vec<u8>, Error> {
        if self.mode != Delivery::OrderedReliable {
            return Err(Error::Invalid);
        }
        key.seal(carrier, Kind::DeliveryAck, &self.next.to_be_bytes())
    }
    pub fn receive(
        &mut self,
        record: &Opened<'_>,
        mut deliver: impl FnMut(&[u8]),
    ) -> Result<(), Error> {
        if record.kind != Kind::Data || !(8..=MAX_STREAM_PLAINTEXT).contains(&record.body.len()) {
            return Err(Error::Invalid);
        }
        let (prefix, unit) = record.body.split_at(8);
        let seq = u64::from_be_bytes(prefix.try_into().unwrap());
        if seq == u64::MAX {
            return Err(Error::Invalid);
        }
        if seq < self.next {
            return Ok(());
        }
        if self.mode == Delivery::DeadlineDatagram {
            self.gaps = self.gaps.saturating_add(seq - self.next);
            deliver(unit);
            self.next = seq + 1;
            return Ok(());
        }
        if seq > self.next {
            if seq - self.next >= WINDOW as u64 {
                return Err(Error::Capacity);
            }
            if let Some(old) = self.queued.get(&seq) {
                return if old == unit {
                    Ok(())
                } else {
                    Err(Error::Invalid)
                };
            }
            if self.bytes + unit.len() > BUDGET {
                return Err(Error::Capacity);
            }
            self.bytes += unit.len();
            self.queued.insert(seq, unit.to_vec());
            return Ok(());
        }
        deliver(unit);
        self.next += 1;
        while let Some(next) = self.queued.remove(&self.next) {
            self.bytes -= next.len();
            deliver(&next);
            self.next += 1;
        }
        Ok(())
    }
}
