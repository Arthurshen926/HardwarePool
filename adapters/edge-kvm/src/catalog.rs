use capyio_core::*;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Kind {
    Pointer,
    Keyboard,
    Clipboard,
}
impl Kind {
    pub fn profile(self) -> ProfileId {
        match self {
            Self::Pointer => ProfileId::pointer_events_v1(),
            Self::Keyboard => ProfileId::key_events_v1(),
            Self::Clipboard => ProfileId::new("capyio.data.bytes", 1),
        }
    }
    pub fn format(self) -> &'static str {
        match self {
            Self::Pointer => "edge-pointer-v1",
            Self::Keyboard => "edge-key-v1",
            Self::Clipboard => "clipboard-v1",
        }
    }
    pub fn ids(self, source: bool) -> (CapabilityId, PortId) {
        let base = 0x84f4d85e_0c83_44b9_aba2_e5fe84f10000u128;
        let tag = match self {
            Self::Pointer => 0x10,
            Self::Keyboard => 0x20,
            Self::Clipboard => 0x30,
        } + if source { 4 } else { 0 };
        let id = |n: u128| format!("{:032x}", base + tag + n);
        (id(1).parse().unwrap(), id(2).parse().unwrap())
    }
    pub fn of(port: PortRef, source: bool, profile: &ProfileId) -> Option<Self> {
        [Self::Pointer, Self::Keyboard, Self::Clipboard]
            .into_iter()
            .find(|k| {
                k.ids(source) == (port.capability_id, port.port_id) && k.profile() == *profile
            })
    }
}
pub fn catalog(
    source_input: bool,
    sink_input: bool,
    clipboard: bool,
) -> (AdapterInstanceDescriptor, Vec<CapabilityDescriptor>) {
    let id = "84f4d85e-0c83-44b9-aba2-e5fe84f10000".parse().unwrap();
    let mut caps = Vec::new();
    for kind in [Kind::Keyboard, Kind::Pointer, Kind::Clipboard] {
        for source in [false, true] {
            if !(if kind == Kind::Clipboard {
                clipboard
            } else if source {
                source_input
            } else {
                sink_input
            }) {
                continue;
            }
            let (cap, port) = kind.ids(source);
            let (class, name) = match kind {
                Kind::Keyboard => (CapabilityClass::Keyboard, "键盘"),
                Kind::Pointer => (CapabilityClass::Pointer, "鼠标"),
                Kind::Clipboard => (CapabilityClass::Bridge, "剪贴板"),
            };
            let label = format!("{name} · {}", if source { "发送" } else { "接收" });
            let p = PortDescriptor {
                id: port,
                capability_id: cap,
                display_name: label.clone(),
                direction: if source {
                    PortDirection::Source
                } else {
                    PortDirection::Sink
                },
                profile: kind.profile(),
                schema_id: None,
                formats: vec![FormatDescriptor::new(kind.format())],
                qos_modes: BTreeSet::from([QosMode::Interactive]),
                clock_domain: None,
                availability: Availability::Available,
                permission_requirement: PermissionRequirement::UserConfirmation,
                interoperability_mode: InteroperabilityMode::StandardPort,
            };
            caps.push(CapabilityDescriptor {
                id: cap,
                adapter_instance_id: id,
                display_name: label,
                class,
                availability: Availability::Available,
                permission_requirement: p.permission_requirement,
                metadata: BTreeMap::new(),
                ports: BTreeMap::from([(port, p)]),
            });
        }
    }
    (
        AdapterInstanceDescriptor {
            id,
            adapter_type: "dev.capyio.edge-kvm".into(),
            display_name: "Edge Flow".into(),
            deployment_mode: AdapterDeploymentMode::InProcess,
            version: "1".into(),
            state: AdapterState::Ready,
            health: AdapterHealth::Unknown,
            owned_capabilities: BTreeSet::new(),
            supported_route_modes: BTreeSet::from([RouteBackend::CapyDataPlane]),
        },
        caps,
    )
}
