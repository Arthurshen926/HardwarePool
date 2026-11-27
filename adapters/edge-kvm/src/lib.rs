#![forbid(unsafe_code)]
pub mod catalog;
pub mod clipboard;
pub mod image;
pub mod transfer;

/// One ordered CDP1 unit. Key positions use PC set-1 make codes, bit 8 for E0.
/// Wheel axes use signed 120ths of a detent. Entry coordinates are normalized.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    Alive,
    Leave,
    Reset,
    Enter(u16, u16),
    Surface(u16, u16),
    Motion(i16, i16),
    Button(u8, bool),
    Wheel(i16, i16),
    Key(u16, bool),
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lane {
    Pointer,
    Keyboard,
}
impl Event {
    pub fn encode(self) -> [u8; 5] {
        let (tag, x, y) = match self {
            Self::Surface(w, h) => (8, w, h),
            Self::Leave => (7, 0, 0),
            Self::Alive => (0, 0, 0),
            Self::Reset => (1, 0, 0),
            Self::Enter(x, y) => (2, x, y),
            Self::Motion(x, y) => (3, x as u16, y as u16),
            Self::Button(b, down) => (4, u16::from(b), u16::from(down)),
            Self::Wheel(x, y) => (5, x as u16, y as u16),
            Self::Key(k, down) => (6, k, u16::from(down)),
        };
        let [xh, xl] = x.to_be_bytes();
        let [yh, yl] = y.to_be_bytes();
        [tag, xh, xl, yh, yl]
    }
    pub fn decode(unit: &[u8], lane: Lane) -> Option<Self> {
        let &[tag, xh, xl, yh, yl] = unit else {
            return None;
        };
        let x = u16::from_be_bytes([xh, xl]);
        let y = u16::from_be_bytes([yh, yl]);
        Some(match (tag, lane) {
            (8, Lane::Pointer) if x > 0 && y > 0 => Self::Surface(x, y),
            (7, Lane::Pointer) if x == 0 && y == 0 => Self::Leave,
            (0, _) if x == 0 && y == 0 => Self::Alive,
            (1, _) if x == 0 && y == 0 => Self::Reset,
            (2, Lane::Pointer) => Self::Enter(x, y),
            (3, Lane::Pointer) => Self::Motion(x as i16, y as i16),
            (4, Lane::Pointer) if x < 5 && y <= 1 => Self::Button(x as u8, y != 0),
            (5, Lane::Pointer) => Self::Wheel(x as i16, y as i16),
            (6, Lane::Keyboard) if x < 384 && (1..128).contains(&(x & 255)) && y <= 1 => {
                Self::Key(x, y != 0)
            }
            _ => return None,
        })
    }
}

/// Keeps the remote pixel basis and the actual OS cursor in step when the
/// receiving screen differs from the size saved in the spatial desk.
#[derive(Default)]
pub struct PointerPosition {
    size: Option<(i32, i32)>,
    position: Option<(i32, i32)>,
}
impl PointerPosition {
    pub fn project(&mut self, event: Event) -> Result<Option<Event>, &'static str> {
        match event {
            Event::Surface(w, h) if w > 0 && h > 0 => {
                self.size = Some((i32::from(w), i32::from(h)));
                self.position = None;
                Ok(None)
            }
            Event::Enter(x, y) => {
                let (w, h) = self.size.ok_or("missing pointer surface")?;
                let denorm =
                    |n: u16, len: i32| ((i64::from(n) * i64::from(len - 1) + 32767) / 65535) as i32;
                self.position = Some((denorm(x, w), denorm(y, h)));
                Ok(Some(event))
            }
            Event::Motion(dx, dy) => {
                let (w, h) = self.size.ok_or("missing pointer surface")?;
                let (x, y) = self.position.ok_or("missing pointer entry")?;
                let x = (x + i32::from(dx)).clamp(0, w - 1);
                let y = (y + i32::from(dy)).clamp(0, h - 1);
                self.position = Some((x, y));
                let norm = |v: i32, len: i32| {
                    ((i64::from(v) * 65535) / i64::from((len - 1).max(1))) as u16
                };
                Ok(Some(Event::Enter(norm(x, w), norm(y, h))))
            }
            Event::Reset | Event::Leave => {
                *self = Self::default();
                Ok(Some(event))
            }
            Event::Wheel(..) | Event::Button(..) if self.position.is_none() => {
                Err("pointer outside focus")
            }
            _ => Ok(Some(event)),
        }
    }
}

/// Commit a transition only after the native sink accepts it. Failed releases
/// remain tracked so a subsequent cleanup can retry them.
pub struct Held {
    keys: [bool; 384],
    buttons: [bool; 5],
}
impl Default for Held {
    fn default() -> Self {
        Self {
            keys: [false; 384],
            buttons: [false; 5],
        }
    }
}
impl Held {
    pub fn apply<E>(
        &mut self,
        event: Event,
        mut inject: impl FnMut(Event) -> Result<(), E>,
    ) -> Result<(), E> {
        match event {
            Event::Reset => self.release(inject),
            Event::Alive => Ok(()),
            _ => {
                inject(event)?;
                match event {
                    Event::Key(k, down) => {
                        if let Some(slot) = self.keys.get_mut(usize::from(k)) {
                            *slot = down;
                        }
                    }
                    Event::Button(b, down) => {
                        if let Some(slot) = self.buttons.get_mut(usize::from(b)) {
                            *slot = down;
                        }
                    }
                    _ => {}
                }
                Ok(())
            }
        }
    }
    pub fn release<E>(&mut self, mut inject: impl FnMut(Event) -> Result<(), E>) -> Result<(), E> {
        let mut failure = None;
        for (n, held) in self
            .buttons
            .iter_mut()
            .enumerate()
            .filter(|(_, held)| **held)
        {
            match inject(Event::Button(n as u8, false)) {
                Ok(()) => *held = false,
                Err(e) => failure = Some(e),
            }
        }
        for (n, held) in self.keys.iter_mut().enumerate().filter(|(_, held)| **held) {
            match inject(Event::Key(n as u16, false)) {
                Ok(()) => *held = false,
                Err(e) => failure = Some(e),
            }
        }
        failure.map_or(Ok(()), Err)
    }
}
