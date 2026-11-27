use crate::{
    ProtocolError,
    v2::{self, envelope::Transport},
};
use prost::Message;
use std::collections::BTreeSet;
fn uuid(v: &[u8]) -> bool {
    v.len() == 16 && v != [0; 16]
}
fn endpoint(e: &v2::Endpoint) -> bool {
    uuid(&e.node) && uuid(&e.port) && uuid(&e.capability)
}
fn label(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && !s.chars().any(char::is_control)
}
fn binding(b: &v2::StreamBinding) -> bool {
    uuid(&b.route)
        && uuid(&b.stream)
        && b.epoch != 0
        && b.source.as_ref().is_some_and(endpoint)
        && b.sink.as_ref().is_some_and(endpoint)
        && b.source.as_ref().unwrap().node != b.sink.as_ref().unwrap().node
        && label(&b.profile)
        && b.profile_major != 0
        && label(&b.format)
        && (b.format_parameters.is_empty()
            || (b.profile == "capyio.display.frames"
                && b.profile_major == 1
                && b.format_parameters.len() <= 16
                && b.format_parameters
                    .iter()
                    .all(|p| label(&p.key) && label(&p.value))
                && b.format_parameters
                    .windows(2)
                    .all(|pair| pair[0].key < pair[1].key)))
        && label(&b.qos)
        && matches!(b.delivery, 1 | 2)
}
fn open(o: &v2::StreamOpen) -> bool {
    o.receive_handle != 0 && o.binding.as_ref().is_some_and(binding)
}
pub fn validate_transport(e: &v2::Envelope) -> Result<(), ProtocolError> {
    let ok = e.major == 2
        && e.control_payload.is_empty()
        && uuid(&e.session_id)
        && uuid(&e.message_id)
        && e.encoded_len() <= 8192
        && match &e.transport {
            Some(Transport::StreamOpen(o)) => open(o),
            Some(Transport::StreamAccept(a)) => {
                a.receive_handle != 0 && a.open.as_ref().is_some_and(open)
            }
            Some(Transport::PathOffer(o)) => {
                let mut ids = BTreeSet::new();
                o.probe_handle != 0
                    && o.probe_generation != 0
                    && o.usb_role <= 2
                    && (!o.android_dials || (o.usb_role == 1 && o.usb_ready))
                    && o.paths.len() <= 8
                    && o.paths.iter().all(|p| {
                        let ip = match p.address.as_slice() {
                            [a, b, c, d] => std::net::IpAddr::V4([*a, *b, *c, *d].into()),
                            s if s.len() == 16 => {
                                std::net::IpAddr::V6(<[u8; 16]>::try_from(s).unwrap().into())
                            }
                            _ => return false,
                        };
                        (1..=65535).contains(&p.port)
                            && p.id != 0
                            && ids.insert(p.id)
                            && matches!(p.bearer, 1..=4)
                            && matches!(p.carrier, 1 | 2)
                            && !ip.is_multicast()
                            && !ip.is_unspecified()
                            && (p.bearer != 1 || (p.carrier == 2 && ip.is_loopback()))
                    })
            }
            Some(Transport::PathSwitch(s)) => {
                s.revision != 0 && s.path != 0 && s.binding.as_ref().is_some_and(binding)
            }
            Some(Transport::KeyUpdate(k)) => {
                k.generation >= 2
                    && !(k.request && k.acknowledgement)
                    && k.binding.as_ref().is_some_and(binding)
            }
            Some(Transport::TouchpadUse(r)) => {
                uuid(&r.operation)
                    && match r.action {
                        1..=4 => r.detail.is_empty(),
                        5 => !r.detail.is_empty() && r.detail.len() <= 1024,
                        _ => false,
                    }
            }
            Some(Transport::CameraControl(c)) => c.valid(),
            Some(Transport::DisplayUseRequest(r)) => {
                (uuid(&r.operation) || (!r.cancel && r.operation.is_empty()))
                    && ((r.width, r.height, r.refresh_millihz) == (0, 0, 0)
                        || ((2..=4096).contains(&r.width)
                            && (2..=4096).contains(&r.height)
                            && r.width.min(r.height) <= 2160
                            && (60_000..=120_000).contains(&r.refresh_millihz)))
            }
            Some(Transport::DisplayQuarterTurn(t)) => {
                uuid(&t.route) && (1..u64::MAX).contains(&t.prior_epoch)
            }
            Some(Transport::PreemptRoute(r)) => {
                uuid(&r.operation)
                    && uuid(&r.new_route)
                    && r.owner_port.as_ref().is_some_and(endpoint)
                    && r.source.as_ref().is_some_and(endpoint)
                    && r.sink.as_ref().is_some_and(endpoint)
                    && (r.owner_port == r.source || r.owner_port == r.sink)
                    && r.source
                        .as_ref()
                        .zip(r.sink.as_ref())
                        .is_some_and(|(a, b)| a.node != b.node)
                    && matches!(r.trigger, 1..=5)
                    && label(&r.profile)
                    && (1..=65535).contains(&r.profile_major)
            }
            Some(Transport::PreemptResult(r)) => {
                uuid(&r.operation)
                    && uuid(&r.new_route)
                    && r.owner_port.as_ref().is_some_and(endpoint)
                    && matches!(r.outcome, 1..=6)
                    && if r.outcome == 2 {
                        r.new_route_epoch.is_some_and(|e| e > 0)
                            && r.owner_fence > 0
                            && r.grant_expires_at_ms.is_some_and(|t| t > 0)
                    } else {
                        r.new_route_epoch.is_none() && r.grant_expires_at_ms.is_none()
                    }
            }
            None => false,
        };
    ok.then_some(()).ok_or(ProtocolError::InvalidRouteControl(
        "invalid v2 transport message",
    ))
}

impl v2::CameraControl {
    pub fn valid(&self) -> bool {
        uuid(&self.route)
            && uuid(&self.port)
            && uuid(&self.request)
            && self.epoch > 0
            && match self.result {
                0 => self.max_zoom_milli == 0,
                1 | 2 => (1000..=1_000_000).contains(&self.max_zoom_milli),
                _ => false,
            }
            && match self.kind {
                1 => (1..=4).contains(&self.value),
                2 => matches!(self.value, 0 | 90 | 180 | 270),
                3 | 5 | 6 | 7 => self.value <= 1,
                4 => (1000..=1_000_000).contains(&self.value),
                8 => self.value == 0,
                9 => matches!(self.value, 720 | 1080),
                _ => false,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn touchpad_intents_require_an_operation_and_bounded_result() {
        let valid = |operation: Vec<u8>, action, detail: &str| {
            validate_transport(&v2::Envelope {
                major: 2,
                session_id: vec![1; 16],
                message_id: vec![2; 16],
                transport: Some(Transport::TouchpadUse(v2::TouchpadUse {
                    operation,
                    action,
                    detail: detail.into(),
                })),
                ..Default::default()
            })
            .is_ok()
        };
        assert!(valid(vec![3; 16], 1, ""));
        assert!(valid(vec![3; 16], 2, ""));
        assert!(!valid(vec![0; 16], 1, ""));
        assert!(!valid(vec![3; 16], 0, ""));
        assert!(!valid(vec![3; 16], 2, "pretend success"));
        assert!(valid(vec![3; 16], 5, "personal trust required"));
        assert!(!valid(vec![3; 16], 5, &"x".repeat(1025)));
    }
    #[test]
    fn camera_controls_require_scoped_identity_and_bounded_values() {
        let mut command = v2::CameraControl {
            route: vec![1; 16],
            request: vec![2; 16],
            port: vec![3; 16],
            epoch: 4,
            ..Default::default()
        };
        for (kind, valid, invalid) in [
            (1, 4, 5),
            (2, 270, 360),
            (3, 1, 2),
            (4, 1200, 999),
            (5, 0, 2),
            (6, 1, 2),
            (7, 1, 2),
            (9, 1080, 480),
            (8, 0, 1),
        ] {
            command.kind = kind;
            command.value = valid;
            assert!(command.valid());
            command.value = invalid;
            assert!(!command.valid());
        }
        command.value = 0;
        command.result = 1;
        assert!(!command.valid());
        command.max_zoom_milli = 6000;
        assert!(command.valid());
        command.epoch = 0;
        assert!(!command.valid());
        command.epoch = 1;
        command.port.clear();
        assert!(!command.valid());
    }

    #[test]
    fn display_parameters_are_bound_in_order_and_legacy_empty_bindings_round_trip() {
        let endpoint = |v| {
            Some(v2::Endpoint {
                node: vec![v; 16],
                capability: vec![1; 16],
                port: vec![3; 16],
            })
        };
        let mut b = v2::StreamBinding {
            route: vec![2; 16],
            stream: vec![3; 16],
            epoch: 4,
            source: endpoint(1),
            sink: endpoint(2),
            profile: "capyio.display.frames".into(),
            profile_major: 1,
            format: "packed-raw-display-v1".into(),
            qos: "interactive".into(),
            delivery: 1,
            format_parameters: vec![],
        };
        assert!(binding(&b));
        for (key, value) in [("height", "1600"), ("width", "2560")] {
            b.format_parameters.push(v2::FormatParameter {
                key: key.into(),
                value: value.into(),
            });
        }
        assert!(binding(&b));
        assert_eq!(
            v2::StreamBinding::decode(b.encode_to_vec().as_slice()).unwrap(),
            b
        );
        b.format_parameters.reverse();
        assert!(!binding(&b));
        b.format_parameters[1].key = b.format_parameters[0].key.clone();
        assert!(!binding(&b));
        b.format_parameters.pop();
        b.profile = "capyio.audio.frames".into();
        assert!(!binding(&b));
    }
    #[test]
    fn transport_oneof_tags_and_path_offer_wire_vector() {
        let tags = [
            (Transport::StreamOpen(Default::default()), 0x9a),
            (Transport::StreamAccept(Default::default()), 0xa2),
            (Transport::PathOffer(Default::default()), 0xaa),
            (Transport::PathSwitch(Default::default()), 0xb2),
            (Transport::KeyUpdate(Default::default()), 0xba),
        ];
        for (message, tag) in tags {
            let e = v2::Envelope {
                transport: Some(message),
                ..Default::default()
            };
            assert_eq!(e.encode_to_vec(), [tag, 4, 0]);
        }
        let p = v2::PathOffer {
            paths: vec![v2::Path {
                id: 3,
                bearer: 2,
                carrier: 1,
                address: vec![10, 0, 0, 2],
                port: 128,
            }],
            probe_handle: 1,
            probe_generation: 1,
            ..Default::default()
        };
        let golden = [
            10, 15, 8, 3, 16, 2, 24, 1, 34, 4, 10, 0, 0, 2, 40, 128, 1, 17, 1, 0, 0, 0, 0, 0, 0, 0,
            48, 1,
        ];
        assert_eq!(p.encode_to_vec(), golden);
        let envelope = |o| v2::Envelope {
            major: 2,
            session_id: vec![1; 16],
            message_id: vec![2; 16],
            transport: Some(Transport::PathOffer(o)),
            ..Default::default()
        };
        assert!(validate_transport(&envelope(p.clone())).is_ok());
        let mut bad = p;
        bad.paths.push(bad.paths[0].clone());
        assert!(validate_transport(&envelope(bad)).is_err());
    }
}
