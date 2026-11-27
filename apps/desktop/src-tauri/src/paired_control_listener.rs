use std::{
    collections::BTreeSet,
    net::{IpAddr, SocketAddr, TcpListener},
    str::FromStr,
    thread,
    time::{Duration, Instant},
};

use capyio_control_link::CatalogControlLink;
#[cfg(test)]
use capyio_control_tls::{AuthenticatedControlServer, ControlTlsError};
use capyio_core::NodeId;
use capyio_pairing::PairingState;
use capyio_runtime::NodeRuntime;
use capyio_windows_pairing_store::WindowsPairingStore;

use super::DesktopNodeState;

const ACCEPT_WINDOW: Duration = Duration::from_secs(20);

pub(super) fn verify_once(
    target_node_id: &str,
    bind_host: &str,
    port: u16,
    on_listening: impl FnOnce(SocketAddr),
) -> Result<usize, String> {
    let peer_id = NodeId::from_str(target_node_id)
        .map_err(|_| "peer Node ID must be a canonical UUID".to_owned())?;
    let host = IpAddr::from_str(bind_host)
        .map_err(|_| "listen host must be a numeric local IP".to_owned())?;
    if port == 0 || host.is_unspecified() || host.is_multicast() {
        return Err("listen endpoint is invalid".to_owned());
    }
    let mut node = DesktopNodeState::production()?;
    let local_id = node.runtime.snapshot().local_node.id;
    let store = WindowsPairingStore::open_v2_for_user().map_err(|error| error.to_string())?;
    let directory = store.load_directory().map_err(|error| error.to_string())?;
    let peer = directory
        .peers()
        .find(|candidate| candidate.node_id == peer_id)
        .ok_or_else(|| "inbound peer is not paired".to_owned())?;
    if !matches!(peer.state, PairingState::Active) {
        return Err("inbound peer pairing is revoked".to_owned());
    }
    let _owner = store.claim_daemon().map_err(|e| e.to_string())?;
    let endpoint = super::desktop_host::mesh_endpoint(&store)?;
    let sessions = capyio_control_link::MeshSessions::new(local_id);
    let socket = TcpListener::bind(SocketAddr::new(host, port)).map_err(|e| e.to_string())?;
    let mut server = capyio_control_tls::MultiPeerControlServer::new(socket, endpoint)
        .map_err(|e| e.to_string())?;
    on_listening(server.local_addr().map_err(|e| e.to_string())?);
    let deadline = Instant::now() + ACCEPT_WINDOW;
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    loop {
        if Instant::now() >= deadline {
            return Err("paired listener probe timed out".into());
        }
        let send = send.clone();
        let sessions = sessions.clone();
        server
            .poll(move |c| {
                if c.peer() == peer_id
                    && let Ok(s) = sessions.arbitrate(c)
                {
                    let _ = send.try_send(s);
                }
            })
            .map_err(|e| e.to_string())?;
        if let Ok(s) = receive.try_recv() {
            let link = s
                .admit(&mut node.runtime, peer.display_name.clone())
                .map_err(|e| e.to_string())?;
            return exchange(link, &mut node.runtime, peer_id);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(test)]
pub(crate) fn accept_and_exchange(
    server: &AuthenticatedControlServer,
    runtime: &mut NodeRuntime,
    peer_id: NodeId,
    peer_name: &str,
    window: Duration,
) -> Result<usize, String> {
    let deadline = Instant::now() + window;
    let channel = loop {
        if Instant::now() >= deadline {
            return Err("no authenticated paired peer connected before timeout".to_owned());
        }
        match server.accept() {
            Ok(channel) => break channel,
            Err(ControlTlsError::Io(error)) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                // A rejected handshake does not terminate the paired listener;
                // do not spin if a platform repeatedly returns an immediate error.
                thread::sleep(Duration::from_millis(25));
            }
        }
    };
    let link = CatalogControlLink::admit_accepted_peer(runtime, channel, peer_name.to_owned())
        .map_err(|error| error.to_string())?;
    exchange(link, runtime, peer_id)
}
fn exchange(
    mut link: CatalogControlLink,
    runtime: &mut NodeRuntime,
    peer_id: NodeId,
) -> Result<usize, String> {
    let exchange = (|| -> Result<usize, String> {
        let incoming = link.receive_catalog().map_err(|error| error.to_string())?;
        link.apply_catalog(runtime, incoming)
            .map_err(|error| error.to_string())?;
        let prepared = link
            .prepare_catalog(runtime, &BTreeSet::new())
            .map_err(|error| error.to_string())?;
        link.send_catalog(prepared)
            .map_err(|error| error.to_string())?;
        let heartbeat = link
            .receive_heartbeat()
            .map_err(|error| error.to_string())?;
        if heartbeat.acknowledgement || heartbeat.sequence == 0 {
            return Err("peer heartbeat request is invalid".to_owned());
        }
        link.send_heartbeat(heartbeat.sequence, true)
            .map_err(|error| error.to_string())?;
        runtime
            .snapshot()
            .peers
            .iter()
            .find(|peer| peer.id == peer_id)
            .map(|peer| peer.capabilities.len())
            .ok_or_else(|| "authenticated peer catalog is absent".to_owned())
    })();
    let cleanup = link
        .close_and_reconcile(runtime)
        .map_err(|error| error.to_string());
    cleanup?;
    exchange
}
