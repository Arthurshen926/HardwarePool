use super::*;
use capyio_control_link::media::{Delivery, MediaChannel, PreparedMedia};
use capyio_core::{
    AuthorizationState, Route, RouteId, RouteState, SessionId, SessionState, StreamId,
};
use std::{sync::Arc, time::Instant};

#[derive(Clone)]
pub(crate) struct AndroidMedia {
    pub(super) route: RouteId,
    pub(super) session: SessionId,
    stream: StreamId,
    pub(super) epoch: u64,
    gamepad: bool,
    pub(super) motion: bool,
    pub(super) audio: Option<(capyio_audio::AudioMediaStreamBinding, bool, bool)>,
    mode: Delivery,
    channel: Arc<Mutex<MediaChannel>>,
}
impl std::fmt::Debug for AndroidMedia {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AndroidMedia")
            .field("route", &self.route)
            .finish_non_exhaustive()
    }
}
pub(super) fn install(
    host: &mut AndroidCatalogRuntimeV1,
    route: &Route,
    stream: StreamId,
    prepared: PreparedMedia,
) -> Result<(), String> {
    host.media_streams.retain(|_, m| {
        host.runtime.route(m.route).is_ok_and(|r| {
            r.epoch == m.epoch
                && !matches!(
                    r.state,
                    RouteState::Stopped | RouteState::Failed | RouteState::Offline
                )
        })
    });
    if host.media_streams.len() >= 64 || host.media_streams.contains_key(&stream) {
        return Err("duplicate or excessive media binding".into());
    }
    let mode = prepared.mode;
    let channel = prepared
        .activate(Duration::ZERO)
        .map_err(|e| e.to_string())?;
    host.media_streams.insert(
        stream,
        AndroidMedia {
            route: route.id,
            session: route.session_id,
            stream,
            epoch: route.epoch,
            mode,
            motion: route.profile == capyio_core::ProfileId::imu_samples_v1(),
            gamepad: route.profile == capyio_core::ProfileId::gamepad_state_v1(),
            audio: None,
            channel: Arc::new(Mutex::new(channel)),
        },
    );
    Ok(())
}

fn authorized(id: StreamId, source: bool) -> Result<(AndroidMedia, Duration), String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let guard = catalog_runtimes()
        .lock()
        .map_err(|_| "runtime unavailable")?;
    let mut streams = guard
        .values()
        .filter_map(|h| h.media_streams.get(&id).map(|m| (h, m)));
    let (host, m) = streams.next().ok_or("stream revoked")?;
    if streams.next().is_some() {
        return Err("ambiguous stream".into());
    }
    let r = host.runtime.route(m.route).map_err(|e| e.to_string())?;
    let port = if source { r.source } else { r.sink };
    let AuthorizationState::Authorized {
        expires_at_ms: Some(expiry),
    } = r.authorization
    else {
        return Err("media grant revoked".into());
    };
    let session = host.runtime.session(m.session).map_err(|e| e.to_string())?;
    let claim = host
        .runtime
        .route_port_lease_claim(r.id, port)
        .ok_or("media lease revoked")?;
    let until = expiry.min(claim.expires_at_ms);
    if port.node_id != session.local_node_id
        || r.epoch != m.epoch
        || r.session_id != m.session
        || !matches!(r.state, RouteState::Starting | RouteState::Active)
        || until <= now
        || session.state != SessionState::Ready
    {
        return Err("media authority expired".into());
    }
    Ok((m.clone(), Duration::from_millis(until - now)))
}

// Each Java packet worker owns its codec and pending decoded fragments. Retiring the
// worker drops both; a replacement epoch cannot consume queued PCM from its predecessor.
thread_local! {static WIRE:RefCell<Option<(StreamId,u64,capyio_native_audio_lan::cdp::AudioWire)>>=const{RefCell::new(None)};}
fn audio_worker<T>(
    m: &AndroidMedia,
    _source: bool,
    f: impl FnOnce(&mut capyio_native_audio_lan::cdp::AudioWire) -> Result<T, String>,
) -> Result<T, String> {
    WIRE.with_borrow_mut(|slot| {
        if !slot
            .as_ref()
            .is_some_and(|(id, epoch, _)| *id == m.stream && *epoch == m.epoch)
        {
            let (binding, negotiated, hifi) = m.audio.as_ref().ok_or("missing audio binding")?;
            #[cfg(target_os = "android")]
            let codec = if *negotiated {
                Some(Box::new(
                    super::opus::AndroidOpus::open(
                        _source,
                        binding.selected_spec.format.channels as u8,
                        *hifi,
                    )
                    .ok_or("Android Opus codec unavailable")?,
                )
                    as Box<dyn capyio_audio::codec::OpusBlockCodec>)
            } else {
                None
            };
            #[cfg(not(target_os = "android"))]
            let codec = {
                let _ = negotiated;
                None
            };
            *slot = Some((
                m.stream,
                m.epoch,
                capyio_native_audio_lan::cdp::AudioWire::with_hifi(binding.clone(), codec, *hifi)?,
            ));
        }
        f(&mut slot.as_mut().unwrap().2)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_io_capyio_camera_lab_CdpMedia_transform(
    mut env: EnvUnowned<'_>,
    _class: JClass<'_>,
    stream: JString<'_>,
    op: jint,
    input: JByteArray<'_>,
) -> jbyteArray {
    env.with_env(|env| -> jni::errors::Result<_> {
        let result = (|| -> Result<Vec<u8>, String> {
            let id: StreamId = string(env, stream)?
                .parse()
                .map_err(|_| "invalid stream UUID")?;
            let limit = match op {
                // CAVC v1/v2 fixed header plus the maximum encoded AU. The
                // network window retains only the slices currently in flight.
                1 => 56 + 4 * 1024 * 1024,
                3 => 1200,
                6 => 1144,
                7 => 48,
                4 | 5 | 8 | 9 => 0,
                _ => return Err("invalid media operation".into()),
            };
            if input.len(env).map_err(|e| e.to_string())? > limit {
                return Err("media record too large".into());
            }
            let bytes = env.convert_byte_array(&input).map_err(|e| e.to_string())?;
            let (m, ttl) = authorized(id, matches!(op, 1 | 3 | 6 | 7 | 8 | 9))?;
            let mut c = m.channel.lock().map_err(|_| "media owner unavailable")?;
            let expiry = Instant::now() + ttl.min(Duration::from_secs(2));
            match (m.mode, op) {
                (Delivery::OrderedReliable, 1) => {
                    c.send_batch(bytes.chunks(1144), expiry)
                        .map_err(|e| e.to_string())?;
                    Ok(Vec::new())
                }
                (Delivery::OrderedReliable, 8) => {
                    c.poll_outbound(expiry).map_err(|e| e.to_string())?;
                    Ok(vec![u8::from(c.has_outstanding())])
                }
                (Delivery::OrderedReliable, 9) => {
                    c.flush(expiry).map_err(|e| e.to_string())?;
                    Ok(Vec::new())
                }
                (Delivery::DeadlineDatagram, 6 | 7)
                    if (op == 6 && m.gamepad) || (op == 7 && m.motion && bytes.len() == 48) =>
                {
                    let sent = c
                        .send_deadline(
                            &bytes,
                            expiry.min(Instant::now() + Duration::from_millis(25)),
                        )
                        .map_err(|e| e.to_string())?;
                    if sent && op == 7 {
                        drop(c);
                        if let Ok(mut runtimes) = catalog_runtimes().lock() {
                            for host in runtimes
                                .values_mut()
                                .filter(|host| host.media_streams.contains_key(&id))
                            {
                                if host
                                    .runtime
                                    .route(m.route)
                                    .is_ok_and(|r| r.state == RouteState::Starting)
                                    && host.runtime.activate_route(m.route).is_ok()
                                {
                                    host.audio_status_pending.insert(m.route);
                                }
                            }
                        }
                    }
                    Ok(vec![u8::from(sent)])
                }
                (Delivery::DeadlineDatagram, 3) => {
                    audio_worker(&m, true, |wire| {
                        wire.send(
                            &mut c,
                            &bytes,
                            expiry.min(Instant::now() + Duration::from_millis(180)),
                        )
                    })?;
                    Ok(Vec::new())
                }
                (Delivery::DeadlineDatagram, 4 | 5) => {
                    let bytes = audio_worker(&m, false, |wire| {
                        use capyio_audio::mixer::AudioBearer;
                        let Some(mut bytes) = wire.receive(
                            &mut c,
                            expiry.min(Instant::now() + Duration::from_millis(30)),
                        )?
                        else {
                            return Ok(Vec::new());
                        };
                        if op == 5 {
                            let path = match wire.bearer(&c) {
                                AudioBearer::Usb => 0,
                                AudioBearer::Lan => 1,
                                AudioBearer::Wireless => 2,
                                AudioBearer::Tailscale => 3,
                            };
                            bytes.insert(0, path);
                        }
                        Ok(bytes)
                    })?;
                    drop(c);
                    let (live, _) = authorized(id, false)?;
                    if !Arc::ptr_eq(&live.channel, &m.channel) {
                        return Err("stream replaced".into());
                    }
                    Ok(bytes)
                }
                _ => Err("wrong media delivery policy".into()),
            }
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
