//! Cursor units fit one CDP1 DeadlineDatagram on every carrier. The binding supplies
//! Session, Route, epoch and authenticated ordering. All integers are network order.
use capyio_transport::{Error, MediaChannel};
use sha2::{Digest, Sha256};
use std::{collections::VecDeque, time::Instant};

pub type ShapeId = [u8; 32];
const HEADER: usize = 9;
const PIECE: usize = 1024;
const MAX_SHAPE: usize = HEADER + 256 * 256 * 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ShapeKind {
    Monochrome = 1,
    Color = 2,
    MaskedColor = 4,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CursorShape {
    bytes: Vec<u8>,
    id: ShapeId,
}
impl CursorShape {
    /// Tightly packed DXGI BGRA, masked BGRA or monochrome AND rows followed by XOR rows.
    pub fn new(
        kind: ShapeKind,
        width: u16,
        height: u16,
        hotspot: (u16, u16),
        bitmap: &[u8],
    ) -> Result<Self, Error> {
        if !(1..=256).contains(&width)
            || !(1..=256).contains(&height)
            || hotspot.0 >= width
            || hotspot.1 >= height
        {
            return Err(Error::Invalid);
        }
        let row = match kind {
            ShapeKind::Monochrome => usize::from(width).div_ceil(8) * 2,
            ShapeKind::Color | ShapeKind::MaskedColor => usize::from(width) * 4,
        };
        if bitmap.len() != row * usize::from(height) {
            return Err(Error::Invalid);
        }
        let mut bytes = Vec::with_capacity(HEADER + bitmap.len());
        bytes.push(kind as u8);
        for v in [width, height, hotspot.0, hotspot.1] {
            bytes.extend(v.to_be_bytes());
        }
        bytes.extend(bitmap);
        let id = Sha256::digest(&bytes).into();
        Ok(Self { bytes, id })
    }
    fn from_wire(bytes: &[u8]) -> Result<Self, Error> {
        let h = bytes.get(..HEADER).ok_or(Error::Invalid)?;
        let kind = match h[0] {
            1 => ShapeKind::Monochrome,
            2 => ShapeKind::Color,
            4 => ShapeKind::MaskedColor,
            _ => return Err(Error::Invalid),
        };
        let read = |i: usize| u16::from_be_bytes([h[i], h[i + 1]]);
        Self::new(kind, read(1), read(3), (read(5), read(7)), &bytes[HEADER..])
    }
    pub fn id(&self) -> ShapeId {
        self.id
    }
    pub fn encoded(&self) -> &[u8] {
        &self.bytes
    }
    pub fn packets(&self) -> impl Iterator<Item = Vec<u8>> + '_ {
        self.bytes.chunks(PIECE).enumerate().map(|(index, chunk)| {
            let mut b = Vec::with_capacity(39 + chunk.len());
            b.push(2);
            b.extend(self.id);
            b.extend((self.bytes.len() as u32).to_be_bytes());
            b.extend((index as u16).to_be_bytes());
            b.extend(chunk);
            b
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CursorPosition {
    /// Hotspot relative to the first and last pixel centers in 1/65535 units.
    pub x_norm: u16,
    pub y_norm: u16,
    pub visible: bool,
    pub shape: ShapeId,
}
impl CursorPosition {
    pub fn packet(self) -> [u8; 38] {
        let mut bytes = [0; 38];
        bytes[0] = 1;
        bytes[1] = u8::from(self.visible);
        bytes[2..4].copy_from_slice(&self.x_norm.to_be_bytes());
        bytes[4..6].copy_from_slice(&self.y_norm.to_be_bytes());
        bytes[6..].copy_from_slice(&self.shape);
        bytes
    }
    pub fn parse(b: &[u8]) -> Result<Self, Error> {
        if b.len() != 38 || b[0] != 1 || b[1] > 1 {
            return Err(Error::Invalid);
        }
        Ok(Self {
            visible: b[1] != 0,
            x_norm: u16::from_be_bytes([b[2], b[3]]),
            y_norm: u16::from_be_bytes([b[4], b[5]]),
            shape: b[6..].try_into().unwrap(),
        })
    }
    pub fn send(self, channel: &mut MediaChannel, deadline: Instant) -> Result<bool, Error> {
        channel.send_deadline(&self.packet(), deadline)
    }
    /// An ACK for this exact position also confirms that its shape can be drawn.
    pub fn acknowledgement(self) -> [u8; 38] {
        let mut b = self.packet();
        b[0] = 3;
        b
    }
}

struct PartialShape {
    id: ShapeId,
    bytes: Vec<u8>,
    received: Vec<bool>,
}
#[derive(Default)]
pub struct CursorCache {
    shapes: VecDeque<CursorShape>,
    pending: Option<PartialShape>,
}

/// Receiver-side datagram state, owned by the presentation epoch.
#[derive(Default)]
pub struct CursorOverlay {
    cache: CursorCache,
    position: Option<CursorPosition>,
}
impl CursorOverlay {
    pub fn update(
        &mut self,
        unit: &[u8],
    ) -> Result<Option<(CursorPosition, Option<&CursorShape>)>, Error> {
        match unit.first() {
            Some(1) => self.position = Some(CursorPosition::parse(unit)?),
            Some(2) => {
                let Some(pos) = self.position else {
                    return Ok(None);
                };
                if !self.cache.accept(pos.shape, unit)? {
                    return Ok(None);
                }
            }
            _ => return Err(Error::Invalid),
        }
        Ok(self.current())
    }

    pub fn current(&self) -> Option<(CursorPosition, Option<&CursorShape>)> {
        let pos = self.position?;
        let shape = self.cache.get(pos.shape);
        (!pos.visible || shape.is_some()).then_some((pos, shape))
    }
}
impl CursorCache {
    pub fn get(&self, id: ShapeId) -> Option<&CursorShape> {
        self.shapes.iter().find(|s| s.id == id)
    }

    /// Accept only the shape referenced by the last position. A receiver holds at most
    /// eight verified shapes and one assembly per epoch across reordering and loss.
    pub fn accept(&mut self, wanted: ShapeId, b: &[u8]) -> Result<bool, Error> {
        if b.len() < 40 || b[0] != 2 {
            return Err(Error::Invalid);
        }
        if b[1..33] != wanted {
            return Ok(false);
        }
        let total = u32::from_be_bytes(b[33..37].try_into().unwrap()) as usize;
        let index = u16::from_be_bytes([b[37], b[38]]) as usize;
        let offset = index * PIECE;
        if !(HEADER + 1..=MAX_SHAPE).contains(&total)
            || offset >= total
            || b.len() - 39 != (total - offset).min(PIECE)
        {
            return Err(Error::Invalid);
        }
        if self.get(wanted).is_some() {
            return Ok(true);
        }
        if self.pending.as_ref().is_none_or(|p| p.id != wanted) {
            self.pending = Some(PartialShape {
                id: wanted,
                bytes: vec![0; total],
                received: vec![false; total.div_ceil(PIECE)],
            });
        }
        let part = self.pending.as_mut().unwrap();
        if part.bytes.len() != total {
            return Err(Error::Invalid);
        }
        part.bytes[offset..offset + b.len() - 39].copy_from_slice(&b[39..]);
        part.received[index] = true;
        if !part.received.iter().all(|v| *v) {
            return Ok(false);
        }
        let complete = self.pending.take().unwrap();
        let shape = CursorShape::from_wire(&complete.bytes)?;
        if shape.id != wanted {
            return Err(Error::Invalid);
        }
        if self.shapes.len() == 8 {
            self.shapes.pop_front();
        }
        self.shapes.push_back(shape);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn position_is_constant_size_while_large_shapes_recover_from_missing_pieces() {
        let shape = CursorShape::new(ShapeKind::Color, 32, 32, (1, 3), &[0x70; 4096]).unwrap();
        let position = CursorPosition {
            x_norm: 65535,
            y_norm: 567,
            visible: true,
            shape: shape.id(),
        };
        assert_eq!(CursorPosition::parse(&position.packet()).unwrap(), position);
        let packets: Vec<_> = shape.packets().collect();
        let mut cache = CursorCache::default();
        for packet in packets.iter().skip(1).rev() {
            assert!(!cache.accept(position.shape, packet).unwrap());
        }
        assert!(cache.get(shape.id()).is_none());
        assert!(cache.accept(position.shape, &packets[0]).unwrap());
        assert_eq!(cache.get(position.shape), Some(&shape));
        let mut corrupted = packets[0].clone();
        corrupted[58] ^= 1;
        let mut empty = CursorCache::default();
        empty.accept(position.shape, &corrupted).unwrap();
        for p in &packets[1..packets.len() - 1] {
            empty.accept(position.shape, p).unwrap();
        }
        assert!(
            empty
                .accept(position.shape, packets.last().unwrap())
                .is_err()
        );
    }
}
