use super::*;
use capyio_core::*;
use capyio_protocol::CameraDataOffer;

pub(super) const SINK_CAP: &str = "d41251b3-63ed-4e83-807e-4c4ab9b20e21";

fn camera_source(node: &NodeDescriptor) -> Option<PortRef> {
    node.capabilities.values().find_map(|cap| {
        if cap.class != CapabilityClass::Camera || cap.availability != Availability::Available {
            return None;
        }
        cap.ports
            .values()
            .find(|port| {
                port.direction == PortDirection::Source
                    && port.profile == ProfileId::video_frames_v1()
            })
            .map(|port| PortRef {
                node_id: node.id,
                capability_id: cap.id,
                port_id: port.id,
            })
    })
}

pub(super) fn can_auto_allow(host: &AndroidCatalogRuntimeV1, route: &Route) -> bool {
    route.profile == ProfileId::video_frames_v1()
        && host
            .camera_use
            .as_ref()
            .is_some_and(|job| job.route_id == route.id)
        && camera_source(&host.runtime.snapshot().local_node) == Some(route.source)
}

pub(super) fn is_local_camera(host: &AndroidCatalogRuntimeV1, r: &Route) -> bool {
    let node = host.runtime.snapshot().local_node;
    r.source.node_id == node.id
        && r.profile == ProfileId::video_frames_v1()
        && node
            .capabilities
            .get(&r.source.capability_id)
            .is_some_and(|c| c.class == CapabilityClass::Camera)
}
pub(super) fn authority(host: &AndroidCatalogRuntimeV1, r: &Route, now: u64) -> Option<u64> {
    let AuthorizationState::Authorized {
        expires_at_ms: Some(expiry),
    } = r.authorization
    else {
        return None;
    };
    (is_local_camera(host, r)
        && expiry > now
        && host
            .runtime
            .session(r.session_id)
            .is_ok_and(|s| s.state == SessionState::Ready)
        && host
            .runtime
            .route_port_lease_claim(r.id, r.source)
            .is_some_and(|l| l.expires_at_ms > now))
    .then_some(expiry)
}
fn fail(host: &mut AndroidCatalogRuntimeV1, id: RouteId) -> Result<(), String> {
    host.runtime
        .report_route_offline(
            id,
            Problem {
                id: ProblemId::new(),
                code: "CAPY.ANDROID.CAMERA_ROUTE_FAILED".into(),
                category: ProblemCategory::Adapter,
                severity: ProblemSeverity::Error,
                retryable: true,
                related_node: None,
                related_adapter: None,
                related_route: Some(id),
                human_message: "相机发送失败或授权已结束".into(),
                technical_detail: None,
            },
        )
        .map_err(|e| e.to_string())?;
    host.audio_status_pending.insert(id);
    Ok(())
}
pub(super) fn receive_status(
    host: &mut AndroidCatalogRuntimeV1,
    peer: &Route,
    offer: Option<CameraDataOffer>,
    link: &mut CatalogControlLink,
    address: String,
    now: u64,
) -> Result<(), String> {
    if !is_local_camera(host, peer) {
        return Ok(());
    }
    if host.camera_use.as_ref().is_some_and(|j| {
        j.route_id != peer.id
            && host.runtime.route(j.route_id).is_ok_and(|r| {
                !matches!(
                    r.state,
                    RouteState::Stopped | RouteState::Offline | RouteState::Failed
                ) && r.authorization != AuthorizationState::Denied
            })
    }) {
        // The independent Source lease denies concurrent camera use; don't replace its owner.
        return Ok(());
    }
    if host
        .camera_use
        .as_ref()
        .is_none_or(|j| j.route_id != peer.id)
    {
        host.camera_use = Some(crate::AndroidCameraUse {
            control: None,
            route_id: peer.id,
            offer: None,
            local_intent: false,
        });
    }
    if let Some(offer) = offer {
        let r = host.runtime.route(peer.id).map_err(|e| e.to_string())?;
        if authority(host, r, now).is_none()
            || offer.port != 38173
            || peer.epoch == 0
            || peer.epoch > i32::MAX as u64
        {
            return Err("camera offer lacks current Source authority".into());
        }
        let job = host.camera_use.as_ref().ok_or("camera job missing")?;
        if job
            .offer
            .as_ref()
            .is_some_and(|(old, _, epoch)| *old != offer || *epoch != peer.epoch)
        {
            return Err("camera offer changed within Route".into());
        }
        if job.offer.is_none() {
            let keys = link
                .accept_stream(
                    peer,
                    offer.stream_id,
                    capyio_control_link::media::Delivery::OrderedReliable,
                    now,
                )
                .map_err(|e| e.to_string())?;
            media::install(host, peer, offer.stream_id, keys)?;
        }
        host.camera_use.as_mut().unwrap().offer = Some((offer, address, peer.epoch));
    }
    let r = host
        .runtime
        .route(peer.id)
        .map_err(|e| e.to_string())?
        .clone();
    if peer.authorization == AuthorizationState::Denied
        && r.authorization == AuthorizationState::Pending
    {
        host.runtime
            .deny_pending_route(r.id)
            .map_err(|e| e.to_string())?;
    }
    if matches!(
        peer.state,
        RouteState::Stopped | RouteState::Failed | RouteState::Offline
    ) && matches!(
        r.state,
        RouteState::Prepared | RouteState::Starting | RouteState::Active
    ) {
        host.runtime
            .begin_route_stop(r.id)
            .map_err(|e| e.to_string())?;
        host.runtime.stop_route(r.id).map_err(|e| e.to_string())?;
    } else if matches!(
        peer.state,
        RouteState::Stopped | RouteState::Failed | RouteState::Offline
    ) && r.state == RouteState::Draft
        && matches!(r.authorization, AuthorizationState::Authorized { .. })
    {
        fail(host, r.id)?;
    }
    Ok(())
}

pub(super) fn controls(
    host: &mut AndroidCatalogRuntimeV1,
    link: &mut CatalogControlLink,
    now: u64,
) -> Result<(), String> {
    let command = link.take_camera_control();
    let Some(job) = host.camera_use.as_ref() else {
        return Ok(());
    };
    let Ok(r) = host.runtime.route(job.route_id) else {
        return Ok(());
    };
    if r.session_id != link.session_id()
        || r.state != RouteState::Active
        || authority(host, r, now).is_none()
    {
        return Ok(());
    }
    if let Some(c) = command {
        let snapshot = host.runtime.snapshot();
        let port_ok = snapshot
            .local_node
            .capabilities
            .get(&r.source.capability_id)
            .is_some_and(|cap| {
                cap.ports.values().any(|p| {
                    p.id.as_uuid().as_bytes().as_slice() == c.port
                        && p.direction == PortDirection::Control
                        && p.profile.name == "capyio.control.commands"
                        && p.profile.major == 1
                })
            });
        if c.result == 0 && port_ok && c.route == r.id.as_uuid().as_bytes() && c.epoch == r.epoch {
            host.camera_use.as_mut().unwrap().control = Some(c);
        }
    }
    let job = host.camera_use.as_mut().unwrap();
    if job.control.as_ref().is_some_and(|c| c.result != 0) {
        link.send_camera_control(job.control.take().unwrap())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeCatalogRuntime_nativeCameraUse(
    mut env: EnvUnowned<'_>,
    _class: JClass<'_>,
    handle: jlong,
    action: JString<'_>,
    selected_peer: JString<'_>,
    publication: JString<'_>,
) -> jbyteArray {
    env.with_env(|env|->jni::errors::Result<_>{
        let result=(||->Result<Vec<u8>,String>{
            let action=string(env,action)?;
            let peer=string(env,selected_peer)?;
            let mut runtimes=catalog_runtimes().lock().map_err(|_|"Runtime registry poisoned")?;
            let host=runtimes.get_mut(&catalog_handle(handle)?).ok_or("Runtime absent")?;
            let now=SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e|e.to_string())?.as_millis()as u64;
            host.runtime.expire_port_leases(now);
            if action=="control-result" {
                let (request,result,zoom):(String,bool,u32)=serde_json::from_str(&peer).map_err(|_|"invalid control reply")?;
                if let Some(c)=host.camera_use.as_mut().and_then(|job|job.control.as_mut()) && c.result==0
                    && uuid::Uuid::from_slice(&c.request).is_ok_and(|id|id.to_string()==request) {
                    c.result=if result {1} else {2};
                    c.max_zoom_milli=zoom.clamp(1000,1_000_000);
                }
            }
            if action=="peers" {
                let s=host.runtime.snapshot();
                let peers:Vec<_>=s.sessions.iter().filter(|session|session.state==SessionState::Ready).filter_map(|session|{
                    let peer=s.peers.iter().find(|p|p.id==session.remote_node_id)?;
                    peer.capabilities.values().any(|c|c.id.to_string()==SINK_CAP && c.availability==Availability::Available).then(||serde_json::json!({"nodeId":peer.id.to_string(),"displayName":peer.display_name}))
                }).collect();return serde_json::to_vec(&peers).map_err(|e|e.to_string());
            }
            if let Some(job)=host.camera_use.clone(){
                let r=host.runtime.route(job.route_id).map_err(|e|e.to_string())?.clone();
                if matches!(r.state,RouteState::Starting|RouteState::Active)&&authority(host,&r,now).is_none(){fail(host,r.id)?;}
                if action=="drained" && r.id.to_string()==peer && let Some((p,_,f))=host.runtime.drains_for(r.session_id).into_iter().find(|(_,id,_)|*id==r.id){
                    host.runtime.acknowledge_drain(p,r.id,f,true).map_err(|e|e.to_string())?;
                    host.camera_use=None;
                } else if action=="stop" {
                    if r.state==RouteState::Draft&&r.authorization==AuthorizationState::Pending{host.runtime.deny_pending_route(r.id).map_err(|e|e.to_string())?;}
                    else if matches!(r.state,RouteState::Prepared|RouteState::Starting|RouteState::Active){host.runtime.begin_route_stop(r.id).map_err(|e|e.to_string())?;host.runtime.stop_route(r.id).map_err(|e|e.to_string())?;}
                    host.audio_status_pending.insert(r.id);
                }else if action=="active"&&r.state==RouteState::Starting&&authority(host,&r,now).is_some(){host.runtime.activate_route(r.id).map_err(|e|e.to_string())?;host.audio_status_pending.insert(r.id);}
                else if action=="failed"&&matches!(r.state,RouteState::Draft|RouteState::Prepared|RouteState::Starting|RouteState::Active){fail(host,r.id)?;}
            }
            if action == "start" {
                if host.camera_use.as_ref().is_some_and(|job|host.runtime.route(job.route_id).is_ok_and(|r|matches!(r.state,RouteState::Draft|RouteState::Prepared|RouteState::Starting|RouteState::Active) && r.authorization!=AuthorizationState::Denied)){return Err("camera is in use".into());}
                if camera_source(&host.runtime.snapshot().local_node).is_none() {
                    let catalog = string(env, publication)?;
                    if catalog.is_empty() {
                        return Err("camera permission or hardware unavailable".into());
                    }
                    host.replace_catalog(&catalog).map_err(|e| e.to_string())?;
                }
                let snapshot = host.runtime.snapshot();
                let session = snapshot.sessions.iter().find(|s| s.remote_node_id.to_string() == peer && s.state == SessionState::Ready)
                    .ok_or("camera peer offline")?;
                let source = camera_source(&snapshot.local_node).ok_or("camera permission or hardware unavailable")?;
                let sink=PortRef{node_id:session.remote_node_id,capability_id:SINK_CAP.parse().unwrap(),port_id:"d41251b3-63ed-4e83-807e-4c4ab9b20e31".parse().unwrap()};
                let id=host.runtime.create_route(session.id,source,sink,RouteBackend::AdapterManaged).map_err(|e|e.to_string())?;
                host.camera_use=Some(crate::AndroidCameraUse{control:None,route_id:id,offer:None,local_intent:true});host.audio_status_pending.insert(id);
            }
            let output=if let Some(job)=&host.camera_use {
                let r=host.runtime.route(job.route_id).map_err(|e|e.to_string())?;let expiry=authority(host,r,now);
                let should_run=expiry.is_some()&&matches!(r.state,RouteState::Starting|RouteState::Active)&&job.offer.as_ref().is_some_and(|(_,_,epoch)|*epoch==r.epoch);
                let s=host.runtime.snapshot();
                serde_json::json!({"routeId":r.id.to_string(),"peerNodeId":r.sink.node_id.to_string(),"status":if r.authorization==AuthorizationState::Denied{"idle"}else{match r.state{RouteState::Draft=>"awaiting_consent",RouteState::Prepared|RouteState::Starting=>"starting",RouteState::Active=>"active",RouteState::Stopping=>"stopping",RouteState::Stopped=>"idle",_=>"failed"}},
                    "cameraCommand":job.control.as_ref().filter(|c|should_run && c.result==0 && c.epoch==r.epoch).map(|c|serde_json::json!({
                        "request":uuid::Uuid::from_slice(&c.request).unwrap().to_string(),"kind":c.kind,"value":c.value})),
                    "draining":host.runtime.drains_for(r.session_id).iter().any(|(_,id,_)|*id==r.id),
                    "shouldRun":should_run,"expiresAtMs":expiry,"config":job.offer.as_ref().map(|(o,host,epoch)|serde_json::json!({"hevc":o.hevc,"host":host,"port":o.port,"streamId":o.stream_id.to_string(),"epoch":epoch})),
                    "error":s.problems.iter().rev().find(|p|p.related_route==Some(r.id)).map(|p|format!("{}: {}",p.code,p.human_message))})
            }else{serde_json::json!({"status":"idle"})};
            serde_json::to_vec(&output).map_err(|e|e.to_string())
        })();
        Ok(match result{Ok(bytes)=>byte_array(env,&bytes),Err(e)=>{throw(env,"java/lang/IllegalStateException",e);ptr::null_mut()}})
    }).resolve::<ThrowRuntimeExAndDefault>()
}
