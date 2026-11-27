mod topology;
use super::*;
use std::sync::Mutex;
pub type InterfaceInventory = Arc<Mutex<Vec<Interface>>>;
use capyio_transport::{Address, Bearer, CapyDataPlane, CarrierSet};
use std::{
    net::{IpAddr, Ipv4Addr},
    num::NonZeroU16,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    pub ip: Ipv4Addr,
    pub prefix: u8,
    pub index: u32,
    pub bearer: Bearer,
}
impl Interface {
    fn admits(self, remote: Ipv4Addr) -> bool {
        if self.bearer == Bearer::UsbRndis {
            return capyio_transport::usb::RndisAddress {
                interface: self.index,
                address: self.ip,
                prefix: self.prefix,
            }
            .reaches(remote);
        }
        if self.bearer == Bearer::Tailscale {
            return is_tail(remote);
        }
        (1..=32).contains(&self.prefix)
            && (u32::from(remote) ^ u32::from(self.ip)).leading_zeros() >= u32::from(self.prefix)
    }
}
fn is_tail(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 100 && (64..128).contains(&b)
}
pub(super) struct Network {
    pub fabric: CapyDataPlane,
    control: (SocketAddr, SocketAddr),
    interfaces: Vec<Interface>,
    inventory: InterfaceInventory,
    local_lanes: Vec<Address>,
    bound: Option<CarrierSet>,
    offer: Option<v2::PathOffer>,
    rx: Option<capyio_transport::RecordReceiver>,
    usb_role: u32,
    local_source: Option<bool>,
    started: bool,
    usb_lanes: Vec<Address>,
    watch: Option<super::usb_watch::Watch>,
    usb_devices: BTreeMap<NonZeroU64, (capyio_transport::usb::UsbDevice, Option<NonZeroU64>)>,
    advertised: Option<v2::PathOffer>,
    probe_tx_generation: u32,
}
impl Network {
    pub(super) fn control_bearer(&self) -> Option<Bearer> {
        let (IpAddr::V4(local), IpAddr::V4(remote)) = (self.control.0.ip(), self.control.1.ip())
        else {
            return None;
        };
        self.inventory_snapshot()
            .into_iter()
            .find(|i| i.ip == local && (i.bearer == Bearer::Lan || i.admits(remote)))
            .map(|i| i.bearer)
    }

    pub(super) fn new(control: (SocketAddr, SocketAddr)) -> Self {
        Self {
            fabric: CapyDataPlane::new(),
            control,
            interfaces: vec![],
            inventory: Default::default(),
            local_lanes: vec![],
            bound: None,
            offer: None,
            rx: None,
            usb_role: 0,
            local_source: None,
            started: false,
            usb_lanes: vec![],
            watch: None,
            usb_devices: Default::default(),
            advertised: None,
            probe_tx_generation: 1,
        }
    }
    pub(super) fn in_use(&self) -> bool {
        self.local_source.is_some()
    }
    fn bind(&mut self, h: NonZeroU64) -> Result<v2::PathOffer, Error> {
        let mut set = CarrierSet::new();
        let primary = self.control.0.ip();
        self.interfaces = self.inventory_snapshot();
        for local in self.desired_lanes() {
            let _ = set.bind(local);
        }
        if self.usb_role != 0 && !primary.is_loopback() {
            for id in [1, 2] {
                let _ = set.bind(Address {
                    id: NonZeroU64::new(id).unwrap(),
                    bearer: Bearer::AdbUsb,
                    carrier: Carrier::FramedStream,
                    addr: (Ipv4Addr::LOCALHOST, 0).into(),
                    interface: 0,
                });
            }
        }
        let paths = set.addresses().map(topology::path).collect();
        self.local_lanes = set
            .addresses()
            .filter(|a| a.bearer != Bearer::AdbUsb)
            .collect();
        self.bound = Some(set);
        Ok(v2::PathOffer {
            paths,
            probe_handle: h.get(),
            probe_generation: 1,
            usb_role: self.usb_role,
            usb_ready: false,
            android_dials: false,
        })
    }
    pub(super) fn usb_changes(&mut self) -> Result<Option<v2::PathOffer>, Error> {
        let Some(current) = self.watch.as_ref().and_then(|w| w.latest()) else {
            return Ok(None);
        };
        let offer = self.advertised.as_mut().ok_or(Error::Closed)?;
        for lane in &self.usb_lanes {
            if let Some((target, _, dev)) = current.iter().find(|(t, _, _)| t.id == lane.id) {
                if self
                    .usb_devices
                    .get(&lane.id)
                    .is_none_or(|(old, _)| old != dev)
                {
                    let stale = self
                        .fabric
                        .active_observation()
                        .filter(|(c, _)| c.id == lane.id)
                        .map(|(c, _)| c.connection);
                    self.usb_devices.insert(lane.id, (dev.clone(), stale));
                }
                self.fabric.offer_target(*target)?;
            } else {
                self.usb_devices.remove(&lane.id);
                self.fabric.withdraw(lane.id)?;
            }
        }
        offer.paths.retain(|p| p.bearer != 1);
        offer.paths.extend(current.into_iter().map(|(_, p, _)| p));
        Ok(Some(offer.clone()))
    }
    pub(super) fn peer_update(
        &self,
        old: &v2::PathOffer,
        new: &v2::PathOffer,
    ) -> Result<(), Error> {
        if !self.started || old == new {
            return Ok(());
        }
        if old.usb_role != new.usb_role
            || old.usb_ready != new.usb_ready
            || old.android_dials != new.android_dials
            || old.probe_handle != new.probe_handle
            || new.probe_generation < old.probe_generation
            || new.probe_generation - old.probe_generation > 1
        {
            return Err(Error::BindingMismatch);
        }
        self.sync_remote(new)?;
        if !(self.usb_role == 2 && new.usb_role == 1) {
            if !old
                .paths
                .iter()
                .filter(|p| p.bearer == 1)
                .eq(new.paths.iter().filter(|p| p.bearer == 1))
            {
                return Err(Error::BindingMismatch);
            }
            return Ok(());
        }
        for lane in &self.usb_lanes {
            if let Some(p) = new.paths.iter().find(|p| p.id == lane.id.get()) {
                if p.bearer != 1 || p.carrier != 2 || p.address != Ipv4Addr::LOCALHOST.octets() {
                    return Err(Error::BindingMismatch);
                }
                self.fabric.offer_target(Address {
                    addr: (Ipv4Addr::LOCALHOST, p.port as u16).into(),
                    ..*lane
                })?;
            } else {
                self.fabric.withdraw(lane.id)?;
            }
        }
        Ok(())
    }
    fn activate(
        &mut self,
        peer: &v2::PathOffer,
        tx: RecordSender,
        authority: bool,
    ) -> Result<Option<v2::PathOffer>, Error> {
        if peer.probe_generation != 1 {
            return Err(Error::BindingMismatch);
        }
        let bound = self.bound.take().ok_or(Error::Closed)?;
        let mut targets = Vec::new();
        let mut own = self.offer.clone().ok_or(Error::Closed)?;
        let mut android_dials = peer.android_dials;
        if self.usb_role == 1 && peer.usb_role == 2 {
            android_dials = !self.local_source.unwrap_or(false);
            own.usb_ready = true;
            own.android_dials = android_dials;
        }

        let mut usb_slots = Vec::new();
        for a in bound.addresses() {
            let Some(p) = peer.paths.iter().find(|p| {
                p.id == a.id.get()
                    && p.carrier == if a.carrier == Carrier::Datagram { 1 } else { 2 }
            }) else {
                continue;
            };
            let Ok(octets) = <[u8; 4]>::try_from(p.address.as_slice()) else {
                continue;
            };
            let ip = Ipv4Addr::from(octets);
            let addr = SocketAddr::from((ip, p.port as u16));
            let published = own
                .paths
                .iter()
                .find(|p| p.id == a.id.get())
                .unwrap()
                .clone();
            if p.bearer != published.bearer {
                continue;
            }
            if a.bearer == Bearer::AdbUsb {
                if ip != Ipv4Addr::LOCALHOST
                    || !matches!((self.usb_role, peer.usb_role), (1, 2) | (2, 1))
                {
                    continue;
                }
                if self.usb_role == 1 {
                    usb_slots.push(super::usb_watch::UsbLane {
                        local: a,
                        peer_port: NonZeroU16::new(addr.port()).ok_or(Error::BindingMismatch)?,
                        published,
                    });
                    continue;
                }
            } else if self.remote(a, peer).is_none() {
                continue;
            }
            targets.push(Address { addr, ..a });
        }
        self.usb_lanes = bound
            .addresses()
            .filter(|a| a.bearer == Bearer::AdbUsb)
            .collect();
        self.fabric.start(
            bound,
            targets,
            authority,
            if self.usb_role == 1 {
                !android_dials
            } else {
                android_dials
            },
            tx,
            self.rx.take().ok_or(Error::Closed)?,
        )?;
        self.started = true;
        if self.usb_role == 1 && peer.usb_role == 2 {
            own.paths.retain(|p| p.bearer != 1);
            self.watch = super::usb_watch::Watch::start(usb_slots, android_dials);
            self.advertised = Some(own.clone());
            Ok(Some(own))
        } else {
            self.advertised = Some(own);
            Ok(None)
        }
    }
    pub(super) fn rotate_probes(
        &mut self,
        keys: &mut SessionKeys,
        peer: &v2::PathOffer,
    ) -> Result<Option<v2::PathOffer>, Error> {
        let Some(offer) = self.advertised.as_mut() else {
            return Ok(None);
        };
        let need = self.fabric.probe_rotations().needed()
            || peer.probe_generation > offer.probe_generation;
        let mut notify = None;
        if need && offer.probe_generation == self.probe_tx_generation {
            let g = offer
                .probe_generation
                .checked_add(1)
                .ok_or(Error::BindingMismatch)?;
            if peer.probe_generation > g {
                return Err(Error::BindingMismatch);
            }
            let h = NonZeroU64::new(offer.probe_handle).ok_or(Error::BindingMismatch)?;
            self.fabric
                .probe_rotations()
                .install_receiver(keys.receiver(None, g, h)?);
            offer.probe_generation = g;
            notify = Some(offer.clone());
        }
        if peer.probe_generation == offer.probe_generation
            && self.probe_tx_generation < peer.probe_generation
        {
            let h = NonZeroU64::new(peer.probe_handle).ok_or(Error::BindingMismatch)?;
            self.fabric.probe_rotations().install_sender(keys.sender(
                None,
                peer.probe_generation,
                h,
            )?);
            self.probe_tx_generation = peer.probe_generation;
        }
        Ok(notify)
    }
}
impl CatalogControlLink {
    /// Called by the native supervisor with the addresses of its own interfaces.
    pub fn configure_media_interfaces(
        &mut self,
        windows: bool,
        android: bool,
        interfaces: Vec<Interface>,
    ) {
        if let Some(m) = self.media.as_mut()
            && !m.network.in_use()
        {
            *m.network.inventory.lock().unwrap() = interfaces;
            #[cfg(windows)]
            if windows && !m.network.control.0.ip().is_loopback() {
                m.network.inventory = topology::windows_inventory();
            }
            m.network.usb_role = if windows {
                1
            } else if android {
                2
            } else {
                0
            };
        }
    }
    /// The foreground Android supervisor refreshes this table across interface changes.
    pub fn observe_media_interfaces(&mut self, inventory: InterfaceInventory) {
        if let Some(m) = self.media.as_mut()
            && !m.network.in_use()
        {
            m.network.inventory = inventory;
        }
    }
    pub fn request_probe_rekey(&self) -> Result<(), Error> {
        let network = &self.media.as_ref().ok_or(Error::Closed)?.network;
        if !network.started {
            return Err(Error::Closed);
        }
        network.fabric.probe_rotations().request();
        Ok(())
    }
    pub fn input_helper_usb_target(
        &mut self,
    ) -> Result<Option<capyio_transport::usb::UsbDevice>, Error> {
        self.prepare_carriers(Some(true))?;
        let network = &self.media.as_ref().ok_or(Error::Closed)?.network;
        Ok(network.fabric.active_observation().and_then(|(c, _)| {
            if c.bearer != Bearer::AdbUsb {
                return None;
            }
            network
                .usb_devices
                .get(&c.id)
                .filter(|(_, stale)| *stale != Some(c.connection))
                .map(|(dev, _)| dev.clone())
        }))
    }
    pub(super) fn prepare_carriers(&mut self, source: Option<bool>) -> Result<(), Error> {
        let authority = self.local_node_id < self.peer_node_id;
        let m = self.media.as_mut().ok_or(Error::Closed)?;
        if m.network.started {
            return Ok(());
        }
        if let Some(source) = source {
            m.network.local_source.get_or_insert(source);
        }
        let mut notify = Vec::new();
        if m.network.offer.is_none() {
            let h = m.handle()?;
            let offer = m.network.bind(h)?;
            m.network.rx = Some(m.keys.receiver(None, 1, h)?);
            m.network.offer = Some(offer.clone());
            notify.push(offer);
        }
        if let Some(p) = &m.paths
            && !(m.network.usb_role == 2 && p.usb_role == 1 && !p.usb_ready)
        {
            let h = NonZeroU64::new(p.probe_handle).ok_or(Error::BindingMismatch)?;
            let tx = m.keys.sender(None, 1, h)?;
            if let Some(finalized) = m.network.activate(p, tx, authority)? {
                notify.push(finalized);
            }
        }
        for offer in notify {
            self.send_negotiation(Transport::PathOffer(offer))?;
        }
        Ok(())
    }
}
