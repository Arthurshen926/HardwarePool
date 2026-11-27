//! Finite, process-owned checks of already authorized audio Routes. No PCM retention.
use super::*;
use capyio_protocol::v1::AudioCheck;
use std::sync::{OnceLock, atomic::Ordering};

struct Check {
    route: capyio_core::Route,
    value: AudioCheck,
    cancel: Arc<AtomicBool>,
    dirty: bool,
    seen: Vec<String>,
}
static CHECKS: OnceLock<Mutex<BTreeMap<bool, Check>>> = OnceLock::new();
fn checks() -> &'static Mutex<BTreeMap<bool, Check>> {
    CHECKS.get_or_init(Mutex::default)
}

fn admitted(runtime: &capyio_runtime::NodeRuntime, route: &capyio_core::Route) -> bool {
    let now = unix_now_ms().unwrap_or(u64::MAX);
    let local = runtime.snapshot().local_node.id;
    let port = if route.source.node_id == local {
        route.source
    } else {
        route.sink
    };
    runtime.route(route.id).is_ok_and(|r| r.session_id == route.session_id && r.epoch == route.epoch
        && r.source == route.source && r.sink == route.sink
        && matches!(r.state, capyio_core::RouteState::Starting | capyio_core::RouteState::Active)
        && matches!(r.authorization, capyio_core::AuthorizationState::Authorized {expires_at_ms:Some(expiry)} if expiry > now))
        && runtime.session(route.session_id).is_ok_and(|s| s.state == capyio_core::SessionState::Ready)
        && runtime.route_port_lease_claim(route.id, port).is_some_and(|l| l.expires_at_ms > now)
}

pub(super) fn request(
    node: &Arc<Mutex<DesktopNodeState>>,
    route_id: capyio_core::RouteId,
    request: AudioCheck,
) -> Result<(), String> {
    let state = node.lock().map_err(|_| "节点忙")?;
    let route = state
        .runtime
        .route(route_id)
        .map_err(|e| e.to_string())?
        .clone();
    capyio_protocol::validate_audio_check(&request, &route).map_err(|e| e.to_string())?;
    if request.action > 2 || !admitted(&state.runtime, &route) {
        return Err("请先启动并授权此路音频，再进行自检".into());
    }
    let microphone = route.sink.capability_id
        == native_audio_route::endpoint(capyio_windows_service::AudioRouteDirection::Microphone).0;
    let expected = native_audio_route::endpoint(if microphone {
        capyio_windows_service::AudioRouteDirection::Microphone
    } else {
        capyio_windows_service::AudioRouteDirection::Speaker
    })
    .0;
    let port = if microphone { route.sink } else { route.source };
    if port.capability_id != expected || port.node_id != state.runtime.snapshot().local_node.id {
        return Err("自检只能访问本机 CapyIO 音频端点".into());
    }
    drop(state);
    let mut all = checks().lock().map_err(|_| "自检忙")?;
    if request.action == 2 {
        if let Some(old) = all.get_mut(&microphone)
            && old.route.id == route_id
            && old.route.epoch == route.epoch
            && old.value.request_id == request.request_id
        {
            old.cancel.store(true, Ordering::Release);
        }
        return Ok(());
    }
    let mut seen = Vec::new();
    if let Some(old) = all.get(&microphone) {
        if old.route.id == route_id {
            if old.seen.contains(&request.request_id) {
                return Ok(());
            }
            seen = old.seen.clone();
            if seen.len() >= 32 {
                return Err("本次音频通路自检次数已达上限，请停止后重新使用".into());
            }
        }
        if old.value.action == 3 {
            return Err("此方向已有自检，请等待结束或取消".into());
        }
    }
    seen.push(request.request_id.clone());
    let cancel = Arc::new(AtomicBool::new(false));
    let value = AudioCheck {
        action: 3,
        ..request
    };
    all.insert(
        microphone,
        Check {
            route: route.clone(),
            value: value.clone(),
            cancel: cancel.clone(),
            dirty: true,
            seen,
        },
    );
    drop(all);
    let node = node.clone();
    std::thread::spawn(move || {
        let mut result = value;
        let baseline = if microphone {
            capyio_windows_service::AudioRouteServiceClient::capture_frames(&route).ok()
        } else {
            None
        };
        let valid = || {
            !cancel.load(Ordering::Acquire)
                && node.lock().is_ok_and(|s| admitted(&s.runtime, &route))
        };
        let native = run_native(microphone, &valid);
        if microphone {
            result.capture_seen = node.lock().is_ok_and(|s| {
                native_audio_route::levels(&s.runtime)
                    .iter()
                    .any(|l| l.route_id == route.id)
            });
            result.windows_received = baseline
                .zip(capyio_windows_service::AudioRouteServiceClient::capture_frames(&route).ok())
                .is_some_and(|(before, after)| after > before);
        }
        match native {
            Ok((received, signal)) => {
                result.action = 4;
                result.consumer_received = received;
                result.signal_detected = signal;
            }
            Err(error) => {
                result.action = 5;
                result.detail = error;
            }
        }
        if !valid() {
            result.action = 6;
            result.detail = "自检已取消或音频通路已结束".into();
        }
        if let Ok(mut all) = checks().lock()
            && let Some(check) = all.get_mut(&microphone)
            && check.route.id == route.id
            && check.route.epoch == route.epoch
            && check.value.request_id == result.request_id
        {
            check.value = result;
            check.dirty = true;
        }
    });
    Ok(())
}

pub(super) fn view(runtime: &capyio_runtime::NodeRuntime) -> Vec<serde_json::Value> {
    checks()
        .lock()
        .map(|all| {
            all.values()
                .filter(|c| admitted(runtime, &c.route))
                .map(|c| json(c.route.id, &c.value))
                .collect()
        })
        .unwrap_or_default()
}
pub(super) fn json(id: capyio_core::RouteId, c: &AudioCheck) -> serde_json::Value {
    serde_json::json!({"routeId":id.to_string(),"requestId":c.request_id,"action":c.action,"captureSeen":c.capture_seen,"windowsReceived":c.windows_received,"consumerReceived":c.consumer_received,"signalDetected":c.signal_detected,"detail":c.detail})
}
pub(super) fn publish(link: &mut CatalogControlLink, node: &Arc<Mutex<DesktopNodeState>>) {
    let Ok(state) = node.lock() else { return };
    let Ok(mut all) = checks().lock() else { return };
    let session = link.session_id();
    for check in all.values_mut().filter(|c| c.route.session_id == session) {
        if !admitted(&state.runtime, &check.route) {
            check.cancel.store(true, Ordering::Release);
            continue;
        }
        if check.dirty
            && let Ok(route) = state.runtime.route(check.route.id)
            && link
                .send_audio_check(route, &check.value, unix_now_ms().unwrap_or(u64::MAX))
                .is_ok()
        {
            check.dirty = false;
        }
    }
}

#[cfg(windows)]
#[path = "audio_self_check_windows.rs"]
mod native;
#[cfg(windows)]
fn run_native(microphone: bool, valid: &dyn Fn() -> bool) -> Result<(bool, bool), String> {
    native::run(microphone, valid)
}
#[cfg(not(windows))]
fn run_native(_: bool, _: &dyn Fn() -> bool) -> Result<(bool, bool), String> {
    Err("当前平台不支持 Windows 端点自检".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_route_without_current_authority_cannot_open_an_endpoint() {
        let (node, route_id) = DesktopNodeState::with_test_microphone_route();
        let route = node.runtime.route(route_id).unwrap();
        assert!(!admitted(&node.runtime, route));
    }
    #[test]
    fn cancelled_native_check_returns_before_device_enumeration() {
        assert!(run_native(true, &|| false).is_err());
        assert!(run_native(false, &|| false).is_err());
    }
}
