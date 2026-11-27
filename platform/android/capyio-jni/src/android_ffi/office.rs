use super::*;
use capyio_android_display::office::{self as ingress, PointerInput};
use capyio_control_link::media::MediaChannel;
use capyio_core::{
    AuthorizationState, NodeDescriptor, PortDirection, Route, RouteId, RouteState, SessionId,
    SessionState,
};
use capyio_display_transport::{
    office_mode::{self, OfficeMode},
    office_video::OfficeCodec,
};
use std::{collections::BTreeSet, sync::Arc, time::Instant};

struct Streams {
    attached: std::sync::atomic::AtomicBool,
    route: Route,
    mode: OfficeMode,
    video: Mutex<MediaChannel>,
    cursor: Mutex<PointerInput>,
}
#[derive(Clone, Default)]
struct OfficeInner {
    requested: Option<(capyio_core::NodeId, capyio_protocol::v2::DisplayUseRequest)>,
    sent: Option<(SessionId, Vec<u8>)>,
    cancellations: std::collections::BTreeMap<SessionId, Vec<u8>>,
    modes: Vec<OfficeMode>,
    stops: BTreeSet<(SessionId, RouteId)>,
    streams: Option<Arc<Streams>>,
    turn: Option<(RouteId, u64, bool, Instant)>,
    renderer: Option<(RouteId, u64)>,
}
#[derive(Clone, Default)]
pub(crate) struct OfficeState(OfficeInner);
impl std::fmt::Debug for OfficeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OfficeState")
            .field("modes", &self.0.modes.len())
            .finish_non_exhaustive()
    }
}
impl OfficeState {
    pub(super) fn holds_renderer(&self, route: RouteId) -> bool {
        self.0.renderer.is_some_and(|(id, _)| id == route)
    }
    pub(crate) fn with_sink(
        &self,
        mut node: NodeDescriptor,
    ) -> Result<NodeDescriptor, capyio_runtime::RuntimeError> {
        let adapter = office_mode::adapter();
        if let Some(mut cap) =
            office_mode::capability(office_mode::sink_ids(), PortDirection::Sink, &self.0.modes)
        {
            let native = self.0.modes[0];
            cap.metadata
                .insert("native_width".into(), native.width.to_string());
            cap.metadata
                .insert("native_height".into(), native.height.to_string());
            if !node.adapter_instances.contains_key(&adapter.id) {
                node.add_adapter(adapter.clone())?;
            }
            node.replace_adapter_catalog(adapter.id, vec![cap])?;
        } else if node.adapter_instances.contains_key(&adapter.id) {
            node.replace_adapter_catalog(adapter.id, vec![])?;
            node.adapter_instances.remove(&adapter.id);
        }
        Ok(node)
    }
}

fn live(host: &AndroidCatalogRuntimeV1, r: &Route, now: u64) -> bool {
    let (cap, port) = office_mode::sink_ids();
    r.sink.capability_id == cap
        && r.sink.port_id == port
        && r.profile == capyio_core::ProfileId::display_frames_v1()
        && host
            .runtime
            .session(r.session_id)
            .is_ok_and(|s| s.state == SessionState::Ready && s.local_node_id == r.sink.node_id)
        && matches!(r.state, RouteState::Starting | RouteState::Active)
        && matches!(r.authorization,AuthorizationState::Authorized{expires_at_ms:Some(t)} if t>now)
        && host
            .runtime
            .route_port_lease_claim(r.id, r.sink)
            .is_some_and(|c| c.expires_at_ms > now)
}
pub(super) fn accept(handle: u64, link: &mut CatalogControlLink, now: u64) -> Result<(), String> {
    let mut h = lock_catalog_runtime(handle)?;
    let session = link.session_id();
    let stops: Vec<_> = h.office.0.stops.iter().copied().collect();
    for (owner, id) in stops {
        if owner == session {
            link.fence_route_media(id);
            link.send_route_command(id, capyio_protocol::RouteCommandAction::Stop)
                .map_err(|e| e.to_string())?;
            h.office.0.stops.remove(&(owner, id));
        } else if !h
            .runtime
            .session(owner)
            .is_ok_and(|s| s.state == SessionState::Ready)
        {
            h.office.0.stops.remove(&(owner, id));
        }
    }
    let mut cancellations = std::mem::take(&mut h.office.0.cancellations);
    cancellations.retain(|owner, _| {
        h.runtime
            .session(*owner)
            .is_ok_and(|s| s.state == SessionState::Ready)
    });
    let cancel = cancellations.remove(&session);
    h.office.0.cancellations = cancellations;
    if let Some(operation) = cancel {
        link.request_display(capyio_protocol::v2::DisplayUseRequest {
            operation,
            cancel: true,
            ..Default::default()
        })
        .map_err(|e| e.to_string())?;
    }
    if h.office.0.modes.is_empty() {
        return Ok(());
    }
    let (cap, port) = office_mode::sink_ids();
    let sink = capyio_core::PortRef {
        node_id: h.runtime.snapshot().local_node.id,
        capability_id: cap,
        port_id: port,
    };
    if link.published_port(sink)
        && h.office
            .0
            .requested
            .as_ref()
            .is_some_and(|(peer, _)| *peer == link.peer_node_id())
        && let Some((_, r)) = h.office.0.requested.take()
    {
        h.office.0.sent = Some((session, r.operation.clone()));
        link.request_display(r).map_err(|e| e.to_string())?;
    }
    while let Some((id, epoch, ack)) = link.take_display_turn() {
        if !ack
            || !h
                .office
                .0
                .turn
                .is_some_and(|(r, e, sent, _)| sent && r == id && epoch == e)
        {
            continue;
        }
        if !h
            .runtime
            .route(id)
            .is_ok_and(|r| r.session_id == link.session_id())
        {
            continue;
        }
        h.runtime
            .rotate_personal_display(link.session_id(), id, epoch, now)
            .map_err(|e| e.to_string())?;
        h.office.0.turn = None;
    }
    if let Some(s) = &h.office.0.streams
        && s.route.session_id == link.session_id()
    {
        let native = h.office.0.modes[0];
        if s.mode.width.cmp(&s.mode.height) != native.width.cmp(&native.height)
            && h.office.0.modes.contains(&s.mode.transposed())
            && live(&h, &s.route, now)
        {
            let key = (s.route.id, s.route.epoch);
            link.retire_display_epoch(key.0, key.1);
            h.office.0.streams = None;
            h.office.0.turn = Some((key.0, key.1, false, Instant::now()));
        }
    }
    if let Some((id, epoch, sent, started)) = h.office.0.turn {
        let route = h.runtime.route(id).ok().cloned();
        if !route.as_ref().is_some_and(|r| live(&h, r, now)) {
            h.office.0.turn = None;
        } else if let Some(r) = route
            && r.session_id == link.session_id()
        {
            if started.elapsed() > Duration::from_secs(15) {
                h.office.0.turn = None;
                h.runtime
                    .cancel_personal_route(id)
                    .map_err(|e| e.to_string())?;
                link.fence_route_media(id);
                link.send_route_command(id, capyio_protocol::RouteCommandAction::Stop)
                    .map_err(|e| e.to_string())?;
            } else if !sent && h.office.0.renderer.is_none() {
                link.send_display_turn(&r, epoch, false)
                    .map_err(|e| e.to_string())?;
                h.office.0.turn = Some((id, epoch, true, started));
            }
        }
        if h.office.0.turn.is_some() {
            return Ok(());
        }
    }
    if let Some(s) = &h.office.0.streams {
        if h.runtime
            .route(s.route.id)
            .is_ok_and(|r| r.epoch == s.route.epoch && live(&h, r, now))
        {
            return Ok(());
        }
        h.office.0.streams = None;
    }
    let routes = h.runtime.personal_routes(link.session_id());
    for (id, _, _) in routes {
        let route = h.runtime.route(id).map_err(|e| e.to_string())?.clone();
        if !live(&h, &route, now) {
            continue;
        }
        let Some(mode) = route
            .selected_format
            .as_ref()
            .and_then(|f| OfficeMode::parse(&route.profile, f))
        else {
            continue;
        };
        if !h.office.0.modes.contains(&mode) {
            continue;
        }
        if let Some((v, c)) = link
            .accept_display_streams(&route, now)
            .map_err(|e| e.to_string())?
        {
            let video = v.activate(Duration::ZERO).map_err(|e| e.to_string())?;
            let cursor = c.activate(Duration::ZERO).map_err(|e| e.to_string())?;
            h.office.0.streams = Some(Arc::new(Streams {
                attached: Default::default(),
                route,
                mode,
                video: Mutex::new(video),
                cursor: Mutex::new(PointerInput::new(cursor)),
            }));
            break;
        }
    }
    Ok(())
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Inventory {
    scale_percent: u32,
    modes: Vec<Mode>,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Mode {
    width: u32,
    height: u32,
    refresh_millihertz: u32,
    mime: String,
    chroma444: bool,
    current: bool,
    oriented: bool,
}
fn sink_modes(json: &str) -> Result<Vec<OfficeMode>, String> {
    if json.is_empty() {
        return Ok(vec![]);
    }
    if json.len() > 16384 {
        return Err("display inventory too large".into());
    }
    let mut inventory: Inventory = serde_json::from_str(json).map_err(|e| e.to_string())?;
    inventory.modes.sort_by_key(|m| {
        (
            !m.current,
            std::cmp::Reverse(u64::from(m.width) * u64::from(m.height)),
            std::cmp::Reverse(m.refresh_millihertz),
            !m.oriented,
            m.mime != "video/hevc",
        )
    });
    let mut modes = vec![];
    for row in inventory.modes {
        let codec = match row.mime.as_str() {
            "video/avc" => OfficeCodec::Avc,
            "video/hevc" => OfficeCodec::Hevc,
            _ => return Err("unknown display codec".into()),
        };
        for chroma444 in [true, false] {
            let m = OfficeMode {
                width: row.width,
                height: row.height,
                refresh_millihz: row.refresh_millihertz,
                scale_percent: inventory.scale_percent,
                codec,
                chroma444,
            };
            if (!chroma444 || row.chroma444) && m.valid() && !modes.contains(&m) && modes.len() < 32
            {
                modes.push(m);
            }
        }
    }
    if modes.is_empty() {
        return Err("no compatible native display mode".into());
    }
    Ok(modes)
}
fn now() -> Result<u64, String> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64)
}
fn current(handle: u64) -> Result<Option<Arc<Streams>>, String> {
    let h = lock_catalog_runtime(handle)?;
    let t = now()?;
    Ok(h.office
        .0
        .streams
        .as_ref()
        .filter(|s| {
            h.runtime
                .route(s.route.id)
                .is_ok_and(|r| r.epoch == s.route.epoch && live(&h, r, t))
        })
        .cloned())
}

fn active_route(host: &AndroidCatalogRuntimeV1, time: u64) -> Option<Route> {
    host.runtime
        .snapshot()
        .routes
        .into_iter()
        .find(|r| live(host, r, time))
}

fn display_status(handle: u64) -> Result<Vec<u8>, String> {
    let host = lock_catalog_runtime(handle)?;
    let Some(route) = active_route(&host, now()?) else {
        return Ok(vec![]);
    };
    let mode = route
        .selected_format
        .as_ref()
        .and_then(|f| OfficeMode::parse(&route.profile, f))
        .ok_or("display route has no negotiated mode")?;
    serde_json::to_vec(&serde_json::json!({
        "active": route.state == RouteState::Active, "route": route.id, "epoch": route.epoch,
        "width": mode.width, "height": mode.height, "refresh": mode.refresh_millihz,
        "mime": if mode.codec == OfficeCodec::Hevc { "video/hevc" } else { "video/avc" },
        "chroma444": mode.chroma444,
    }))
    .map_err(|e| e.to_string())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_OfficeDisplaySession_stopDisplayRoute(
    mut raw: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    route: JString<'_>,
) -> jboolean {
    raw.with_env(|env| -> jni::errors::Result<_> {
        let result = (|| {
            let expected = string(env, route)?;
            let mut host = lock_catalog_runtime(handle as u64)?;
            let route = active_route(&host, now()?);
            if !expected.is_empty()
                && route
                    .as_ref()
                    .is_none_or(|r| expected.parse::<RouteId>().ok() != Some(r.id))
            {
                return Ok(());
            }
            host.office.0.requested = None;
            if let Some((owner, operation)) = host.office.0.sent.take() {
                host.office.0.cancellations.insert(owner, operation);
            }
            let Some(route) = route else {
                return Ok(());
            };
            host.media_fences
                .revoke(route.session_id, route.id)
                .map_err(|e| e.to_string())?;
            host.runtime
                .cancel_personal_route(route.id)
                .map_err(|e| e.to_string())?;
            host.office.0.streams = None;
            host.office.0.turn = None;
            host.office.0.stops.insert((route.session_id, route.id));
            Ok::<_, String>(())
        })();
        if let Err(e) = result {
            throw(env, "java/lang/IllegalStateException", e);
            return Ok(false);
        }
        Ok(true)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_OfficeDisplaySession_inventory(
    mut raw: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    json: JString<'_>,
) -> jboolean {
    raw.with_env(|env| -> jni::errors::Result<_> {
        let result = (|| {
            let modes = sink_modes(&string(env, json)?)?;
            let mut h = lock_catalog_runtime(handle as u64)?;
            if h.office.0.modes == modes {
                return Ok(());
            }
            let mut next = h.office.clone();
            next.0.modes = modes;
            if next.0.modes.is_empty() {
                next.0.streams = None;
                next.0.turn = None;
                next.0.requested = None;
            }
            let descriptor = next
                .with_sink(h.runtime.snapshot().local_node)
                .map_err(|e| e.to_string())?;
            let revision = h.next_publication_revision().map_err(|e| e.to_string())?;
            h.runtime
                .replace_local_catalog(descriptor)
                .map_err(|e| e.to_string())?;
            h.office = next;
            h.publication_revision = revision;
            Ok::<_, String>(())
        })();
        if let Err(e) = result {
            throw(env, "java/lang/IllegalStateException", e);
            return Ok(false);
        }
        Ok(true)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_OfficeDisplaySession_poll(
    mut raw: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    route: JString<'_>,
    epoch: jlong,
    op: jint,
) -> jbyteArray {
    raw.with_env(|env| -> jni::errors::Result<_> {
        let result = (|| {
            if op == 4 {
                let id = string(env, route)?
                    .parse::<RouteId>()
                    .map_err(|e| e.to_string())?;
                let mut h = lock_catalog_runtime(handle as u64)?;
                if h.office.0.renderer == Some((id, epoch as u64)) {
                    h.office.0.renderer = None;
                }
                return Ok(vec![]);
            }
            if op == 0 {
                return display_status(handle as u64);
            }
            let Some(s) = current(handle as u64)? else {
                return if op == 3 {
                    Ok(vec![])
                } else {
                    Err("display route ended".into())
                };
            };
            if string(env, route)?.parse::<RouteId>().ok() != Some(s.route.id)
                || epoch as u64 != s.route.epoch
            {
                return if op == 3 {
                    Ok(vec![])
                } else {
                    Err("display epoch changed".into())
                };
            }
            if op == 5 {
                let mut h = lock_catalog_runtime(handle as u64)?;
                if h.office.0.renderer != Some((s.route.id, s.route.epoch)) {
                    return Err("display renderer changed".into());
                }
                if h.runtime.route(s.route.id).is_ok_and(|r| {
                    r.epoch == s.route.epoch
                        && r.state == RouteState::Starting
                        && live(&h, r, now().unwrap_or(u64::MAX))
                }) {
                    h.runtime
                        .activate_route(s.route.id)
                        .map_err(|e| e.to_string())?;
                }
                drop(h);
                s.cursor
                    .lock()
                    .map_err(|_| "cursor lock poisoned")?
                    .presented();
                return Ok(vec![]);
            }
            if op == 3 {
                let mut h = lock_catalog_runtime(handle as u64)?;
                if !h
                    .office
                    .0
                    .streams
                    .as_ref()
                    .is_some_and(|v| Arc::ptr_eq(v, &s))
                    || !h.runtime.route(s.route.id).is_ok_and(|r| {
                        r.epoch == s.route.epoch && live(&h, r, now().unwrap_or(u64::MAX))
                    })
                {
                    return Ok(vec![]);
                }
                // The old Surface may still be draining a bounded read during recreation.
                if h.office.0.renderer.is_some() {
                    return Ok(vec![]);
                }
                h.office.0.renderer = Some((s.route.id, s.route.epoch));
                drop(h);
                if s.attached.swap(true, std::sync::atomic::Ordering::AcqRel) {
                    s.cursor
                        .lock()
                        .map_err(|_| "cursor lock poisoned")?
                        .reset_renderer();
                }
                return Ok(vec![1]);
            }
            let until = Instant::now() + Duration::from_millis(if op == 1 { 250 } else { 16 });
            let bytes = match op {
                1 => ingress::video(
                    &mut *s.video.lock().map_err(|_| "video worker failed")?,
                    s.mode.codec,
                    until,
                ),
                2 => s
                    .cursor
                    .lock()
                    .map_err(|_| "cursor worker failed")?
                    .poll(until),
                _ => return Err("unknown display operation".into()),
            }
            .map_err(|e| e.to_string())?;
            if !current(handle as u64)?.is_some_and(|v| Arc::ptr_eq(&v, &s)) {
                return Err("display lease expired".into());
            }
            Ok(bytes)
        })();
        Ok(match result {
            Ok(v) => byte_array(env, &v),
            Err(e) => {
                throw(env, "java/io/IOException", e);
                ptr::null_mut()
            }
        })
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_OfficeDisplaySession_request(
    mut raw: EnvUnowned<'_>,
    _: JClass<'_>,
    handle: jlong,
    peer: JString<'_>,
    width: jint,
    height: jint,
    rate: jint,
    mirror: jboolean,
) -> jboolean {
    raw.with_env(|env| -> jni::errors::Result<_> {
        let result = (|| {
            let node = string(env, peer)?
                .parse::<capyio_core::NodeId>()
                .map_err(|e| e.to_string())?;
            let mut h = lock_catalog_runtime(handle as u64)?;
            if h.office.0.modes.is_empty()
                || ((width, height, rate) != (0, 0, 0)
                    && !h.office.0.modes.iter().any(|m| {
                        (m.width, m.height, m.refresh_millihz)
                            == (width as u32, height as u32, rate as u32)
                    }))
            {
                return Err("receiver mode unavailable".to_string());
            }
            h.office.0.requested = Some((
                node,
                capyio_protocol::v2::DisplayUseRequest {
                    width: width as u32,
                    height: height as u32,
                    refresh_millihz: rate as u32,
                    mirror,
                    operation: uuid::Uuid::new_v4().as_bytes().to_vec(),
                    cancel: false,
                },
            ));
            Ok(())
        })();
        if let Err(e) = result {
            throw(env, "java/lang/IllegalStateException", e);
            return Ok(false);
        }
        Ok(true)
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}
