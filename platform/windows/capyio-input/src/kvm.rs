//! Interactive-user projection and low-level hooks owned by a live KVM source.
use capyio_core::{
    NodeId,
    workstation::{DeskLayout, Rect, Side},
};
use capyio_edge_kvm::{Event, Lane};
use capyio_input::edge::{EdgeFlow, EdgePolicy};
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::OnceLock,
    time::Instant,
};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor,
    MDT_EFFECTIVE_DPI, SetThreadDpiAwarenessContext,
};
use windows_sys::Win32::{
    Devices::HumanInterfaceDevice::{
        HIDP_STATUS_SUCCESS, HidP_GetUsageValue, HidP_Input, PHIDP_PREPARSED_DATA,
    },
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{
        DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
        MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MONITORINFOEXW,
        MonitorFromPoint,
    },
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Input::{
            GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, KeyboardAndMouse::*, RAWINPUT,
            RAWINPUTDEVICE, RAWINPUTHEADER, RID_INPUT, RIDEV_INPUTSINK, RIDI_PREPARSEDDATA,
            RIM_TYPEHID, RegisterRawInputDevices,
        },
        WindowsAndMessaging::*,
    },
};

const LR_RIGHT_DEFER_MS: u64 = 65;
const LR_CHORD_WINDOW_MS: u64 = 90;
const LR_CHORD_MAX_MOVE_PX: i32 = 32;

/// Sentinel tag placed on `SendInput` events synthesized by CapyIO itself so the
/// low-level hooks can accept legitimate external injected input (e.g. Sunshine /
/// GameViewer remote desktop streamers) while ignoring CapyIO's own injections.
#[cfg(target_pointer_width = "64")]
pub const CAPYIO_INJECT_EXTRA_INFO: usize = 0x4341_5059_4B56_4D31;
#[cfg(not(target_pointer_width = "64"))]
pub const CAPYIO_INJECT_EXTRA_INFO: usize = 0x4341_5059;

struct CaptureDpiContext(DPI_AWARENESS_CONTEXT);
impl Drop for CaptureDpiContext {
    fn drop(&mut self) {
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

fn utf16_slice(wide: &[u16]) -> &[u16] {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    &wide[..end]
}

fn contains_sudovda(wide: &[u16]) -> bool {
    let text = String::from_utf16_lossy(utf16_slice(wide)).to_ascii_lowercase();
    text.contains("sudovda") || text.contains("sudomaker")
}

fn is_sudovda_monitor(device_name: &[u16; 32]) -> bool {
    let target = utf16_slice(device_name);
    for idx in 0.. {
        let mut adapter: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
        adapter.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        if unsafe { EnumDisplayDevicesW(null(), idx, &mut adapter, 0) } == 0 {
            break;
        }
        if utf16_slice(&adapter.DeviceName) == target {
            if contains_sudovda(&adapter.DeviceString) || contains_sudovda(&adapter.DeviceID) {
                return true;
            }
            break;
        }
    }
    for mon_idx in 0.. {
        let mut child: DISPLAY_DEVICEW = unsafe { std::mem::zeroed() };
        child.cb = size_of::<DISPLAY_DEVICEW>() as u32;
        if unsafe { EnumDisplayDevicesW(device_name.as_ptr(), mon_idx, &mut child, 0) } == 0 {
            break;
        }
        if contains_sudovda(&child.DeviceString) || contains_sudovda(&child.DeviceID) {
            return true;
        }
    }
    false
}

fn union_rect(a: RECT, b: RECT) -> RECT {
    RECT {
        left: a.left.min(b.left),
        top: a.top.min(b.top),
        right: a.right.max(b.right),
        bottom: a.bottom.max(b.bottom),
    }
}

fn clamp_to_rect(p: POINT, r: RECT) -> POINT {
    point(
        p.x.clamp(r.left, (r.right - 1).max(r.left)),
        p.y.clamp(r.top, (r.bottom - 1).max(r.top)),
    )
}

#[derive(Default)]
struct MonitorCollector {
    rect: Option<RECT>,
    excluded: [RECT; 8],
    excluded_count: usize,
}

unsafe extern "system" fn collect_desktop_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> i32 {
    let state = unsafe { &mut *(data as *mut MonitorCollector) };
    let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) } != 0 {
        if is_sudovda_monitor(&info.szDevice) {
            if state.excluded_count < state.excluded.len() {
                state.excluded[state.excluded_count] = info.monitorInfo.rcMonitor;
                state.excluded_count += 1;
            }
        } else {
            state.rect = Some(match state.rect {
                Some(existing) => union_rect(existing, info.monitorInfo.rcMonitor),
                None => info.monitorInfo.rcMonitor,
            });
        }
    }
    1
}

#[derive(Clone, Copy)]
pub struct DesktopBounds {
    pub virtual_rect: RECT,
    pub park_rect: RECT,
    pub dpi: u32,
    pub excluded: [RECT; 8],
    pub excluded_count: usize,
}

impl DesktopBounds {
    pub fn query() -> Result<Self, &'static str> {
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if previous.is_null() {
            return Err("physical cursor coordinates unavailable");
        }
        let _dpi = CaptureDpiContext(previous);
        let primary = unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) };
        let mut primary_info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if primary.is_null() || unsafe { GetMonitorInfoW(primary, &mut primary_info) } == 0 {
            return Err("interactive primary monitor unavailable");
        }
        let park_rect = primary_info.rcMonitor;
        let (mut dpi_x, mut _dpi_y) = (96u32, 96u32);
        let dpi = if unsafe {
            GetDpiForMonitor(primary, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut _dpi_y)
        } == 0
            && dpi_x >= 96
        {
            dpi_x
        } else {
            96
        };
        let mut collector = MonitorCollector::default();
        unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(collect_desktop_monitor),
                (&raw mut collector) as isize,
            );
        }
        let virtual_rect = collector.rect.unwrap_or(park_rect);
        Ok(Self {
            virtual_rect,
            park_rect,
            dpi,
            excluded: collector.excluded,
            excluded_count: collector.excluded_count,
        })
    }
    pub fn is_excluded(self, physical: POINT) -> bool {
        self.excluded[..self.excluded_count].iter().any(|r| {
            physical.x >= r.left
                && physical.x < r.right
                && physical.y >= r.top
                && physical.y < r.bottom
        })
    }
    pub fn width(&self) -> u32 {
        (self.virtual_rect.right - self.virtual_rect.left).max(0) as u32
    }
    pub fn height(&self) -> u32 {
        (self.virtual_rect.bottom - self.virtual_rect.top).max(0) as u32
    }
    fn matches(self, layout: Rect) -> bool {
        self.virtual_rect.right - self.virtual_rect.left == layout.width
            && self.virtual_rect.bottom - self.virtual_rect.top == layout.height
    }
    fn relative(self, physical: POINT) -> POINT {
        point(
            physical.x - self.virtual_rect.left,
            physical.y - self.virtual_rect.top,
        )
    }
    fn physical(self, relative: POINT) -> POINT {
        point(
            relative.x + self.virtual_rect.left,
            relative.y + self.virtual_rect.top,
        )
    }
    fn park_center_physical(self) -> POINT {
        point(
            self.park_rect.left + (self.park_rect.right - self.park_rect.left) / 2,
            self.park_rect.top + (self.park_rect.bottom - self.park_rect.top) / 2,
        )
    }
    fn choose_anchor_physical(self, avoid_phys: POINT) -> POINT {
        let mut c = self.park_center_physical();
        let w = self.park_rect.right - self.park_rect.left;
        if w >= 1200 && (avoid_phys.x - c.x).abs() < 400 && (avoid_phys.y - c.y).abs() < 400 {
            c.x = if c.x + 564 < self.park_rect.right {
                c.x + 500
            } else {
                c.x - 500
            };
        }
        c
    }
    #[cfg(test)]
    fn park_center_relative(self) -> POINT {
        self.relative(self.park_center_physical())
    }
    fn place_cursor(self, relative: POINT) -> bool {
        let raw = self.physical(relative);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let target_rect = unsafe {
            let monitor = MonitorFromPoint(raw, MONITOR_DEFAULTTONEAREST);
            if !monitor.is_null() && GetMonitorInfoW(monitor, &mut info) != 0 {
                info.rcMonitor
            } else {
                self.park_rect
            }
        };
        let clamped = clamp_to_rect(raw, target_rect);
        unsafe { SetCursorPos(clamped.x, clamped.y) != 0 }
    }
}

pub fn inject(event: Event) -> Result<(), &'static str> {
    let mouse = |dx, dy, data, flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                dwExtraInfo: CAPYIO_INJECT_EXTRA_INFO,
                ..Default::default()
            },
        },
    };
    let input = match event {
        Event::Alive | Event::Reset | Event::Leave | Event::Surface(..) => return Ok(()),
        Event::Key(code, down) => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wScan: code & 255,
                    dwFlags: KEYEVENTF_SCANCODE
                        | if code & 256 != 0 {
                            KEYEVENTF_EXTENDEDKEY
                        } else {
                            0
                        }
                        | if down { 0 } else { KEYEVENTF_KEYUP },
                    dwExtraInfo: CAPYIO_INJECT_EXTRA_INFO,
                    ..Default::default()
                },
            },
        },
        Event::Motion(x, y) => mouse(x.into(), y.into(), 0, MOUSEEVENTF_MOVE),
        // SendInput absolute coordinates with VIRTUALDESK span the full
        // multi-monitor virtual desktop bounding rectangle.
        Event::Enter(x, y) => mouse(
            x.into(),
            y.into(),
            0,
            MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK | MOUSEEVENTF_MOVE,
        ),
        Event::Button(n, down) => {
            let (flags, data) = match (n, down) {
                (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                (0, false) => (MOUSEEVENTF_LEFTUP, 0),
                (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                (1, false) => (MOUSEEVENTF_RIGHTUP, 0),
                (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                (3 | 4, true) => (MOUSEEVENTF_XDOWN, u32::from(n - 2)),
                (3 | 4, false) => (MOUSEEVENTF_XUP, u32::from(n - 2)),
                _ => return Err("invalid mouse button"),
            };
            mouse(0, 0, data, flags)
        }
        Event::Wheel(x, y) => {
            if x != 0 && y != 0 {
                inject(Event::Wheel(x, 0))?;
            }
            let (delta, flags) = if y != 0 {
                (y, MOUSEEVENTF_WHEEL)
            } else {
                (x, MOUSEEVENTF_HWHEEL)
            };
            mouse(0, 0, i32::from(delta) as u32, flags)
        }
    };
    if unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) } == 1 {
        Ok(())
    } else {
        Err("interactive input rejected")
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum KvmSwitchHotkey {
    Off,
    #[default]
    CtrlAltK,
    CtrlAltSpace,
    ScrollLock,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct KvmConfig {
    pub policy: EdgePolicy,
    pub has_pointer: bool,
    pub has_keyboard: bool,
    pub lock_with_l: bool,
    pub win_l_locks_host: bool,
    pub keyboard_follows_pointer: bool,
    pub mouse_lr_chord_switch: bool,
    pub touchpad_five_finger_tap_switch: bool,
    pub keyboard_switch_hotkey: KvmSwitchHotkey,
    pub alpha_hold_switch_ms: u16,
}

impl Default for KvmConfig {
    fn default() -> Self {
        Self {
            policy: EdgePolicy::default(),
            has_pointer: true,
            has_keyboard: true,
            lock_with_l: false,
            win_l_locks_host: false,
            keyboard_follows_pointer: true,
            mouse_lr_chord_switch: true,
            touchpad_five_finger_tap_switch: true,
            keyboard_switch_hotkey: KvmSwitchHotkey::CtrlAltK,
            alpha_hold_switch_ms: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PulseEvents {
    pub toggle_pointer: bool,
    pub toggle_keyboard: bool,
    pub from_touchpad: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capture {
    Record(Lane, Event),
    Focus(bool),
    State {
        pointer_remote: bool,
        keyboard_remote: bool,
    },
    Paste,
}

#[derive(Clone, Copy, Debug)]
struct AlphaHold {
    vk: u32,
    scan_code: u16,
    started_ms: u64,
    origin_remote: bool,
    switched: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum InjectedPointerMode {
    #[default]
    Undecided,
    Relative,
    Absolute,
}

#[derive(Default)]
struct RawPtpTapDetector {
    started_ms: Option<u64>,
    max_contacts: u32,
    last_nonzero_scan: Option<u16>,
    disqualified: bool,
}

impl RawPtpTapDetector {
    fn reset(&mut self) {
        self.started_ms = None;
        self.max_contacts = 0;
        self.last_nonzero_scan = None;
        self.disqualified = false;
    }

    fn observe(&mut self, scan_time: u16, contact_count: u32, now_ms: u64) -> bool {
        if contact_count == 0 {
            // Precision Touchpads split multi-contact frames across HID reports
            // carrying the same ScanTime with contact_count == 0 on continuation
            // packets; only an empty report on a new ScanTime completes lift-off.
            if self.last_nonzero_scan == Some(scan_time) {
                return false;
            }
            let triggered = !self.disqualified
                && self.max_contacts == 5
                && self.started_ms.is_some_and(|start| {
                    let elapsed = now_ms.saturating_sub(start);
                    (15..=380).contains(&elapsed)
                });
            self.reset();
            return triggered;
        }
        self.last_nonzero_scan = Some(scan_time);
        let start = *self.started_ms.get_or_insert(now_ms);
        if contact_count > 5 || now_ms.saturating_sub(start) > 380 {
            self.disqualified = true;
        }
        self.max_contacts = self.max_contacts.max(contact_count);
        false
    }
}

struct RawPtpMonitor {
    enabled: bool,
    detector: RawPtpTapDetector,
    since: Instant,
    fallback_scan: u16,
    pulsed: bool,
    cached_preparsed: Option<(usize, Vec<u8>)>,
}

impl Default for RawPtpMonitor {
    fn default() -> Self {
        Self {
            enabled: true,
            detector: RawPtpTapDetector::default(),
            since: Instant::now(),
            fallback_scan: 0,
            pulsed: false,
            cached_preparsed: None,
        }
    }
}

thread_local! {
    static RAW_PTP_MONITOR: RefCell<RawPtpMonitor> = RefCell::new(RawPtpMonitor::default());
}

fn handle_raw_input(lparam: LPARAM) {
    if !RAW_PTP_MONITOR.with(|slot| slot.try_borrow().is_ok_and(|mon| mon.enabled)) {
        return;
    }
    let hraw = lparam as HRAWINPUT;
    let mut size: u32 = 0;
    let header_size = size_of::<RAWINPUTHEADER>() as u32;
    if unsafe { GetRawInputData(hraw, RID_INPUT, null_mut(), &mut size, header_size) } != 0
        || size < header_size
        || size > 4096
    {
        return;
    }
    let mut buf = [0u8; 4096];
    let mut read_cap = buf.len() as u32;
    let read = unsafe {
        GetRawInputData(
            hraw,
            RID_INPUT,
            buf.as_mut_ptr().cast(),
            &mut read_cap,
            header_size,
        )
    };
    if read == u32::MAX || read < header_size {
        return;
    }
    // SAFETY: `read >= size_of::<RAWINPUTHEADER>()` is verified above.
    let header = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast::<RAWINPUTHEADER>()) };
    if header.dwType != RIM_TYPEHID {
        return;
    }
    let hid_offset = std::mem::offset_of!(RAWINPUT, data);
    if (read as usize) < hid_offset + 8 {
        return;
    }
    let dw_size_hid = u32::from_ne_bytes(buf[hid_offset..hid_offset + 4].try_into().unwrap());
    let dw_count = u32::from_ne_bytes(buf[hid_offset + 4..hid_offset + 8].try_into().unwrap());
    if dw_size_hid == 0 || dw_count == 0 {
        return;
    }
    let payload_start = hid_offset + 8;
    let needed =
        payload_start.saturating_add((dw_size_hid as usize).saturating_mul(dw_count as usize));
    if needed > read as usize {
        return;
    }
    RAW_PTP_MONITOR.with(|slot| {
        let Ok(mut mon) = slot.try_borrow_mut() else {
            return;
        };
        if !mon.enabled {
            return;
        }
        let device_key = header.hDevice as usize;
        if mon
            .cached_preparsed
            .as_ref()
            .is_none_or(|(cached, _)| *cached != device_key)
        {
            let mut preparsed_len: u32 = 0;
            if unsafe {
                GetRawInputDeviceInfoW(
                    header.hDevice,
                    RIDI_PREPARSEDDATA,
                    null_mut(),
                    &mut preparsed_len,
                )
            } != 0
                || preparsed_len == 0
                || preparsed_len > 16_384
            {
                return;
            }
            let mut preparsed = vec![0u8; preparsed_len as usize];
            if unsafe {
                GetRawInputDeviceInfoW(
                    header.hDevice,
                    RIDI_PREPARSEDDATA,
                    preparsed.as_mut_ptr().cast(),
                    &mut preparsed_len,
                )
            } == u32::MAX
            {
                return;
            }
            mon.cached_preparsed = Some((device_key, preparsed));
        }
        let Some((_, ref preparsed)) = mon.cached_preparsed else {
            return;
        };
        let ppd = preparsed.as_ptr() as PHIDP_PREPARSED_DATA;
        let step = dw_size_hid as usize;
        for i in 0..(dw_count as usize) {
            let report = &buf[payload_start + i * step..payload_start + (i + 1) * step];
            let mut contacts: u32 = 0;
            let ok_c = unsafe {
                HidP_GetUsageValue(
                    HidP_Input,
                    0x000D,
                    0,
                    0x0054,
                    &mut contacts,
                    ppd,
                    report.as_ptr().cast(),
                    dw_size_hid,
                )
            };
            if ok_c != HIDP_STATUS_SUCCESS {
                continue;
            }
            let mut raw_scan: u32 = 0;
            let ok_s = unsafe {
                HidP_GetUsageValue(
                    HidP_Input,
                    0x000D,
                    0,
                    0x0056,
                    &mut raw_scan,
                    ppd,
                    report.as_ptr().cast(),
                    dw_size_hid,
                )
            };
            mon.fallback_scan = mon.fallback_scan.wrapping_add(1);
            let scan = if ok_s == HIDP_STATUS_SUCCESS {
                raw_scan as u16
            } else {
                mon.fallback_scan
            };
            let now_ms = mon.since.elapsed().as_millis() as u64;
            if mon.detector.observe(scan, contacts, now_ms) {
                mon.pulsed = true;
            }
        }
    });
}

unsafe extern "system" fn focus_guard_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_INPUT {
        handle_raw_input(lparam);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

struct FocusGuardWindow {
    hwnd: HWND,
    shown: bool,
    last_park: POINT,
}

impl FocusGuardWindow {
    fn class_atom(instance: windows_sys::Win32::Foundation::HINSTANCE) -> u16 {
        static ATOM: OnceLock<u16> = OnceLock::new();
        *ATOM.get_or_init(|| {
            let mut name: Vec<u16> = "CapyIOEdgeFocusGuard\0".encode_utf16().collect();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(focus_guard_wnd_proc),
                hInstance: instance,
                lpszClassName: name.as_mut_ptr(),
                ..unsafe { std::mem::zeroed() }
            };
            unsafe { RegisterClassW(&wc) }
        })
    }

    fn new() -> Option<Self> {
        let instance = unsafe { GetModuleHandleW(null()) };
        if Self::class_atom(instance) == 0 {
            return None;
        }
        let name: Vec<u16> = "CapyIOEdgeFocusGuard\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_NOACTIVATE,
                name.as_ptr(),
                name.as_ptr(),
                WS_POPUP,
                0,
                0,
                2,
                2,
                null_mut(),
                null_mut(),
                instance,
                null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        unsafe {
            SetLayeredWindowAttributes(hwnd, 0, 1, LWA_ALPHA);
            let rid = RAWINPUTDEVICE {
                usUsagePage: 0x000D,
                usUsage: 0x0005,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: hwnd,
            };
            RegisterRawInputDevices(&rid, 1, size_of::<RAWINPUTDEVICE>() as u32);
        }
        Some(Self {
            hwnd,
            shown: false,
            last_park: POINT::default(),
        })
    }

    fn sync(&mut self, pointer_remote: bool, anchor_phys: POINT) {
        if pointer_remote {
            if !self.shown || (self.last_park.x, self.last_park.y) != (anchor_phys.x, anchor_phys.y)
            {
                self.shown = true;
                self.last_park = anchor_phys;
                unsafe {
                    SetWindowPos(
                        self.hwnd,
                        HWND_TOPMOST,
                        anchor_phys.x.saturating_sub(1),
                        anchor_phys.y.saturating_sub(1),
                        2,
                        2,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
            }
        } else if self.shown {
            self.shown = false;
            self.last_park = POINT::default();
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE
                        | SWP_HIDEWINDOW
                        | SWP_NOMOVE
                        | SWP_NOSIZE
                        | SWP_NOZORDER
                        | SWP_NOOWNERZORDER,
                );
            }
        }
    }
}

impl Drop for FocusGuardWindow {
    fn drop(&mut self) {
        self.sync(false, POINT::default());
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

fn modifier_for_vk(vk: u16) -> Option<(u16, u16)> {
    match vk {
        VK_LCONTROL => Some((1, 29)),
        VK_RCONTROL => Some((2, 285)),
        VK_LMENU => Some((4, 56)),
        VK_RMENU => Some((8, 312)),
        VK_LWIN => Some((16, 347)),
        VK_RWIN => Some((32, 348)),
        VK_LSHIFT => Some((64, 42)),
        VK_RSHIFT => Some((128, 54)),
        VK_CONTROL => Some((256, 29)),
        VK_MENU => Some((512, 56)),
        VK_SHIFT => Some((1024, 42)),
        _ => None,
    }
}

struct State {
    monitor: DesktopBounds,
    flow: EdgeFlow,
    home: capyio_core::workstation::SurfaceRef,
    peer: NodeId,
    config: KvmConfig,
    origin: POINT,
    center: POINT,
    anchor_phys: POINT,
    abs_probe_origin: POINT,
    abs_tracking: Option<POINT>,
    injected_mode: InjectedPointerMode,
    saw_hook_move: bool,
    remote: POINT,
    previous: POINT,
    last_raw_cursor: POINT,
    last_edge: Option<Side>,
    locked_clip: bool,
    since: Instant,
    mock_now_ms: Option<u64>,
    hotkey: u32,
    hot_down: bool,
    kbd_switch_vk: Option<u32>,
    lock_pending: bool,
    local_buttons: u8,
    remote_buttons: u8,
    local_deferred_down_mask: u8,
    modifiers: u16,
    local_modifiers: u16,
    pointer_remote: bool,
    keyboard_remote: bool,
    lr_left_arm: Option<(POINT, u64)>,
    lr_right_pending: Option<(POINT, u64)>,
    lr_swallow_up_mask: u8,
    pending_cursor_warp: Option<POINT>,
    alpha_hold: Option<AlphaHold>,
    on_excluded: bool,
    failed: bool,
    pending: [Option<Capture>; 128],
    count: usize,
    local_inject: [Option<Event>; 16],
    local_inject_count: usize,
}
thread_local! {static STATE:RefCell<Option<State>>=const{RefCell::new(None)};}
fn point(x: i32, y: i32) -> POINT {
    POINT { x, y }
}
fn scan_from_kbd(d: &KBDLLHOOKSTRUCT) -> Option<u16> {
    (1..128).contains(&d.scanCode).then_some(
        d.scanCode as u16
            | if d.flags & LLKHF_EXTENDED != 0 {
                256
            } else {
                0
            },
    )
}

impl State {
    fn now_ms(&self) -> u64 {
        self.mock_now_ms
            .unwrap_or_else(|| self.since.elapsed().as_millis() as u64)
    }
    fn send(&mut self, e: Capture) {
        if let Some(slot) = self.pending.get_mut(self.count) {
            *slot = Some(e);
            self.count += 1;
        } else {
            self.failed = true;
        }
    }
    fn queue_local_inject(&mut self, e: Event) {
        if let Some(slot) = self.local_inject.get_mut(self.local_inject_count) {
            *slot = Some(e);
            self.local_inject_count += 1;
        }
    }
    fn emit_focus_and_state(&mut self) {
        self.send(Capture::Focus(self.pointer_remote || self.keyboard_remote));
        self.send(Capture::State {
            pointer_remote: self.pointer_remote,
            keyboard_remote: self.keyboard_remote,
        });
    }
    fn input_held(&self) -> bool {
        self.local_buttons != 0 || self.modifiers != 0
    }
    fn release_local_modifiers(&mut self) {
        let held = std::mem::take(&mut self.local_modifiers);
        for &(bit, scan) in &[
            (1u16, 29u16),
            (2, 285),
            (4, 56),
            (8, 312),
            (16, 347),
            (32, 348),
            (64, 42),
            (128, 54),
        ] {
            if held & bit != 0 {
                self.queue_local_inject(Event::Key(scan, false));
            }
        }
        if held & 256 != 0 && held & 1 == 0 {
            self.queue_local_inject(Event::Key(29, false));
        }
        if held & 512 != 0 && held & 4 == 0 {
            self.queue_local_inject(Event::Key(56, false));
        }
        if held & 1024 != 0 && held & 64 == 0 {
            self.queue_local_inject(Event::Key(42, false));
        }
    }
    fn set_pointer_remote(
        &mut self,
        remote: bool,
        target_surface_pt: POINT,
        emit_leave: bool,
    ) -> bool {
        if !self.config.has_pointer || self.pointer_remote == remote {
            return true;
        }
        if remote {
            self.last_edge = None;
            self.origin = self.previous;
            let pre_warp = self.last_raw_cursor;
            self.anchor_phys = self.monitor.choose_anchor_physical(pre_warp);
            self.center = self.monitor.relative(self.anchor_phys);
            self.abs_probe_origin = pre_warp;
            self.abs_tracking = None;
            self.injected_mode = InjectedPointerMode::Undecided;
            self.saw_hook_move = false;
            self.remote_buttons = 0;
            self.pointer_remote = true;
            if !cfg!(test) {
                self.pending_cursor_warp = Some(self.center);
            }
            self.last_raw_cursor = self.anchor_phys;
            self.remote = target_surface_pt;
            let target = self.flow.rect();
            self.send(Capture::Record(
                Lane::Pointer,
                Event::Surface(target.width as u16, target.height as u16),
            ));
            let norm = |v: i32, n: i32| ((i64::from(v) * 65535) / i64::from((n - 1).max(1))) as u16;
            self.send(Capture::Record(
                Lane::Pointer,
                Event::Enter(
                    norm(target_surface_pt.x, target.width),
                    norm(target_surface_pt.y, target.height),
                ),
            ));
            if self.config.keyboard_follows_pointer
                && self.config.has_keyboard
                && !self.keyboard_remote
            {
                self.release_local_modifiers();
                self.keyboard_remote = true;
            }
            self.emit_focus_and_state();
            true
        } else {
            self.release_pointer(target_surface_pt, emit_leave);
            if self.config.keyboard_follows_pointer
                && self.config.has_keyboard
                && self.keyboard_remote
            {
                self.keyboard_remote = false;
                self.send(Capture::Record(Lane::Keyboard, Event::Reset));
            }
            self.emit_focus_and_state();
            true
        }
    }
    fn release_pointer(&mut self, p: POINT, emit_leave: bool) {
        if self.pointer_remote {
            if !cfg!(test) {
                self.pending_cursor_warp = Some(p);
                self.last_raw_cursor = self.monitor.physical(p);
            }
            self.pointer_remote = false;
            self.send(Capture::Record(Lane::Pointer, Event::Reset));
            if emit_leave {
                self.send(Capture::Record(Lane::Pointer, Event::Leave));
            }
        }
        self.remote_buttons = 0;
        self.abs_tracking = None;
        self.injected_mode = InjectedPointerMode::Undecided;
        self.saw_hook_move = false;
        self.flow.reset();
        self.last_edge = None;
        self.previous = p;
    }
    fn set_keyboard_remote(&mut self, remote: bool) {
        if !self.config.has_keyboard || self.keyboard_remote == remote {
            return;
        }
        if remote {
            self.release_local_modifiers();
        } else {
            self.send(Capture::Record(Lane::Keyboard, Event::Reset));
        }
        self.keyboard_remote = remote;
        self.emit_focus_and_state();
    }
    fn release(&mut self, p: POINT) {
        let was_any = self.pointer_remote || self.keyboard_remote;
        self.release_pointer(p, false);
        if self.keyboard_remote {
            self.keyboard_remote = false;
            self.send(Capture::Record(Lane::Keyboard, Event::Reset));
        }
        self.alpha_hold = None;
        self.lr_left_arm = None;
        self.lr_right_pending = None;
        self.lr_swallow_up_mask = 0;
        self.remote_buttons = 0;
        if was_any {
            self.emit_focus_and_state();
        }
    }
    fn toggle_pointer_manual(&mut self) {
        if !self.config.has_pointer {
            return;
        }
        if self.pointer_remote {
            self.set_pointer_remote(false, self.origin, true);
        } else {
            let peer = self.peer;
            if let Some(landing) = self.flow.jump_to_peer(|surface| surface.node == peer) {
                self.set_pointer_remote(true, point(landing.x, landing.y), false);
            }
        }
    }
    fn toggle_keyboard_manual(&mut self) {
        self.set_keyboard_remote(!self.keyboard_remote);
    }
    fn edge_step(
        &mut self,
        p: POINT,
        on_excluded: bool,
        now_ms: u64,
    ) -> (Option<capyio_input::edge::Landing>, i32, i32, i32, i32) {
        let remote = self.pointer_remote;
        let r = self.flow.rect();
        if !remote {
            if on_excluded {
                self.on_excluded = true;
                self.previous = p;
                self.last_edge = None;
                self.flow.leave_edge();
                return (None, p.x, p.y, 0, 0);
            }
            let cx = p.x.clamp(0, (r.width - 1).max(0));
            let cy = p.y.clamp(0, (r.height - 1).max(0));
            if self.on_excluded {
                self.on_excluded = false;
                self.previous = point(cx, cy);
                self.last_edge = None;
                self.flow.leave_edge();
                return (None, cx, cy, 0, 0);
            }
            // MSLLHOOKSTRUCT.pt overshoots past clamped cursor coordinates along
            // outer edges; clamping self.previous keeps delta outward as user pushes.
            let dx = p.x - self.previous.x;
            let dy = p.y - self.previous.y;
            self.previous = point(cx, cy);
            let side = if p.x <= 0 && dx < 0 {
                Some((Side::Left, cy))
            } else if p.x >= r.width - 1 && dx > 0 {
                Some((Side::Right, cy))
            } else if p.y <= 0 && dy < 0 {
                Some((Side::Top, cx))
            } else if p.y >= r.height - 1 && dy > 0 {
                Some((Side::Bottom, cx))
            } else {
                self.last_edge.and_then(|last| match last {
                    Side::Left if cx == 0 && dx <= 0 => Some((last, cy)),
                    Side::Right if cx == r.width - 1 && dx >= 0 => Some((last, cy)),
                    Side::Top if cy == 0 && dy <= 0 => Some((last, cx)),
                    Side::Bottom if cy == r.height - 1 && dy >= 0 => Some((last, cx)),
                    _ => None,
                })
            };
            self.last_edge = side.map(|(side, _)| side);
            let landing = if let Some((side, along)) = side {
                if self.input_held() {
                    self.flow.leave_edge();
                    self.last_edge = None;
                    return (None, cx, cy, dx, dy);
                }
                let peer = self.peer;
                self.flow
                    .push(side, along, now_ms, |surface| surface.node == peer)
            } else {
                self.flow.leave_edge();
                None
            };
            return (landing, cx, cy, dx, dy);
        }

        let dx = p.x.saturating_sub(self.center.x);
        let dy = p.y.saturating_sub(self.center.y);
        let x = self.remote.x.saturating_add(dx);
        let y = self.remote.y.saturating_add(dy);
        self.previous = p;
        let side = if x <= 0 && dx < 0 {
            Some((Side::Left, y))
        } else if x >= r.width - 1 && dx > 0 {
            Some((Side::Right, y))
        } else if y <= 0 && dy < 0 {
            Some((Side::Top, x))
        } else if y >= r.height - 1 && dy > 0 {
            Some((Side::Bottom, x))
        } else {
            self.last_edge.and_then(|last| match last {
                Side::Left if x == 0 && dx == 0 => Some((last, y)),
                Side::Right if x == r.width - 1 && dx == 0 => Some((last, y)),
                Side::Top if y == 0 && dy == 0 => Some((last, x)),
                Side::Bottom if y == r.height - 1 && dy == 0 => Some((last, x)),
                _ => None,
            })
        };
        self.last_edge = side.map(|(side, _)| side);
        let landing = if let Some((side, along)) = side {
            let home = self.home;
            self.flow
                .push(side, along, now_ms, |surface| surface == home)
        } else {
            self.flow.leave_edge();
            None
        };
        (landing, x, y, dx, dy)
    }
    fn motion(&mut self, p: POINT, on_excluded: bool) -> bool {
        if !self.config.has_pointer {
            return false;
        }
        let remote = self.pointer_remote;
        let t = self.now_ms();
        let (landing, x, y, dx, dy) = self.edge_step(p, on_excluded, t);
        let r = self.flow.rect();
        if let Some(to) = landing {
            if remote {
                self.set_pointer_remote(false, point(to.x, to.y), true);
                return true;
            }
            return self.set_pointer_remote(true, point(to.x, to.y), false);
        }
        if remote && (dx != 0 || dy != 0) {
            self.remote = point(x.clamp(0, r.width - 1), y.clamp(0, r.height - 1));
            let bounded = |n: i32| n.clamp(i16::MIN.into(), i16::MAX.into()) as i16;
            self.send(Capture::Record(
                Lane::Pointer,
                Event::Motion(bounded(dx), bounded(dy)),
            ));
        }
        remote
    }
    fn flush_pending_right_button(&mut self) {
        if self.lr_right_pending.take().is_none() {
            return;
        }
        if self.pointer_remote {
            self.remote_buttons |= 1 << 1;
            self.send(Capture::Record(Lane::Pointer, Event::Button(1, true)));
        } else {
            self.local_buttons |= 1 << 1;
            self.local_deferred_down_mask |= 1 << 1;
            self.queue_local_inject(Event::Button(1, true));
        }
    }
    fn tick_timers(&mut self) {
        let now = self.now_ms();
        if self
            .lr_left_arm
            .is_some_and(|(_, started)| now.saturating_sub(started) > LR_CHORD_WINDOW_MS)
        {
            self.lr_left_arm = None;
        }
        if self
            .lr_right_pending
            .is_some_and(|(_, started)| now.saturating_sub(started) >= LR_RIGHT_DEFER_MS)
        {
            self.flush_pending_right_button();
        }
        if let Some(hold) = self.alpha_hold
            && !hold.switched
            && self.config.alpha_hold_switch_ms >= 400
            && now.saturating_sub(hold.started_ms) >= u64::from(self.config.alpha_hold_switch_ms)
        {
            self.complete_alpha_hold_switch();
        }
    }
    fn complete_alpha_hold_switch(&mut self) {
        let Some(mut hold) = self.alpha_hold else {
            return;
        };
        if hold.switched {
            return;
        }
        hold.switched = true;
        self.alpha_hold = Some(hold);
        if hold.origin_remote {
            // Erase the single initial character committed at t=0 on Android and release the key.
            self.send(Capture::Record(
                Lane::Keyboard,
                Event::Key(hold.scan_code, false),
            ));
            self.send(Capture::Record(Lane::Keyboard, Event::Key(14, true)));
            self.send(Capture::Record(Lane::Keyboard, Event::Key(14, false)));
            self.send(Capture::Record(Lane::Keyboard, Event::Reset));
        } else {
            // Erase the single initial character committed at t=0 on Windows.
            self.queue_local_inject(Event::Key(hold.scan_code, false));
            self.queue_local_inject(Event::Key(14, true));
            self.queue_local_inject(Event::Key(14, false));
        }
        self.set_keyboard_remote(!hold.origin_remote);
    }
    fn mouse(&mut self, m: u32, d: &MSLLHOOKSTRUCT) -> bool {
        if d.dwExtraInfo == CAPYIO_INJECT_EXTRA_INFO || self.failed {
            return false;
        }
        if !self.config.has_pointer {
            return false;
        }
        if m == WM_MOUSEMOVE {
            if let Some((first_pt, _)) = self.lr_left_arm
                && ((d.pt.x - first_pt.x).abs() > LR_CHORD_MAX_MOVE_PX
                    || (d.pt.y - first_pt.y).abs() > LR_CHORD_MAX_MOVE_PX)
            {
                self.lr_left_arm = None;
            }
            if let Some((first_pt, _)) = self.lr_right_pending
                && ((d.pt.x - first_pt.x).abs() > LR_CHORD_MAX_MOVE_PX
                    || (d.pt.y - first_pt.y).abs() > LR_CHORD_MAX_MOVE_PX)
            {
                self.flush_pending_right_button();
            }
            self.saw_hook_move = true;
            if !self.pointer_remote {
                self.last_raw_cursor = d.pt;
                return self.motion(self.monitor.relative(d.pt), self.monitor.is_excluded(d.pt));
            }
            let (dx, dy) = if d.flags & LLMHF_INJECTED == 0 {
                (d.pt.x - self.anchor_phys.x, d.pt.y - self.anchor_phys.y)
            } else {
                match self.injected_mode {
                    InjectedPointerMode::Undecided => {
                        let d_anchor = i64::from(d.pt.x - self.anchor_phys.x).pow(2)
                            + i64::from(d.pt.y - self.anchor_phys.y).pow(2);
                        let d_origin = i64::from(d.pt.x - self.abs_probe_origin.x).pow(2)
                            + i64::from(d.pt.y - self.abs_probe_origin.y).pow(2);
                        if d_anchor <= 180 * 180 && d_anchor < d_origin {
                            self.injected_mode = InjectedPointerMode::Relative;
                            (d.pt.x - self.anchor_phys.x, d.pt.y - self.anchor_phys.y)
                        } else {
                            self.injected_mode = InjectedPointerMode::Absolute;
                            self.abs_tracking = Some(d.pt);
                            (
                                (d.pt.x - self.abs_probe_origin.x).clamp(-240, 240),
                                (d.pt.y - self.abs_probe_origin.y).clamp(-240, 240),
                            )
                        }
                    }
                    InjectedPointerMode::Relative => {
                        if (d.pt.x - self.anchor_phys.x).abs() > 450
                            || (d.pt.y - self.anchor_phys.y).abs() > 450
                        {
                            self.injected_mode = InjectedPointerMode::Absolute;
                            self.abs_tracking = Some(d.pt);
                            (0, 0)
                        } else {
                            (d.pt.x - self.anchor_phys.x, d.pt.y - self.anchor_phys.y)
                        }
                    }
                    InjectedPointerMode::Absolute => {
                        let prev = self.abs_tracking.unwrap_or(d.pt);
                        self.abs_tracking = Some(d.pt);
                        (d.pt.x - prev.x, d.pt.y - prev.y)
                    }
                }
            };
            let _ = self.motion(
                point(
                    self.center.x.saturating_add(dx),
                    self.center.y.saturating_add(dy),
                ),
                false,
            );
            return true;
        }
        let high = (d.mouseData >> 16) as i16;
        let event = match m {
            WM_LBUTTONDOWN | WM_LBUTTONUP => Event::Button(0, m == WM_LBUTTONDOWN),
            WM_RBUTTONDOWN | WM_RBUTTONUP => Event::Button(1, m == WM_RBUTTONDOWN),
            WM_MBUTTONDOWN | WM_MBUTTONUP => Event::Button(2, m == WM_MBUTTONDOWN),
            WM_XBUTTONDOWN | WM_XBUTTONUP if matches!(high, 1 | 2) => {
                Event::Button(high as u8 + 2, m == WM_XBUTTONDOWN)
            }
            WM_MOUSEWHEEL => Event::Wheel(0, high),
            WM_MOUSEHWHEEL => Event::Wheel(high, 0),
            _ => return false,
        };
        if self.config.mouse_lr_chord_switch
            && let Event::Button(btn @ (0 | 1), down) = event
        {
            let now = self.now_ms();
            let buttons_held = if self.pointer_remote {
                self.remote_buttons
            } else {
                self.local_buttons
            };
            if down {
                if btn == 0 {
                    if let Some((first_pt, first_ms)) = self.lr_right_pending {
                        if now.saturating_sub(first_ms) <= LR_CHORD_WINDOW_MS
                            && (d.pt.x - first_pt.x).abs() <= LR_CHORD_MAX_MOVE_PX
                            && (d.pt.y - first_pt.y).abs() <= LR_CHORD_MAX_MOVE_PX
                        {
                            self.lr_right_pending = None;
                            self.lr_left_arm = None;
                            self.lr_swallow_up_mask |= 0b11;
                            self.toggle_pointer_manual();
                            return true;
                        }
                        self.flush_pending_right_button();
                    } else if buttons_held == 0 {
                        self.lr_left_arm = Some((d.pt, now));
                    }
                } else if let Some((first_pt, first_ms)) = self.lr_left_arm {
                    self.lr_left_arm = None;
                    if now.saturating_sub(first_ms) <= LR_CHORD_WINDOW_MS
                        && (d.pt.x - first_pt.x).abs() <= LR_CHORD_MAX_MOVE_PX
                        && (d.pt.y - first_pt.y).abs() <= LR_CHORD_MAX_MOVE_PX
                    {
                        self.lr_swallow_up_mask |= 0b11;
                        let was_local = !self.pointer_remote;
                        self.local_buttons &= !1;
                        self.remote_buttons &= !1;
                        self.toggle_pointer_manual();
                        if was_local {
                            self.queue_local_inject(Event::Button(0, false));
                        }
                        return true;
                    }
                } else if buttons_held == 0 {
                    self.lr_right_pending = Some((d.pt, now));
                    return true;
                }
            } else {
                if btn == 0 {
                    self.lr_left_arm = None;
                }
                if self.lr_swallow_up_mask & (1 << btn) != 0 {
                    self.lr_swallow_up_mask &= !(1 << btn);
                    return true;
                }
                if btn == 1 && self.lr_right_pending.is_some() {
                    let was_remote = self.pointer_remote;
                    self.flush_pending_right_button();
                    if was_remote {
                        self.remote_buttons &= !(1 << 1);
                        self.send(Capture::Record(Lane::Pointer, Event::Button(1, false)));
                    } else {
                        self.local_buttons &= !(1 << 1);
                        self.local_deferred_down_mask &= !(1 << 1);
                        self.queue_local_inject(Event::Button(1, false));
                    }
                    return true;
                }
            }
        }
        if self.lr_right_pending.is_some() {
            self.flush_pending_right_button();
        }
        if self.pointer_remote {
            if let Event::Button(b, down) = event
                && b < 8
            {
                if down {
                    self.remote_buttons |= 1 << b;
                } else {
                    self.remote_buttons &= !(1 << b);
                }
            }
            self.send(Capture::Record(Lane::Pointer, event));
        } else if let Event::Button(b, down) = event
            && b < 8
        {
            if down {
                self.local_buttons |= 1 << b;
            } else {
                self.local_buttons &= !(1 << b);
                if self.local_deferred_down_mask & (1 << b) != 0 {
                    self.local_deferred_down_mask &= !(1 << b);
                    self.queue_local_inject(Event::Button(b, false));
                    return true;
                }
            }
        }
        self.pointer_remote
    }
    fn matches_keyboard_switch_hotkey(&self, vk: u32, ctrl: bool, alt: bool) -> bool {
        let no_extra = (self.modifiers & 0x4F0) == 0;
        match self.config.keyboard_switch_hotkey {
            KvmSwitchHotkey::Off => false,
            KvmSwitchHotkey::CtrlAltK => vk == u32::from(b'K') && ctrl && alt && no_extra,
            KvmSwitchHotkey::CtrlAltSpace => vk == u32::from(VK_SPACE) && ctrl && alt && no_extra,
            KvmSwitchHotkey::ScrollLock => vk == u32::from(VK_SCROLL) && !ctrl && !alt && no_extra,
        }
    }
    fn is_unmodified_alpha(&self, vk: u32) -> bool {
        (u32::from(b'A')..=u32::from(b'Z')).contains(&vk) && self.modifiers == 0
    }
    fn key(&mut self, d: &KBDLLHOOKSTRUCT) -> bool {
        if d.dwExtraInfo == CAPYIO_INJECT_EXTRA_INFO || self.failed {
            return false;
        }
        let down = d.flags & LLKHF_UP == 0;
        let mod_bit = modifier_for_vk(d.vkCode as u16)
            .map(|(bit, _)| bit)
            .unwrap_or(0);
        if down {
            self.modifiers |= mod_bit;
        } else {
            self.modifiers &= !mod_bit;
        }
        let ctrl = self.modifiers & 0x103 != 0;
        let alt = self.modifiers & 0x20C != 0;
        if self.config.win_l_locks_host
            && (self.pointer_remote || self.keyboard_remote)
            && down
            && d.vkCode == u32::from(b'L')
            && self.modifiers & 48 != 0
        {
            self.release(self.origin);
            self.lock_pending = true;
            return true;
        }
        if d.vkCode == self.hotkey {
            if self.hot_down {
                if !down {
                    self.hot_down = false;
                }
                return true;
            }
            if down && ctrl && alt {
                self.hot_down = true;
                self.release(self.origin);
                if self.flow.toggle_lock() {
                    if !cfg!(test) {
                        let mut p = POINT::default();
                        let mut info = MONITORINFO {
                            cbSize: size_of::<MONITORINFO>() as u32,
                            ..Default::default()
                        };
                        unsafe {
                            GetCursorPos(&mut p);
                            let monitor = MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST);
                            if GetMonitorInfoW(monitor, &mut info) != 0 {
                                self.locked_clip = ClipCursor(&info.rcMonitor) != 0;
                            }
                        }
                    }
                } else if self.locked_clip {
                    if !cfg!(test) {
                        unsafe {
                            ClipCursor(null());
                        }
                    }
                    self.locked_clip = false;
                }
                return true;
            }
        }
        if self.config.has_keyboard {
            if self.kbd_switch_vk == Some(d.vkCode) {
                if !down {
                    self.kbd_switch_vk = None;
                }
                return true;
            }
            if down && self.matches_keyboard_switch_hotkey(d.vkCode, ctrl, alt) {
                self.kbd_switch_vk = Some(d.vkCode);
                self.alpha_hold = None;
                self.toggle_keyboard_manual();
                return true;
            }
        }
        if let Some(hold) = self.alpha_hold {
            if d.vkCode == hold.vk {
                if down {
                    let now = self.now_ms();
                    if !hold.switched
                        && self.config.alpha_hold_switch_ms >= 400
                        && now.saturating_sub(hold.started_ms)
                            >= u64::from(self.config.alpha_hold_switch_ms)
                    {
                        self.complete_alpha_hold_switch();
                    }
                    // Suppress typematic auto-repeats while an A-Z hold-switch key is held.
                    return true;
                }
                self.alpha_hold = None;
                if hold.switched {
                    return true;
                }
            } else if down && !hold.switched {
                self.alpha_hold = None;
            }
        } else if down
            && self.config.has_keyboard
            && self.config.alpha_hold_switch_ms >= 400
            && self.is_unmodified_alpha(d.vkCode)
            && let Some(scan_code) = scan_from_kbd(d)
        {
            self.alpha_hold = Some(AlphaHold {
                vk: d.vkCode,
                scan_code,
                started_ms: self.now_ms(),
                origin_remote: self.keyboard_remote,
                switched: false,
            });
        }

        if !self.keyboard_remote {
            if mod_bit != 0 {
                if down {
                    self.local_modifiers |= mod_bit;
                } else {
                    self.local_modifiers &= !mod_bit;
                }
            }
            return false;
        }
        if mod_bit != 0 {
            self.local_modifiers &= !mod_bit;
        }
        if d.vkCode == u32::from(b'V') && down && ctrl {
            self.send(Capture::Paste);
        }
        if let Some(code) = scan_from_kbd(d) {
            self.send(Capture::Record(Lane::Keyboard, Event::Key(code, down)));
        }
        true
    }
}

unsafe extern "system" fn mouse(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == 0
        && STATE.with(|slot| {
            slot.try_borrow_mut().is_ok_and(|mut value| {
                value
                    .as_mut()
                    .is_some_and(|s| s.mouse(w as u32, unsafe { &*(l as *const MSLLHOOKSTRUCT) }))
            })
        })
    {
        1
    } else {
        unsafe { CallNextHookEx(null_mut(), code, w, l) }
    }
}
unsafe extern "system" fn key(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == 0
        && STATE.with(|slot| {
            slot.try_borrow_mut().is_ok_and(|mut value| {
                value
                    .as_mut()
                    .is_some_and(|s| s.key(unsafe { &*(l as *const KBDLLHOOKSTRUCT) }))
            })
        })
    {
        1
    } else {
        unsafe { CallNextHookEx(null_mut(), code, w, l) }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn capture(
    layout: DeskLayout,
    peer: NodeId,
    config: KvmConfig,
    stopped: impl Fn() -> bool,
    mut poll_pulses: impl FnMut() -> PulseEvents,
    mut output: impl FnMut(Capture) -> bool,
) -> Result<(), &'static str> {
    // DeskLayout and MSLLHOOKSTRUCT use physical pixels. A headless host may
    // inherit a DPI-unaware process context even on the interactive desktop.
    let previous =
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    if previous.is_null() {
        return Err("physical cursor coordinates unavailable");
    }
    let _dpi = CaptureDpiContext(previous);
    let flow = EdgeFlow::new(layout.geometry()?, layout.anchor, config.policy)?;
    let monitor = DesktopBounds::query()?;
    if !layout
        .placements
        .iter()
        .any(|p| p.target.node == peer || p.anchor.node == peer)
        || !monitor.matches(flow.rect())
    {
        return Err("layout does not match interactive primary screen");
    }
    let mut raw_origin = POINT::default();
    if unsafe { GetCursorPos(&mut raw_origin) } == 0 {
        return Err("interactive cursor unavailable");
    }
    let module = unsafe { GetModuleHandleW(null()) };
    let m = if config.has_pointer {
        let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0) };
        if hook.is_null() {
            return Err("mouse capture unavailable");
        }
        hook
    } else {
        null_mut()
    };
    let k = if config.has_keyboard {
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(key), module, 0) };
        if hook.is_null() {
            if !m.is_null() {
                unsafe { UnhookWindowsHookEx(m) };
            }
            return Err("keyboard capture unavailable");
        }
        hook
    } else {
        null_mut()
    };
    RAW_PTP_MONITOR.with(|slot| {
        *slot.borrow_mut() = RawPtpMonitor {
            enabled: config.touchpad_five_finger_tap_switch,
            ..RawPtpMonitor::default()
        };
    });
    let mut focus_guard = FocusGuardWindow::new();
    let origin = monitor.relative(raw_origin);
    STATE.set(Some(State {
        monitor,
        flow,
        home: layout.anchor,
        peer,
        config,
        origin,
        center: origin,
        anchor_phys: raw_origin,
        abs_probe_origin: raw_origin,
        abs_tracking: None,
        injected_mode: InjectedPointerMode::Undecided,
        saw_hook_move: false,
        remote: origin,
        previous: origin,
        last_raw_cursor: raw_origin,
        last_edge: None,
        locked_clip: false,
        since: Instant::now(),
        mock_now_ms: None,
        hotkey: if config.lock_with_l {
            u32::from(b'L')
        } else {
            u32::from(VK_SCROLL)
        },
        hot_down: false,
        kbd_switch_vk: None,
        lock_pending: false,
        local_buttons: 0,
        remote_buttons: 0,
        local_deferred_down_mask: 0,
        modifiers: 0,
        local_modifiers: 0,
        pointer_remote: false,
        keyboard_remote: false,
        lr_left_arm: None,
        lr_right_pending: None,
        lr_swallow_up_mask: 0,
        pending_cursor_warp: None,
        alpha_hold: None,
        on_excluded: false,
        failed: false,
        pending: [None; 128],
        count: 0,
        local_inject: [None; 16],
        local_inject_count: 0,
    }));
    let mut failed = false;
    while !stopped() && !failed {
        let mut msg = MSG::default();
        let mut broke_early = false;
        unsafe {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
                if STATE
                    .with_borrow(|s| s.as_ref().is_some_and(|s| s.pending_cursor_warp.is_some()))
                {
                    broke_early = true;
                    break;
                }
            }
        }
        let raw_ptp_tap = RAW_PTP_MONITOR.with(|slot| {
            slot.try_borrow_mut()
                .map(|mut mon| std::mem::take(&mut mon.pulsed))
                .unwrap_or(false)
        });
        let pulses = poll_pulses();
        let need_poll = STATE.with_borrow(|s| {
            s.as_ref()
                .is_some_and(|s| s.config.has_pointer && !s.saw_hook_move)
        });
        let mut polled_pt = POINT::default();
        let have_polled_pt = need_poll && unsafe { GetCursorPos(&mut polled_pt) } != 0;
        let (
            lock_host,
            ptr_remote,
            anchor_phys,
            monitor_copy,
            warp_pt,
            wait_ms,
            local_injects,
            local_count,
        ) = STATE.with_borrow_mut(|s| {
            let s = s.as_mut().unwrap();
            if s.config.has_pointer {
                if !s.pointer_remote
                    && !s.saw_hook_move
                    && have_polled_pt
                    && (polled_pt.x, polled_pt.y) != (s.last_raw_cursor.x, s.last_raw_cursor.y)
                {
                    s.last_raw_cursor = polled_pt;
                    s.motion(
                        s.monitor.relative(polled_pt),
                        s.monitor.is_excluded(polled_pt),
                    );
                } else if s.pointer_remote
                    && !s.saw_hook_move
                    && have_polled_pt
                    && (polled_pt.x, polled_pt.y) != (s.anchor_phys.x, s.anchor_phys.y)
                {
                    let dx = polled_pt.x - s.anchor_phys.x;
                    let dy = polled_pt.y - s.anchor_phys.y;
                    let _ = s.motion(
                        point(s.center.x.saturating_add(dx), s.center.y.saturating_add(dy)),
                        false,
                    );
                    if !cfg!(test) && s.pointer_remote {
                        s.pending_cursor_warp = Some(s.center);
                    }
                } else if s.last_edge.is_some() && s.flow.policy.dwell_ms != 0 && !s.failed {
                    let p = if s.pointer_remote {
                        s.center
                    } else {
                        s.previous
                    };
                    s.motion(p, false);
                }
                s.saw_hook_move = false;
            }
            if (pulses.toggle_pointer
                && (!pulses.from_touchpad || s.config.touchpad_five_finger_tap_switch))
                || (raw_ptp_tap && s.config.touchpad_five_finger_tap_switch)
            {
                s.toggle_pointer_manual();
            }
            if pulses.toggle_keyboard {
                s.toggle_keyboard_manual();
            }
            s.tick_timers();
            for item in &mut s.pending[..s.count] {
                if !output(item.take().unwrap()) {
                    s.failed = true;
                    break;
                }
            }
            s.count = 0;
            failed = s.failed;
            s.local_deferred_down_mask = 0;
            let injects = s.local_inject;
            let inject_count = std::mem::take(&mut s.local_inject_count);
            s.local_inject = [None; 16];
            let warp = s.pending_cursor_warp.take();
            let wait_ms = if s.pointer_remote
                || s.lr_right_pending.is_some()
                || s.alpha_hold.is_some()
                || (s.last_edge.is_some() && s.flow.policy.dwell_ms != 0)
            {
                4
            } else {
                16
            };
            (
                std::mem::take(&mut s.lock_pending),
                s.pointer_remote,
                s.anchor_phys,
                s.monitor,
                warp,
                wait_ms,
                injects,
                inject_count,
            )
        });
        if let Some(target) = warp_pt {
            let _ = monitor_copy.place_cursor(target);
        }
        if let Some(guard) = focus_guard.as_mut() {
            guard.sync(ptr_remote, anchor_phys);
        }
        for ev in local_injects[..local_count].iter().flatten() {
            let _ = inject(*ev);
        }
        if lock_host && unsafe { windows_sys::Win32::System::Shutdown::LockWorkStation() } == 0 {
            failed = true;
        }
        if !broke_early {
            unsafe {
                MsgWaitForMultipleObjects(0, null(), 0, wait_ms, QS_ALLINPUT);
            }
        }
    }
    if !k.is_null() {
        unsafe { UnhookWindowsHookEx(k) };
    }
    if !m.is_null() {
        unsafe { UnhookWindowsHookEx(m) };
    }
    if let Some(mut s) = STATE.take() {
        if s.locked_clip {
            unsafe {
                ClipCursor(null());
            }
        }
        s.release(s.origin);
        if !cfg!(test)
            && let Some(target) = s.pending_cursor_warp.take()
        {
            let _ = s.monitor.place_cursor(target);
        }
        for ev in s.local_inject[..s.local_inject_count].iter().flatten() {
            let _ = inject(*ev);
        }
        for e in s.pending[..s.count].iter().flatten() {
            let _ = output(*e);
        }
    }
    RAW_PTP_MONITOR.with(|slot| *slot.borrow_mut() = RawPtpMonitor::default());
    drop(focus_guard);
    if failed {
        Err("capture queue exhausted or disconnected")
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_rect_matches_physical_pixels_at_250_percent_scaling() {
        let rect = RECT {
            left: 0,
            top: 0,
            right: 5120,
            bottom: 2160,
        };
        let monitor = DesktopBounds {
            virtual_rect: rect,
            park_rect: rect,
            dpi: 240,
            excluded: [RECT::default(); 8],
            excluded_count: 0,
        };
        assert!(monitor.matches(Rect {
            x: 0,
            y: 0,
            width: 5120,
            height: 2160
        }));
        assert!(!monitor.matches(Rect {
            x: 0,
            y: 0,
            width: 2048,
            height: 864
        }));
    }

    #[test]
    fn hook_positions_and_cursor_warps_round_trip_nonzero_monitor_origin() {
        let rect = RECT {
            left: -5120,
            top: -120,
            right: 0,
            bottom: 2040,
        };
        let monitor = DesktopBounds {
            virtual_rect: rect,
            park_rect: rect,
            dpi: 240,
            excluded: [RECT::default(); 8],
            excluded_count: 0,
        };
        let edge = monitor.relative(point(-1, 2039));
        assert_eq!((edge.x, edge.y), (5119, 2159));
        let physical = monitor.physical(edge);
        assert_eq!((physical.x, physical.y), (-1, 2039));
    }

    #[test]
    fn dual_monitor_virtual_rect_excludes_internal_seam_and_parks_on_primary() {
        let left_primary = DesktopBounds {
            virtual_rect: RECT {
                left: 0,
                top: 0,
                right: 8960,
                bottom: 2160,
            },
            park_rect: RECT {
                left: 0,
                top: 0,
                right: 5120,
                bottom: 2160,
            },
            dpi: 240,
            excluded: [RECT::default(); 8],
            excluded_count: 0,
        };
        assert_eq!((left_primary.width(), left_primary.height()), (8960, 2160));
        assert!(left_primary.matches(Rect {
            x: 0,
            y: 0,
            width: 8960,
            height: 2160
        }));
        assert!(!left_primary.matches(Rect {
            x: 0,
            y: 0,
            width: 5120,
            height: 2160
        }));
        let park = left_primary.park_center_relative();
        assert_eq!((park.x, park.y), (2560, 1080));

        let right_primary = DesktopBounds {
            virtual_rect: RECT {
                left: 0,
                top: 0,
                right: 8960,
                bottom: 2160,
            },
            park_rect: RECT {
                left: 3840,
                top: 0,
                right: 8960,
                bottom: 2160,
            },
            dpi: 240,
            excluded: [RECT::default(); 8],
            excluded_count: 0,
        };
        let right_park = right_primary.park_center_relative();
        assert_eq!((right_park.x, right_park.y), (6400, 1080));
    }

    #[test]
    fn clamps_cursor_inside_l_shaped_non_uniform_monitor_bounds() {
        let secondary = RECT {
            left: 5120,
            top: 0,
            right: 8960,
            bottom: 1440,
        };
        let bottom_clamped = clamp_to_rect(point(7000, 2100), secondary);
        assert_eq!((bottom_clamped.x, bottom_clamped.y), (7000, 1439));
        let top_left_clamped = clamp_to_rect(point(5110, -20), secondary);
        assert_eq!((top_left_clamped.x, top_left_clamped.y), (5120, 0));
    }

    fn test_state(side: Side, dwell_ms: u16) -> State {
        test_state_with_config(
            side,
            KvmConfig {
                policy: EdgePolicy {
                    corner_px: 24,
                    dwell_ms,
                },
                ..Default::default()
            },
        )
    }

    fn test_state_with_config(side: Side, config: KvmConfig) -> State {
        use capyio_core::workstation::{Placement, SurfaceMode, SurfaceRef};
        let local_node = NodeId::new();
        let peer_node = NodeId::new();
        let anchor = SurfaceRef {
            node: local_node,
            surface: local_node.as_uuid(),
        };
        let target = SurfaceRef {
            node: peer_node,
            surface: peer_node.as_uuid(),
        };
        let layout = DeskLayout {
            id: local_node.as_uuid(),
            revision: 1,
            anchor,
            modes: vec![
                SurfaceMode {
                    surface: anchor,
                    width_px: 8960,
                    height_px: 2160,
                    dpi: 240,
                    refresh_millihz: 120_000,
                },
                SurfaceMode {
                    surface: target,
                    width_px: 3040,
                    height_px: 1904,
                    dpi: 320,
                    refresh_millihz: 120_000,
                },
            ],
            placements: vec![Placement {
                anchor,
                target,
                side,
                offset_dip: 0,
            }],
            mirrors: Vec::new(),
        };
        let flow = EdgeFlow::new(layout.geometry().unwrap(), anchor, config.policy).unwrap();
        let rect = RECT {
            left: 0,
            top: 0,
            right: 8960,
            bottom: 2160,
        };
        let mut excluded = [RECT::default(); 8];
        excluded[0] = RECT {
            left: 8960,
            top: 0,
            right: 10880,
            bottom: 1200,
        };
        State {
            monitor: DesktopBounds {
                virtual_rect: rect,
                park_rect: RECT {
                    left: 0,
                    top: 0,
                    right: 5120,
                    bottom: 2160,
                },
                dpi: 240,
                excluded,
                excluded_count: 1,
            },
            flow,
            home: anchor,
            peer: peer_node,
            config,
            origin: point(100, 100),
            center: point(2560, 1080),
            anchor_phys: point(2560, 1080),
            abs_probe_origin: point(100, 100),
            abs_tracking: None,
            injected_mode: InjectedPointerMode::Undecided,
            saw_hook_move: false,
            remote: point(0, 0),
            previous: point(100, 100),
            last_raw_cursor: point(100, 100),
            last_edge: None,
            locked_clip: false,
            since: Instant::now(),
            mock_now_ms: Some(0),
            hotkey: if config.lock_with_l {
                u32::from(b'L')
            } else {
                u32::from(VK_SCROLL)
            },
            hot_down: false,
            kbd_switch_vk: None,
            lock_pending: false,
            local_buttons: 0,
            remote_buttons: 0,
            local_deferred_down_mask: 0,
            modifiers: 0,
            local_modifiers: 0,
            pointer_remote: false,
            keyboard_remote: false,
            lr_left_arm: None,
            lr_right_pending: None,
            lr_swallow_up_mask: 0,
            pending_cursor_warp: None,
            alpha_hold: None,
            on_excluded: false,
            failed: false,
            pending: [None; 128],
            count: 0,
            local_inject: [None; 16],
            local_inject_count: 0,
        }
    }

    fn drain_events(s: &mut State) -> Vec<Capture> {
        let items: Vec<_> = s.pending[..s.count]
            .iter_mut()
            .filter_map(Option::take)
            .collect();
        s.count = 0;
        items
    }

    fn drain_local_injects(s: &mut State) -> Vec<Event> {
        let items: Vec<_> = s.local_inject[..s.local_inject_count]
            .iter_mut()
            .filter_map(Option::take)
            .collect();
        s.local_inject_count = 0;
        items
    }

    fn kbd_hook_ex(
        vk: u32,
        scan_code: u32,
        down: bool,
        extra_flags: u32,
        extra_info: usize,
    ) -> KBDLLHOOKSTRUCT {
        KBDLLHOOKSTRUCT {
            vkCode: vk,
            scanCode: scan_code,
            flags: extra_flags | if down { 0 } else { LLKHF_UP },
            time: 0,
            dwExtraInfo: extra_info,
        }
    }

    fn kbd_hook(vk: u32, scan_code: u32, down: bool) -> KBDLLHOOKSTRUCT {
        kbd_hook_ex(vk, scan_code, down, 0, 0)
    }

    fn mouse_hook_ex(x: i32, y: i32, flags: u32, extra_info: usize) -> MSLLHOOKSTRUCT {
        MSLLHOOKSTRUCT {
            pt: point(x, y),
            mouseData: 0,
            flags,
            time: 0,
            dwExtraInfo: extra_info,
        }
    }

    fn mouse_hook(x: i32, y: i32) -> MSLLHOOKSTRUCT {
        mouse_hook_ex(x, y, 0, 0)
    }

    #[test]
    fn overshot_edge_slide_and_dwell_cross_instead_of_poisoning_previous() {
        let mut bottom = test_state(Side::Bottom, 0);
        assert!(bottom.edge_step(point(10, 2170), false, 1).0.is_none());
        assert_eq!((bottom.previous.x, bottom.previous.y), (10, 2159));
        let landing = bottom.edge_step(point(1200, 2168), false, 2).0;
        assert!(landing.is_some());

        let mut dwell = test_state(Side::Bottom, 100);
        assert!(dwell.edge_step(point(2500, 2175), false, 10).0.is_none());
        assert!(dwell.edge_step(dwell.previous, false, 60).0.is_none());
        assert!(dwell.edge_step(dwell.previous, false, 115).0.is_some());

        let mut right = test_state(Side::Right, 0);
        assert!(right.monitor.is_excluded(point(9500, 500)));
        assert!(!right.monitor.is_excluded(point(-5, 500)));
        assert!(right.edge_step(point(9500, 500), true, 1).0.is_none());
        assert!(right.edge_step(point(8959, 500), false, 2).0.is_none());
        assert!(right.edge_step(point(8970, 500), false, 3).0.is_some());
    }

    #[test]
    fn independent_pointer_and_keyboard_follow_policy_works_cleanly() {
        // When keyboard_follows_pointer is false, manual pointer toggle leaves keyboard on PC.
        let mut s = test_state_with_config(
            Side::Right,
            KvmConfig {
                keyboard_follows_pointer: false,
                ..Default::default()
            },
        );
        s.toggle_pointer_manual();
        assert!(s.pointer_remote && !s.keyboard_remote);
        assert!(!s.key(&kbd_hook(u32::from(b'A'), 30, true)));

        // Switching keyboard hotkey Ctrl+Alt+K moves keyboard onto tablet without affecting pointer.
        assert!(!s.key(&kbd_hook(u32::from(VK_LCONTROL), 29, true)));
        assert!(!s.key(&kbd_hook(u32::from(VK_LMENU), 56, true)));
        assert!(s.key(&kbd_hook(u32::from(b'K'), 37, true)));
        assert!(s.keyboard_remote && s.pointer_remote);
        assert!(s.key(&kbd_hook(u32::from(b'K'), 37, false)));
        s.key(&kbd_hook(u32::from(VK_LMENU), 56, false));
        s.key(&kbd_hook(u32::from(VK_LCONTROL), 29, false));
        assert!(s.key(&kbd_hook(u32::from(b'B'), 48, true)));

        // Returning pointer to PC keeps keyboard on tablet when keyboard_follows_pointer is false.
        s.toggle_pointer_manual();
        assert!(!s.pointer_remote && s.keyboard_remote);

        // When keyboard_follows_pointer is true, pointer entry & exit carry keyboard along.
        let mut follow = test_state_with_config(Side::Right, KvmConfig::default());
        follow.toggle_pointer_manual();
        assert!(follow.pointer_remote && follow.keyboard_remote);
        follow.toggle_pointer_manual();
        assert!(!follow.pointer_remote && !follow.keyboard_remote);
    }

    #[test]
    fn mouse_lr_chord_toggles_pointer_cleanly_without_stray_clicks() {
        let mut s = test_state_with_config(Side::Right, KvmConfig::default());
        s.mock_now_ms = Some(100);
        // L -> R chord on local PC: Left passes immediately (0 ms lag), Right toggles pointer
        // to tablet and injects a FocusGuard-covered Left release locally.
        assert!(!s.mouse(WM_LBUTTONDOWN, &mouse_hook(400, 400)));
        s.mock_now_ms = Some(130);
        assert!(s.mouse(WM_RBUTTONDOWN, &mouse_hook(402, 401)));
        assert!(s.pointer_remote);
        assert_eq!(drain_local_injects(&mut s), vec![Event::Button(0, false)]);
        assert!(s.mouse(WM_LBUTTONUP, &mouse_hook(402, 401)));
        assert!(s.mouse(WM_RBUTTONUP, &mouse_hook(402, 401)));
        assert!(
            drain_events(&mut s)
                .iter()
                .any(|c| matches!(c, Capture::Record(Lane::Pointer, Event::Enter(..))))
        );

        // Single right-click while remote stays pending before LR_RIGHT_DEFER_MS (65 ms),
        // then flushes cleanly.
        s.mock_now_ms = Some(300);
        assert!(s.mouse(WM_RBUTTONDOWN, &mouse_hook(402, 401)));
        assert!(drain_events(&mut s).is_empty());
        s.mock_now_ms = Some(350);
        s.tick_timers();
        assert!(drain_events(&mut s).is_empty());
        s.mock_now_ms = Some(370);
        s.tick_timers();
        assert_eq!(
            drain_events(&mut s),
            vec![Capture::Record(Lane::Pointer, Event::Button(1, true))]
        );
        assert!(s.mouse(WM_RBUTTONUP, &mouse_hook(402, 401)));
        assert_eq!(
            drain_events(&mut s),
            vec![Capture::Record(Lane::Pointer, Event::Button(1, false))]
        );

        // R -> L chord while remote returns to PC without emitting a stray right click.
        s.mock_now_ms = Some(500);
        assert!(s.mouse(WM_RBUTTONDOWN, &mouse_hook(402, 401)));
        s.mock_now_ms = Some(525);
        assert!(s.mouse(WM_LBUTTONDOWN, &mouse_hook(403, 401)));
        assert!(!s.pointer_remote);
        assert!(s.mouse(WM_RBUTTONUP, &mouse_hook(403, 401)));
        assert!(s.mouse(WM_LBUTTONUP, &mouse_hook(403, 401)));
        let events = drain_events(&mut s);
        assert!(
            !events
                .iter()
                .any(|c| matches!(c, Capture::Record(Lane::Pointer, Event::Button(1, true))))
        );
        assert!(events.contains(&Capture::Record(Lane::Pointer, Event::Leave)));

        // L -> R chord while remote returns to PC and neutralizes the pressed state with Reset.
        s.toggle_pointer_manual();
        assert!(s.pointer_remote);
        let _ = drain_events(&mut s);
        s.mock_now_ms = Some(700);
        assert!(s.mouse(WM_LBUTTONDOWN, &mouse_hook(403, 401)));
        s.mock_now_ms = Some(725);
        assert!(s.mouse(WM_RBUTTONDOWN, &mouse_hook(403, 401)));
        assert!(!s.pointer_remote);
        assert!(drain_local_injects(&mut s).is_empty());
        assert!(s.mouse(WM_LBUTTONUP, &mouse_hook(403, 401)));
        assert!(s.mouse(WM_RBUTTONUP, &mouse_hook(403, 401)));
        let back = drain_events(&mut s);
        assert!(back.contains(&Capture::Record(Lane::Pointer, Event::Reset)));
        assert!(back.contains(&Capture::Record(Lane::Pointer, Event::Leave)));
    }

    #[test]
    fn left_click_and_drag_have_zero_defer_and_right_flush_preserves_button_order() {
        let mut s = test_state_with_config(Side::Right, KvmConfig::default());
        s.mock_now_ms = Some(100);
        // Normal Left click + drag on local PC passes natively with zero defer or replay.
        assert!(!s.mouse(WM_LBUTTONDOWN, &mouse_hook(400, 400)));
        assert_eq!(s.local_buttons, 1);
        assert!(drain_local_injects(&mut s).is_empty());
        assert!(!s.mouse(WM_MOUSEMOVE, &mouse_hook(460, 460)));
        assert!(s.lr_left_arm.is_none());
        assert!(!s.mouse(WM_LBUTTONUP, &mouse_hook(460, 460)));
        assert_eq!(s.local_buttons, 0);
        assert!(drain_local_injects(&mut s).is_empty());

        // Right-down flushed by >32 px move followed immediately by Right-up before local_inject
        // drains must preserve strict [DOWN, UP] injection order instead of UP-before-DOWN.
        s.mock_now_ms = Some(200);
        assert!(s.mouse(WM_RBUTTONDOWN, &mouse_hook(500, 500)));
        assert!(!s.mouse(WM_MOUSEMOVE, &mouse_hook(550, 500)));
        assert!(s.mouse(WM_RBUTTONUP, &mouse_hook(550, 500)));
        assert_eq!(s.local_buttons, 0);
        assert_eq!(
            drain_local_injects(&mut s),
            vec![Event::Button(1, true), Event::Button(1, false)]
        );
    }

    #[test]
    fn alpha_continuous_hold_erases_initial_char_switches_keyboard_and_mutes_repeats() {
        let mut s = test_state_with_config(
            Side::Right,
            KvmConfig {
                has_pointer: false,
                has_keyboard: true,
                alpha_hold_switch_ms: 800,
                ..Default::default()
            },
        );
        // Fast tap (< 800 ms) passes cleanly to local PC without switching.
        s.mock_now_ms = Some(100);
        assert!(!s.key(&kbd_hook(u32::from(b'A'), 30, true)));
        s.mock_now_ms = Some(180);
        assert!(!s.key(&kbd_hook(u32::from(b'A'), 30, false)));
        assert!(!s.keyboard_remote);

        // Long hold of 'K' (scancode 37) starting on PC at t=1000:
        s.mock_now_ms = Some(1000);
        assert!(!s.key(&kbd_hook(u32::from(b'K'), 37, true)));
        // OS typematic repeat at 1500 ms is muted.
        s.mock_now_ms = Some(1500);
        assert!(s.key(&kbd_hook(u32::from(b'K'), 37, true)));
        assert!(!s.keyboard_remote);

        // At 1800 ms, timer switches keyboard to tablet and injects 1 Backspace cleanup on PC!
        s.mock_now_ms = Some(1800);
        s.tick_timers();
        assert!(s.keyboard_remote);
        assert_eq!(
            drain_local_injects(&mut s),
            vec![
                Event::Key(37, false),
                Event::Key(14, true),
                Event::Key(14, false),
            ]
        );
        let _ = drain_events(&mut s);

        // Continued holding up to 3500 ms emits ZERO key events to the tablet!
        for t in (1850..=3500).step_by(50) {
            s.mock_now_ms = Some(t);
            assert!(s.key(&kbd_hook(u32::from(b'K'), 37, true)));
        }
        // Physical release is also swallowed so tablet receives zero stray events.
        assert!(s.key(&kbd_hook(u32::from(b'K'), 37, false)));
        assert!(drain_events(&mut s).is_empty());

        // Reverse switch (Tablet -> PC) via holding 'M' (scancode 50) for 800 ms:
        s.mock_now_ms = Some(4000);
        assert!(s.key(&kbd_hook(u32::from(b'M'), 50, true)));
        assert_eq!(
            drain_events(&mut s),
            vec![Capture::Record(Lane::Keyboard, Event::Key(50, true))]
        );
        s.mock_now_ms = Some(4500);
        assert!(s.key(&kbd_hook(u32::from(b'M'), 50, true)));
        assert!(drain_events(&mut s).is_empty());
        s.mock_now_ms = Some(4800);
        s.tick_timers();
        assert!(!s.keyboard_remote);
        let remote_cleanup = drain_events(&mut s);
        assert!(remote_cleanup.starts_with(&[
            Capture::Record(Lane::Keyboard, Event::Key(50, false)),
            Capture::Record(Lane::Keyboard, Event::Key(14, true)),
            Capture::Record(Lane::Keyboard, Event::Key(14, false)),
            Capture::Record(Lane::Keyboard, Event::Reset),
        ]));
        assert!(s.key(&kbd_hook(u32::from(b'M'), 50, false)));
        assert!(drain_local_injects(&mut s).is_empty());
    }

    #[test]
    fn external_injected_input_is_captured_while_self_injected_input_is_ignored() {
        let mut s = test_state_with_config(Side::Right, KvmConfig::default());
        s.toggle_pointer_manual();
        assert!(s.pointer_remote && s.keyboard_remote);
        let _ = drain_events(&mut s);

        // Self-injected CapyIO mouse/keyboard events (with CAPYIO_INJECT_EXTRA_INFO) must pass through untouched.
        assert!(!s.mouse(
            WM_MOUSEMOVE,
            &mouse_hook_ex(
                s.anchor_phys.x + 12,
                s.anchor_phys.y - 4,
                LLMHF_INJECTED,
                CAPYIO_INJECT_EXTRA_INFO,
            ),
        ));
        assert!(!s.key(&kbd_hook_ex(
            u32::from(b'Z'),
            44,
            true,
            LLKHF_INJECTED,
            CAPYIO_INJECT_EXTRA_INFO,
        )));
        assert!(drain_events(&mut s).is_empty());

        // External SendInput (e.g. Sunshine / GameViewer / Logi) must be captured & swallowed.
        assert!(s.mouse(
            WM_MOUSEMOVE,
            &mouse_hook_ex(s.anchor_phys.x + 15, s.anchor_phys.y - 6, LLMHF_INJECTED, 0,),
        ));
        assert!(s.key(&kbd_hook_ex(u32::from(b'A'), 30, true, LLKHF_INJECTED, 0,)));
        assert_eq!(
            drain_events(&mut s),
            vec![
                Capture::Record(Lane::Pointer, Event::Motion(15, -6)),
                Capture::Record(Lane::Keyboard, Event::Key(30, true)),
            ]
        );

        // External SendInput L+R chord still toggles pointer back to PC cleanly.
        s.mock_now_ms = Some(200);
        assert!(s.mouse(
            WM_LBUTTONDOWN,
            &mouse_hook_ex(s.anchor_phys.x, s.anchor_phys.y, LLMHF_INJECTED, 0),
        ));
        s.mock_now_ms = Some(240);
        assert!(s.mouse(
            WM_RBUTTONDOWN,
            &mouse_hook_ex(s.anchor_phys.x + 10, s.anchor_phys.y + 5, LLMHF_INJECTED, 0),
        ));
        assert!(!s.pointer_remote);
    }

    #[test]
    fn sunshine_absolute_sendinput_emits_frame_deltas_without_runaway() {
        let mut s = test_state_with_config(Side::Right, KvmConfig::default());
        s.last_raw_cursor = point(2560, 1080);
        s.previous = point(2560, 1080);
        s.toggle_pointer_manual();
        assert!(s.pointer_remote);
        assert_ne!((s.anchor_phys.x, s.anchor_phys.y), (2560, 1080));
        assert_eq!((s.abs_probe_origin.x, s.abs_probe_origin.y), (2560, 1080));
        let _ = drain_events(&mut s);

        assert!(s.mouse(WM_MOUSEMOVE, &mouse_hook_ex(2565, 1082, LLMHF_INJECTED, 0),));
        assert_eq!(s.injected_mode, InjectedPointerMode::Absolute);
        assert!(s.mouse(WM_MOUSEMOVE, &mouse_hook_ex(2575, 1090, LLMHF_INJECTED, 0),));
        assert!(s.mouse(WM_MOUSEMOVE, &mouse_hook_ex(2570, 1085, LLMHF_INJECTED, 0),));
        assert_eq!(
            drain_events(&mut s),
            vec![
                Capture::Record(Lane::Pointer, Event::Motion(5, 2)),
                Capture::Record(Lane::Pointer, Event::Motion(10, 8)),
                Capture::Record(Lane::Pointer, Event::Motion(-5, -5)),
            ]
        );
    }

    #[test]
    fn ctrl_alt_k_releases_local_modifiers_and_clears_vk_on_release() {
        let mut s = test_state_with_config(
            Side::Right,
            KvmConfig {
                has_pointer: false,
                has_keyboard: true,
                alpha_hold_switch_ms: 800,
                ..Default::default()
            },
        );
        assert!(!s.key(&kbd_hook(u32::from(VK_LCONTROL), 29, true)));
        assert!(!s.key(&kbd_hook(u32::from(VK_LMENU), 56, true)));
        assert_eq!(s.local_modifiers, 5);

        assert!(s.key(&kbd_hook(u32::from(b'K'), 37, true)));
        assert!(s.keyboard_remote);
        assert_eq!(s.kbd_switch_vk, Some(u32::from(b'K')));
        assert_eq!(s.local_modifiers, 0);
        assert_eq!(
            drain_local_injects(&mut s),
            vec![Event::Key(29, false), Event::Key(56, false)]
        );

        // Lifting Alt before releasing K keeps kbd_switch_vk armed until K itself lifts.
        s.key(&kbd_hook(u32::from(VK_LMENU), 56, false));
        assert_eq!(s.kbd_switch_vk, Some(u32::from(b'K')));
        assert!(s.key(&kbd_hook(u32::from(b'K'), 37, false)));
        assert_eq!(s.kbd_switch_vk, None);
        s.key(&kbd_hook(u32::from(VK_LCONTROL), 29, false));

        assert_eq!(s.modifiers, 0);
        assert!(!s.input_held());
        assert!(s.is_unmodified_alpha(u32::from(b'A')));
    }

    #[test]
    fn raw_ptp_tap_detector_handles_continuation_reports_and_timing() {
        let mut det = RawPtpTapDetector::default();
        // Multi-packet 5-finger tap spanning split report + same-ScanTime continuation zero-count.
        assert!(!det.observe(100, 3, 1000));
        assert!(!det.observe(100, 2, 1001));
        assert!(!det.observe(100, 0, 1002));
        assert!(!det.observe(105, 5, 1010));
        assert!(det.observe(110, 0, 1120));

        // Hold past 380 ms does not pulse pointer switch.
        assert!(!det.observe(200, 5, 2000));
        assert!(!det.observe(250, 0, 2450));

        // 4-finger quick tap does not trigger 5-finger toggle.
        assert!(!det.observe(300, 4, 3000));
        assert!(!det.observe(310, 0, 3100));

        // Too brief bounce (< 15 ms) does not trigger.
        assert!(!det.observe(400, 5, 4000));
        assert!(!det.observe(401, 0, 4005));
    }
}
