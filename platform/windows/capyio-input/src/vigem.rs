//! User-mode ABI for ViGEmBus. DS4 extended reports use the ordinary DS4
//! submit control code with a packed 71-byte request (ViGEmClient BusShared.h).
use capyio_input::{GamepadButton as B, GamepadControls, HapticsEffect, NormalizedMagnitude};
use std::{io, num::NonZeroU32};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TargetKind {
    Xbox360,
    DualShock4,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PadMotion {
    pub angular_velocity_rad_s: [f64; 3],
    pub acceleration_m_s2: [f64; 3],
    pub timestamp_nanos: u64,
}

const fn ioctl(function: u32, access: u32) -> u32 {
    0x2a_0000 | (access << 14) | (function << 2)
}
const PLUGIN: u32 = ioctl(0x801, 2);
const UNPLUG: u32 = ioctl(0x802, 2);
const VERSION: u32 = ioctl(0x803, 2);
const READY: u32 = ioctl(0x804, 2);
const XUSB_SUBMIT: u32 = ioctl(0xa02, 2);
const DS4_SUBMIT: u32 = ioctl(0xa03, 2);

/// The caller owns its target on one open bus handle for the whole Route.
pub trait Bus {
    fn write(&mut self, code: u32, request: &[u8]) -> io::Result<()>;
}

fn request<const N: usize>(serial: u32) -> [u8; N] {
    let mut bytes = [0; N];
    bytes[..4].copy_from_slice(&(N as u32).to_le_bytes());
    bytes[4..8].copy_from_slice(&serial.to_le_bytes());
    bytes
}

impl TargetKind {
    fn button_bits(self, controls: GamepadControls) -> u16 {
        let masks = match self {
            Self::Xbox360 => [
                0x1000, 0x2000, 0x4000, 0x8000, 0x100, 0x200, 0x40, 0x80, 0x20, 0x10, 0x400,
            ],
            Self::DualShock4 => [
                0x20, 0x40, 0x10, 0x80, 0x100, 0x200, 0x4000, 0x8000, 0x1000, 0x2000, 0,
            ],
        };
        [
            B::South,
            B::East,
            B::West,
            B::North,
            B::LeftShoulder,
            B::RightShoulder,
            B::LeftStick,
            B::RightStick,
            B::Select,
            B::Start,
            B::Guide,
        ]
        .into_iter()
        .zip(masks)
        .filter(|(button, _)| controls.buttons.contains(*button))
        .fold(0, |bits, (_, mask)| bits | mask)
    }

    fn write_report(
        self,
        bus: &mut impl Bus,
        serial: u32,
        c: GamepadControls,
        m: PadMotion,
        counter: u8,
    ) -> io::Result<()> {
        c.validate().map_err(io::Error::other)?;
        if !m
            .angular_velocity_rad_s
            .iter()
            .chain(&m.acceleration_m_s2)
            .all(|v| v.is_finite())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "nonfinite controller motion",
            ));
        }
        let mut buttons = self.button_bits(c);
        let triggers =
            [c.left_trigger, c.right_trigger].map(|v| ((u32::from(v.get()) + 128) / 257) as u8);
        let sticks = [
            c.left_stick.x,
            c.left_stick.y,
            c.right_stick.x,
            c.right_stick.y,
        ]
        .map(|v| v.get());
        match self {
            Self::Xbox360 => {
                let mut bytes = request::<20>(serial);
                buttons |= u16::from(c.dpad.y > 0)
                    | (u16::from(c.dpad.y < 0) << 1)
                    | (u16::from(c.dpad.x < 0) << 2)
                    | (u16::from(c.dpad.x > 0) << 3);
                bytes[8..10].copy_from_slice(&buttons.to_le_bytes());
                bytes[10..12].copy_from_slice(&triggers);
                for (field, v) in bytes[12..].chunks_exact_mut(2).zip(sticks) {
                    field.copy_from_slice(&v.to_le_bytes());
                }
                bus.write(XUSB_SUBMIT, &bytes)
            }
            Self::DualShock4 => {
                let mut bytes = request::<71>(serial);
                let r = &mut bytes[8..];
                for (i, v) in sticks.into_iter().enumerate() {
                    let axis = if i % 2 == 1 {
                        -i32::from(v)
                    } else {
                        i32::from(v)
                    };
                    r[i] = (((axis + 32767) * 255 + 32767) / 65534) as u8;
                }
                buttons |= match (c.dpad.x, c.dpad.y) {
                    (0, 1) => 0,
                    (1, 1) => 1,
                    (1, 0) => 2,
                    (1, -1) => 3,
                    (0, -1) => 4,
                    (-1, -1) => 5,
                    (-1, 0) => 6,
                    (-1, 1) => 7,
                    _ => 8,
                };
                buttons |=
                    (u16::from(triggers[0] != 0) << 10) | (u16::from(triggers[1] != 0) << 11);
                r[4..6].copy_from_slice(&buttons.to_le_bytes());
                r[6] = (counter << 2)
                    | u8::from(c.buttons.contains(B::Guide))
                    | (u8::from(c.buttons.contains(B::Touchpad)) << 1);
                r[7..9].copy_from_slice(&triggers);
                let ticks = (u128::from(m.timestamp_nanos) * 3 / 16000) as u16;
                r[9..11].copy_from_slice(&ticks.to_le_bytes());
                r[11] = 255;
                r[29] = 0x1b;
                for (field, raw) in r[12..24].chunks_exact_mut(2).zip(
                    m.angular_velocity_rad_s
                        .map(|v| v.to_degrees() * 16.0)
                        .into_iter()
                        .chain(m.acceleration_m_s2.map(|v| v * 8192.0 / 9.80665)),
                ) {
                    field.copy_from_slice(&(raw.round() as i16).to_le_bytes());
                }
                bus.write(DS4_SUBMIT, &bytes)
            }
        }
    }

    fn notification(self) -> (u32, usize) {
        match self {
            Self::Xbox360 => (ioctl(0xa01, 3), 12),
            Self::DualShock4 => (ioctl(0xa04, 2), 16),
        }
    }

    pub fn feedback(self, serial: NonZeroU32, bytes: &[u8]) -> io::Result<HapticsEffect> {
        let (_, size) = self.notification();
        if bytes.len() != size
            || bytes[..4] != (size as u32).to_le_bytes()
            || bytes[4..8] != serial.get().to_le_bytes()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "wrong ViGEm output target or size",
            ));
        }
        let (large, small) = match self {
            Self::Xbox360 => (bytes[8], bytes[9]),
            Self::DualShock4 => (bytes[9], bytes[8]),
        };
        Ok(if large == 0 && small == 0 {
            HapticsEffect::Stop
        } else {
            HapticsEffect::Rumble {
                low_frequency: NormalizedMagnitude::new(u16::from(large) * 257),
                high_frequency: NormalizedMagnitude::new(u16::from(small) * 257),
                duration_millis: 250,
            }
        })
    }
}

pub struct Target<T: Bus> {
    bus: T,
    kind: TargetKind,
    serial: NonZeroU32,
    attached: bool,
    counter: u8,
}

impl<T: Bus> Target<T> {
    pub fn attach(mut bus: T, kind: TargetKind, serial: NonZeroU32) -> io::Result<Self> {
        bus.write(VERSION, &request::<8>(1))?;
        let mut plug = request::<16>(serial.get());
        plug[8] = match kind {
            TargetKind::Xbox360 => 0,
            TargetKind::DualShock4 => 2,
        };
        bus.write(PLUGIN, &plug)?;
        let mut target = Self {
            bus,
            kind,
            serial,
            attached: true,
            counter: 0,
        };
        target
            .bus
            .write(READY, &request::<8>(serial.get()))
            .map_err(|e| io::Error::new(e.kind(), format!("wait for target readiness: {e}")))?;
        target
            .submit(GamepadControls::neutral(), PadMotion::default())
            .map_err(|e| io::Error::new(e.kind(), format!("submit initial report: {e}")))?;
        Ok(target)
    }

    pub fn submit(&mut self, controls: GamepadControls, motion: PadMotion) -> io::Result<()> {
        if !self.attached {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "controller detached",
            ));
        }
        self.kind.write_report(
            &mut self.bus,
            self.serial.get(),
            controls,
            motion,
            self.counter,
        )?;
        self.counter = self.counter.wrapping_add(1);
        Ok(())
    }

    pub fn stop(&mut self) -> io::Result<()> {
        if !self.attached {
            return Ok(());
        }
        let neutral = self.submit(GamepadControls::neutral(), PadMotion::default());
        self.bus.write(UNPLUG, &request::<8>(self.serial.get()))?;
        self.attached = false;
        neutral
    }
}
impl<T: Bus> Drop for Target<T> {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(windows)]
mod win32;
#[cfg(windows)]
pub use win32::WindowsBus;

#[cfg(test)]
mod tests {
    use super::*;
    use capyio_input::{DpadState, GamepadButtons, SignedAxis, StickState, TriggerValue};
    use std::{cell::RefCell, rc::Rc};
    type Calls = Rc<RefCell<Vec<(u32, Vec<u8>)>>>;
    #[derive(Default)]
    struct Recorder(Calls);
    impl Bus for Recorder {
        fn write(&mut self, code: u32, bytes: &[u8]) -> io::Result<()> {
            self.0.borrow_mut().push((code, bytes.to_vec()));
            Ok(())
        }
    }
    #[test]
    fn report_offsets_and_route_teardown() {
        let c = GamepadControls {
            buttons: GamepadButtons::empty().with(B::South).with(B::Guide),
            dpad: DpadState { x: 1, y: 1 },
            left_stick: StickState {
                x: SignedAxis::new(-32767).unwrap(),
                y: SignedAxis::new(32767).unwrap(),
            },
            right_trigger: TriggerValue::new(65535),
            ..GamepadControls::neutral()
        };
        let m = PadMotion {
            angular_velocity_rad_s: [1f64.to_radians(), -2f64.to_radians(), 3f64.to_radians()],
            acceleration_m_s2: [9.80665, -9.80665, 0.0],
            timestamp_nanos: 16000,
        };
        for kind in [TargetKind::Xbox360, TargetKind::DualShock4] {
            let bus = Recorder::default();
            let calls = bus.0.clone();
            let mut target = Target::attach(bus, kind, NonZeroU32::new(7).unwrap()).unwrap();
            target.submit(c, m).unwrap();
            drop(target);
            let log = calls.borrow();
            assert_eq!(log[0], (VERSION, vec![8, 0, 0, 0, 1, 0, 0, 0]));
            let (code, report) = &log[4];
            let neutral = &log[5].1;
            match kind {
                TargetKind::Xbox360 => {
                    assert_eq!(*code, 0x002aa808);
                    assert_eq!(&report[..8], &[20, 0, 0, 0, 7, 0, 0, 0]);
                    assert_eq!(
                        &report[8..],
                        &[9, 0x14, 0, 255, 1, 128, 255, 127, 0, 0, 0, 0]
                    );
                    assert_eq!(&neutral[8..], &[0; 12]);
                }
                TargetKind::DualShock4 => {
                    assert_eq!(*code, 0x002aa80c);
                    assert_eq!(report.len(), 71);
                    assert_eq!(
                        &report[8..20],
                        &[0, 0, 128, 128, 0x21, 8, 5, 0, 255, 3, 0, 255]
                    );
                    assert_eq!(
                        &report[20..32],
                        &[16, 0, 224, 255, 48, 0, 0, 32, 0, 224, 0, 0]
                    );
                    assert_eq!(&neutral[8..14], &[128, 128, 128, 128, 8, 0]);
                    assert_eq!(&neutral[15..17], &[0, 0]);
                }
            }
            assert_eq!(log.last().unwrap(), &(UNPLUG, vec![8, 0, 0, 0, 7, 0, 0, 0]));
        }
    }
    #[test]
    fn notifications_preserve_large_and_small_motor_and_validate_target() {
        let serial = NonZeroU32::new(3).unwrap();
        for kind in [TargetKind::Xbox360, TargetKind::DualShock4] {
            let size = kind.notification().1;
            let mut report = vec![0; size];
            report[..4].copy_from_slice(&(size as u32).to_le_bytes());
            report[4] = 3;
            assert_eq!(kind.feedback(serial, &report).unwrap(), HapticsEffect::Stop);
            report[8..10].copy_from_slice(if kind == TargetKind::Xbox360 {
                &[10, 255]
            } else {
                &[255, 10]
            });
            assert!(
                matches!(kind.feedback(serial,&report).unwrap(),HapticsEffect::Rumble{low_frequency,high_frequency,..} if low_frequency.get()==2570 && high_frequency.get()==65535)
            );
            report[4] = 4;
            assert!(kind.feedback(serial, &report).is_err());
        }
    }
}
