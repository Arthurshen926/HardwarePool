//! Resolve the current user's v2 identity. Only node-host and native diagnostics call this.
use capyio_core::NodeId;
use capyio_windows_pairing_store::WindowsPairingStore;

pub(super) fn for_current_user() -> Result<NodeId, String> {
    WindowsPairingStore::open_v2_for_user()
        .and_then(|s| s.identity())
        .map(|id| id.node_id())
        .map_err(|e| e.to_string())
}
