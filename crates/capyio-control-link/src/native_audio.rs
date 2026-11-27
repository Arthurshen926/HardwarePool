use std::net::{IpAddr, Ipv4Addr};

use capyio_core::{AuthorizationState, FormatDescriptor, RouteId, SessionId, StreamId};
use capyio_protocol::{
    NativeAudioDataOffer, NativeAudioEndpoint, NativeAudioPreset, ValidatedRouteStatus,
};
use capyio_runtime::NodeRuntime;

use crate::{CatalogControlLink, CatalogLinkError, Channel};

fn trusted_audio_ipv4(ip: IpAddr) -> Result<Ipv4Addr, CatalogLinkError> {
    if let IpAddr::V4(ip) = ip {
        let [first, second, _, _] = ip.octets();
        if ip.is_private() || (first == 100 && (64..=127).contains(&second)) {
            return Ok(ip);
        }
    }
    Err(CatalogLinkError::NativeAudioNotReady(
        "native audio requires trusted private or shared-overlay IPv4",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_private_and_shared_overlay_ipv4_only() {
        for address in [
            "10.12.3.4",
            "172.16.0.9",
            "172.31.9.2",
            "192.168.20.8",
            "100.64.0.1",
            "100.127.255.254",
        ] {
            assert_eq!(
                trusted_audio_ipv4(address.parse().unwrap())
                    .unwrap()
                    .to_string(),
                address
            );
        }
        for address in [
            "100.63.255.254",
            "100.128.0.1",
            "172.32.0.1",
            "8.8.8.8",
            "127.0.0.1",
            "0.0.0.0",
            "169.254.0.1",
            "224.0.0.1",
            "::1",
            "::ffff:192.168.20.8",
        ] {
            assert!(
                trusted_audio_ipv4(address.parse().unwrap()).is_err(),
                "{address}"
            );
        }
    }
}

/// Ephemeral preparation result. Not an authorization token: the owner must
/// revalidate before starting/restarting and supervise lease loss/disconnect.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeAudioWorkerPreparation {
    pub session_id: SessionId,
    pub route_id: RouteId,
    pub stream_id: StreamId,
    pub epoch: u32,
    pub local_port: u16,
    pub peer_port: u16,
    pub local_endpoint: NativeAudioEndpoint,
    pub preset: NativeAudioPreset,
    pub authorization_expires_at_ms: u64,
    pub local_lease_expires_at_ms: u64,
}

impl CatalogControlLink {
    /// Actual local and peer addresses of the authenticated socket for this
    /// Session. An audio offer can supply only the UDP port.
    pub fn native_audio_ipv4_endpoints(&self) -> Result<(Ipv4Addr, Ipv4Addr), CatalogLinkError> {
        let (local, peer) = match self.channel.as_ref().ok_or(CatalogLinkError::Closed)? {
            Channel::Dialed(channel) => channel.socket_addrs()?,
            Channel::Accepted(channel) => channel.socket_addrs()?,
        };
        if self.encrypted_media()
            && let (IpAddr::V4(a), IpAddr::V4(b)) = (local.ip(), peer.ip())
        {
            return Ok((a, b));
        }
        Ok((
            trusted_audio_ipv4(local.ip())?,
            trusted_audio_ipv4(peer.ip())?,
        ))
    }

    /// Check a fresh runtime snapshot and reciprocal offers before opening a
    /// worker. This neither sends data nor marks a Route Active. Peer IP must
    /// still be taken from this authenticated connection, never offer metadata.
    pub fn prepare_native_audio_worker(
        &self,
        runtime: &NodeRuntime,
        route_id: RouteId,
        local: NativeAudioDataOffer,
        remote: &ValidatedRouteStatus,
        trusted_lab_confirmed: bool,
        now_ms: u64,
    ) -> Result<NativeAudioWorkerPreparation, CatalogLinkError> {
        self.validate_runtime(runtime)?;
        let reject = CatalogLinkError::NativeAudioNotReady;
        if remote.route.id != route_id {
            return Err(reject("audio reply belongs to another Route"));
        }
        if !self.encrypted_media() && !trusted_lab_confirmed {
            return Err(reject("native UDP requires explicit trusted-lab policy"));
        }
        let peer = remote
            .native_audio_data
            .as_deref()
            .copied()
            .ok_or_else(|| reject("peer did not return an audio endpoint"))?;
        if !self.encrypted_media() && (local.adaptive_opus || peer.adaptive_opus) {
            return Err(reject("adaptive coding requires CDP1"));
        }
        let route = runtime.route(remote.route.id)?;
        for (matches, reason) in [
            (
                route.session_id == self.session_id()
                    && remote.session_id == self.session_id()
                    && remote.route.session_id == route.session_id,
                "audio offer session mismatch",
            ),
            (
                route.source == remote.route.source,
                "audio offer Source mismatch",
            ),
            (route.sink == remote.route.sink, "audio offer Sink mismatch"),
            (
                route.profile == remote.route.profile,
                "audio offer profile mismatch",
            ),
            (
                route.backend == remote.route.backend,
                "audio offer backend mismatch",
            ),
            (
                route.epoch == remote.route.epoch,
                "audio offer epoch mismatch",
            ),
            (
                route.authorization == remote.route.authorization,
                "audio offer finite grant mismatch",
            ),
            (
                local.stream_id == peer.stream_id,
                "audio offer Stream mismatch",
            ),
            (
                local.endpoint != peer.endpoint,
                "audio offer endpoint direction mismatch",
            ),
            (local.preset == peer.preset, "audio offer preset mismatch"),
            (
                local.owner(route) == self.local_node_id && peer.owner(route) == self.peer_node_id,
                "audio offer owner mismatch",
            ),
        ] {
            if !matches {
                return Err(reject(reason));
            }
        }
        // Reuse the closed protocol contract for profile/state/backend/bounds.
        capyio_protocol::encode_route_status_with_native_audio_data(
            route.session_id,
            route,
            local,
        )?;
        capyio_protocol::encode_route_status_with_native_audio_data(
            route.session_id,
            &remote.route,
            peer,
        )?;
        let exact_format = Some(FormatDescriptor::new(local.preset.format_name()));
        if route.selected_format != exact_format
            || remote.route.selected_format != exact_format
            || route.selected_qos_mode.is_none()
            || route.selected_qos_mode != remote.route.selected_qos_mode
        {
            return Err(reject("audio format or QoS was not negotiated exactly"));
        }
        let AuthorizationState::Authorized {
            expires_at_ms: Some(expiry),
        } = route.authorization
        else {
            return Err(reject("audio grant must be finite"));
        };
        if expiry <= now_ms {
            return Err(reject("audio grant expired"));
        }
        let port = match local.endpoint {
            NativeAudioEndpoint::Source => route.source,
            NativeAudioEndpoint::Sink => route.sink,
        };
        let claim = runtime
            .route_port_lease_claim(route.id, port)
            .ok_or_else(|| reject("local audio Port lease is missing"))?;
        if claim.session_id != route.session_id
            || claim.route_id != route.id
            || claim.port != port
            || claim.expires_at_ms <= now_ms
            || claim.expires_at_ms > expiry
        {
            return Err(reject("local audio Port lease is invalid or expired"));
        }
        Ok(NativeAudioWorkerPreparation {
            session_id: route.session_id,
            route_id: route.id,
            stream_id: local.stream_id,
            epoch: route.epoch as u32,
            local_port: local.port,
            peer_port: peer.port,
            local_endpoint: local.endpoint,
            preset: local.preset,
            authorization_expires_at_ms: expiry,
            local_lease_expires_at_ms: claim.expires_at_ms,
        })
    }
}
