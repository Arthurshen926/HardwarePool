use capyio_core::{NodeId, workstation::*};
use capyio_input::edge::*;
fn surface() -> SurfaceRef {
    let n = NodeId::new();
    SurfaceRef {
        node: n,
        surface: n.as_uuid(),
    }
}
fn desk(side: Side) -> (EdgeFlow, SurfaceRef) {
    let a = surface();
    let b = surface();
    let mode = |s, w, h, dpi| SurfaceMode {
        surface: s,
        width_px: w,
        height_px: h,
        dpi,
        refresh_millihz: 60_000,
    };
    let layout = DeskLayout {
        id: a.surface,
        revision: 1,
        anchor: a,
        placements: vec![Placement {
            anchor: a,
            target: b,
            side,
            offset_dip: 120,
        }],
        modes: vec![mode(a, 1000, 1000, 96), mode(b, 800, 800, 192)],
        mirrors: vec![],
    };
    (
        EdgeFlow::new(
            layout.geometry().unwrap(),
            a,
            EdgePolicy {
                corner_px: 24,
                dwell_ms: 20,
            },
        )
        .unwrap(),
        b,
    )
}
#[test]
fn all_four_edges_use_shared_ranges_and_inverse_offset() {
    for side in [Side::Left, Side::Right, Side::Top, Side::Bottom] {
        let (mut flow, peer) = desk(side);
        assert!(flow.push(side, 100, 0, |_| true).is_none());
        assert!(flow.push(side, 320, 1, |_| true).is_none());
        let to = flow.push(side, 320, 21, |p| p == peer).unwrap();
        assert_eq!(to.surface, peer);
        let along = if matches!(side, Side::Left | Side::Right) {
            to.y
        } else {
            to.x
        };
        assert_eq!(along, 400);
        assert!(flow.push(opposite(side), along, 22, |_| true).is_none());
        let from = flow.push(opposite(side), along, 42, |_| true).unwrap();
        assert_eq!(
            if matches!(side, Side::Left | Side::Right) {
                from.y
            } else {
                from.x
            },
            320
        );
        assert!(!flow.remote());
    }
}
#[test]
fn corners_dwell_lock_and_eligibility_reset_pending_crossing() {
    let (mut f, _) = desk(Side::Right);
    for t in [0, 1000] {
        assert!(f.push(Side::Right, 121, t, |_| true).is_none());
    }
    assert!(f.push(Side::Right, 320, 1001, |_| true).is_none());
    f.leave_edge();
    assert!(f.push(Side::Right, 320, 1200, |_| true).is_none());
    assert!(f.push(Side::Right, 320, 1300, |_| false).is_none());
    assert!(f.toggle_lock());
    assert!(f.push(Side::Right, 320, 1400, |_| true).is_none());
    assert!(!f.toggle_lock());
    f.policy.dwell_ms = 0;
    assert!(f.push(Side::Right, 320, 1401, |_| true).is_some());
    assert!(f.toggle_lock());
    assert!(!f.remote());
}

#[test]
fn proportional_mapping_crosses_beyond_the_shorter_peer_overlap() {
    let (mut flow, peer) = desk(Side::Right);
    flow.policy.dwell_ms = 0;
    assert!(flow.push(Side::Right, 900, 0, |_| false).is_none());
    assert!(flow.push(Side::Right, 990, 1, |_| true).is_none());
    let landing = flow.push(Side::Right, 900, 2, |p| p == peer).unwrap();
    assert_eq!(
        landing,
        Landing {
            surface: peer,
            x: 0,
            y: 720
        }
    );
}
