//! Outbound authenticated connections owned by the process host.
use super::*;

pub(crate) fn install_local_catalogs(runtime: &mut NodeRuntime) -> Result<(), String> {
    #[cfg(windows)]
    {
        let (adapter, caps) = capyio_edge_kvm::catalog::catalog(true, true, true);
        runtime
            .register_adapter_catalog(runtime.snapshot().local_node.id, adapter, caps)
            .map_err(|e| e.to_string())?;
    }
    touchpad_data::install_catalog(runtime)?;
    controller_workflow::install_catalog(runtime)?;
    native_audio_route::install_catalog(runtime)?;
    camera_route::install_catalog(runtime)
}

impl DesktopHost {
    pub fn resolve_resource_request(
        &self,
        route_id: String,
        allow: bool,
        remember: bool,
    ) -> Result<(), String> {
        let route = RouteId::from_str(&route_id).map_err(|e| e.to_string())?;
        let request = controller_control::pending()?
            .into_iter()
            .find(|r| r.route_id == route)
            .ok_or("资源请求已结束")?;
        let (reply, receive) = mpsc::channel();
        {
            let links = self
                .control_links
                .lock()
                .map_err(|_| "control links lock poisoned")?;
            let link = links.get(&request.peer_node_id).ok_or("节点已断开")?;
            link.commands
                .try_send(ControlLinkCommand::ResolveController {
                    route,
                    allow,
                    remember,
                    reply,
                })
                .map_err(|_| "控制连接正忙，请稍后重试")?;
        }
        receive
            .recv_timeout(Duration::from_secs(20))
            .map_err(|_| "资源授权请求超时")?
    }

    pub fn get_paired_peers(&self) -> Result<Vec<UiPairedPeer>, String> {
        let mut control = self
            .control_plane
            .lock()
            .map_err(|_| "control-plane state lock poisoned")?;
        control.refresh_pairing_directory()?;
        Ok(paired_peer_metadata(&control))
    }

    pub fn check_paired_credential(&self, request: PeerControlRequest) -> Result<(), String> {
        let peer_id = NodeId::from_str(&request.node_id)
            .map_err(|_| "peer Node ID must be a canonical UUID".to_owned())?;
        let (store, handle) = {
            let mut control = self
                .control_plane
                .lock()
                .map_err(|_| "control-plane state lock poisoned".to_owned())?;
            control.refresh_pairing_directory()?;
            let peer = control
                .paired_peers
                .peers()
                .find(|peer| peer.node_id == peer_id && matches!(peer.state, PairingState::Active))
                .ok_or("selected peer is not actively paired")?;
            (
                control
                    .pairing_store
                    .clone()
                    .ok_or("pairing store is unavailable")?,
                peer.credential_handle.clone(),
            )
        };
        verify_credential_readable(&store, &handle)
    }

    pub fn get_discovery_candidates(&self) -> Result<Vec<UiDiscoveryCandidate>, String> {
        let mut control = self
            .control_plane
            .lock()
            .map_err(|_| "control-plane state lock poisoned")?;
        let now_ms = u64::try_from(control.clock.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(discovery_candidates(&mut control, now_ms))
    }

    pub fn get_paired_listener_status(&self) -> Result<Option<UiPairedListenerStatus>, String> {
        Ok(Some(UiPairedListenerStatus {
            node_id: String::new(),
            bind_host: self.mesh.address.ip().to_string(),
            port: self.mesh.address.port(),
        }))
    }
    pub fn connect_discovered_peer_blocking(
        &self,
        request: PeerControlRequest,
    ) -> Result<(), String> {
        self.mesh.connect_now(
            request.node_id.parse().map_err(|_| "invalid Node ID")?,
            None,
        )
    }
    pub fn connect_paired_peer_at_blocking(
        &self,
        request: ManualPeerControlRequest,
    ) -> Result<(), String> {
        let host: IpAddr = request.host.parse().map_err(|_| "invalid numeric IP")?;
        if request.port == 0 || host.is_multicast() || host.is_unspecified() {
            return Err("invalid manual endpoint".into());
        }
        self.mesh.connect_now(
            request.node_id.parse().map_err(|_| "invalid Node ID")?,
            Some(SocketAddr::new(host, request.port)),
        )
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn retired_display_is_absent_even_when_all_available_sources_are_selected() {
        let state = DesktopNodeState::with_local_identity(NodeId::new()).unwrap();
        let local = state.runtime.snapshot().local_node;
        let selected = local
            .capabilities
            .values()
            .filter(|cap| {
                cap.availability != Availability::Offline
                    && cap
                        .ports
                        .values()
                        .any(|port| port.direction == PortDirection::Source)
            })
            .map(|cap| cap.id)
            .collect();
        let published = project_publication_catalog(&local, &selected).unwrap();
        let game_stream = capyio_core::FormatDescriptor::new("gamestream-h264-sdr-v1");
        assert!(
            published
                .capabilities
                .values()
                .flat_map(|cap| cap.ports.values())
                .all(|port| !port.formats.contains(&game_stream))
        );
    }
}
