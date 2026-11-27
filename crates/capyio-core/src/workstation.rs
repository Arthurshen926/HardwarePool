//! Stable workstation intent and geometry, shared by display and pointer crossing.
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;
pub type LayoutId = Uuid;
pub type PresetId = Uuid;

use crate::{CapabilityClass, NodeId, PortRef, ProfileId};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceRef {
    pub node: NodeId,
    pub surface: Uuid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    pub anchor: SurfaceRef,
    pub target: SurfaceRef,
    pub side: Side,
    pub offset_dip: i32,
}

/// Last observed oriented mode. Offline surfaces keep their last valid size.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurfaceMode {
    pub surface: SurfaceRef,
    pub width_px: u32,
    pub height_px: u32,
    pub dpi: u32,
    #[serde(default = "default_refresh")]
    pub refresh_millihz: u32,
}
fn default_refresh() -> u32 {
    60_000
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MirrorSurface {
    pub source: SurfaceRef,
    pub surface: SurfaceRef,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeskLayout {
    pub id: Uuid,
    pub revision: u64,
    pub anchor: SurfaceRef,
    pub placements: Vec<Placement>,
    pub modes: Vec<SurfaceMode>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<MirrorSurface>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.width
            && other.x < self.x + self.width
            && self.y < other.y + other.height
            && other.y < self.y + self.height
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Crossing {
    pub anchor: SurfaceRef,
    pub target: SurfaceRef,
    pub side: Side,
    /// Fractions of each respective oriented edge in increasing axis order.
    pub anchor_range: [f64; 2],
    pub target_range: [f64; 2],
}

impl Crossing {
    pub fn map(&self, position: f64, returning: bool) -> Option<f64> {
        let (from, to) = if returning {
            (self.target_range, self.anchor_range)
        } else {
            (self.anchor_range, self.target_range)
        };
        (position >= from[0] && position < from[1])
            .then(|| to[0] + (position - from[0]) * (to[1] - to[0]) / (from[1] - from[0]))
    }
}

#[derive(Debug)]
pub struct DeskGeometry {
    pub dip: BTreeMap<SurfaceRef, Rect>,
    pub pixels: BTreeMap<SurfaceRef, Rect>,
    pub crossings: Vec<Crossing>,
}

impl DeskLayout {
    pub fn geometry(&self) -> Result<DeskGeometry, &'static str> {
        if self.id.is_nil()
            || self.placements.len() > 32
            || self.mirrors.len() > 32 - self.placements.len()
            || self.modes.len() != self.placements.len() + 1
        {
            return Err("invalid layout bounds");
        }
        let modes: BTreeMap<_, _> = self.modes.iter().map(|m| (m.surface, *m)).collect();
        if modes.len() != self.modes.len()
            || self.modes.iter().any(|m| {
                m.surface.surface.is_nil()
                    || m.surface.node.as_uuid().is_nil()
                    || !(1_000..=1_000_000).contains(&m.refresh_millihz)
                    || !(24..=960).contains(&m.dpi)
                    || !(1..=65535).contains(&m.width_px)
                    || !(1..=65535).contains(&m.height_px)
            })
        {
            return Err("invalid surface mode");
        }
        let mut mirrored = BTreeSet::new();
        for mirror in &self.mirrors {
            if !modes.contains_key(&mirror.source)
                || modes.contains_key(&mirror.surface)
                || mirror.surface.surface.is_nil()
                || mirror.surface.node.as_uuid().is_nil()
                || !mirrored.insert(mirror.surface)
            {
                return Err("invalid mirror surface");
            }
        }
        let root = modes.get(&self.anchor).ok_or("missing anchor mode")?;
        let mut dip = BTreeMap::from([(self.anchor, root.rect(false)?)]);
        let mut pixels = BTreeMap::from([(self.anchor, root.rect(true)?)]);
        let mut crossings = Vec::new();
        let mut remaining: Vec<_> = self.placements.iter().collect();
        while !remaining.is_empty() {
            let idx = remaining
                .iter()
                .position(|p| dip.contains_key(&p.anchor))
                .ok_or("disconnected or cyclic layout")?;
            let p = remaining.remove(idx);
            if dip.contains_key(&p.target) {
                return Err("surface has multiple placements");
            }
            let mode = modes.get(&p.target).ok_or("missing target mode")?;
            let rect = place(dip[&p.anchor], mode.rect(false)?, p.side, p.offset_dip)?;
            let anchor = dip[&p.anchor];
            let vertical = matches!(p.side, Side::Left | Side::Right);
            let (a, b, al, bl) = if vertical {
                (anchor.y, rect.y, anchor.height, rect.height)
            } else {
                (anchor.x, rect.x, anchor.width, rect.width)
            };
            let lo = a.max(b);
            let hi = (a + al).min(b + bl);
            if lo >= hi || dip.values().any(|other| rect.overlaps(*other)) {
                return Err("overlap or empty crossing");
            }
            let range = |origin: i32, len: i32| {
                [
                    f64::from(lo - origin) / f64::from(len),
                    f64::from(hi - origin) / f64::from(len),
                ]
            };
            crossings.push(Crossing {
                anchor: p.anchor,
                target: p.target,
                side: p.side,
                anchor_range: range(a, al),
                target_range: range(b, bl),
            });
            let offset = scale(p.offset_dip, modes[&p.anchor].dpi, 96)?;
            let physical = place(pixels[&p.anchor], mode.rect(true)?, p.side, offset)?;
            let parent = pixels[&p.anchor];
            let shared = if vertical {
                physical.y.max(parent.y)
                    < (physical.y + physical.height).min(parent.y + parent.height)
            } else {
                physical.x.max(parent.x)
                    < (physical.x + physical.width).min(parent.x + parent.width)
            };
            if !shared || pixels.values().any(|r| physical.overlaps(*r)) {
                return Err("physical display overlap");
            }
            pixels.insert(p.target, physical);
            dip.insert(p.target, rect);
        }
        // A tree fixes positions, but two non-parent surfaces can also touch
        // after placement. Expose those crossings once, in stable surface order.
        for (&a, &ra) in &dip {
            for (&b, &rb) in dip.range((std::ops::Bound::Excluded(a), std::ops::Bound::Unbounded)) {
                if crossings
                    .iter()
                    .any(|c| (c.anchor == a && c.target == b) || (c.anchor == b && c.target == a))
                {
                    continue;
                }
                let (side, x, y, aw, bw) = if ra.x + ra.width == rb.x {
                    (Side::Right, ra.y, rb.y, ra.height, rb.height)
                } else if rb.x + rb.width == ra.x {
                    (Side::Left, ra.y, rb.y, ra.height, rb.height)
                } else if ra.y + ra.height == rb.y {
                    (Side::Bottom, ra.x, rb.x, ra.width, rb.width)
                } else if rb.y + rb.height == ra.y {
                    (Side::Top, ra.x, rb.x, ra.width, rb.width)
                } else {
                    continue;
                };
                let lo = x.max(y);
                let hi = (x + aw).min(y + bw);
                if lo < hi {
                    let range = |origin, len| {
                        [
                            f64::from(lo - origin) / f64::from(len),
                            f64::from(hi - origin) / f64::from(len),
                        ]
                    };
                    crossings.push(Crossing {
                        anchor: a,
                        target: b,
                        side,
                        anchor_range: range(x, aw),
                        target_range: range(y, bw),
                    });
                }
            }
        }
        Ok(DeskGeometry {
            dip,
            pixels,
            crossings,
        })
    }
}

fn scale(value: i32, num: u32, den: u32) -> Result<i32, &'static str> {
    let value = i64::from(value) * i64::from(num);
    ((value + value.signum() * i64::from(den / 2)) / i64::from(den))
        .try_into()
        .map_err(|_| "coordinate overflow")
}

impl SurfaceMode {
    fn rect(self, pixels: bool) -> Result<Rect, &'static str> {
        let dim = |v: u32| {
            if pixels {
                Ok(v as i32)
            } else {
                scale(v as i32, 96, self.dpi)
            }
        };
        let rect = Rect {
            x: 0,
            y: 0,
            width: dim(self.width_px)?,
            height: dim(self.height_px)?,
        };
        if rect.width == 0 || rect.height == 0 {
            return Err("empty surface");
        }
        Ok(rect)
    }
}
fn place(a: Rect, mut b: Rect, side: Side, offset: i32) -> Result<Rect, &'static str> {
    let (dx, dy) = match side {
        Side::Left => (-b.width, offset),
        Side::Right => (a.width, offset),
        Side::Top => (offset, -b.height),
        Side::Bottom => (offset, a.height),
    };
    b.x = a.x.checked_add(dx).ok_or("coordinate overflow")?;
    b.y = a.y.checked_add(dy).ok_or("coordinate overflow")?;
    b.x.checked_add(b.width)
        .and(b.y.checked_add(b.height))
        .ok_or("coordinate overflow")?;
    Ok(b)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestorePolicy {
    ManualOnly,
    OnTrustedReconnect,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntentTrigger {
    Manual,
    Reconnect,
    Wake,
    Startup,
    AutomaticPreset,
}

impl IntentTrigger {
    pub fn permits(
        self,
        restore: RestorePolicy,
        source: &CapabilityClass,
        sink: &CapabilityClass,
    ) -> bool {
        let eligible = |c: &CapabilityClass| {
            matches!(
                c,
                CapabilityClass::Display
                    | CapabilityClass::Keyboard
                    | CapabilityClass::Pointer
                    | CapabilityClass::Touchpad
                    | CapabilityClass::Speaker
            )
        };
        self == Self::Manual
            || (restore == RestorePolicy::OnTrustedReconnect && eligible(source) && eligible(sink))
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteIntent {
    pub source: PortRef,
    pub sink: PortRef,
    pub profile: ProfileId,
    pub restore: RestorePolicy,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkstationPreset {
    pub id: Uuid,
    pub revision: u64,
    pub name: String,
    pub layout: Uuid,
    pub routes: Vec<RouteIntent>,
}

impl WorkstationPreset {
    pub const MAX_ROUTES: usize = 32;

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.id.is_nil()
            || self.layout.is_nil()
            || self.name.trim().is_empty()
            || self.name.len() > 128
            || self.name.chars().any(char::is_control)
            || self.routes.len() > Self::MAX_ROUTES
        {
            return Err("invalid preset bounds");
        }
        let mut pairs = BTreeSet::new();
        for r in &self.routes {
            if r.source.node_id == r.sink.node_id
                || [r.source, r.sink].iter().any(|p| {
                    p.node_id.as_uuid().is_nil()
                        || p.capability_id.as_uuid().is_nil()
                        || p.port_id.as_uuid().is_nil()
                })
                || r.profile.major == 0
                || r.profile.name.is_empty()
                || r.profile.name.len() > 128
                || !pairs.insert((r.source, r.sink))
            {
                return Err("invalid or duplicate route intent");
            }
        }
        Ok(())
    }
}
