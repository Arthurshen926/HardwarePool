use super::*;
use crate::display_workflow::{DisplayIntent, modes};
use capyio_core::{ProfileId, workstation::*};
use capyio_display_transport::{
    office_mode::{self, OfficeMode},
    office_video::OfficeCodec,
};
use serde_json::{Value, json};

pub(crate) fn publish(
    runtime: &mut NodeRuntime,
    cap: capyio_core::CapabilityDescriptor,
) -> Result<(), String> {
    let node = runtime.snapshot().local_node;
    let adapter = if cap.adapter_instance_id == office_mode::mirror_adapter().id {
        office_mode::mirror_adapter()
    } else {
        office_mode::adapter()
    };
    if node.adapter_instances.contains_key(&adapter.id) {
        let mut caps: Vec<_> = node
            .capabilities
            .into_values()
            .filter(|c| c.adapter_instance_id == adapter.id && c.id != cap.id)
            .collect();
        caps.push(cap);
        runtime.replace_adapter_catalog(node.id, adapter.id, caps)
    } else {
        runtime.register_adapter_catalog(node.id, adapter, vec![cap])
    }
    .map_err(|e| e.to_string())
}
#[cfg(windows)]
pub(crate) fn receiver_catalog(runtime: &mut NodeRuntime) -> Result<(), String> {
    let modes = capyio_windows_display::receiver::decoder_modes(None).unwrap_or_default();
    if let Some(cap) = office_mode::capability(office_mode::sink_ids(), PortDirection::Sink, &modes)
    {
        publish(runtime, cap)?;
    }
    Ok(())
}
impl DesktopHost {
    #[cfg(windows)]
    pub(crate) fn display_outputs(&self) -> Result<Value, String> {
        let selected = self
            .node
            .lock()
            .map_err(|_| "node lock poisoned")?
            .secondary_display
            .clone();
        let outputs = capyio_windows_display::receiver::outputs().map_err(|e| e.to_string())?;
        Ok(
            json!({"selected":selected,"secondary":outputs.into_iter().filter(|o|!o.primary).map(|o|o.name).collect::<Vec<_>>()}),
        )
    }
    #[cfg(windows)]
    pub(crate) fn select_output(&self, name: Option<String>) -> Result<(), String> {
        let modes = capyio_windows_display::receiver::decoder_modes(name.as_deref())
            .map_err(|e| e.to_string())?;
        let cap = office_mode::capability(office_mode::sink_ids(), PortDirection::Sink, &modes)
            .ok_or("no hardware decoder for selected output")?;
        {
            let mut state = self.node.lock().map_err(|_| "node lock poisoned")?;
            let snap = state.runtime.snapshot();
            if snap.routes.iter().any(|r| {
                r.sink.node_id == snap.local_node.id
                    && r.profile == ProfileId::display_frames_v1()
                    && matches!(r.state, RouteState::Starting | RouteState::Active)
            }) {
                return Err("stop receiving before selecting another output".into());
            }
            publish(&mut state.runtime, cap)?;
            state.secondary_display = name;
        }
        for c in self
            .control_links
            .lock()
            .map_err(|_| "peer links lock poisoned")?
            .values()
            .filter(|c| c.is_active())
        {
            c.publish_latest();
        }
        Ok(())
    }
    pub(crate) fn display_peers(&self) -> Result<Vec<Value>, String> {
        let snap = self
            .node
            .lock()
            .map_err(|_| "node lock poisoned")?
            .runtime
            .snapshot();
        Ok(snap.peers.iter().filter_map(|n| {
            let available = modes(n);
            if available.is_empty() { return None; }
            let mut seen = std::collections::BTreeSet::new();
            let options: Vec<_> = available.iter()
                .filter(|m| seen.insert((m.width, m.height, m.refresh_millihz, m.scale_percent)))
                .map(|m| json!({
                    "width": m.width, "height": m.height,
                    "refreshMillihertz": m.refresh_millihz, "scalePercent": m.scale_percent
                })).collect();
            Some(json!({"nodeId": n.id, "displayName": n.display_name, "displayAvailable": true, "modes": options}))
        }).collect())
    }
    fn display_routes(&self) -> Result<Vec<Route>, String> {
        let snap = self
            .node
            .lock()
            .map_err(|_| "node lock poisoned")?
            .runtime
            .snapshot();
        Ok(snap
            .routes
            .into_iter()
            .filter(|r| {
                r.profile == ProfileId::display_frames_v1()
                    && r.source.node_id == snap.local_node.id
            })
            .collect())
    }
    pub(crate) fn display_state(&self) -> Result<Value, String> {
        let routes = self.display_routes()?;
        let state = if routes.iter().any(|r| r.state == RouteState::Active) {
            "running"
        } else if routes.iter().any(|r| r.state == RouteState::Starting) {
            "starting"
        } else {
            "stopped"
        };
        let details: Vec<_> = routes.iter().map(|r| {
            let mode = r.selected_format.as_ref().and_then(|f| OfficeMode::parse(&r.profile,f)).map(|m| json!({
                "width":m.width, "height":m.height, "refreshMillihertz":m.refresh_millihz
            }));
            json!({"id":r.id, "peer":r.sink.node_id, "state":r.state, "diagnostics":r.diagnostic_ids, "mode":mode})
        }).collect();
        Ok(
            json!({"schemaVersion":1,"available":cfg!(windows),"state":if cfg!(windows){state}else{"unavailable"},"generation":routes.iter().map(|r|r.epoch).max().unwrap_or(0),"problemCode":null,
            "routes":details}),
        )
    }
    pub(crate) fn stop_display(&self, id: Option<RouteId>) -> Result<(), String> {
        for route in self
            .display_routes()?
            .iter()
            .filter(|r| id.is_none_or(|id| r.id == id))
        {
            self.stop_bound_route(route)?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    pub(crate) fn start_display(&self, _: DisplayIntent) -> Result<RouteId, String> {
        Err("display source requires Windows".into())
    }
    #[cfg(windows)]
    pub(crate) fn start_display(&self, i: DisplayIntent) -> Result<RouteId, String> {
        self.start_display_in_session(i, None)
    }
    #[cfg(windows)]
    pub(crate) fn start_display_in_session(
        &self,
        i: DisplayIntent,
        session: Option<capyio_core::SessionId>,
    ) -> Result<RouteId, String> {
        let bitrate = i
            .bitrate_kbps
            .checked_mul(1000)
            .filter(|b| (1_000_000..=200_000_000).contains(b))
            .ok_or("invalid display bitrate")?;
        let (local, native, mut available) = {
            let state = self.node.lock().map_err(|_| "node lock poisoned")?;
            let snap = state.runtime.snapshot();
            let peer = snap
                .peers
                .iter()
                .find(|p| p.id == i.peer_node_id)
                .ok_or("display peer is offline")?;
            (
                snap.local_node.id,
                crate::display_workflow::native_dimensions(peer),
                modes(peer),
            )
        };
        available.retain(|m| {
            (i.mirror || m.refresh_millihz.is_multiple_of(1000))
                && (i.automatic == Some(true)
                    || (m.width, m.height, m.refresh_millihz)
                        == (i.width, i.height, i.refresh_millihertz))
        });
        available.sort_by_key(|m| {
            (
                native.is_some_and(|size| size != (m.width, m.height)),
                std::cmp::Reverse(u64::from(m.width) * u64::from(m.height)),
                std::cmp::Reverse(m.refresh_millihz),
                !m.chroma444,
                m.codec != OfficeCodec::Hevc,
            )
        });
        if i.automatic == Some(true)
            && let Some(l) = self.workstation.active_layout()?
            && let Some(saved) = l.modes.iter().find(|m| m.surface.node == i.peer_node_id)
        {
            available.sort_by_key(|m| {
                (m.width, m.height, m.refresh_millihz)
                    != (saved.width_px, saved.height_px, saved.refresh_millihz)
            });
        }
        let mode = capyio_windows_display::receiver::select_encoder_mode(&available, bitrate)
            .map_err(|e| format!("no compatible hardware encoder: {e}"))?;
        let (capability_id, port_id) = office_mode::sink_ids();
        let sink = PortRef {
            node_id: i.peer_node_id,
            capability_id,
            port_id,
        };
        let ids = if i.mirror {
            office_mode::mirror_projection(sink)
        } else {
            office_mode::projection(sink)
        };
        let mut formats = vec![mode];
        if capyio_windows_display::receiver::select_encoder_mode(&[mode.transposed()], bitrate)
            .is_ok()
        {
            formats.push(mode.transposed());
        }
        let cap = office_mode::capability(ids, PortDirection::Source, &formats)
            .ok_or("invalid display mode")?;
        let intent = RouteIntent {
            source: PortRef {
                node_id: local,
                capability_id: ids.0,
                port_id: ids.1,
            },
            sink,
            profile: ProfileId::display_frames_v1(),
            restore: RestorePolicy::ManualOnly,
        };
        let mut cap = cap;
        let operation = MessageId::new();
        let route_id = RouteId::from_uuid(operation.as_uuid());
        let pick = if i.mirror {
            cap.adapter_instance_id = office_mode::mirror_adapter().id;
            cap.display_name = "Selected desktop mirror".into();
            Some(capyio_windows_display::office_mirror::pick()?)
        } else {
            None
        };
        cap.metadata
            .insert("bitrate_bps".into(), bitrate.to_string());
        let mut state = self.node.lock().map_err(|_| "node lock poisoned")?;
        if state.runtime.snapshot().routes.iter().any(|r| {
            r.source == intent.source
                && matches!(r.state, RouteState::Active | RouteState::Starting)
        }) {
            return Err("stop the existing local display route before changing mode".into());
        }
        if let Some(s) = session
            && !state.runtime.session(s).is_ok_and(|s| {
                s.remote_node_id == i.peer_node_id && s.state == capyio_core::SessionState::Ready
            })
        {
            return Err("requesting display session ended".into());
        }
        publish(&mut state.runtime, cap)?;
        if let Some(pick) = pick {
            state.mirror_picks.insert(route_id, pick);
        }
        drop(state);
        if !i.mirror {
            self.ensure_display_layout(local, sink, mode)?;
        }
        let result =
            self.bound_workstation_request(intent, None, operation, IntentTrigger::Manual, session);
        if !result
            .as_ref()
            .is_ok_and(|r| r.outcome == capyio_runtime::PreemptOutcome::Committed)
        {
            self.node
                .lock()
                .map_err(|_| "node lock poisoned")?
                .mirror_picks
                .remove(&route_id);
        }
        let out = result?;
        if out.outcome != capyio_runtime::PreemptOutcome::Committed {
            return Err(format!("display admission: {:?}", out.outcome));
        }
        Ok(out.new_route_id)
    }
    #[cfg(windows)]
    fn ensure_display_layout(
        &self,
        local: NodeId,
        sink: PortRef,
        mode: OfficeMode,
    ) -> Result<(), String> {
        let anchor = SurfaceRef {
            node: local,
            surface: local.as_uuid(),
        };
        let (_, primary, dpi) =
            capyio_windows_display::receiver::primary_mode().map_err(|e| e.to_string())?;
        let mut l = self
            .workstation
            .active_layout()?
            .unwrap_or_else(|| DeskLayout {
                id: local.as_uuid(),
                revision: 0,
                anchor,
                modes: vec![SurfaceMode {
                    surface: anchor,
                    width_px: primary.width,
                    height_px: primary.height,
                    dpi,
                    refresh_millihz: primary.refresh_millihz,
                }],
                placements: vec![],
                mirrors: vec![],
            });
        if l.anchor.node != local {
            return Err("layout belongs to another desktop".into());
        }
        let surface = SurfaceRef {
            node: sink.node_id,
            surface: sink.capability_id.as_uuid(),
        };
        let dest = SurfaceMode {
            surface,
            width_px: mode.width,
            height_px: mode.height,
            dpi: (mode.scale_percent * 96 + 50) / 100,
            refresh_millihz: mode.refresh_millihz,
        };
        let provisional = SurfaceRef {
            node: sink.node_id,
            surface: sink.node_id.as_uuid(),
        };
        if provisional != surface
            && !l.modes.iter().any(|m| m.surface == surface)
            && let Some(m) = l.modes.iter_mut().find(|m| m.surface == provisional)
        {
            m.surface = surface;
            for p in &mut l.placements {
                if p.target == provisional {
                    p.target = surface;
                }
                if p.anchor == provisional {
                    p.anchor = surface;
                }
            }
            for p in &mut l.mirrors {
                if p.source == provisional {
                    p.source = surface;
                }
            }
        }
        if let Some(m) = l.modes.iter_mut().find(|m| m.surface == surface) {
            *m = dest;
        } else {
            let right = *l
                .geometry()?
                .pixels
                .iter()
                .max_by_key(|(_, r)| r.x + r.width)
                .ok_or("missing desktop anchor")?
                .0;
            l.placements.push(Placement {
                anchor: right,
                target: surface,
                side: Side::Right,
                offset_dip: 0,
            });
            l.modes.push(dest);
        }
        let revision = l.revision;
        self.workstation.save_layout(l, revision)?;
        Ok(())
    }
}
