//! Windows UI is a client. Only --node-host creates Runtime and platform workers.
use super::*;
use capyio_windows_service::local_pipe::{NamedPipe, invoke_node_with_timeout};
use serde_json::{Value, json};
use std::os::windows::process::CommandExt;

const API_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u32,
    command: String,
    args: Value,
}

fn endpoint() -> Result<(String, String), String> {
    let sid = capyio_windows_service::current_process_user_sid()?;
    let mut session = 0;
    if unsafe {
        windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(
            std::process::id(),
            &mut session,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok((
        format!(r"\\.\pipe\CapyIO.Node.v1.{sid}.{session}"),
        format!("D:P(A;;GA;;;{sid})S:(ML;;NW;;;ME)"),
    ))
}

pub(super) fn call(command: &str, args: Value) -> Result<Value, String> {
    let (name, _) = endpoint()?;
    let mut deadline = Duration::from_secs(60);
    if command == "set_edge_flow" {
        deadline += Duration::from_secs(60);
    }
    if command == "apply_preset" {
        // A manual switch may release one full preset and acquire another.
        deadline += crate::desktop_host::workstation::ROUTE_COMMAND_TIMEOUT
            * (2 * capyio_core::workstation::WorkstationPreset::MAX_ROUTES as u32);
    }
    let response: Result<Value, String> = invoke_node_with_timeout(
        &name,
        &Request {
            version: API_VERSION,
            command: command.to_owned(),
            args,
        },
        deadline,
    )?;
    response
}

/// Existing read command only. Shell identity is local, Host identity is from
/// the path-verified pipe; never infer that two processes use the same build.
fn shell_diagnostics(response: Result<Value, String>) -> Value {
    let mut value = response.unwrap_or_else(|_| json!({
        "backend":"Windows Tauri", "version":"未连接", "revision":"未提供", "builtAt":"未提供", "checks":[],
        "readiness":{"schemaVersion":1,"checks":[{"id":"node-host","label":"节点后台","state":"blocked","detail":"无法读取后台状态。请核对正在运行的版本，从节点菜单退出旧节点后再启动同一版本。","action":"installation"}]}
    }));
    if !value.is_object() {
        return shell_diagnostics(Err("invalid diagnostics".into()));
    }
    if !value.get("readiness").is_some_and(Value::is_object) {
        value["readiness"] = json!({"schemaVersion":1,"checks":[{"id":"old-host","label":"后台检查接口","state":"unknown","detail":"当前后台未提供新版结构化检查；停止共享后退出旧节点，再启动同一版本。","action":"installation"}]});
    }
    value["readiness"]["uiIdentity"] = serde_json::to_value(crate::device_readiness::identity())
        .expect("public build identity serializes");
    value
}

fn ensure_host() -> Result<(), String> {
    if call("host_status", json!({})).is_ok() {
        return Ok(());
    }
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = std::process::Command::new(executable)
        .arg("--node-host")
        .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("start node host: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if call("host_status", json!({})).is_ok() {
            return Ok(());
        }
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            return Err(format!("node host exited during startup: {status}"));
        }
        if Instant::now() >= deadline {
            return Err("node host startup timed out".into());
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[tauri::command]
async fn get_camera_preview(route_id: Option<RouteId>) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        call("get_camera_preview", json!({"routeId":route_id}))
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(super) fn run_host() -> Result<(), String> {
    let (name, sddl) = endpoint()?;
    // First-instance creation reserves the endpoint before any Runtime or worker exists.
    let first = NamedPipe::create_node_api(&name, &sddl, true)?;
    if let Err(e) = audio_hub::recover() {
        eprintln!("pending audio endpoint restore: {e}");
    }
    let state = Arc::new(HostState(desktop_host::DesktopHost::start()?));
    let stop = Arc::new(AtomicBool::new(false));
    let mut workers = Vec::new();
    for _ in 0..3 {
        let (name, sddl, state, stop) = (
            name.clone(),
            sddl.clone(),
            Arc::clone(&state),
            Arc::clone(&stop),
        );
        workers.push(thread::spawn(move || {
            let result = NamedPipe::create_node_api(&name, &sddl, false)
                .and_then(|pipe| serve(&pipe, &state, &stop));
            if let Err(error) = result {
                eprintln!("node API worker: {error}");
            }
        }));
    }
    let result = serve(&first, &state, &stop);
    stop.store(true, Ordering::Release);
    for worker in workers {
        let _ = worker.join();
    }
    // All API calls have finished before the host tears down its platform workers.
    drop(state);
    result
}

fn serve(pipe: &NamedPipe, state: &HostState, stop: &AtomicBool) -> Result<(), String> {
    while pipe.wait_for_client(stop)? {
        let response = pipe.read_json::<Request>().and_then(|request| {
            if request.version != API_VERSION {
                return Err("unsupported node API version".into());
            }
            match request.command.as_str() {
                "host_status" => Ok(json!({"version": API_VERSION, "pid": std::process::id()})),
                "host_shutdown" => {
                    if request
                        .args
                        .get("expectedPid")
                        .is_some_and(|pid| pid.as_u64() != Some(u64::from(std::process::id())))
                    {
                        return Err("node host changed before shutdown".into());
                    }
                    stop.store(true, Ordering::Release);
                    Ok(Value::Null)
                }
                command => {
                    if stop.load(Ordering::Acquire) {
                        return Err("node host is stopping".into());
                    }
                    host_commands::dispatch(state, command, &request.args)
                }
            }
        });
        let _ = pipe.write_node_response(&response);
        pipe.disconnect();
    }
    Ok(())
}

pub(super) fn shutdown_and_wait() -> Result<(), String> {
    use windows_sys::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, SYNCHRONIZATION_SYNCHRONIZE, WaitForSingleObject},
    };
    let pid = call("host_status", json!({}))?["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or("missing node host PID")?;
    let process = unsafe { OpenProcess(SYNCHRONIZATION_SYNCHRONIZE, 0, pid) };
    if process.is_null() {
        return Err(format!(
            "open node process: {}",
            std::io::Error::last_os_error()
        ));
    }
    let result = call("host_shutdown", json!({ "expectedPid": pid })).and_then(|_| {
        if unsafe { WaitForSingleObject(process, 30_000) } == WAIT_OBJECT_0 {
            Ok(())
        } else {
            Err("node host is still draining resources".into())
        }
    });
    unsafe { CloseHandle(process) };
    result
}

pub(super) fn run_shell(hidden: bool) {
    let instance = match background_host::Instance::acquire(hidden) {
        Ok(Some(instance)) => instance,
        Ok(None) => return,
        Err(error) => {
            background_host::show_error(
                "无法打开 CapyIO",
                "请稍后重新打开；如果已有窗口，请先切换到该窗口。",
                &error,
            );
            std::process::exit(2);
        }
    };
    if let Err(error) = ensure_host() {
        background_host::show_error(
            "无法连接后台节点",
            "请稍后重新打开 CapyIO。如果问题持续，请保留以下详情以便排查。",
            &error,
        );
        std::process::exit(2);
    }
    let mut context = tauri::generate_context!();
    context.config_mut().app.windows[0].create = false;
    let preview_handler: fn(tauri::ipc::Invoke<tauri::Wry>) -> bool =
        tauri::generate_handler![get_camera_preview];
    let app = match background_host::configure(tauri::Builder::default(), hidden)
        .invoke_handler(move |invoke| {
            if invoke.message.command() == "get_camera_preview" {
                return preview_handler(invoke);
            }
            let command = invoke.message.command().to_owned();
            let tauri::ipc::InvokeBody::Json(args) = invoke.message.payload() else {
                invoke
                    .resolver
                    .reject("node commands require JSON arguments");
                return true;
            };
            let args = args.clone();
            invoke.resolver.respond_async(async move {
                tauri::async_runtime::spawn_blocking(move || {
                    let response = call(&command, args);
                    if command == "get_diagnostics" {
                        Ok(shell_diagnostics(response))
                    } else {
                        response
                    }
                })
                .await
                .map_err(|_| tauri::ipc::InvokeError::from("node API task failed"))?
                .map_err(tauri::ipc::InvokeError::from)
            });
            true
        })
        .build(context)
    {
        Ok(app) => app,
        Err(error) => {
            background_host::show_error(
                "无法创建 CapyIO 窗口",
                "请重新打开 CapyIO。后台节点可能仍在运行；重开窗口会重新连接。",
                &error.to_string(),
            );
            std::process::exit(2);
        }
    };
    let wake_loop = instance.listen(app.handle().clone());
    let code = app.run_return(|_, event| {
        if let tauri::RunEvent::ExitRequested {
            code: None, api, ..
        } = event
        {
            api.prevent_exit();
        }
    });
    drop(wake_loop);
    if code != 0 {
        std::process::exit(code);
    }
}

#[cfg(test)]
mod readiness_tests {
    use super::*;
    #[test]
    fn shell_preserves_the_hosts_identity_and_reports_its_own_separately() {
        let result = shell_diagnostics(Ok(
            json!({"readiness":{"schemaVersion":1,"identity":{"revision":"old-host","processId":42},"checks":[]}}),
        ));
        assert_eq!(result["readiness"]["identity"]["revision"], "old-host");
        assert_eq!(result["readiness"]["identity"]["processId"], 42);
        assert_eq!(
            result["readiness"]["uiIdentity"]["processId"],
            std::process::id()
        );
    }
    #[test]
    fn unavailable_or_old_host_is_not_a_successful_component_check() {
        let failed = shell_diagnostics(Err("pipe unavailable".into()));
        assert_eq!(failed["readiness"]["checks"][0]["state"], "blocked");
        assert!(failed["readiness"].get("identity").is_none());
        for old in [
            json!({"version":"0.1.0"}),
            json!({"readiness":42}),
            Value::Null,
        ] {
            let result = shell_diagnostics(Ok(old));
            assert!(result["readiness"].get("identity").is_none());
            assert_ne!(result["readiness"]["checks"][0]["state"], "ready");
        }
    }
}
