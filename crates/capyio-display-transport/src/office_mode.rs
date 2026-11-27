use crate::office_video::OfficeCodec;
use capyio_core::{
    AdapterDeploymentMode, AdapterHealth, AdapterInstanceDescriptor, AdapterInstanceId,
    AdapterState, Availability, CapabilityClass, CapabilityDescriptor, CapabilityId,
    InteroperabilityMode, PermissionRequirement, PortDescriptor, PortDirection, PortId, PortRef,
    QosMode, RouteBackend,
};
use capyio_core::{FormatDescriptor, ProfileId};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub fn adapter() -> AdapterInstanceDescriptor {
    AdapterInstanceDescriptor {
        id: AdapterInstanceId::from(Uuid::from_u128(0x5d2d6763_c90b_45b4_b484_6999854ed8c0)),
        adapter_type: "dev.capyio.office-display".into(),
        display_name: "Office display".into(),
        deployment_mode: AdapterDeploymentMode::InProcess,
        version: "1".into(),
        state: AdapterState::Ready,
        health: AdapterHealth::Unknown,
        owned_capabilities: BTreeSet::new(),
        supported_route_modes: BTreeSet::from([RouteBackend::AdapterManaged]),
    }
}
/// Each physical Sink has its own stable projected Source. Independent Routes can
/// acquire exclusive leases without competing for the same local Port.
pub fn projection(remote: PortRef) -> (CapabilityId, PortId) {
    project(remote, b"CapyIO office display projection 1")
}
pub fn mirror_projection(remote: PortRef) -> (CapabilityId, PortId) {
    project(remote, b"CapyIO picker mirror projection 1")
}
pub fn mirror_adapter() -> AdapterInstanceDescriptor {
    AdapterInstanceDescriptor {
        id: Uuid::from_u128(0x5d2d6763_c90b_45b4_b484_6999854ed8c3).into(),
        adapter_type: "dev.capyio.picker-mirror".into(),
        display_name: "Selected desktop capture".into(),
        ..adapter()
    }
}
fn project(remote: PortRef, domain: &[u8]) -> (CapabilityId, PortId) {
    let mut hash = Sha256::new();
    hash.update(domain);
    for uuid in [
        remote.node_id.as_uuid(),
        remote.capability_id.as_uuid(),
        remote.port_id.as_uuid(),
    ] {
        hash.update(uuid.as_bytes());
    }
    let digest = hash.finalize();
    (
        Uuid::from_bytes(digest[..16].try_into().unwrap()).into(),
        Uuid::from_bytes(digest[16..].try_into().unwrap()).into(),
    )
}
pub fn sink_ids() -> (CapabilityId, PortId) {
    (
        Uuid::from_u128(0x5d2d6763_c90b_45b4_b484_6999854ed8c1).into(),
        Uuid::from_u128(0x5d2d6763_c90b_45b4_b484_6999854ed8c2).into(),
    )
}
pub fn capability(
    ids: (CapabilityId, PortId),
    direction: PortDirection,
    modes: &[OfficeMode],
) -> Option<CapabilityDescriptor> {
    if modes.is_empty() || modes.len() > 32 || modes.iter().any(|m| !m.valid()) {
        return None;
    }
    let (id, port) = ids;
    let name = match direction {
        PortDirection::Source => "Extended display",
        PortDirection::Sink => "Display receiver",
        _ => return None,
    };
    Some(CapabilityDescriptor {
        id,
        adapter_instance_id: adapter().id,
        display_name: name.into(),
        class: CapabilityClass::Display,
        availability: Availability::Available,
        permission_requirement: PermissionRequirement::UserConfirmation,
        metadata: BTreeMap::new(),
        ports: BTreeMap::from([(
            port,
            PortDescriptor {
                id: port,
                capability_id: id,
                display_name: name.into(),
                direction,
                profile: ProfileId::display_frames_v1(),
                schema_id: None,
                formats: modes.iter().map(|m| m.format()).collect(),
                qos_modes: BTreeSet::from([QosMode::Interactive]),
                clock_domain: None,
                availability: Availability::Available,
                permission_requirement: PermissionRequirement::UserConfirmation,
                interoperability_mode: InteroperabilityMode::AdapterManaged,
            },
        )]),
    })
}

/// One exact office presentation format. Mode rates are never rounded during negotiation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OfficeMode {
    pub width: u32,
    pub height: u32,
    pub refresh_millihz: u32,
    pub scale_percent: u32,
    pub codec: OfficeCodec,
    pub chroma444: bool,
}
impl OfficeMode {
    pub fn valid(self) -> bool {
        self.width.min(self.height) >= 2
            && self.width.max(self.height) <= 4096
            && self.width.min(self.height) <= 2160
            && (60_000..=120_000).contains(&self.refresh_millihz)
            && (100..=300).contains(&self.scale_percent)
            && (self.chroma444 || (self.width.is_multiple_of(2) && self.height.is_multiple_of(2)))
    }
    pub fn format(self) -> FormatDescriptor {
        let mut f = FormatDescriptor::new("office-display-v1");
        for (k, v) in [
            (
                "codec",
                match self.codec {
                    OfficeCodec::Avc => "avc",
                    OfficeCodec::Hevc => "hevc",
                }
                .to_owned(),
            ),
            (
                "chroma",
                if self.chroma444 { "444" } else { "420" }.to_owned(),
            ),
            ("width", self.width.to_string()),
            ("height", self.height.to_string()),
            ("refresh_millihz", self.refresh_millihz.to_string()),
            ("scale_percent", self.scale_percent.to_string()),
        ] {
            f.parameters.insert(k.into(), v);
        }
        f
    }
    pub fn parse(profile: &ProfileId, f: &FormatDescriptor) -> Option<Self> {
        if *profile != ProfileId::display_frames_v1()
            || f.id != "office-display-v1"
            || f.parameters.len() != 6
        {
            return None;
        }
        let p = &f.parameters;
        let mode = Self {
            width: p.get("width")?.parse().ok()?,
            height: p.get("height")?.parse().ok()?,
            scale_percent: p.get("scale_percent")?.parse().ok()?,
            refresh_millihz: p.get("refresh_millihz")?.parse().ok()?,
            codec: match p.get("codec")?.as_str() {
                "avc" => OfficeCodec::Avc,
                "hevc" => OfficeCodec::Hevc,
                _ => return None,
            },
            chroma444: match p.get("chroma")?.as_str() {
                "444" => true,
                "420" => false,
                _ => return None,
            },
        };
        (mode.valid() && mode.format() == *f).then_some(mode)
    }
    pub fn transposed(self) -> Self {
        Self {
            width: self.height,
            height: self.width,
            ..self
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn negotiated_modes_round_trip_without_losing_rate_or_swapping_codec() {
        let mode = OfficeMode {
            width: 2560,
            height: 1600,
            scale_percent: 200,
            refresh_millihz: 119880,
            codec: OfficeCodec::Hevc,
            chroma444: true,
        };
        let profile = ProfileId::display_frames_v1();
        for m in [mode, mode.transposed()] {
            assert_eq!(OfficeMode::parse(&profile, &m.format()), Some(m));
        }
        let mut bad = mode.format();
        bad.parameters.insert("chroma".into(), "422".into());
        assert!(OfficeMode::parse(&profile, &bad).is_none());
    }
}
