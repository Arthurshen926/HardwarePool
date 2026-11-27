use super::*;
use capyio_transport::Rotations;
use std::{
    sync::Weak,
    time::{Duration, Instant},
};
pub(super) struct BindingState {
    pub binding: v2::StreamBinding,
    ctx: StreamContext,
    local: NonZeroU64,
    pub peer: Option<NonZeroU64>,
    pub(super) slot: Weak<Rotations>,
    generation: u32,
    pending: Option<RecordSender>,
    requested: bool,
    installed: Instant,
    pub announced: u64,
    pub received: u64,
}
impl BindingState {
    pub(super) fn revoke(&self) {
        if let Some(slot) = self.slot.upgrade() {
            slot.revoke();
        }
    }
    pub fn new(
        binding: v2::StreamBinding,
        ctx: StreamContext,
        local: NonZeroU64,
        peer: Option<NonZeroU64>,
        slot: &Arc<Rotations>,
    ) -> Self {
        Self {
            binding,
            ctx,
            local,
            peer,
            slot: Arc::downgrade(slot),
            generation: 1,
            pending: None,
            requested: false,
            installed: Instant::now(),
            announced: 0,
            received: 0,
        }
    }
    fn update(&self, generation: u32, request: bool, acknowledgement: bool) -> v2::KeyUpdate {
        v2::KeyUpdate {
            binding: Some(self.binding.clone()),
            generation,
            acknowledgement,
            request,
        }
    }
    fn stage(&mut self, keys: &mut SessionKeys, slot: &Rotations) -> Result<u32, Error> {
        if self.pending.is_some() {
            return Err(Error::BindingMismatch);
        }
        let g = self
            .generation
            .checked_add(1)
            .ok_or(Error::BindingMismatch)?;
        let tx = keys.sender(Some(self.ctx), g, self.peer.ok_or(Error::BindingMismatch)?)?;
        slot.install_receiver(keys.receiver(Some(self.ctx), g, self.local)?);
        self.pending = Some(tx);
        Ok(g)
    }
    fn commit(&mut self, slot: &Rotations) -> Result<(), Error> {
        let key = self.pending.take().ok_or(Error::BindingMismatch)?;
        self.generation = key.generation();
        self.requested = false;
        self.installed = Instant::now();
        slot.install_sender(key);
        Ok(())
    }
}
impl CatalogControlLink {
    pub(super) fn key_update(&mut self, k: v2::KeyUpdate) -> Result<(), Error> {
        let authority = self.local_node_id < self.peer_node_id;
        let m = self.media.as_mut().ok_or(Error::Closed)?;
        let b = k.binding.as_ref().ok_or(Error::BindingMismatch)?;
        let Some(entry) = m.bindings.get_mut(&b.stream) else {
            return Ok(());
        };
        if &entry.binding != b
            || entry.generation.checked_add(1) != Some(k.generation)
            || k.request && k.acknowledgement
        {
            return Err(Error::BindingMismatch);
        }
        let Some(slot) = entry.slot.upgrade() else {
            return Ok(());
        };
        if k.request && authority {
            if entry.pending.is_some() {
                return Ok(());
            }
            entry.stage(&mut m.keys, &slot)?;
            self.send_negotiation(Transport::KeyUpdate(v2::KeyUpdate {
                request: false,
                ..k
            }))
        } else if !k.request && !k.acknowledgement && !authority {
            entry.stage(&mut m.keys, &slot)?;
            entry.commit(&slot)?;
            self.send_negotiation(Transport::KeyUpdate(v2::KeyUpdate {
                acknowledgement: true,
                ..k
            }))
        } else if k.acknowledgement && authority {
            entry.commit(&slot)
        } else {
            Err(Error::BindingMismatch)
        }
    }
    pub(crate) fn media_tick(&mut self) -> Result<(), Error> {
        let authority = self.local_node_id < self.peer_node_id;
        let Some(m) = self.media.as_mut() else {
            return Ok(());
        };
        let (revision, path) = m.network.fabric.active();
        let mut messages = Vec::new();
        if let Some(peer) = m.paths.as_ref()
            && let Some(offer) = m.network.rotate_probes(&mut m.keys, peer)?
        {
            messages.push(Transport::PathOffer(offer));
        }
        if let Some(peer) = m.paths.as_ref()
            && let Some(offer) = m.network.refresh_interfaces(peer)?
        {
            messages.push(Transport::PathOffer(offer));
        }
        if let Some(offer) = m.network.usb_changes()? {
            messages.push(Transport::PathOffer(offer));
        }
        m.bindings.retain(|_, entry| entry.slot.strong_count() > 0);
        for entry in m.bindings.values_mut() {
            if entry.peer.is_none() {
                continue;
            }
            let Some(slot) = entry.slot.upgrade() else {
                continue;
            };
            if let Some(c) = path
                && revision > entry.announced
            {
                entry.announced = revision;
                messages.push(Transport::PathSwitch(v2::PathSwitch {
                    binding: Some(entry.binding.clone()),
                    revision,
                    path: c.id.get(),
                    acknowledgement: false,
                }));
            }
            if entry.pending.is_none()
                && !entry.requested
                && (slot.needed() || entry.installed.elapsed() >= Duration::from_secs(23 * 3600))
            {
                let g = if authority {
                    entry.stage(&mut m.keys, &slot)?
                } else {
                    entry.requested = true;
                    entry
                        .generation
                        .checked_add(1)
                        .ok_or(Error::BindingMismatch)?
                };
                messages.push(Transport::KeyUpdate(entry.update(g, !authority, false)));
            }
        }
        for packet in messages {
            self.send_negotiation(packet)?;
        }
        Ok(())
    }
    pub(super) fn path_switch(&mut self, p: v2::PathSwitch) -> Result<(), Error> {
        let m = self.media.as_mut().ok_or(Error::Closed)?;
        let b = p.binding.as_ref().ok_or(Error::BindingMismatch)?;
        let Some(entry) = m.bindings.get_mut(&b.stream) else {
            return Ok(());
        };
        if &entry.binding != b || !m.known_paths.contains(&p.path) {
            return Err(Error::BindingMismatch);
        }
        if p.acknowledgement {
            return if p.revision <= entry.announced {
                Ok(())
            } else {
                Err(Error::BindingMismatch)
            };
        }
        if p.revision <= entry.received {
            return Err(Error::BindingMismatch);
        }
        entry.received = p.revision;
        self.send_negotiation(Transport::PathSwitch(v2::PathSwitch {
            acknowledgement: true,
            ..p
        }))
    }
}
