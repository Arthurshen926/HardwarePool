//! Focus changes over the shared half-open intervals of a validated desk.
use capyio_core::workstation::{DeskGeometry, Rect, Side, SurfaceRef};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EdgePolicy {
    pub corner_px: u16,
    pub dwell_ms: u16,
}

impl Default for EdgePolicy {
    fn default() -> Self {
        Self {
            corner_px: 24,
            dwell_ms: 0,
        }
    }
}

pub fn opposite(side: Side) -> Side {
    match side {
        Side::Left => Side::Right,
        Side::Right => Side::Left,
        Side::Top => Side::Bottom,
        Side::Bottom => Side::Top,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Landing {
    pub surface: SurfaceRef,
    /// Coordinates relative to the destination surface's top left.
    pub x: i32,
    pub y: i32,
}

pub struct EdgeFlow {
    geometry: DeskGeometry,
    home: SurfaceRef,
    focus: SurfaceRef,
    locked: bool,
    candidate: Option<(SurfaceRef, Side, u64)>,
    pub policy: EdgePolicy,
}

impl EdgeFlow {
    pub fn new(
        geometry: DeskGeometry,
        home: SurfaceRef,
        policy: EdgePolicy,
    ) -> Result<Self, &'static str> {
        if !geometry.pixels.contains_key(&home) {
            return Err("local surface absent from desk");
        }
        Ok(Self {
            geometry,
            home,
            focus: home,
            locked: false,
            candidate: None,
            policy,
        })
    }
    pub fn rect(&self) -> Rect {
        self.geometry.pixels[&self.focus]
    }
    pub fn remote(&self) -> bool {
        self.focus != self.home
    }
    pub fn reset(&mut self) {
        self.focus = self.home;
        self.candidate = None;
    }
    pub fn toggle_lock(&mut self) -> bool {
        self.reset();
        self.locked = !self.locked;
        self.locked
    }
    pub fn leave_edge(&mut self) {
        self.candidate = None;
    }
    /// Switch pointer focus to an eligible adjacent surface (e.g. via a manual
    /// chord or touchpad gesture), placing the remote cursor at its center.
    pub fn jump_to_peer(&mut self, eligible: impl Fn(SurfaceRef) -> bool) -> Option<Landing> {
        if self.focus != self.home {
            return None;
        }
        let target = self
            .geometry
            .crossings
            .iter()
            .filter_map(|edge| {
                if edge.anchor == self.home {
                    Some(edge.target)
                } else if edge.target == self.home {
                    Some(edge.anchor)
                } else {
                    None
                }
            })
            .find(|&surface| eligible(surface))?;
        let rect = self.geometry.pixels[&target];
        self.focus = target;
        self.leave_edge();
        Some(Landing {
            surface: target,
            x: rect.width / 2,
            y: rect.height / 2,
        })
    }
    /// Caller supplies an outward push and a monotonic clock. Ignore surfaces
    /// whose owning peer lacks a live, admitted pointer route.
    pub fn push(
        &mut self,
        side: Side,
        along: i32,
        now_ms: u64,
        eligible: impl Fn(SurfaceRef) -> bool,
    ) -> Option<Landing> {
        let vertical = matches!(side, Side::Left | Side::Right);
        let extent = |r: Rect| if vertical { r.height } else { r.width };
        let len = extent(self.rect());
        let corner = i32::from(self.policy.corner_px);
        if self.locked || along < corner || along >= len - corner {
            self.leave_edge();
            return None;
        }
        let fraction = (f64::from(along) / f64::from(len)).clamp(0.0, 1.0);
        let mut exact = None;
        let mut fallback = None;
        for edge in &self.geometry.crossings {
            let returning = edge.target == self.focus && opposite(edge.side) == side;
            if !returning && (edge.anchor != self.focus || edge.side != side) {
                continue;
            }
            let next = if returning { edge.anchor } else { edge.target };
            if !eligible(next) {
                continue;
            }
            let r = self.geometry.pixels[&next];
            let end = extent(r) - corner - 1;
            if end < corner {
                continue;
            }
            let landing = |mapped| {
                let (x, y) = match side {
                    Side::Right => (0, mapped),
                    Side::Left => (r.width - 1, mapped),
                    Side::Bottom => (mapped, 0),
                    Side::Top => (mapped, r.height - 1),
                };
                Landing {
                    surface: next,
                    x,
                    y,
                }
            };
            if let Some(pos) = edge.map(fraction, returning) {
                let mapped = (pos * f64::from(extent(r))).round() as i32;
                if (corner..=end).contains(&mapped) {
                    exact = Some(landing(mapped));
                    break;
                }
            } else if fallback.is_none() {
                let mapped = (fraction * f64::from(extent(r))).round() as i32;
                fallback = Some(landing(mapped.clamp(corner, end)));
            }
        }
        let crossing = exact.or(fallback);
        let Some(landing) = crossing else {
            self.leave_edge();
            return None;
        };
        let since = match self.candidate {
            Some((surface, old_side, start))
                if surface == landing.surface && side == old_side && start <= now_ms =>
            {
                start
            }
            _ => now_ms,
        };
        if now_ms - since < u64::from(self.policy.dwell_ms) {
            self.candidate = Some((landing.surface, side, since));
            return None;
        }
        self.focus = landing.surface;
        self.leave_edge();
        Some(landing)
    }
}
