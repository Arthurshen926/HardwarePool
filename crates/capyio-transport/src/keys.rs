use crate::{Error, RecordReceiver, RecordSender};
use capyio_core::{NodeId, RouteId, SessionId, StreamId};
use ring::{
    aead, hkdf,
    rand::{SecureRandom, SystemRandom},
};
use std::{collections::BTreeSet, num::NonZeroU64};

pub const EXPORTER_LABEL: &[u8] = b"EXPORTER-CapyIO-M1-DataRoot";

pub fn exporter_context(
    local: NodeId,
    peer: NodeId,
    session: SessionId,
    connection: [u8; 16],
) -> [u8; 64] {
    let mut bytes = [0; 64];
    let (lo, hi) = (local.min(peer), local.max(peer));
    for (out, id) in bytes.chunks_exact_mut(16).zip([
        lo.as_uuid().into_bytes(),
        hi.as_uuid().into_bytes(),
        session.as_uuid().into_bytes(),
        connection,
    ]) {
        out.copy_from_slice(&id);
    }
    bytes
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StreamContext {
    pub route: RouteId,
    pub stream: StreamId,
    pub epoch: u64,
}

pub fn allocate_handle(used: &BTreeSet<NonZeroU64>) -> Result<NonZeroU64, Error> {
    for _ in 0..8 {
        let mut bytes = [0; 8];
        SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| Error::Authentication)?;
        if let Some(h) = NonZeroU64::new(u64::from_be_bytes(bytes))
            && !used.contains(&h)
        {
            return Ok(h);
        }
    }
    Err(Error::Capacity)
}

pub(crate) struct Material {
    pub key: aead::LessSafeKey,
    pub iv: [u8; 12],
    pub handle: NonZeroU64,
    pub generation: u32,
    pub probes: bool,
}

struct Length(usize);
impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}
fn expand<const N: usize>(prk: &hkdf::Prk, label: &[u8], ctx: &[u8]) -> Result<[u8; N], Error> {
    let mut out = [0; N];
    prk.expand(&[label, ctx], Length(N))
        .map_err(|_| Error::Invalid)?
        .fill(&mut out)
        .map_err(|_| Error::Invalid)?;
    Ok(out)
}

/// One instance per committed TLS channel. Remember even retired key identities:
/// reopening an old handle must never reset a nonce counter or a replay window.
pub struct SessionKeys {
    prk: hkdf::Prk,
    session: SessionId,
    local: NodeId,
    peer: NodeId,
    issued: BTreeSet<(Option<StreamContext>, bool, u32)>,
}
impl SessionKeys {
    pub fn new(root: &[u8; 32], session: SessionId, local: NodeId, peer: NodeId) -> Self {
        Self {
            prk: hkdf::Salt::new(hkdf::HKDF_SHA256, b"CapyIO/CDP1").extract(root),
            session,
            local,
            peer,
            issued: BTreeSet::new(),
        }
    }
    fn material(
        &mut self,
        ctx: Option<StreamContext>,
        sending: bool,
        generation: u32,
        handle: NonZeroU64,
    ) -> Result<Material, Error> {
        if generation == 0
            || self.local == self.peer
            || ctx.is_some_and(|s| {
                s.epoch == 0 || s.route.as_uuid().is_nil() || s.stream.as_uuid().is_nil()
            })
        {
            return Err(Error::Invalid);
        }
        if self.issued.len() >= 4096 {
            return Err(Error::Capacity);
        }
        if !self.issued.insert((ctx, sending, generation)) {
            return Err(Error::Replay);
        }
        let mut info = Vec::with_capacity(92);
        info.extend(self.session.as_uuid().into_bytes());
        if let Some(c) = ctx {
            info.extend(c.route.as_uuid().into_bytes());
            info.extend(c.stream.as_uuid().into_bytes());
            info.extend(c.epoch.to_be_bytes());
        }
        let (sender, receiver) = if sending {
            (self.local, self.peer)
        } else {
            (self.peer, self.local)
        };
        info.extend(sender.as_uuid().into_bytes());
        info.extend(receiver.as_uuid().into_bytes());
        info.extend(generation.to_be_bytes());
        let (key_label, iv_label): (&[u8], &[u8]) = if ctx.is_some() {
            (b"data-key", b"data-iv")
        } else {
            (b"probe-key", b"probe-iv")
        };
        let key = expand::<32>(&self.prk, key_label, &info)?;
        Ok(Material {
            key: aead::LessSafeKey::new(
                aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &key)
                    .map_err(|_| Error::Invalid)?,
            ),
            iv: expand(&self.prk, iv_label, &info)?,
            handle,
            generation,
            probes: ctx.is_none(),
        })
    }
    pub fn sender(
        &mut self,
        ctx: Option<StreamContext>,
        generation: u32,
        handle: NonZeroU64,
    ) -> Result<RecordSender, Error> {
        Ok(RecordSender::new(
            self.material(ctx, true, generation, handle)?,
        ))
    }
    pub fn receiver(
        &mut self,
        ctx: Option<StreamContext>,
        generation: u32,
        handle: NonZeroU64,
    ) -> Result<RecordReceiver, Error> {
        Ok(RecordReceiver::new(
            self.material(ctx, false, generation, handle)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_hkdf_expansion_vector() {
        let decode = |hex: &str| {
            hex.as_bytes()
                .chunks_exact(2)
                .map(|b| u8::from_str_radix(std::str::from_utf8(b).unwrap(), 16).unwrap())
                .collect::<Vec<_>>()
        };
        let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, b"CapyIO/CDP1").extract(&[0x42; 32]);
        let context = decode(
            "0303030303030303030303030303030304040404040404040404040404040404050505050505050505050505050505050000000000000006010101010101010101010101010101010202020202020202020202020202020200000001",
        );
        assert_eq!(
            expand::<32>(&prk, b"data-key", &context)
                .unwrap()
                .as_slice(),
            decode("26c5c0a7cf715b7419bc7075185b68e036fd4c42523023cbf7fe6e1a662845b3")
        );
        assert_eq!(
            expand::<12>(&prk, b"data-iv", &context).unwrap().as_slice(),
            decode("bef5b0e003569ecce17fa6f9")
        );
    }
}
