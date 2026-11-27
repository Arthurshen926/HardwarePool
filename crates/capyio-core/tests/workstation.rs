use capyio_core::{CapabilityClass, NodeId, workstation::*};

fn surface(n: u128) -> SurfaceRef {
    SurfaceRef {
        node: NodeId::from_uuid(LayoutId::from_u128(n)),
        surface: LayoutId::from_u128(n),
    }
}
fn layout() -> DeskLayout {
    let (a, b, c) = (surface(1), surface(2), surface(3));
    DeskLayout {
        id: LayoutId::from_u128(4),
        revision: 1,
        mirrors: vec![],
        anchor: a,
        placements: vec![
            Placement {
                anchor: b,
                target: c,
                side: Side::Bottom,
                offset_dip: 0,
            },
            Placement {
                anchor: a,
                target: b,
                side: Side::Right,
                offset_dip: 180,
            },
        ],
        modes: vec![
            SurfaceMode {
                surface: a,
                width_px: 2400,
                height_px: 1800,
                dpi: 144,
                refresh_millihz: 60_000,
            },
            SurfaceMode {
                surface: b,
                width_px: 1200,
                height_px: 600,
                dpi: 96,
                refresh_millihz: 60_000,
            },
            SurfaceMode {
                surface: c,
                width_px: 1500,
                height_px: 900,
                dpi: 120,
                refresh_millihz: 60_000,
            },
        ],
    }
}
#[test]
fn unordered_tree_uses_oriented_dips_and_reversible_crossings() {
    let mut desk = layout();
    desk.mirrors.push(MirrorSurface {
        source: desk.anchor,
        surface: surface(5),
    });
    let g = desk.geometry().unwrap();
    assert!(
        !g.crossings
            .iter()
            .any(|c| c.anchor == surface(5) || c.target == surface(5))
    );
    assert_eq!((g.dip[&surface(2)].x, g.dip[&surface(2)].y), (1600, 180));
    assert_eq!(
        (g.pixels[&surface(2)].x, g.pixels[&surface(2)].y),
        (2400, 270)
    );
    assert_eq!(g.dip[&surface(3)].y, 780);
    let edge = &g.crossings[0];
    assert_eq!(edge.map(0.1, false), None);
    let target = edge.map(0.4, false).unwrap();
    assert!((target - 0.5).abs() < 1e-12);
    assert!((edge.map(target, true).unwrap() - 0.4).abs() < 1e-12);
}
#[test]
fn cycles_duplicates_empty_edges_overlap_and_overflow_are_rejected() {
    let mut l = layout();
    l.placements[0].anchor = surface(3);
    assert!(l.geometry().is_err());
    let mut l = layout();
    l.placements[0].target = surface(2);
    assert!(l.geometry().is_err());
    let mut l = layout();
    l.placements[1].offset_dip = 1200;
    assert!(l.geometry().is_err());
    let mut l = layout();
    l.placements[0].anchor = l.anchor;
    l.placements[0].side = Side::Right;
    assert!(l.geometry().is_err());
    let mut l = layout();
    l.placements[1].offset_dip = i32::MAX;
    assert!(l.geometry().is_err());
}
#[test]
fn automatic_triggers_require_opt_in_and_two_eligible_endpoints() {
    use CapabilityClass::*;
    for t in [
        IntentTrigger::Reconnect,
        IntentTrigger::Startup,
        IntentTrigger::Wake,
        IntentTrigger::AutomaticPreset,
    ] {
        for forbidden in [Camera, Microphone, Gamepad, Bridge] {
            assert!(!t.permits(RestorePolicy::OnTrustedReconnect, &forbidden, &Speaker));
            assert!(!t.permits(RestorePolicy::OnTrustedReconnect, &Display, &forbidden));
        }
        for allowed in [Display, Keyboard, Pointer, Touchpad, Speaker] {
            assert!(t.permits(RestorePolicy::OnTrustedReconnect, &allowed, &allowed));
            assert!(!t.permits(RestorePolicy::ManualOnly, &allowed, &allowed));
        }
    }
}
