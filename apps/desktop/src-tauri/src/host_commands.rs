//! Versioned, finite command boundary shared by the UI proxy and headless host.
use super::*;
use serde_json::Value;

pub(super) fn dispatch(state: &HostState, command: &str, args: &Value) -> Result<Value, String> {
    match command {
        #[cfg(windows)]
        "virtual_audio_status" => {
            encode(audio_hub::virtual_mix::status(argument(args, "routeId")?)?)
        }
        #[cfg(windows)]
        "virtual_audio_change" => encode(audio_hub::virtual_mix::change(
            argument(args, "routeId")?,
            serde_json::from_value(args.clone()).map_err(|_| "invalid audio controls")?,
        )?),
        #[cfg(windows)]
        "audio_mix_rows" => encode(audio_hub::rows()),
        #[cfg(windows)]
        "audio_mix_change" => encode(audio_hub::change(
            argument(args, "routeId")?,
            argument(args, "gain")?,
            argument(args, "muted")?,
        )?),
        #[cfg(windows)]
        "audio_processes" => encode(capyio_windows_audio_hub::active_processes()?),
        #[cfg(windows)]
        "get_camera_preview" => encode(state.0.camera_preview(argument(args, "routeId")?)?),
        "camera_control" => encode(camera_route::controls::submit(
            argument(args, "routeId")?,
            argument(args, "kind")?,
            argument(args, "value")?,
        )?),
        "start_audio_hub" => encode(state.0.start_audio_hub(
            argument(args, "peer")?,
            argument(args, "capability")?,
            argument(args, "source")?,
        )?),
        "stop_audio_hub" => encode(state.0.stop_audio_hub(argument(args, "routeId")?)?),
        "audio_self_check" => encode(state.0.audio_check(
            argument(args, "routeId")?,
            argument(args, "requestId")?,
            argument(args, "cancel")?,
        )?),
        "get_controller_use" => encode(get_controller_use(state)?),
        "start_controller_use" => encode(start_controller_use(
            state,
            argument(args, "peerNodeId")?,
            argument(args, "mode")?,
        )?),
        "stop_controller_use" => encode(stop_controller_use(state)?),
        "get_resource_requests" => encode(get_resource_requests()?),
        "resolve_resource_request" => encode(resolve_resource_request(
            state,
            argument(args, "routeId")?,
            argument(args, "allow")?,
            argument(args, "remember")?,
        )?),
        "get_remote_controller_settings" => encode(
            controller_settings::get_remote_controller_settings(argument(args, "nodeId")?)?,
        ),
        "set_remote_controller_settings" => {
            encode(controller_settings::set_remote_controller_settings(
                argument(args, "nodeId")?,
                argument(args, "expectedRevision")?,
                argument(args, "motionEnabled")?,
                argument(args, "hapticsStrength")?,
            )?)
        }
        "get_diagnostics" => encode(diagnostics::get_diagnostics(state)),
        "get_display_sender_state" | "get_display_use_state" => state.0.display_state(),
        #[cfg(windows)]
        "get_display_outputs" => state.0.display_outputs(),
        #[cfg(windows)]
        "set_display_output" => encode(state.0.select_output(argument(args, "output")?)?),
        "get_display_peers" => encode(state.0.display_peers()?),
        "start_display_use" => encode(state.0.start_display(
            serde_json::from_value(args.clone()).map_err(|_| "invalid display intent")?,
        )?),
        "start_display_sender" => Err("select a receiver and a display mode".into()),
        "stop_display_use" | "stop_display_sender" => {
            let id = args
                .get("operationId")
                .and_then(Value::as_str)
                .map(str::parse)
                .transpose()
                .map_err(|_| "invalid display route")?;
            state.0.stop_display(id)?;
            state.0.display_state()
        }
        "set_remote_touchpad_settings" => {
            encode(controller_settings::set_remote_touchpad_settings(
                argument(args, "peer")?,
                argument(args, "revision")?,
                argument(args, "options")?,
            )?)
        }
        #[cfg(windows)]
        "sync_edge_clipboard" => encode(state.0.sync_clipboard(argument(args, "peer")?)?),
        #[cfg(windows)]
        "set_edge_flow" => encode(
            state.0.edge_flow_lanes(
                argument(args, "peer")?,
                argument(args, "start")?,
                args.get("clipboardOnly")
                    .map(|_| argument(args, "clipboardOnly"))
                    .transpose()?
                    .unwrap_or(false),
                args.get("pointer")
                    .filter(|v| !v.is_null())
                    .map(|_| argument(args, "pointer"))
                    .transpose()?,
                args.get("keyboard")
                    .filter(|v| !v.is_null())
                    .map(|_| argument(args, "keyboard"))
                    .transpose()?,
            )?,
        ),
        #[cfg(windows)]
        "get_edge_live_status" => encode(edge_routes::live_status(argument(args, "peer")?)),
        #[cfg(windows)]
        "toggle_edge_target" => {
            let peer: NodeId = argument(args, "peer")?;
            let lane: String = argument(args, "lane")?;
            let status = match lane.as_str() {
                "pointer" => edge_routes::toggle_edge_target_and_wait(peer, true),
                "keyboard" => edge_routes::toggle_edge_target_and_wait(peer, false),
                _ => return Err("invalid edge lane".into()),
            };
            encode(status)
        }
        "get_edge_preferences" => encode(
            state
                .0
                .workstation
                .input_settings(argument(args, "peer")?)?,
        ),
        "set_edge_preferences" => encode(
            state
                .0
                .workstation
                .save_input_settings(argument(args, "peer")?, argument(args, "preferences")?)?,
        ),
        "get_desk_layout" => encode(state.0.workstation.layout(argument(args, "id")?)?),
        "get_desk_state" => encode(state.0.workstation.desk_state(argument(args, "id")?)?),
        "get_tray_status" => encode(
            state
                .0
                .workstation
                .tray_state(state.0.mesh.online_count())?,
        ),
        "stop_all_media" => encode(state.0.stop_all_media()?),
        "disconnect_all" => encode(state.0.mesh.disconnect_all()?),
        #[cfg(windows)]
        "get_login_autostart" => encode(login_autostart::get_login_autostart()?),
        #[cfg(windows)]
        "set_login_autostart" => encode(login_autostart::set_login_autostart(argument(
            args, "enabled",
        )?)?),
        "save_desk_layout" => encode(state.0.workstation.save_layout(
            argument(args, "layout")?,
            argument(args, "expectedRevision")?,
        )?),
        "list_presets" => encode(state.0.workstation.presets()?),
        "save_preset" => encode(state.0.save_preset(
            argument(args, "preset")?,
            argument(args, "expectedRevision")?,
            argument(args, "layoutDraft")?,
        )?),
        "delete_preset" => encode(
            state
                .0
                .workstation
                .delete(argument(args, "id")?, argument(args, "expectedRevision")?)?,
        ),
        "apply_preset" => encode(state.0.apply_preset(
            argument(args, "id")?,
            argument(args, "expectedRevision")?,
            argument(args, "operationId")?,
            argument(args, "trigger")?,
        )?),
        "preempt_remote_capability" => encode(state.0.preempt_remote_capability(
            argument(args, "intent")?,
            argument(args, "expectedOwnerFence")?,
            argument(args, "operationId")?,
        )?),
        "get_snapshot" => encode(get_snapshot(state)?),
        "get_mesh_status" => state.0.mesh.status(),
        "get_auto_connect" => encode(state.0.mesh.auto_connect()),
        "set_auto_connect" => encode(state.0.mesh.set_auto_connect(argument(args, "enabled")?)?),
        "connect_peer_now" => encode(state.0.connect_discovered_peer_blocking(
            PeerControlRequest {
                node_id: argument(args, "nodeId")?,
            },
        )?),
        "set_peer_trusted_personal" => encode(state.0.mesh.set_trust(
            argument(args, "nodeId")?,
            argument(args, "expectedRevision")?,
            argument(args, "trustedPersonal")?,
        )?),
        "reset_v2_pairing" => encode(state.0.mesh.reset()?),
        "get_discovery_interfaces" => encode(get_discovery_interfaces()?),
        "get_discovery_candidates" => encode(get_discovery_candidates(state)?),
        "enrollment_status" => encode(fileless_pairing::enrollment_status(state)?),
        "enrollment_action" => encode(fileless_pairing::enrollment_action(
            argument(args, "request")?,
            state,
        )?),
        "connect_discovered_peer" => {
            encode(connect_discovered_peer(argument(args, "request")?, state)?)
        }
        "connect_paired_peer_at" => {
            encode(connect_paired_peer_at(argument(args, "request")?, state)?)
        }
        "get_paired_listener_status" => encode(get_paired_listener_status(state)?),
        "get_paired_peers" => encode(get_paired_peers(state)?),
        "check_paired_credential" => {
            encode(check_paired_credential(argument(args, "request")?, state)?)
        }
        "disconnect_peer" => encode(disconnect_peer(argument(args, "request")?, state)?),

        "set_local_capability_shared" => encode(set_local_capability_shared(
            argument(args, "request")?,
            state,
        )?),
        "set_remote_capability_use" => encode(set_remote_capability_use(
            argument(args, "request")?,
            state,
        )?),
        "get_quick_actions" => encode(get_quick_actions(state)?),
        "invoke_quick_action" => encode(invoke_quick_action(argument(args, "request")?, state)?),
        _ => Err("unknown node command".into()),
    }
}

fn argument<T: serde::de::DeserializeOwned>(args: &Value, name: &str) -> Result<T, String> {
    serde_json::from_value(args.get(name).cloned().unwrap_or(Value::Null))
        .map_err(|_| format!("invalid command argument: {name}"))
}
fn encode<T: Serialize>(value: T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|_| "encode node command response".into())
}
