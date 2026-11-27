use super::*;
use capyio_core::{NodeId, RouteId, SessionId, SessionState};
use capyio_protocol::v2::{TouchpadUse, touchpad_use::Action};

#[derive(Clone, Debug)]
pub(crate) struct TabletTouchpad {
    session: SessionId,
    operation: Vec<u8>,
    outgoing: Option<Action>,
    stopping: bool,
    grant_until: u64,
    route: Option<RouteId>,
    error: String,
}

impl TabletTouchpad {
    pub(super) fn allows(&mut self, session: SessionId, route: RouteId, now: u64) -> bool {
        if self.session != session
            || self.stopping
            || !self.error.is_empty()
            || now > self.grant_until
            || self.route.is_some_and(|id| id != route)
        {
            return false;
        }
        self.route = Some(route);
        true
    }
}

pub(super) fn next_message(
    owner: &mut AndroidCatalogRuntimeV1,
    link_runtime_handle: u64,
    link: &mut CatalogControlLink,
    now: u64,
    personal: impl FnOnce() -> bool,
) -> Option<TouchpadUse> {
    let Some(job) = owner
        .touchpad_use
        .as_mut()
        .filter(|j| j.session == link.session_id())
    else {
        while link.take_touchpad_use().is_some() {}
        return None;
    };
    while let Some(reply) = link.take_touchpad_use() {
        if reply.operation != job.operation {
            continue;
        }
        match reply.action() {
            Action::Stopped if job.stopping => {
                if job.error.is_empty() {
                    owner.touchpad_use = None;
                } else {
                    job.stopping = false;
                }
                return None;
            }
            Action::Failed => {
                job.stopping = false;
                job.error = reply.detail;
                job.grant_until = 0;
            }
            _ => {}
        }
    }
    if !job.stopping && job.error.is_empty() && !personal() {
        job.error = "平板尚未将电脑设为个人设备".into();
        job.stopping = true;
        job.outgoing = Some(Action::Stop);
    }
    if job.stopping
        && let Some(id) = job.route
        && !secure_touchpad::drained(link_runtime_handle, id)
    {
        if now < job.grant_until {
            return None;
        }
        secure_touchpad::stop_runtime(link_runtime_handle, Some(id));
    }
    job.outgoing.take().map(|action| TouchpadUse {
        operation: job.operation.clone(),
        action: action as i32,
        detail: String::new(),
    })
}

fn command(handle: u64, action: &str, peer: &str) -> Result<String, String> {
    let mut host = lock_catalog_runtime(handle)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_millis() as u64;
    let live = host.touchpad_use.as_ref().is_some_and(|job| {
        host.runtime
            .session(job.session)
            .is_ok_and(|s| s.state == SessionState::Ready)
    });
    match action {
        "start" => {
            let target: NodeId = peer.parse().map_err(|_| "电脑标识无效")?;
            let snapshot = host.snapshot();
            let session = snapshot
                .sessions
                .iter()
                .find(|s| s.remote_node_id == target && s.state == SessionState::Ready)
                .ok_or("电脑未连接")?
                .id;
            if live
                && host
                    .touchpad_use
                    .as_ref()
                    .is_some_and(|j| j.stopping && now <= j.grant_until)
            {
                return Err("正在释放上一次触控板会话，请稍后重试".into());
            }
            if live
                && host
                    .touchpad_use
                    .as_ref()
                    .is_some_and(|j| !j.stopping && j.error.is_empty())
            {
                return Err("触控板已在使用".into());
            }
            host.touchpad_use = Some(TabletTouchpad {
                session,
                operation: uuid::Uuid::new_v4().as_bytes().to_vec(),
                outgoing: Some(Action::Start),
                stopping: false,
                grant_until: now + 60_000,
                route: None,
                error: String::new(),
            });
        }
        "stop" => {
            if let Some(job) = &mut host.touchpad_use {
                job.stopping = true;
                job.grant_until = now + 5_000;
                job.error.clear();
                job.outgoing = Some(Action::Stop);
            }
        }
        "status" => {
            if let Some(job) = &host.touchpad_use {
                if !job.error.is_empty() {
                    return Ok(job.error.clone());
                }
                if !live {
                    return Ok("电脑已断开连接".into());
                }
                if now > job.grant_until && job.route.is_none() {
                    return Ok("电脑未在时限内接受触控板请求".into());
                }
            }
        }
        _ => return Err("无效触控板操作".into()),
    }
    Ok(String::new())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_capyio_android_AndroidNativeCatalogRuntime_nativeTouchpadUse(
    mut env: EnvUnowned<'_>,
    _class: JClass<'_>,
    runtime: jlong,
    action: JString<'_>,
    peer: JString<'_>,
) -> jbyteArray {
    env.with_env(|env| -> jni::errors::Result<_> {
        let result = (|| {
            command(
                catalog_handle(runtime)?,
                &string(env, action)?,
                &string(env, peer)?,
            )
        })();
        Ok(byte_array(env, result.unwrap_or_else(|e| e).as_bytes()))
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_tap_consent_belongs_to_one_session_route_and_deadline() {
        let session = SessionId::new();
        let route = RouteId::new();
        let mut job = TabletTouchpad {
            session,
            operation: vec![1; 16],
            outgoing: None,
            stopping: false,
            grant_until: 300,
            route: None,
            error: String::new(),
        };
        assert!(!job.allows(SessionId::new(), route, 100));
        assert!(job.allows(session, route, 100));
        assert!(!job.allows(session, RouteId::new(), 102));
        assert!(!job.allows(session, route, 301));
        job.stopping = true;
        assert!(!job.allows(session, route, 105));
    }
}
