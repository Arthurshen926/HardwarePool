use crate::{Error, keys::Material};
use ring::aead::{Aad, Nonce};
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

pub const HEADER: usize = 32;
pub const OVERHEAD: usize = 48;
pub const MAX_DATAGRAM: usize = 1200;
pub const MAX_STREAM_PLAINTEXT: usize = 65536;
const RECORD_LIMIT: u64 = 1 << 32;
const KEY_LIFETIME: Duration = Duration::from_secs(24 * 3600);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carrier {
    Datagram,
    FramedStream,
}
impl Carrier {
    pub fn max_plaintext(self) -> usize {
        match self {
            Self::Datagram => MAX_DATAGRAM - OVERHEAD,
            Self::FramedStream => MAX_STREAM_PLAINTEXT,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Data = 1,
    DeliveryAck = 2,
    PathChallenge = 3,
    PathResponse = 4,
}
impl Kind {
    fn parse(value: u8) -> Result<Self, Error> {
        match value {
            1 => Ok(Self::Data),
            2 => Ok(Self::DeliveryAck),
            3 => Ok(Self::PathChallenge),
            4 => Ok(Self::PathResponse),
            _ => Err(Error::Invalid),
        }
    }
    fn valid(self, probes: bool, len: usize) -> bool {
        match self {
            Self::Data => !probes && len >= 8,
            Self::DeliveryAck => !probes && len == 8,
            Self::PathChallenge | Self::PathResponse => probes && len == 24,
        }
    }
}

fn nonce(mut iv: [u8; 12], pn: u64) -> Nonce {
    for (i, b) in pn.to_be_bytes().iter().enumerate() {
        iv[4 + i] ^= b;
    }
    Nonce::assume_unique_for_key(iv)
}
pub(crate) fn parsed(
    header: &[u8],
    carrier: Carrier,
    total: usize,
) -> Result<(Kind, usize), Error> {
    if header.len() < HEADER
        || &header[..5] != b"CDP1\x01"
        || header[6..8] != [0, 32]
        || header[8..16] == [0; 8]
        || header[16..20] == [0; 4]
    {
        return Err(Error::Invalid);
    }
    let n = u32::from_be_bytes(header[28..32].try_into().unwrap()) as usize;
    if n > carrier.max_plaintext() || total != OVERHEAD + n {
        return Err(Error::Invalid);
    }
    Ok((Kind::parse(header[5])?, n))
}

pub struct RecordSender {
    material: Material,
    next: u64,
    born: Instant,
}
impl RecordSender {
    pub(crate) fn new(material: Material) -> Self {
        Self {
            material,
            next: 0,
            born: Instant::now(),
        }
    }
    pub fn generation(&self) -> u32 {
        self.material.generation
    }
    pub fn needs_rotation(&self) -> bool {
        self.next >= RECORD_LIMIT - 65536 || self.born.elapsed() >= Duration::from_secs(23 * 3600)
    }
    pub fn seal(&mut self, carrier: Carrier, kind: Kind, body: &[u8]) -> Result<Vec<u8>, Error> {
        if self.next >= RECORD_LIMIT || self.born.elapsed() >= KEY_LIFETIME {
            return Err(Error::Rekey);
        }
        if body.len() > carrier.max_plaintext() || !kind.valid(self.material.probes, body.len()) {
            return Err(Error::Invalid);
        }
        let pn = self.next;
        self.next += 1;
        let mut out = Vec::with_capacity(OVERHEAD + body.len());
        out.extend_from_slice(b"CDP1");
        out.extend([1, kind as u8, 0, 32]);
        out.extend(self.material.handle.get().to_be_bytes());
        out.extend(self.material.generation.to_be_bytes());
        out.extend(pn.to_be_bytes());
        out.extend((body.len() as u32).to_be_bytes());
        out.extend_from_slice(body);
        let (head, data) = out.split_at_mut(HEADER);
        let tag = self
            .material
            .key
            .seal_in_place_separate_tag(nonce(self.material.iv, pn), Aad::from(head), data)
            .map_err(|_| Error::Authentication)?;
        out.extend_from_slice(tag.as_ref());
        Ok(out)
    }
}

#[derive(Default)]
struct Replay {
    highest: Option<u64>,
    bits: [u64; 16],
}
impl Replay {
    fn check(&self, pn: u64) -> Result<(), Error> {
        if let Some(distance) = self.highest.and_then(|high| high.checked_sub(pn))
            && (distance >= 1024 || self.bits[distance as usize / 64] & (1 << (distance % 64)) != 0)
        {
            return Err(Error::Replay);
        }
        Ok(())
    }

    fn commit(&mut self, pn: u64) {
        let high = self.highest.unwrap_or(pn);
        if pn > high {
            let advance = pn - high;
            if advance >= 1024 {
                self.bits.fill(0);
            } else {
                let words = advance as usize / 64;
                let shift = advance % 64;
                for i in (words..16).rev() {
                    let src = i - words;
                    let mut word = self.bits[src] << shift;
                    if shift != 0 && src > 0 {
                        word |= self.bits[src - 1] >> (64 - shift);
                    }
                    self.bits[i] = word;
                }
                self.bits[..words].fill(0);
            }
        }
        let high = high.max(pn);
        let distance = (high - pn) as usize;
        self.bits[distance / 64] |= 1 << (distance % 64);
        self.highest = Some(high);
    }
}
pub struct RecordReceiver {
    material: Material,
    replay: Replay,
    born: Instant,
}
pub struct Opened<'a> {
    pub kind: Kind,
    pub number: u64,
    pub body: &'a [u8],
}
impl RecordReceiver {
    pub(crate) fn new(material: Material) -> Self {
        Self {
            material,
            replay: Replay::default(),
            born: Instant::now(),
        }
    }
    pub fn generation(&self) -> u32 {
        self.material.generation
    }
    pub fn open<'a>(
        &mut self,
        carrier: Carrier,
        record: &'a mut [u8],
    ) -> Result<Opened<'a>, Error> {
        let (kind, len) = parsed(record, carrier, record.len())?;
        let (head, data) = record.split_at_mut(HEADER);
        if head[8..16] != self.material.handle.get().to_be_bytes()
            || head[16..20] != self.material.generation.to_be_bytes()
            || !kind.valid(self.material.probes, len)
        {
            return Err(Error::Invalid);
        }
        let pn = u64::from_be_bytes(head[20..28].try_into().unwrap());
        if pn >= RECORD_LIMIT || self.born.elapsed() >= KEY_LIFETIME {
            return Err(Error::Rekey);
        }
        self.replay.check(pn)?;
        let body = self
            .material
            .key
            .open_in_place(nonce(self.material.iv, pn), Aad::from(head), data)
            .map_err(|_| Error::Authentication)?;
        self.replay.commit(pn);
        Ok(Opened {
            kind,
            number: pn,
            body,
        })
    }
}
pub fn write_frame(out: &mut impl Write, record: &[u8]) -> Result<(), Error> {
    parsed(record, Carrier::FramedStream, record.len())?;
    out.write_all(&(record.len() as u32).to_be_bytes())?;
    out.write_all(record)?;
    Ok(())
}
/// A frame error is terminal on this connection. The header is checked before body allocation.
pub fn read_frame(input: &mut impl Read) -> Result<Vec<u8>, Error> {
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix)?;
    let total = u32::from_be_bytes(prefix) as usize;
    if !(OVERHEAD..=OVERHEAD + MAX_STREAM_PLAINTEXT).contains(&total) {
        return Err(Error::Invalid);
    }
    let mut header = [0; HEADER];
    input.read_exact(&mut header)?;
    parsed(&header, Carrier::FramedStream, total)?;
    let mut record = vec![0; total];
    record[..HEADER].copy_from_slice(&header);
    input.read_exact(&mut record[HEADER..])?;
    Ok(record)
}
pub fn read_frame_before(socket: &mut TcpStream, deadline: Instant) -> Result<Vec<u8>, Error> {
    struct Timed<'a>(&'a mut TcpStream, Instant);
    impl Read for Timed<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let remaining = self
                .1
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or(std::io::ErrorKind::TimedOut)?;
            self.0.set_read_timeout(Some(remaining))?;
            self.0.read(buf)
        }
    }
    read_frame(&mut Timed(socket, deadline))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SessionKeys, StreamContext};
    use capyio_core::{NodeId, RouteId, SessionId, StreamId};
    use std::num::NonZeroU64;
    #[test]
    fn record_and_age_limits_require_fresh_generation() {
        let iv = [
            0xbe, 0xf5, 0xb0, 0xe0, 0x03, 0x56, 0x9e, 0xcc, 0xe1, 0x7f, 0xa6, 0xf9,
        ];
        assert_eq!(
            nonce(iv, 1).as_ref(),
            &[
                0xbe, 0xf5, 0xb0, 0xe0, 0x03, 0x56, 0x9e, 0xcc, 0xe1, 0x7f, 0xa6, 0xf8
            ]
        );
        let ctx = Some(StreamContext {
            route: RouteId::new(),
            stream: StreamId::new(),
            epoch: 1,
        });
        let mut keys = SessionKeys::new(&[42; 32], SessionId::new(), NodeId::new(), NodeId::new());
        let mut tx = keys.sender(ctx, 1, NonZeroU64::MIN).unwrap();
        tx.next = RECORD_LIMIT - 1;
        assert!(tx.needs_rotation());
        let seal = |k: &mut RecordSender| k.seal(Carrier::Datagram, Kind::Data, &[0; 8]);
        assert_eq!(
            &seal(&mut tx).unwrap()[20..28],
            &(RECORD_LIMIT - 1).to_be_bytes()
        );
        assert!(matches!(seal(&mut tx), Err(Error::Rekey)));
        let mut fresh = keys.sender(ctx, 2, NonZeroU64::MIN).unwrap();
        assert_eq!(&seal(&mut fresh).unwrap()[20..28], &[0; 8]);
        fresh.born = Instant::now() - KEY_LIFETIME;
        assert!(matches!(seal(&mut fresh), Err(Error::Rekey)));
    }
}
