use capyio_core::{workstation::*, *};
use capyio_display_transport::{
    office_mode::{self, OfficeMode},
    office_video::OfficeCodec,
};
use capyio_runtime::*;

#[test]
fn tablet_rotates_with_same_live_route_and_claim_and_rejects_old_epoch() {
    let mut tablet = capyio_testkit::android_node();
    let mut pc = capyio_testkit::windows_node();
    let (capability_id, port_id) = office_mode::sink_ids();
    let sink = PortRef {
        node_id: tablet.id,
        capability_id,
        port_id,
    };
    let (capability_id, port_id) = office_mode::projection(sink);
    let source = PortRef {
        node_id: pc.id,
        capability_id,
        port_id,
    };
    let m = OfficeMode {
        width: 2560,
        height: 1600,
        refresh_millihz: 120000,
        scale_percent: 200,
        codec: OfficeCodec::Hevc,
        chroma444: false,
    };
    for (n, endpoint, direction) in [
        (&mut pc, source, PortDirection::Source),
        (&mut tablet, sink, PortDirection::Sink),
    ] {
        let adapter = office_mode::adapter();
        n.add_adapter(adapter.clone()).unwrap();
        let c = office_mode::capability(
            (endpoint.capability_id, endpoint.port_id),
            direction,
            &[m, m.transposed()],
        )
        .unwrap();
        n.replace_adapter_catalog(adapter.id, vec![c]).unwrap();
    }
    let mut runtime = NodeRuntime::new(tablet).unwrap();
    runtime.register_peer(pc, true).unwrap();
    let session = runtime.open_session(source.node_id).unwrap();
    let r = PreemptRoute {
        operation_id: MessageId::new(),
        new_route_id: RouteId::new(),
        owner_port: sink,
        expected_owner_fence: 0,
        expected_new_route_epoch: 0,
        trigger: IntentTrigger::Manual,
    };
    let intent = RouteIntent {
        source,
        sink,
        profile: ProfileId::display_frames_v1(),
        restore: RestorePolicy::ManualOnly,
    };
    let p = PersonalPolicy {
        trusted_personal: true,
        published: true,
        restore: RestorePolicy::ManualOnly,
    };
    assert_eq!(
        runtime
            .prepare_personal_offer(session, r, &intent, p, 1)
            .outcome,
        PreemptOutcome::Prepared
    );
    assert_eq!(
        runtime.commit_preempt(session, r, p, 1).outcome,
        PreemptOutcome::Committed
    );
    let id = r.new_route_id;
    let claim = *runtime.route_port_lease_claim(id, sink).unwrap();
    let fence = runtime.owner_fence(sink);
    for (old, wanted) in [(1, m.transposed()), (2, m)] {
        runtime.activate_route(id).unwrap();
        let next = runtime
            .rotate_personal_display(session, id, old, 2)
            .unwrap();
        assert_eq!(
            (next.id, next.epoch, next.selected_format),
            (id, old + 1, Some(wanted.format()))
        );
        assert_eq!(runtime.owner_fence(sink), fence);
        assert_eq!(runtime.route_port_lease_claim(id, sink), Some(&claim));
        assert!(
            runtime
                .rotate_personal_display(session, id, old, 2)
                .is_err()
        );
    }
    assert!(
        runtime
            .rotate_personal_display(session, id, 3, claim.expires_at_ms)
            .is_err()
    );
}
