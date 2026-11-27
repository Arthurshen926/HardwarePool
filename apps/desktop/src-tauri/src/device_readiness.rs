//! Read-only local observations. None of these checks starts a Route or a device.
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BuildIdentity {
    application_id: &'static str,
    version: String,
    runtime_version: &'static str,
    revision: &'static str,
    built_at: &'static str,
    process_id: u32,
}
#[derive(Serialize)]
pub(crate) struct Check {
    id: &'static str,
    label: &'static str,
    state: &'static str,
    detail: String,
    action: &'static str,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Readiness {
    schema_version: u8,
    identity: BuildIdentity,
    checks: Vec<Check>,
}
pub(crate) fn identity() -> BuildIdentity {
    let manifest: serde_json::Value =
        serde_json::from_str(include_str!("../../../../release/alpha-scope.json"))
            .unwrap_or_default();
    BuildIdentity {
        application_id: "org.capyio.client",
        version: manifest
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("未提供")
            .to_owned(),
        runtime_version: env!("CARGO_PKG_VERSION"),
        revision: env!("CAPYIO_BUILD_REVISION"),
        built_at: env!("CAPYIO_BUILD_TIME"),
        process_id: std::process::id(),
    }
}
#[cfg(windows)]
pub(crate) fn platform_version() -> String {
    use windows_sys::Wdk::System::SystemServices::RtlGetVersion;
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: std::mem::size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // RtlGetVersion fills this caller-owned, correctly sized structure in user mode.
    if unsafe { RtlGetVersion(&mut version) } == 0 {
        format!(
            "{}.{}.{}",
            version.dwMajorVersion, version.dwMinorVersion, version.dwBuildNumber
        )
    } else {
        "unknown".into()
    }
}

#[cfg(not(windows))]
pub(crate) fn platform_version() -> String {
    std::env::consts::OS.into()
}

pub(crate) fn runtime_version() -> String {
    let revision: String = env!("CAPYIO_BUILD_REVISION")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        .take(96)
        .collect();
    format!(
        "{}+{}",
        env!("CARGO_PKG_VERSION"),
        if revision.is_empty() {
            "unrecorded"
        } else {
            &revision
        }
    )
}
fn check(
    id: &'static str,
    label: &'static str,
    state: &'static str,
    detail: impl Into<String>,
    action: &'static str,
) -> Check {
    Check {
        id,
        label,
        state,
        detail: detail.into(),
        action,
    }
}

pub(crate) fn observe() -> Readiness {
    let mut checks = Vec::new();
    #[cfg(windows)]
    match capyio_windows_service::AudioRouteServiceClient::check_readiness() {
        Ok(()) => checks.push(check("audio-service","Windows 音频服务访问","ready","当前账号可访问按用户授权的音频路由服务。","installation")),
        Err(error) => checks.push(check("audio-service", "Windows 音频服务访问", "unknown",
            format!("无法确认服务状态。请核对服务安装、运行和账号权限，再重新检查；此页不会启动或修复服务。原因：{}", error.chars().take(240).collect::<String>()), "installation")),
    }
    #[cfg(not(windows))]
    checks.push(check(
        "audio-service",
        "Windows 音频服务访问",
        "unknown",
        "此平台未提供 Windows 组件检查。",
        "installation",
    ));
    #[cfg(windows)]
    match devices::observe() {
        Ok(devices) => {
            checks.push(device_check(
                "audio-device",
                "Windows 系统音频设备",
                r"Root\CapyIO_VirtualSpeaker",
                &devices,
            ));
            checks.push(device_check(
                "touchpad-device",
                "Windows 触控板设备",
                r"Root\CapyIOVhfTouchpad",
                &devices,
            ));
        }
        Err(error) => {
            for (id, label) in [
                ("audio-device", "Windows 系统音频设备"),
                ("touchpad-device", "Windows 触控板设备"),
            ] {
                checks.push(check(
                    id,
                    label,
                    "unknown",
                    format!("设备清单无法读取，不能据此判断组件未安装。原因：{error}"),
                    "installation",
                ));
            }
        }
    }
    for (id, label, file) in [
        (
            "touchpad-helper",
            "触控板接收程序",
            "capyio-ptp-adb-lab.exe",
        ),
        (
            "camera-helper",
            "相机接收程序",
            "capyio-avc-lab-receiver.exe",
        ),
    ] {
        let exists = crate::android_receivers::sibling_executable(file).is_ok();
        checks.push(check(
            id,
            label,
            if exists { "ready" } else { "blocked" },
            if exists {
                "已找到程序文件；未核验其构建版本，不代表驱动、权限或实际数据已验证。"
            } else {
                "当前安装目录缺少对应程序，请检查完整安装包；重新配对不能补齐组件。"
            },
            "installation",
        ));
    }
    checks.push(check("projection-access", "系统投影与资源访问", "unknown", "音频 APO、相机注册和资源级控制权限需在对应功能中确认。此只读检查不会打开设备或提权；已有媒体活动请看下方使用进度。", "installation"));
    Readiness {
        schema_version: 1,
        identity: identity(),
        checks,
    }
}

#[cfg(any(windows, test))]
struct Device {
    hardware_ids: Vec<String>,
    problem: Option<u32>,
    started: bool,
}
#[cfg(any(windows, test))]
fn device_check(
    id: &'static str,
    label: &'static str,
    expected: &str,
    devices: &[Device],
) -> Check {
    let matched: Vec<_> = devices
        .iter()
        .filter(|d| {
            d.hardware_ids
                .iter()
                .any(|h| h.eq_ignore_ascii_case(expected))
        })
        .collect();
    let (state, detail) = if matched.is_empty() {
        (
            "blocked",
            "在线设备清单中未发现对应硬件标识。请检查系统组件安装记录；此页不会自动安装驱动。"
                .to_owned(),
        )
    } else if let Some(code) = matched.iter().filter_map(|d| d.problem).find(|p| *p != 0) {
        (
            "blocked",
            format!(
                "设备已存在，但 Windows 报告问题代码 {code}。请检查设备状态与安装日志，再重新检查。"
            ),
        )
    } else if matched.iter().any(|d| d.problem.is_none() || !d.started) {
        (
            "unknown",
            "设备已存在，但 Windows 未确认其启动/健康状态；不能据此视为已可用。".to_owned(),
        )
    } else {
        (
            "ready",
            "已发现 Windows 报告已启动、无问题代码的设备；实际录音/播放或输入仍需对应资源验证。"
                .to_owned(),
        )
    };
    check(id, label, state, detail, "installation")
}

#[cfg(windows)]
mod devices {
    use super::Device;
    use windows_sys::Win32::{
        Devices::DeviceAndDriverInstallation::*,
        Foundation::{ERROR_NO_MORE_ITEMS, GetLastError},
    };
    struct Set(HDEVINFO);
    impl Drop for Set {
        fn drop(&mut self) {
            unsafe {
                SetupDiDestroyDeviceInfoList(self.0);
            }
        }
    }
    pub(super) fn observe() -> Result<Vec<Device>, String> {
        let raw = unsafe {
            SetupDiGetClassDevsW(
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                DIGCF_PRESENT | DIGCF_ALLCLASSES,
            )
        };
        if raw == -1 {
            return Err(format!("SetupAPI {}", unsafe { GetLastError() }));
        }
        let set = Set(raw);
        let mut result = Vec::new();
        for index in 0..4096 {
            let mut info = SP_DEVINFO_DATA {
                cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32,
                ..unsafe { std::mem::zeroed() }
            };
            if unsafe { SetupDiEnumDeviceInfo(set.0, index, &mut info) } == 0 {
                let code = unsafe { GetLastError() };
                if code == ERROR_NO_MORE_ITEMS {
                    return Ok(result);
                }
                return Err(format!("SetupAPI enumeration {code}"));
            }
            let mut ids = [0u16; 2048];
            if unsafe {
                SetupDiGetDeviceRegistryPropertyW(
                    set.0,
                    &info,
                    SPDRP_HARDWAREID,
                    std::ptr::null_mut(),
                    ids.as_mut_ptr().cast(),
                    (ids.len() * 2) as u32,
                    std::ptr::null_mut(),
                )
            } == 0
            {
                let code = unsafe { GetLastError() };
                if code == 13 || code == 1168 {
                    continue;
                }
                return Err(format!("SetupAPI property {code}"));
            }
            let hardware_ids = ids
                .split(|c| *c == 0)
                .filter(|s| !s.is_empty())
                .map(String::from_utf16_lossy)
                .collect();
            let mut status = 0;
            let mut problem = 0;
            let ok =
                unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, info.DevInst, 0) } == 0;
            result.push(Device {
                hardware_ids,
                problem: ok.then_some(problem),
                started: ok && status & DN_STARTED != 0,
            });
        }
        Err("设备清单超过有界检查数量".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn device_presence_and_health_are_distinct_and_names_do_not_substitute_for_ids() {
        let make = |problem, started| Device {
            hardware_ids: vec![r"root\capyio_virtualspeaker".into()],
            problem,
            started,
        };
        let state = |devices: &[Device]| {
            device_check("audio", "音频", r"Root\CapyIO_VirtualSpeaker", devices).state
        };
        assert_eq!(state(&[]), "blocked");
        assert_eq!(state(&[make(Some(0), true)]), "ready");
        assert_eq!(state(&[make(Some(10), true)]), "blocked");
        assert_eq!(state(&[make(None, true)]), "unknown");
        assert_eq!(state(&[make(Some(0), false)]), "unknown");
        assert_eq!(
            state(&[make(Some(0), true), make(Some(28), false)]),
            "blocked"
        );
        assert_eq!(
            state(&[Device {
                hardware_ids: vec!["friendly name CapyIO Speaker".into()],
                problem: Some(0),
                started: true
            }]),
            "blocked"
        );
    }
}
