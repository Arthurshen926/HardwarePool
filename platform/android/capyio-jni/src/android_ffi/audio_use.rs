use super::*;
use capyio_core::*;
use capyio_protocol::{NativeAudioDataOffer, NativeAudioEndpoint, NativeAudioPreset};

fn order_pending_statuses(pending: &mut [&Route]) {
    pending.sort_by_key(|route| {
        !matches!(
            route.state,
            RouteState::Stopped | RouteState::Failed | RouteState::Offline
        ) && route.authorization != AuthorizationState::Denied
    });
}

const UNTRUSTED_AUDIO_ADDRESS: &str = "CAPY.ANDROID.AUDIO_ADDRESS_UNSUPPORTED";

fn local_port(host: &AndroidCatalogRuntimeV1, route: &Route) -> Option<(PortRef, &'static str)> {
    let local = host.runtime.snapshot().local_node;
    for (port, class, direction) in [
        (route.source, CapabilityClass::Microphone, "microphone"),
        (route.sink, CapabilityClass::Speaker, "speaker"),
    ] {
        if port.node_id == local.id
            && local
                .capabilities
                .get(&port.capability_id)
                .is_some_and(|cap| cap.class == class)
            && route.profile == ProfileId::audio_frames_v1()
        {
            return Some((port, direction));
        }
    }
    None
}

fn authority(host: &AndroidCatalogRuntimeV1, route: &Route, now: u64) -> Option<u64> {
    let (port, _) = local_port(host, route)?;
    let AuthorizationState::Authorized {
        expires_at_ms: Some(expiry),
    } = route.authorization
    else {
        return None;
    };
    let expiry = expiry.min(
        host.runtime
            .route_port_lease_claim(route.id, port)?
            .expires_at_ms,
    );
    (expiry > now
        && host
            .runtime
            .session(route.session_id)
            .is_ok_and(|s| s.state == SessionState::Ready)
        && host
            .runtime
            .route_port_lease_claim(route.id, port)
            .is_some_and(|lease| lease.expires_at_ms > now))
    .then_some(expiry)
}

pub(super) fn receive_offer(
    host: &mut AndroidCatalogRuntimeV1,
    peer: &Route,
    offer: NativeAudioDataOffer,
    link: &mut CatalogControlLink,
    now: u64,
) -> Result<(), String> {
    let local = host.runtime.route(peer.id).map_err(|e| e.to_string())?;
    let (_, direction) = local_port(host, local).ok_or("audio offer is not for local hardware")?;
    let Ok((local_address, peer_address)) = link.native_audio_ipv4_endpoints() else {
        return record_failure(
            host,
            peer.id,
            UNTRUSTED_AUDIO_ADDRESS,
            "此连接无法协商音频地址，请在可信的局域网或 Tailscale IPv4 网络重新连接",
        );
    };
    if authority(host, local, now).is_none()
        || offer.owner(peer) == local.source.node_id && direction == "microphone"
        || offer.owner(peer) == local.sink.node_id && direction == "speaker"
        || offer.preset
            != if direction == "microphone" {
                NativeAudioPreset::PcmS16le48000Mono
            } else {
                NativeAudioPreset::PcmS16le48000Stereo
            }
    {
        return Err("audio offer lacks current local authority or preset".into());
    }
    if let Some(existing) = host.audio_uses.get(&peer.id) {
        if existing.offer != offer || existing.peer_route.epoch != peer.epoch {
            return Err("audio offer changed within one Route epoch".into());
        }
        return Ok(());
    }
    host.audio_uses.retain(|id, _| {
        host.runtime.route(*id).is_ok_and(|r| {
            !matches!(
                r.state,
                RouteState::Stopped | RouteState::Offline | RouteState::Failed
            )
        })
    });
    let capacity = if direction == "speaker" {
        capyio_audio::mixer::MIXER_INPUTS
    } else {
        1
    };
    if host
        .audio_uses
        .values()
        .filter(|job| local_port(host, &job.peer_route).is_some_and(|(_, d)| d == direction))
        .count()
        >= capacity
    {
        return Err("audio hardware is busy".into());
    }
    let observed_state = local.state;
    let keys = link
        .accept_stream(
            peer,
            offer.stream_id,
            capyio_control_link::media::Delivery::DeadlineDatagram,
            now,
        )
        .map_err(|e| e.to_string())?;
    media::install(host, peer, offer.stream_id, keys)?;
    #[cfg(target_os = "android")]
    let opus = offer.adaptive_opus
        && super::opus::AndroidOpus::open(
            direction == "microphone",
            offer.preset.channels(),
            offer.hifi_opus,
        )
        .is_some();
    #[cfg(not(target_os = "android"))]
    let opus = false;
    if let Some(m) = host.media_streams.get_mut(&offer.stream_id) {
        m.audio = Some((
            capyio_audio::AudioMediaStreamBinding {
                session_id: peer.session_id,
                route_id: peer.id,
                stream_id: offer.stream_id,
                stream_epoch: peer.epoch as u32,
                selected_spec: if offer.preset.channels() == 1 {
                    capyio_audio::AudioStreamSpec::voice_interactive()
                } else {
                    capyio_audio::AudioStreamSpec::media_balanced()
                },
            },
            opus,
            opus && offer.hifi_opus,
        ));
    }
    host.audio_uses.insert(
        peer.id,
        crate::AndroidAudioUse {
            level: None,
            level_sent_at: 0,
            level_sequence: 0,
            peer_route: peer.clone(),
            offer,
            local_address,
            peer_address,
            local_port: None,
            adaptive_opus: opus,
            offer_pending: false,
            observed_state,
        },
    );
    Ok(())
}

pub(super) fn remote_status(
    host: &mut AndroidCatalogRuntimeV1,
    status: &capyio_protocol::ValidatedRouteStatus,
    now: u64,
) -> Result<(), String> {
    let peer = &status.route;
    if local_port(host, peer).is_none() {
        return Ok(());
    }
    let local = host
        .runtime
        .route(peer.id)
        .map_err(|e| e.to_string())?
        .clone();
    if let Some(check) = &status.audio_check {
        if check.action == 3 && authority(host, &local, now).is_some() && peer.epoch == local.epoch
        {
            let live_ids: std::collections::BTreeSet<_> = host
                .runtime
                .snapshot()
                .routes
                .iter()
                .filter(|r| matches!(r.state, RouteState::Starting | RouteState::Active))
                .map(|r| r.id)
                .collect();
            host.audio_checks.retain(|id, _| live_ids.contains(id));
            if host.audio_checks.contains_key(&peer.id) || host.audio_checks.len() < 2 {
                host.audio_checks
                    .insert(peer.id, (check.clone(), now, false));
            }
        }
        if check.action >= 3
            && authority(host, &local, now).is_some()
            && peer.epoch == local.epoch
            && let Some((current, _, _)) = host.audio_checks.get(&peer.id)
            && current.request_id == check.request_id
        {
            host.audio_checks
                .insert(peer.id, (check.clone(), now, false));
        }
        return Ok(());
    }
    if peer.authorization == AuthorizationState::Denied
        && local.authorization == AuthorizationState::Pending
    {
        host.runtime
            .deny_pending_route(peer.id)
            .map_err(|e| e.to_string())?;
    }
    if matches!(
        peer.state,
        RouteState::Stopped | RouteState::Offline | RouteState::Failed
    ) {
        crate::audio_lifecycle::stop_audio_route(&mut host.runtime, peer.id, now)
            .map_err(|e| e.to_string())?;
    }
    if let Some(failure) = &status.audio_failure
        && !host.runtime.snapshot().problems.iter().any(|p| {
            p.related_route == Some(peer.id)
                && p.code == failure.code
                && p.human_message == failure.message
        })
    {
        record_failure(host, peer.id, &failure.code, &failure.message)?;
    }
    Ok(())
}

pub(super) enum Publication {
    ManualProposal(Route),
    Check(Route, capyio_protocol::v1::AudioCheck),
    Level(Route, capyio_protocol::AudioLevel),
    Status(Route, Option<capyio_protocol::AudioFailure>),
    Offer(Route, NativeAudioDataOffer),
}
impl Publication {
    pub(super) fn send(self, link: &mut CatalogControlLink, now: u64) -> Result<(), String> {
        match self {
            Self::ManualProposal(route) => link.send_manual_route_proposal(&route),
            Self::Check(route, check) => link.send_audio_check(&route, &check, now),
            Self::Level(route, level) => link.send_audio_level(&route, level, now),
            Self::Status(route, None) => link.send_route_status(&route),
            Self::Status(route, Some(problem)) => link.send_audio_failure(&route, &problem),
            Self::Offer(route, offer) => link.send_native_audio_data_offer(&route, offer, now),
        }
        .map_err(|e| e.to_string())
    }
}

pub(super) fn publications(
    host: &mut AndroidCatalogRuntimeV1,
    link: &CatalogControlLink,
    now: u64,
) -> Result<Vec<Publication>, String> {
    let mut outgoing = Vec::new();
    let local_id = host.runtime.snapshot().local_node.id;
    let check_ids: Vec<_> = host.audio_checks.keys().copied().collect();
    for id in check_ids {
        let route = host.runtime.route(id).map_err(|e| e.to_string())?.clone();
        let allowed = authority(host, &route, now).is_some()
            && matches!(route.state, RouteState::Starting | RouteState::Active);
        if let Some((check, started, pending)) = host.audio_checks.get_mut(&id) {
            if !allowed && check.action <= 3 {
                check.action = 6;
                check.detail = "音频通路已结束，自检结果失效".into();
                *pending = false;
            } else if check.action <= 3 && now.saturating_sub(*started) > 12_000 {
                check.action = 5;
                check.detail = "未收到 Windows 自检结果，请检查两端版本和连接后重试".into();
                *pending = false;
            }
            if *pending && route.session_id == link.session_id() && allowed {
                outgoing.push(Publication::Check(route.clone(), check.clone()));
                *pending = false;
            }
        }
    }
    for (id, job) in &mut host.audio_uses {
        if let Some((level, sampled)) = job.level
            && now.saturating_sub(sampled) <= 1000
            && now.saturating_sub(job.level_sent_at) >= 250
            && let Ok(route) = host.runtime.route(*id)
            && route.session_id == link.session_id()
            && route.source.node_id == local_id
            && matches!(route.state, RouteState::Starting | RouteState::Active)
        {
            outgoing.push(Publication::Level(route.clone(), level));
            job.level = None;
            job.level_sent_at = now;
        }
    }
    let mut pending: Vec<_> = std::mem::take(&mut host.audio_status_pending)
        .into_iter()
        .map(|id| host.runtime.route(id).map_err(|e| e.to_string()))
        .collect::<Result<_, _>>()?;
    order_pending_statuses(&mut pending);
    for route in pending {
        let id = route.id;
        if route.session_id == link.session_id() {
            let snapshot = host.runtime.snapshot();
            let failure = snapshot
                .problems
                .iter()
                .rev()
                .find(|p| p.related_route == Some(id));
            if let Some(failure) = failure
                && matches!(
                    route.state,
                    RouteState::Stopped | RouteState::Offline | RouteState::Failed
                )
            {
                outgoing.push(Publication::Status(
                    route.clone(),
                    Some(capyio_protocol::AudioFailure {
                        code: failure.code.clone(),
                        message: failure.human_message.clone(),
                    }),
                ));
            } else if route.state == RouteState::Draft
                && route.authorization == AuthorizationState::Pending
                && (host.audio_local_intent.contains(&id)
                    || host
                        .camera_use
                        .as_ref()
                        .is_some_and(|use_| use_.route_id == id && use_.local_intent))
            {
                outgoing.push(Publication::ManualProposal(route.clone()));
            } else {
                outgoing.push(Publication::Status(route.clone(), None));
            }
        } else {
            host.audio_status_pending.insert(id);
        }
    }
    let ids: Vec<_> = host
        .audio_uses
        .iter()
        .filter(|(_, job)| job.offer_pending)
        .map(|(id, _)| *id)
        .collect();
    for id in ids {
        let route = host.runtime.route(id).map_err(|e| e.to_string())?.clone();
        if route.session_id != link.session_id() || authority(host, &route, now).is_none() {
            continue;
        }
        let job = host.audio_uses.get_mut(&id).ok_or("audio job missing")?;
        let mut advertisement = job.peer_route.clone();
        advertisement.authorization = route.authorization;
        let offer = NativeAudioDataOffer {
            adaptive_opus: job.adaptive_opus,
            hifi_opus: job.adaptive_opus && job.offer.hifi_opus,
            port: job.local_port.ok_or("audio port not prepared")?,
            stream_id: job.offer.stream_id,
            endpoint: if job.offer.endpoint == NativeAudioEndpoint::Source {
                NativeAudioEndpoint::Sink
            } else {
                NativeAudioEndpoint::Source
            },
            preset: job.offer.preset,
        };
        outgoing.push(Publication::Offer(advertisement, offer));
        job.offer_pending = false;
    }
    Ok(outgoing)
}

fn fail(host: &mut AndroidCatalogRuntimeV1, id: RouteId) -> Result<(), String> {
    fail_message(host, id, "音频硬件启动失败或授权已结束")
}

fn fail_message(
    host: &mut AndroidCatalogRuntimeV1,
    id: RouteId,
    message: &str,
) -> Result<(), String> {
    record_failure(host, id, "CAPY.ANDROID.AUDIO_ROUTE_FAILED", message)
}

fn record_failure(
    host: &mut AndroidCatalogRuntimeV1,
    id: RouteId,
    code: &str,
    message: &str,
) -> Result<(), String> {
    host.runtime
        .report_route_offline(
            id,
            Problem {
                id: ProblemId::new(),
                code: code.into(),
                category: ProblemCategory::Adapter,
                severity: ProblemSeverity::Error,
                retryable: true,
                related_node: None,
                related_adapter: None,
                related_route: Some(id),
                human_message: message.into(),
                technical_detail: None,
            },
        )
        .map_err(|e| e.to_string())?;
    host.audio_status_pending.insert(id);
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeCatalogRuntime_nativeAudioUse(
    mut env: EnvUnowned<'_>,
    _class: JClass<'_>,
    handle: jlong,
    action: JString<'_>,
    id: JString<'_>,
    peer: JString<'_>,
    direction: JString<'_>,
    port: jint,
) -> jbyteArray {
    env.with_env(|env|->jni::errors::Result<_>{
        let result=(||->Result<Vec<u8>,String>{
            let action=string(env,action)?;let id=string(env,id)?;let peer=string(env,peer)?;let direction=string(env,direction)?;
            let mut registry=catalog_runtimes().lock().map_err(|_|"Runtime registry poisoned")?;
            let host=registry.get_mut(&catalog_handle(handle)?).ok_or("unknown Runtime")?;
            let now=SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e|e.to_string())?.as_millis() as u64;
            host.runtime.expire_port_leases(now);
            if action=="peers" {
                let snapshot=host.runtime.snapshot();
                let peers:Vec<_>=snapshot.peers.iter().filter(|peer|snapshot.sessions.iter().any(|s|s.remote_node_id==peer.id&&s.state==SessionState::Ready)).filter_map(|peer|{
                    let directions:Vec<_>=[("microphone","d41251b3-63ed-4e83-807e-4c4ab9b20d21",PortDirection::Sink),("speaker","d41251b3-63ed-4e83-807e-4c4ab9b20d22",PortDirection::Source)].into_iter()
                        .filter(|(_,id,direction)|peer.capabilities.values().any(|cap|cap.id.to_string()==*id&&cap.ports.values().any(|p|p.direction==*direction&&p.profile==ProfileId::audio_frames_v1())))
                        .map(|(direction,_,_)|direction).collect();
                    (!directions.is_empty()).then(||serde_json::json!({"nodeId":peer.id.to_string(),"displayName":peer.display_name,"directions":directions}))
                }).collect();
                return serde_json::to_vec(&peers).map_err(|e|e.to_string());
            }
            let running:Vec<_>=host.audio_uses.keys().copied().collect();
            for id in running {
                let route=host.runtime.route(id).map_err(|e|e.to_string())?.clone();
                if matches!(route.state,RouteState::Starting|RouteState::Active)&&authority(host,&route,now).is_none(){fail(host,id)?;}
                let state=host.runtime.route(id).map_err(|e|e.to_string())?.state;
                let job=host.audio_uses.get_mut(&id).ok_or("audio job missing")?;
                if state!=job.observed_state {job.observed_state=state;host.audio_status_pending.insert(id);}
            }
            if action=="drained"{
                let old:RouteId=id.parse().map_err(|_|"invalid drained route")?;
                let r=host.runtime.route(old).map_err(|e|e.to_string())?;
                if local_port(host,r).is_some() && let Some((p,_,f))=host.runtime.drains_for(r.session_id).into_iter().find(|(_,r,_)|*r==old){
                    host.runtime.acknowledge_drain(p,old,f,true).map_err(|e|e.to_string())?;
                    host.audio_uses.remove(&old);
                }
            }else if action=="check_start" || action=="check_cancel" {
                let route_id:RouteId=id.parse().map_err(|_|"invalid self-check Route")?;
                let route=host.runtime.route(route_id).map_err(|e|e.to_string())?;
                if authority(host,route,now).is_none() || !matches!(route.state,RouteState::Starting|RouteState::Active) {return Err("请先启动并授权此路音频，再进行自检".into());}
                if action=="check_cancel" {
                    if let Some((check,_,pending))=host.audio_checks.get_mut(&route_id) && check.request_id==peer && check.action<=3 {check.action=2;*pending=true;}
                } else {
                    let check=capyio_protocol::v1::AudioCheck{request_id:peer,action:1,..Default::default()};
                    capyio_protocol::validate_audio_check(&check,route).map_err(|e|e.to_string())?;
                    if host.audio_checks.get(&route_id).is_some_and(|(c,_,_)|c.action<=3){return Err("自检正在进行，请等待或取消".into());}
                    let live_ids:std::collections::BTreeSet<_>=host.runtime.snapshot().routes.iter().filter(|r|matches!(r.state,RouteState::Starting|RouteState::Active)).map(|r|r.id).collect();
                    host.audio_checks.retain(|id,_|live_ids.contains(id));
                    if host.audio_checks.len()>=2 && !host.audio_checks.contains_key(&route_id){return Err("自检任务已达上限".into());}
                    host.audio_checks.insert(route_id,(check,now,true));
                }
            } else if action=="start" {
                let snapshot=host.runtime.snapshot();
                if snapshot.routes.iter().any(|r|local_port(host,r).is_some_and(|(_,d)|d==direction)
                    && (direction=="microphone" || host.runtime.session(r.session_id).is_ok_and(|s|s.remote_node_id.to_string()==peer))
                    && !matches!(r.state,RouteState::Stopped|RouteState::Offline|RouteState::Failed)
                    && r.authorization!=AuthorizationState::Denied) {return Err("audio direction already has a pending or running Route".into());}
                let session=snapshot.sessions.iter().find(|s|s.remote_node_id.to_string()==peer && s.state==SessionState::Ready).ok_or("peer is not connected")?;
                let (class,suffix)=match direction.as_str(){"microphone"=>(CapabilityClass::Microphone,("21","31")),"speaker"=>(CapabilityClass::Speaker,("22","32")),_=>return Err("unknown audio direction".into())};
                let cap=snapshot.local_node.capabilities.values().find(|c|c.class==class).ok_or("audio hardware not published")?;
                let endpoint=cap.ports.values().find(|p|p.profile==ProfileId::audio_frames_v1()).ok_or("audio Port absent")?;
                let local=PortRef{node_id:snapshot.local_node.id,capability_id:cap.id,port_id:endpoint.id};
                let remote=PortRef{node_id:session.remote_node_id,capability_id:format!("d41251b3-63ed-4e83-807e-4c4ab9b20d{}",suffix.0).parse().map_err(|_|"invalid cap")?,port_id:format!("d41251b3-63ed-4e83-807e-4c4ab9b20d{}",suffix.1).parse().map_err(|_|"invalid port")?};
                let (source,sink)=if direction=="microphone"{(local,remote)}else{(remote,local)};
                let id=host.runtime.create_route(session.id,source,sink,RouteBackend::AdapterManaged).map_err(|e|e.to_string())?;
                host.audio_local_intent.insert(id);host.audio_status_pending.insert(id);
            } else if action=="prepared" {
                let id:RouteId=id.parse().map_err(|_|"invalid audio Route")?;
                let job=host.audio_uses.get_mut(&id).ok_or("audio offer absent")?;
                job.local_port=Some(u16::try_from(port).ok().filter(|p|*p>0).ok_or("invalid audio port")?);job.offer_pending=true;
            } else if action=="active" || action=="failed" || action=="busy" || action=="permission_denied" {
                let id:RouteId=id.parse().map_err(|_|"invalid audio Route")?;
                let route=host.runtime.route(id).map_err(|e|e.to_string())?;
                if action=="active" && route.state==RouteState::Starting && authority(host,route,now).is_some() {
                    host.runtime.activate_route(id).map_err(|e|e.to_string())?;host.audio_status_pending.insert(id);
                } else if action=="busy" && matches!(route.state,RouteState::Draft|RouteState::Prepared|RouteState::Starting|RouteState::Active){fail_message(host,id,"本机音频正由另一项使用（可能是旧版高级入口）占用。请先停止原会话，再从跨设备音频开始；不会自动接管或停止已有音频。")?;}
                else if action=="permission_denied" && local_port(host,route).is_some_and(|(_,direction)|direction=="microphone") && matches!(route.state,RouteState::Draft|RouteState::Prepared|RouteState::Starting|RouteState::Active){fail_message(host,id,"未获得 Android 系统麦克风权限，尚未开始录音。请在系统设置 → 应用 → 当前 CapyIO → 权限中允许麦克风，返回软件后重新申请。CapyIO 内的设备配对或资源允许不能代替系统录音权限。")?;}
                else if action=="failed" && matches!(route.state,RouteState::Draft|RouteState::Prepared|RouteState::Starting|RouteState::Active){fail(host,id)?;}
            } else if action=="stop" {
                let snapshot = host.runtime.snapshot();
                let mut matching = snapshot.routes.iter().filter(|r| local_port(host,r).is_some_and(|(_,d)|d==direction)
                    && (id.is_empty() || r.id.to_string()==id) && !matches!(r.state,RouteState::Stopped|RouteState::Offline|RouteState::Failed));
                if let Some(route) = matching.next() {
                    if matching.next().is_some(){return Err("select an exact audio Route to stop".into());}
                    crate::audio_lifecycle::stop_audio_route(&mut host.runtime,route.id,now).map_err(|e|e.to_string())?;
                    host.audio_status_pending.insert(route.id);
                }
            }
            let snapshot=host.runtime.snapshot();
            let mut output=Vec::new();
            let mut ordered_routes:Vec<_>=snapshot.routes.iter().collect();
            ordered_routes.sort_by_key(|route|snapshot.events.iter().find_map(|event|match event.kind{
                capyio_runtime::RuntimeEventKind::RouteChanged{route_id,..} if route_id==route.id=>Some(event.sequence),
                _=>None,
            }).unwrap_or(0));
            for route in ordered_routes {
                let Some((_,direction))=local_port(host,route)else{continue};
                let expires=authority(host,route,now);
                let job=host.audio_uses.get(&route.id);
                let problem=snapshot.problems.iter().rev().find(|p|p.related_route==Some(route.id));
                let live=expires.is_some() && !matches!(route.state,RouteState::Stopped|RouteState::Failed|RouteState::Offline) && route.authorization!=AuthorizationState::Denied
                    && job.is_none_or(|job|!matches!(route.state,RouteState::Starting|RouteState::Active)||route.epoch==job.peer_route.epoch);
                output.push(serde_json::json!({"routeId":route.id.to_string(),"sessionId":route.session_id.to_string(),"peerNodeId":if direction=="microphone"{route.sink.node_id}else{route.source.node_id}.to_string(),"direction":direction,
                    "status":if route.authorization==AuthorizationState::Denied{"idle"}else{match route.state{RouteState::Draft=>if route.authorization==AuthorizationState::Pending{"awaiting_consent"}else{"starting"},RouteState::Prepared|RouteState::Starting=>"starting",RouteState::Active=>"active",RouteState::Stopping=>"stopping",RouteState::Stopped if problem.is_none()=>"idle",_=>"failed"}},
                    "sourceName":snapshot.peers.iter().find(|p|p.id==route.source.node_id).and_then(|p|p.capabilities.get(&route.source.capability_id)).map(|c|&c.display_name),
                    "selfCheck":host.audio_checks.get(&route.id).map(|(c,_,_)|serde_json::json!({"routeId":route.id.to_string(),"requestId":c.request_id,"action":c.action,"captureSeen":c.capture_seen,"windowsReceived":c.windows_received,"consumerReceived":c.consumer_received,"signalDetected":c.signal_detected,"detail":c.detail})),
                    "draining":host.runtime.drains_for(route.session_id).iter().any(|(_,id,_)|*id==route.id),
                    "endpointPrepared":job.is_some_and(|job|job.local_port.is_some()),
                    "waitingMedia":direction=="speaker"&&route.state==RouteState::Starting&&live&&job.is_some_and(|job|job.local_port.is_some()),
                    "message":if direction=="speaker"&&route.state==RouteState::Starting{Some("正在等待 Windows 声音数据；尚未确认播放")}else if direction=="microphone"&&route.state==RouteState::Active{Some("本机麦克风已采集音频；请在 Windows 应用中选择 CapyIO 虚拟麦克风确认录音")}else{None},
                    "shouldPrepare":live&&job.is_some(),"shouldRun":live&&matches!(route.state,RouteState::Starting|RouteState::Active),"expiresAtMs":expires,
                    "error":problem.map(|p|format!("{}: {}",p.code,p.human_message)),
                    "config":job.map(|job|serde_json::json!({"localHost":job.local_address,"host":job.peer_address,"peerPort":job.offer.port,"streamId":job.offer.stream_id.to_string(),"epoch":job.peer_route.epoch}))}));
            }
            serde_json::to_vec(&output).map_err(|e|e.to_string())
        })();
        Ok(match result{Ok(bytes)=>byte_array(env,&bytes),Err(error)=>{throw(env,"java/lang/IllegalStateException",error);ptr::null_mut()}})
    }).resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeCatalogRuntime_nativeAudioLevel(
    mut env: EnvUnowned<'_>,
    _class: JClass<'_>,
    handle: jlong,
    id: JString<'_>,
    peak: jint,
    sequence: jlong,
) {
    env.with_env(|env| -> jni::errors::Result<()> {
        let result = (|| -> Result<(), String> {
            let id: RouteId = string(env, id)?
                .parse()
                .map_err(|_| "invalid audio Route")?;
            if !(0..=1000).contains(&peak) || sequence <= 0 {
                return Err("invalid audio level".into());
            }
            let mut registry = catalog_runtimes()
                .lock()
                .map_err(|_| "Runtime registry poisoned")?;
            let host = registry
                .get_mut(&catalog_handle(handle)?)
                .ok_or("Runtime absent")?;
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|e| e.to_string())?
                .as_millis() as u64;
            let route = host.runtime.route(id).map_err(|e| e.to_string())?;
            if local_port(host, route).map(|(_, d)| d) != Some("microphone")
                || authority(host, route, now).is_none()
                || !matches!(route.state, RouteState::Starting | RouteState::Active)
            {
                return Ok(());
            }
            if let Some(job) = host.audio_uses.get_mut(&id)
                && sequence as u64 > job.level_sequence
            {
                job.level_sequence = sequence as u64;
                job.level = Some((
                    capyio_protocol::AudioLevel {
                        peak_permille: peak as u16,
                        sequence: sequence as u64,
                    },
                    now,
                ));
            }
            Ok(())
        })();
        if let Err(error) = result {
            throw(env, "java/lang/IllegalStateException", error);
        }
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod status_order_tests {
    use super::*;

    #[test]
    fn terminal_status_precedes_a_lexicographically_earlier_draft() {
        let port = PortRef {
            node_id: NodeId::new(),
            capability_id: CapabilityId::new(),
            port_id: PortId::new(),
        };
        let draft = Route {
            id: "00000000-0000-4000-8000-000000000001".parse().unwrap(),
            session_id: SessionId::new(),
            source: port,
            sink: port,
            profile: ProfileId::gamepad_state_v1(),
            backend: RouteBackend::AdapterManaged,
            compatible_formats: vec![],
            compatible_qos_modes: Default::default(),
            selected_format: None,
            selected_qos_mode: None,
            state: RouteState::Draft,
            authorization: AuthorizationState::Pending,
            epoch: 0,
            diagnostic_ids: vec![],
        };
        for (state, authorization) in [
            (RouteState::Stopped, AuthorizationState::Pending),
            (RouteState::Failed, AuthorizationState::Pending),
            (RouteState::Offline, AuthorizationState::Pending),
            (RouteState::Draft, AuthorizationState::Denied),
        ] {
            let old = Route {
                id: "00000000-0000-4000-8000-000000000002".parse().unwrap(),
                state,
                authorization,
                ..draft.clone()
            };
            assert!(draft.id < old.id);
            let mut pending = [&draft, &old];
            order_pending_statuses(&mut pending);
            assert_eq!(pending, [&old, &draft]);
        }
    }
}
