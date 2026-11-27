use super::*;
use capyio_transport::{
    Address,
    usb::{AdbProvider, OwnedTunnel, TunnelDirection, UsbDevice},
};
use std::{net::Ipv4Addr, num::NonZeroU16, sync::mpsc, thread, time::Duration};

pub(super) struct UsbLane {
    pub local: Address,
    pub peer_port: NonZeroU16,
    pub published: v2::Path,
}
pub(super) type Mappings = Vec<(Address, v2::Path, UsbDevice)>;
/// The inventory worker owns only the two allocated slots in this Session.
/// Disconnecting its channels releases exactly its own ADB mappings.
pub(super) struct Watch {
    _stop: mpsc::Sender<()>,
    changes: mpsc::Receiver<Mappings>,
}
impl Watch {
    pub fn start(lanes: Vec<UsbLane>, android_dials: bool) -> Option<Self> {
        if lanes.is_empty() {
            return None;
        }
        let sdk =
            std::env::var_os("ANDROID_HOME").or_else(|| std::env::var_os("ANDROID_SDK_ROOT"))?;
        let adb = AdbProvider::from_sdk(std::path::Path::new(&sdk)).ok()?;
        let (stop, stopped) = mpsc::channel();
        let (changed, changes) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("capyio-usb-inventory".into())
            .spawn(move || {
                let mut slots: BTreeMap<NonZeroU64, (UsbDevice, OwnedTunnel)> = BTreeMap::new();
                let mut last = Vec::new();
                loop {
                    if let Ok(devices) = adb.devices() {
                        slots.retain(|_, (dev, _)| devices.contains(dev));
                        for lane in &lanes {
                            if slots.contains_key(&lane.local.id) {
                                continue;
                            }
                            let Some(dev) = devices
                                .iter()
                                .find(|d| !slots.values().any(|(s, _)| s == *d))
                            else {
                                break;
                            };
                            let (direction, dest) = if android_dials {
                                (
                                    TunnelDirection::Reverse,
                                    NonZeroU16::new(lane.local.addr.port()).unwrap(),
                                )
                            } else {
                                (TunnelDirection::Forward, lane.peer_port)
                            };
                            if let Ok(tunnel) = adb.tunnel(dev, direction, dest) {
                                slots.insert(lane.local.id, (dev.clone(), tunnel));
                            }
                        }
                    } else {
                        slots.clear();
                    }
                    let current: Mappings = lanes
                        .iter()
                        .filter_map(|lane| {
                            let (device, tunnel) = slots.get(&lane.local.id)?;
                            let mut published = lane.published.clone();
                            let port = if android_dials {
                                published.port = tunnel.port.get().into();
                                lane.peer_port
                            } else {
                                tunnel.port
                            };
                            Some((
                                Address {
                                    addr: (Ipv4Addr::LOCALHOST, port.get()).into(),
                                    ..lane.local
                                },
                                published,
                                device.clone(),
                            ))
                        })
                        .collect();
                    if last != current {
                        if changed.send(current.clone()).is_err() {
                            break;
                        }
                        last = current;
                    }
                    match stopped.recv_timeout(Duration::from_secs(2)) {
                        Err(mpsc::RecvTimeoutError::Timeout) => (),
                        _ => break,
                    }
                }
            })
            .ok()?;
        Some(Self {
            _stop: stop,
            changes,
        })
    }
    pub fn latest(&self) -> Option<Mappings> {
        self.changes.try_iter().last()
    }
}
