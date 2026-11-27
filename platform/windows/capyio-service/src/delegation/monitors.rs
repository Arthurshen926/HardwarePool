use super::{BrokerBinding, Lease, MonitorOp, TTL};
use capyio_core::CapabilityId;
use capyio_windows_display::{
    IddMonitorConnectRequest, IddMonitorIdentity, IddMonitorMode, SudoVdaAddRequest,
    SudoVdaDeviceController,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};
use uuid::Uuid;

pub const STALE_MONITOR_LEASE: &str = "expired or stale monitor lease";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorMode {
    pub width: u32,
    pub height: u32,
    pub refresh_millihz: u32,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MonitorTarget {
    pub lease: Lease,
    pub identity: CapabilityId,
    pub adapter_low: u32,
    pub adapter_high: i32,
    pub target_id: u32,
    pub mode: MonitorMode,
    pub recreated: bool,
}

pub(super) trait MonitorDevice {
    fn add(&mut self, lease: Lease, mode: MonitorMode) -> Result<MonitorTarget, String>;
    fn remove(&mut self, lease: Lease) -> Result<(), String>;
    fn ping(&mut self) -> Result<(), String>;
    fn reconcile(&mut self) -> Result<(), String> {
        Ok(())
    }
    /// A failed add may have reached the driver without creating a Held entry.
    fn finish_cleanup(&mut self) -> Result<(), String> {
        Ok(())
    }
}

fn request(lease: Lease, mode: MonitorMode) -> Result<IddMonitorConnectRequest, String> {
    let req = IddMonitorConnectRequest {
        identity: IddMonitorIdentity::new(CapabilityId::from(lease.id.0))
            .map_err(|e| e.to_string())?,
        preferred_mode: IddMonitorMode {
            width: mode.width,
            height: mode.height,
            refresh_millihz: mode.refresh_millihz,
        },
    };
    SudoVdaAddRequest::try_from(req).map_err(|e| e.to_string())?;
    Ok(req)
}

#[derive(Default)]
pub(super) struct Device {
    controller: Option<SudoVdaDeviceController>,
    slots: [Option<Uuid>; 8],
    ambiguous: Option<usize>,
}
// These eight GUIDs are reserved to CapyIOBroker. Crash recovery sweeps only these identities.
fn slot_id(slot: usize) -> IddMonitorIdentity {
    IddMonitorIdentity::new(
        Uuid::from_u128(0x3a15870f_ae9e_4111_ba4d_364197e8cb20 + slot as u128).into(),
    )
    .expect("fixed slot")
}
fn remove_slot(device: &mut SudoVdaDeviceController, slot: usize) -> Result<(), String> {
    match device.remove(slot_id(slot)) {
        Ok(())
        | Err(capyio_windows_display::SudoVdaDeviceControlError::Ioctl { code: 1168, .. }) => {
            Ok(())
        }
        Err(e) => Err(format!("CleanupPending: {e}")),
    }
}
impl Device {
    fn controller(&mut self) -> Result<&mut SudoVdaDeviceController, String> {
        if self.controller.is_none() {
            let mut driver = SudoVdaDeviceController::open_unique().map_err(|e| e.to_string())?;
            if driver
                .watchdog_timeout()
                .map_err(|e| e.to_string())?
                .is_zero()
            {
                return Err("SudoVDA watchdog disabled".into());
            }
            for slot in 0..self.slots.len() {
                remove_slot(&mut driver, slot)?;
            }
            self.controller = Some(driver);
        }
        Ok(self.controller.as_mut().expect("controller opened"))
    }
}
impl MonitorDevice for Device {
    fn add(&mut self, lease: Lease, mode: MonitorMode) -> Result<MonitorTarget, String> {
        self.reconcile()?;
        let mut req = request(lease, mode)?;
        let slot = self
            .slots
            .iter()
            .position(Option::is_none)
            .ok_or("monitor capacity")?;
        req.identity = slot_id(slot);
        let controller = self.controller()?;
        // A previous ambiguous add failure may have arrived at the driver.
        remove_slot(controller, slot)?;
        let t = match controller.add(req) {
            Ok(t) => t,
            Err(error) => {
                if remove_slot(controller, slot).is_err() {
                    self.ambiguous = Some(slot);
                    return Err(format!("CleanupPending: {error}"));
                }
                return Err(error.to_string());
            }
        };
        self.slots[slot] = Some(lease.id.0);
        Ok(MonitorTarget {
            lease,
            mode,
            identity: t.identity.capability_id(),
            adapter_low: t.adapter_luid_low,
            adapter_high: t.adapter_luid_high,
            target_id: t.target_id,
            recreated: false,
        })
    }
    fn remove(&mut self, lease: Lease) -> Result<(), String> {
        let slot = self
            .slots
            .iter()
            .position(|s| *s == Some(lease.id.0))
            .ok_or("unknown owned monitor")?;
        remove_slot(self.controller()?, slot)?;
        self.slots[slot] = None;
        Ok(())
    }
    fn reconcile(&mut self) -> Result<(), String> {
        let pending = self.ambiguous;
        let device = self.controller()?;
        if let Some(slot) = pending {
            remove_slot(device, slot)?;
            self.ambiguous = None;
        }
        Ok(())
    }
    fn ping(&mut self) -> Result<(), String> {
        self.controller()?.ping().map_err(|e| e.to_string())
    }
    fn finish_cleanup(&mut self) -> Result<(), String> {
        if self.ambiguous.is_some() {
            self.reconcile()?;
        }
        Ok(())
    }
}
struct Held {
    binding: BrokerBinding,
    target: MonitorTarget,
    expires: Option<Instant>,
}
#[derive(Default)]
pub(super) struct MonitorLeases<D> {
    device: D,
    held: BTreeMap<Uuid, Held>,
    last_tick: Option<Instant>,
}
impl<D: MonitorDevice> MonitorLeases<D> {
    pub(super) fn apply(
        &mut self,
        op: MonitorOp,
        fresh: Option<Lease>,
        now: Instant,
    ) -> Result<MonitorTarget, String> {
        match op {
            MonitorOp::RemoveBinding { binding } => {
                binding.validate()?;
                let held = self
                    .held
                    .values()
                    .find(|h| h.binding == binding)
                    .map(|h| h.target.lease);
                if let Some(lease) = held {
                    return self.apply(MonitorOp::Remove { lease }, None, now);
                }
                self.device.reconcile()?;
                Err(STALE_MONITOR_LEASE.into())
            }
            MonitorOp::Create { binding, mode } => {
                binding.validate()?;
                if let Some(h) = self
                    .held
                    .values()
                    .find(|h| h.binding.route == binding.route)
                {
                    return if h.binding == binding
                        && h.target.mode == mode
                        && h.expires.is_some_and(|e| e > now)
                    {
                        Ok(h.target)
                    } else {
                        Err("monitor binding conflict".into())
                    };
                }
                if self.held.len() >= 8 || self.held.values().any(|h| h.expires.is_none()) {
                    return Err("monitor capacity or CleanupPending".into());
                }
                let lease = fresh.ok_or("broker lease missing")?;
                request(lease, mode)?;
                let target = self.device.add(lease, mode)?;
                self.held.insert(
                    lease.id.0,
                    Held {
                        binding,
                        target,
                        expires: Some(now + TTL),
                    },
                );
                Ok(target)
            }
            MonitorOp::Renew { lease }
            | MonitorOp::Remove { lease }
            | MonitorOp::Reconfigure { lease, .. } => {
                let Some(h) = self
                    .held
                    .get_mut(&lease.id.0)
                    .filter(|h| h.target.lease == lease)
                else {
                    if matches!(op, MonitorOp::Remove { .. }) {
                        self.device.reconcile()?;
                    }
                    return Err(STALE_MONITOR_LEASE.into());
                };
                if !matches!(op, MonitorOp::Remove { .. }) && h.expires.is_none_or(|t| t <= now) {
                    return Err(STALE_MONITOR_LEASE.into());
                }
                let mut target = h.target;
                if let MonitorOp::Reconfigure {
                    mode, next_binding, ..
                } = op
                {
                    if let Some(next) = next_binding {
                        next.validate()?;
                        if next.session != h.binding.session
                            || next.route != h.binding.route
                            || next.owner_fence != h.binding.owner_fence
                            || h.binding.epoch.checked_add(1) != Some(next.epoch)
                            || next.stream == h.binding.stream
                            || (mode.width, mode.height, mode.refresh_millihz)
                                != (
                                    target.mode.height,
                                    target.mode.width,
                                    target.mode.refresh_millihz,
                                )
                        {
                            return Err("monitor reconfiguration binding mismatch".into());
                        }
                    }
                    if target.mode != mode {
                        request(lease, mode)?;
                        h.expires = None;
                        self.device.remove(lease).map_err(|_| "CleanupPending")?;
                        let binding = next_binding.unwrap_or(h.binding);
                        self.held.remove(&lease.id.0);
                        target = self.device.add(lease, mode)?;
                        target.recreated = true;
                        self.held.insert(
                            lease.id.0,
                            Held {
                                binding,
                                target,
                                expires: Some(now + TTL),
                            },
                        );
                        return Ok(target);
                    }
                } else if matches!(op, MonitorOp::Remove { .. }) {
                    h.expires = None;
                    self.device.remove(lease).map_err(|_| "CleanupPending")?;
                    self.held.remove(&lease.id.0);
                    return Ok(target);
                }
                h.expires = Some(now + TTL);
                target.recreated = false;
                Ok(target)
            }
        }
    }

    pub(super) fn disconnect(&mut self) {
        for h in self.held.values_mut() {
            h.expires = None;
        }
        self.cleanup(Instant::now());
    }
    fn cleanup(&mut self, now: Instant) {
        self.held.retain(|_, h| {
            if h.expires.is_some_and(|t| t > now) {
                return true;
            }
            h.expires = None;
            self.device.remove(h.target.lease).is_err()
        });
    }
    pub(super) fn tick(&mut self, now: Instant) {
        if self
            .last_tick
            .is_some_and(|last| now.duration_since(last) < Duration::from_millis(250))
        {
            return;
        }
        self.last_tick = Some(now);
        let _ = self.device.reconcile();
        self.cleanup(now);
        if self.held.values().any(|h| h.expires.is_some()) && self.device.ping().is_err() {
            self.disconnect();
        }
    }
    pub(super) fn shutdown(&mut self) -> Result<(), String> {
        self.disconnect();
        self.device.finish_cleanup()?;
        if self.held.is_empty() {
            Ok(())
        } else {
            Err("CleanupPending".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::delegation::BrokerLeaseId;
    #[derive(Default)]
    struct Fixture {
        live: Vec<Lease>,
        fail: bool,
    }
    impl MonitorDevice for Fixture {
        fn add(&mut self, lease: Lease, mode: MonitorMode) -> Result<MonitorTarget, String> {
            self.live.push(lease);
            Ok(MonitorTarget {
                lease,
                mode,
                identity: lease.id.0.into(),
                adapter_low: 1,
                adapter_high: 0,
                target_id: self.live.len() as u32,
                recreated: false,
            })
        }
        fn remove(&mut self, l: Lease) -> Result<(), String> {
            if self.fail {
                return Err("stuck".into());
            }
            self.live.retain(|v| *v != l);
            Ok(())
        }
        fn ping(&mut self) -> Result<(), String> {
            Ok(())
        }
    }
    #[test]
    fn independent_targets_expiry_disconnect_retry_and_recreate() {
        let mut d = MonitorLeases::<Fixture>::default();
        let now = Instant::now();
        let mode = MonitorMode {
            width: 1920,
            height: 1080,
            refresh_millihz: 60000,
        };
        let mut create = |n| {
            let binding = BrokerBinding {
                session: Default::default(),
                route: Default::default(),
                stream: Default::default(),
                epoch: 1,
                owner_fence: n,
            };
            let lease = Lease {
                id: BrokerLeaseId(Uuid::new_v4()),
                fence: n,
            };
            let create = MonitorOp::Create { binding, mode };
            let target = d.apply(create, Some(lease), now).unwrap();
            assert_eq!(
                d.apply(MonitorOp::Create { binding, mode }, Some(lease), now)
                    .unwrap(),
                target
            );
            lease
        };
        let a = create(1);
        let b = create(2);
        let next_binding = BrokerBinding {
            epoch: 2,
            stream: capyio_core::StreamId::new(),
            ..d.held[&b.id.0].binding
        };
        let resized = d
            .apply(
                MonitorOp::Reconfigure {
                    lease: b,
                    next_binding: Some(next_binding),
                    mode: MonitorMode {
                        width: mode.height,
                        height: mode.width,
                        ..mode
                    },
                },
                None,
                now,
            )
            .unwrap();
        assert!(resized.recreated);
        assert_eq!(d.held[&b.id.0].binding, next_binding);
        assert_eq!(resized.lease, b);
        assert_eq!((resized.mode.width, resized.mode.height), (1080, 1920));
        assert!(d.device.live.contains(&a));
        d.apply(
            MonitorOp::Renew { lease: b },
            None,
            now + Duration::from_secs(4),
        )
        .unwrap();
        d.tick(now + TTL);
        assert_eq!(d.device.live, [b]);
        assert!(
            d.apply(MonitorOp::Remove { lease: a }, None, now + TTL)
                .is_err()
        );
        d.device.fail = true;
        d.disconnect();
        assert_eq!(
            d.apply(MonitorOp::Remove { lease: b }, None, now + TTL)
                .unwrap_err(),
            "CleanupPending"
        );
        assert!(
            d.apply(MonitorOp::Renew { lease: b }, None, now + TTL)
                .is_err()
        );
        assert!(d.shutdown().is_err());
        d.device.fail = false;
        d.shutdown().unwrap();
        assert!(d.device.live.is_empty());
    }
}
