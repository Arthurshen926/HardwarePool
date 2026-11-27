use super::*;

pub(super) fn path(a: Address) -> v2::Path {
    let IpAddr::V4(ip) = a.addr.ip() else {
        unreachable!()
    };
    v2::Path {
        id: a.id.get(),
        bearer: match a.bearer {
            Bearer::AdbUsb => 1,
            Bearer::UsbRndis => 2,
            Bearer::Lan => 3,
            Bearer::Tailscale => 4,
        },
        carrier: if a.carrier == Carrier::Datagram { 1 } else { 2 },
        address: ip.octets().to_vec(),
        port: a.addr.port().into(),
    }
}

#[cfg(windows)]
pub(super) fn windows_inventory() -> InterfaceInventory {
    use std::sync::{OnceLock, Weak};
    static CACHE: OnceLock<Mutex<Weak<Mutex<Vec<Interface>>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some(inventory) = cache.upgrade() {
        return inventory;
    }
    let inventory = InterfaceInventory::default();
    *cache = Arc::downgrade(&inventory);
    let table = inventory.clone();
    use std::{thread, time::Duration};
    let inventory = Arc::downgrade(&table);
    let _ = thread::Builder::new()
        .name("capyio-interface-inventory".into())
        .spawn(move || {
            while inventory.strong_count() > 0 {
                if let Ok(interfaces) = capyio_transport::usb::windows_interfaces() {
                    let Some(table) = inventory.upgrade() else {
                        break;
                    };
                    *table.lock().unwrap() = interfaces
                        .into_iter()
                        .map(|(ip, prefix, index, bearer)| Interface {
                            ip,
                            prefix,
                            index,
                            bearer,
                        })
                        .collect();
                }
                thread::sleep(Duration::from_secs(2));
            }
        });
    table
}
impl Network {
    pub(super) fn inventory_snapshot(&self) -> Vec<Interface> {
        let primary = self.control.0.ip();
        let mut interfaces = self.inventory.lock().unwrap().clone();
        if let IpAddr::V4(ip) = primary
            && (self.usb_role == 0 || ip.is_loopback())
            && !interfaces.iter().any(|i| i.ip == ip)
        {
            interfaces.push(Interface {
                ip,
                index: 0,
                prefix: 32,
                bearer: Bearer::Lan,
            });
        }
        interfaces.sort_by_key(|i| (i.ip != primary, i.index, i.ip));
        interfaces.truncate(32);
        interfaces
    }
    pub(super) fn desired_lanes(&self) -> Vec<Address> {
        [
            (3, Bearer::UsbRndis, Carrier::Datagram),
            (4, Bearer::Lan, Carrier::Datagram),
            (5, Bearer::Tailscale, Carrier::Datagram),
            (6, Bearer::Lan, Carrier::FramedStream),
            (7, Bearer::Lan, Carrier::Datagram),
            (8, Bearer::Lan, Carrier::FramedStream),
        ]
        .into_iter()
        .filter_map(|(id, bearer, carrier)| {
            let i = self
                .interfaces
                .iter()
                .filter(|i| i.bearer == bearer)
                .nth(usize::from(id >= 7))?;
            Some(Address {
                id: NonZeroU64::new(id).unwrap(),
                bearer,
                carrier,
                addr: (i.ip, 0).into(),
                interface: i.index,
            })
        })
        .collect()
    }
    pub(super) fn remote(&self, local: Address, peer: &v2::PathOffer) -> Option<Address> {
        let spec = path(local);
        let p = peer
            .paths
            .iter()
            .find(|p| p.id == spec.id && p.bearer == spec.bearer && p.carrier == spec.carrier)?;
        let ip = Ipv4Addr::from(<[u8; 4]>::try_from(p.address.as_slice()).ok()?);
        if (local.bearer != Bearer::Lan || IpAddr::V4(ip) != self.control.1.ip())
            && !self
                .interfaces
                .iter()
                .any(|i| i.ip == local.addr.ip() && i.bearer == local.bearer && i.admits(ip))
        {
            return None;
        }
        Some(Address {
            addr: (ip, p.port as u16).into(),
            ..local
        })
    }
    pub(super) fn sync_remote(&self, peer: &v2::PathOffer) -> Result<(), Error> {
        for &local in &self.local_lanes {
            if let Some(target) = self.remote(local, peer) {
                self.fabric.offer_target(target)?;
            } else {
                self.fabric.withdraw(local.id)?;
            }
        }
        Ok(())
    }
    pub(in super::super) fn refresh_interfaces(
        &mut self,
        peer: &v2::PathOffer,
    ) -> Result<Option<v2::PathOffer>, Error> {
        if !self.started {
            return Ok(None);
        }
        let snapshot = self.inventory_snapshot();
        if snapshot == self.interfaces {
            return Ok(None);
        }
        self.interfaces = snapshot;
        let mut desired = self.desired_lanes();
        let mut keep = Vec::new();
        for local in std::mem::take(&mut self.local_lanes) {
            if let Some(index) = desired.iter().position(|a| {
                a.id == local.id && a.interface == local.interface && a.addr.ip() == local.addr.ip()
            }) {
                desired.remove(index);
                keep.push(local);
            } else {
                self.fabric.remove_local(local.id)?;
            }
        }
        let mut set = CarrierSet::new();
        for local in desired {
            let _ = set.bind(local);
        }
        keep.extend(set.addresses());
        self.fabric.replace_local(set)?;
        self.local_lanes = keep;
        self.sync_remote(peer)?;
        let offer = self.advertised.as_mut().ok_or(Error::Closed)?;
        offer.paths.retain(|p| p.bearer == 1);
        offer
            .paths
            .extend(self.local_lanes.iter().copied().map(path));
        Ok(Some(offer.clone()))
    }
}
