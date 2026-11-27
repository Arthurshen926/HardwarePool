//! Single-instance UI shell and explicit node exit. No Runtime lives in this process.
use serde::Deserialize;
use serde_json::json;
use std::{
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tauri::{
    AppHandle, Emitter, Manager, Wry,
    menu::{Menu, MenuItem, Submenu},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    System::Threading::{
        CreateEventW, CreateMutexExW, EVENT_MODIFY_STATE, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE,
        SetEvent, WaitForSingleObject,
    },
    UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
};

struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub(super) struct Instance {
    _mutex: Handle,
    wake: Handle,
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

/// Available even when WebView creation fails; no Runtime or UI bridge is required.
pub(super) fn show_error(summary: &str, next_step: &str, error: &str) {
    eprintln!("CapyIO: {summary}: {error}");
    let title = wide("CapyIO");
    let message = wide(&format!("{summary}\n\n{next_step}\n\n技术详情：{error}"));
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

impl Instance {
    /// None means the existing host was asked to recreate/focus its window.
    pub fn acquire(hidden: bool) -> Result<Option<Self>, String> {
        let sid = capyio_windows_service::current_process_user_sid()?;
        Self::acquire_named(&format!("Local\\CapyIO.DesktopShell.{sid}"), hidden)
    }

    fn acquire_named(name: &str, hidden: bool) -> Result<Option<Self>, String> {
        let mutex_name = wide(name);
        let wake_name = wide(&format!("{name}.Wake"));
        let raw = unsafe {
            CreateMutexExW(
                ptr::null(),
                mutex_name.as_ptr(),
                0,
                SYNCHRONIZATION_SYNCHRONIZE,
            )
        };
        if raw.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let existing = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let mutex = Handle(raw);
        if existing {
            if hidden {
                return Ok(None);
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let event = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, wake_name.as_ptr()) };
                if !event.is_null() {
                    let event = Handle(event);
                    if unsafe { SetEvent(event.0) } == 0 {
                        return Err(std::io::Error::last_os_error().to_string());
                    }
                    return Ok(None);
                }
                if Instant::now() >= deadline {
                    return Err("已有节点尚未提供窗口唤回入口，请稍后重试".into());
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        let wake = unsafe { CreateEventW(ptr::null(), 0, 0, wake_name.as_ptr()) };
        if wake.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        Ok(Some(Self {
            _mutex: mutex,
            wake: Handle(wake),
        }))
    }

    pub fn listen(&self, app: tauri::AppHandle) -> WakeLoop {
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = Arc::clone(&stop);
        // Windows handles are usable across threads. Instance outlives WakeLoop;
        // WakeLoop joins the reader before Instance closes the handle.
        let event = self.wake.0 as usize;
        let worker = thread::spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                match unsafe { WaitForSingleObject(event as HANDLE, 200) } {
                    WAIT_OBJECT_0 => {
                        let target = app.clone();
                        if let Err(error) = app.run_on_main_thread(move || {
                            if let Err(error) = show_window(&target, false) {
                                show_error(
                                    "无法打开窗口",
                                    "请稍后重新打开 CapyIO。后台节点不会因此停止。",
                                    &error.to_string(),
                                );
                            }
                        }) {
                            eprintln!("CapyIO window dispatch: {error}");
                            break;
                        }
                    }
                    WAIT_TIMEOUT => {}
                    _ => {
                        eprintln!("CapyIO wake wait: {}", std::io::Error::last_os_error());
                        break;
                    }
                }
            }
        });
        WakeLoop {
            stop,
            worker: Some(worker),
        }
    }
}

pub(super) struct WakeLoop {
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Drop for WakeLoop {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn show_window(app: &AppHandle, desk: bool) -> tauri::Result<()> {
    let window = match app.get_webview_window("main") {
        Some(window) => {
            if desk {
                window.emit("open-spatial-desk", ())?;
            }
            window
        }
        None => {
            let mut config = app.config().app.windows[0].clone();
            if desk {
                config.url = tauri::WebviewUrl::App("index.html?view=remote".into());
            }
            let window = tauri::WebviewWindowBuilder::from_config(app, &config)?.build()?;
            window.set_menu(node_menu(app)?)?;
            window
        }
    };
    window.unminimize()?;
    window.show()?;
    window.set_focus()
}

fn node_menu(app: &tauri::AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let quit = MenuItem::with_id(app, "quit-node", "退出节点（停止共享）", true, None::<&str>)?;
    let node = Submenu::with_items(app, "节点", true, &[&quit])?;
    Menu::with_items(app, &[&node])
}

const TRAY: &str = "capyio-node";

#[derive(Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TrayStatus {
    #[serde(default)]
    mixer: Vec<TrayMix>,
    online: usize,
    presets: Vec<TrayPreset>,
    selected: Option<(capyio_core::workstation::PresetId, u64)>,
}

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TrayMix {
    route_id: capyio_core::RouteId,
    name: String,
    gain: f32,
    muted: bool,
    peak: f32,
}
#[derive(Clone, Deserialize, PartialEq)]
struct TrayPreset {
    id: capyio_core::workstation::PresetId,
    revision: u64,
    name: String,
}

fn tray_menu(app: &AppHandle, status: Option<&TrayStatus>) -> tauri::Result<Menu<Wry>> {
    let count = status.map_or_else(
        || "后台节点状态不可用".to_owned(),
        |s| format!("{} 台设备在线", s.online),
    );
    let info = MenuItem::new(app, count, false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open-desk", "打开空间桌面", true, None::<&str>)?;
    let presets = Submenu::new(
        app,
        "工作台预设",
        status.is_some_and(|s| !s.presets.is_empty()),
    )?;
    if let Some(status) = status {
        for preset in &status.presets {
            let selected = status.selected == Some((preset.id, preset.revision));
            let item = MenuItem::with_id(
                app,
                format!("preset:{}:{}", preset.id, preset.revision),
                format!(
                    "{}{}",
                    if selected { "✓ " } else { "" },
                    preset.name.replace('&', "&&")
                ),
                true,
                None::<&str>,
            )?;
            presets.append(&item)?;
        }
    }
    let mixer = Submenu::new(app, "音频混音", status.is_some())?;
    mixer.append(&MenuItem::with_id(
        app,
        "open-audio-mixer",
        "打开混音台",
        true,
        None::<&str>,
    )?)?;
    if let Some(status) = status {
        for row in &status.mixer {
            let lane = Submenu::new(
                app,
                format!(
                    "{} · {:.0}% · 峰值 {:.0}%",
                    row.name.replace('&', "&&"),
                    row.gain * 100.0,
                    row.peak * 100.0
                ),
                true,
            )?;
            for (action, label) in [
                ("mute", if row.muted { "取消静音" } else { "静音" }),
                ("50", "50%"),
                ("100", "100%"),
                ("150", "150%"),
                ("200", "200%"),
            ] {
                let value = if action == "mute" {
                    if row.muted { "on" } else { "off" }
                } else {
                    action
                };
                lane.append(&MenuItem::with_id(
                    app,
                    format!("mix:{}:{value}", row.route_id),
                    label,
                    true,
                    None::<&str>,
                )?)?;
            }
            mixer.append(&lane)?;
        }
    }
    let stop = MenuItem::with_id(
        app,
        "stop-media",
        "停止所有媒体共享",
        status.is_some(),
        None::<&str>,
    )?;
    let disconnect = MenuItem::with_id(
        app,
        "disconnect-all",
        "断开所有设备",
        status.is_some(),
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "quit-node", "退出节点（停止后台）", true, None::<&str>)?;
    Menu::with_items(
        app,
        &[&info, &open, &presets, &mixer, &stop, &disconnect, &quit],
    )
}

fn open_desk(app: &AppHandle) {
    if let Err(error) = show_window(app, true) {
        show_error(
            "无法打开空间桌面",
            "请重新打开 CapyIO。",
            &error.to_string(),
        );
    }
}

fn refresh_tray(app: AppHandle) {
    let mut previous = None;
    while app.tray_by_id(TRAY).is_some() {
        let status = super::node_process::call("get_tray_status", json!({}))
            .and_then(|value| {
                serde_json::from_value::<TrayStatus>(value).map_err(|e| e.to_string())
            })
            .ok();
        if status != previous {
            previous = status.clone();
            let target = app.clone();
            if app
                .run_on_main_thread(move || {
                    if let Some(tray) = target.tray_by_id(TRAY) {
                        let update = tray_menu(&target, status.as_ref())
                            .and_then(|menu| tray.set_menu(Some(menu)))
                            .and_then(|()| {
                                tray.set_tooltip(Some(status.map_or_else(
                                    || "CapyIO · 后台节点状态不可用".to_owned(),
                                    |s| format!("CapyIO · {} 台设备在线", s.online),
                                )))
                            });
                        if let Err(error) = update {
                            eprintln!("CapyIO tray update: {error}");
                        }
                    }
                })
                .is_err()
            {
                break;
            }
        }
        thread::sleep(Duration::from_secs(2));
    }
}

pub(super) fn configure(builder: tauri::Builder<Wry>, hidden: bool) -> tauri::Builder<Wry> {
    let busy = Arc::new(AtomicBool::new(false));
    builder
        .setup(move |app| {
            let handle = app.handle();
            TrayIconBuilder::with_id(TRAY)
                .icon(
                    app.default_window_icon()
                        .ok_or("missing CapyIO icon")?
                        .clone(),
                )
                .tooltip("CapyIO")
                .menu(&tray_menu(handle, None)?)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if matches!(
                        event,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                    ) {
                        open_desk(tray.app_handle());
                    }
                })
                .build(app)?;
            if !hidden {
                show_window(handle, false)?;
            }
            let handle = handle.clone();
            thread::spawn(move || refresh_tray(handle));
            Ok(())
        })
        .on_menu_event(move |app, event| {
            let id = event.id().as_ref();
            if id == "open-desk" {
                open_desk(app);
                return;
            }
            if id == "open-audio-mixer" {
                let result = (|| -> tauri::Result<()> {
                    let window = match app.get_webview_window("audio-mixer") {
                        Some(window) => window,
                        None => tauri::WebviewWindowBuilder::new(
                            app,
                            "audio-mixer",
                            tauri::WebviewUrl::App("index.html?view=audio-mixer".into()),
                        )
                        .title("CapyIO · 音频混音")
                        .inner_size(480.0, 360.0)
                        .build()?,
                    };
                    window.show()?;
                    window.set_focus()
                })();
                if let Err(e) = result {
                    show_error("无法打开混音台", "请重新打开 CapyIO。", &e.to_string());
                }
                return;
            }
            let (command, args) = match id {
                "quit-node" => ("host_shutdown", json!({})),
                "disconnect-all" => ("disconnect_all", json!({})),
                "stop-media" => ("stop_all_media", json!({})),
                key if key.starts_with("mix:") => {
                    let Some((route, value)) = key[4..].split_once(':') else {
                        return;
                    };
                    let args = match value {
                        "on" | "off" => json!({"routeId":route,"muted":value=="off"}),
                        _ => {
                            let Ok(percent) = value.parse::<u16>() else {
                                return;
                            };
                            json!({"routeId":route,"gain":f32::from(percent)/100.0})
                        }
                    };
                    ("audio_mix_change", args)
                }
                _ => {
                    let Some((id, revision)) =
                        id.strip_prefix("preset:").and_then(|id| id.split_once(':'))
                    else {
                        return;
                    };
                    let Ok(revision) = revision.parse::<u64>() else {
                        return;
                    };
                    (
                        "apply_preset",
                        json!({ "id": id, "expectedRevision": revision,
                    "operationId": capyio_core::MessageId::new(), "trigger": "manual" }),
                    )
                }
            };
            if busy.swap(true, Ordering::AcqRel) {
                return;
            }
            let app = app.clone();
            let busy = busy.clone();
            tauri::async_runtime::spawn_blocking(move || {
                let result = if command == "host_shutdown" {
                    super::node_process::shutdown_and_wait().map(|()| app.exit(0))
                } else {
                    super::node_process::call(command, args).and_then(|result| {
                        if command == "apply_preset" {
                            let failed: Vec<_> = result
                                .as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|r| r["status"].as_str())
                                .filter(|s| !matches!(*s, "Committed" | "reused" | "removed"))
                                .collect();
                            if !failed.is_empty() {
                                return Err(failed.join("\n"));
                            }
                        }
                        Ok(())
                    })
                };
                busy.store(false, Ordering::Release);
                if let Err(error) = result {
                    show_error("节点操作未完全完成", "请检查空间桌面的状态后重试。", &error);
                }
            });
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn second_launch_wakes_owner_and_exit_releases_instance() {
        let name = format!("Local\\CapyIO.Test.{}", capyio_core::RouteId::new());
        let owner = Instance::acquire_named(&name, false).unwrap().unwrap();
        assert!(Instance::acquire_named(&name, true).unwrap().is_none());
        assert_eq!(
            unsafe { WaitForSingleObject(owner.wake.0, 0) },
            WAIT_TIMEOUT
        );
        assert!(Instance::acquire_named(&name, false).unwrap().is_none());
        assert_eq!(
            unsafe { WaitForSingleObject(owner.wake.0, 1000) },
            WAIT_OBJECT_0
        );
        drop(owner);
        assert!(Instance::acquire_named(&name, false).unwrap().is_some());
    }
}
