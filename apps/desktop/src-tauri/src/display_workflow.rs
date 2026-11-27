//! Office display route commands and exact receiver capabilities.
use capyio_core::{Availability, NodeId, PortDirection, ProfileId};
use capyio_display_transport::office_mode::{self, OfficeMode};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct DisplayIntent {
    pub peer_node_id: NodeId,
    pub width: u32,
    pub height: u32,
    pub refresh_millihertz: u32,
    pub bitrate_kbps: u32,
    pub automatic: Option<bool>,
    #[serde(default)]
    pub mirror: bool,
}
pub(crate) fn modes(n: &capyio_core::NodeDescriptor) -> Vec<OfficeMode> {
    let (cap, port) = office_mode::sink_ids();
    let Some(capability) = n.capabilities.get(&cap) else {
        return vec![];
    };
    if capability.adapter_instance_id != office_mode::adapter().id
        || !matches!(
            capability.availability,
            Availability::Available | Availability::Busy
        )
    {
        return vec![];
    }
    let native = native_dimensions(n);
    capability
        .ports
        .get(&port)
        .filter(|p| {
            p.direction == PortDirection::Sink
                && matches!(p.availability, Availability::Available | Availability::Busy)
        })
        .into_iter()
        .flat_map(|p| &p.formats)
        .filter_map(|f| OfficeMode::parse(&ProfileId::display_frames_v1(), f))
        .filter(|m| native.is_none_or(|(w, h)| w.cmp(&h) == m.width.cmp(&m.height)))
        .collect()
}

pub(super) fn native_dimensions(n: &capyio_core::NodeDescriptor) -> Option<(u32, u32)> {
    let metadata = &n.capabilities.get(&office_mode::sink_ids().0)?.metadata;
    Some((
        metadata.get("native_width")?.parse().ok()?,
        metadata.get("native_height")?.parse().ok()?,
    ))
}
/// Older peers can still send status for the retired, unpublished source.
pub(super) fn retired_route(route: &capyio_core::Route) -> bool {
    route.source.capability_id == "7d5ad480-23d8-4aac-9ea9-8e18672a7221".parse().unwrap()
        && route.source.port_id == "7d5ad480-23d8-4aac-9ea9-8e18672a7222".parse().unwrap()
}
