//! Thread-affine Win32 presentation. Receiver input is one decrypted CDV1 access unit.
use crate::{
    IddMonitorMode,
    gpu_video::VideoProcessor,
    hardware_codec::{MediaThread, device_manager, video_type},
};
use capyio_display_transport::office_video::{OfficeCodec, OfficePicture};
use std::{mem::ManuallyDrop, ptr};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, HMODULE, HWND, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::*, *},
            Gdi::{GetMonitorInfoW, MONITORINFO},
        },
        Media::MediaFoundation::*,
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance},
        UI::WindowsAndMessaging::*,
    },
    core::{Interface, Result, w},
};

#[derive(Clone, Copy)]
pub enum Presentation {
    Preview,
    /// Exact GDI display name chosen in the receiving user's local session.
    Secondary,
}
struct Window(HWND);
impl Drop for Window {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}
pub struct DisplayReceiver {
    decoder: HardwareDecoder,
    processor: VideoProcessor,
    swap: IDXGISwapChain1,
    window: Window,
    layer: crate::cursor_layer::Layer,
    fullscreen: bool,
    _thread: MediaThread,
}
impl DisplayReceiver {
    pub fn open(
        mode: IddMonitorMode,
        codec: OfficeCodec,
        chroma444: bool,
        presentation: Presentation,
        local_display: &str,
    ) -> Result<Self> {
        mode.validate_desktop().map_err(|_| E_INVALIDARG)?;
        let thread = MediaThread::start()?;
        let (adapter, output, rect) = find_output(local_display, presentation)?;
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        let (width, height) = if matches!(presentation, Presentation::Preview) {
            let scale = (width as f64 * 0.8 / mode.width as f64)
                .min(height as f64 * 0.8 / mode.height as f64)
                .min(1.0);
            (
                (mode.width as f64 * scale).round() as i32,
                (mode.height as f64 * scale).round() as i32,
            )
        } else {
            (width, height)
        };
        let x = rect.left + (rect.right - rect.left - width) / 2;
        let y = rect.top + (rect.bottom - rect.top - height) / 2;
        let window = Window(unsafe {
            CreateWindowExW(
                WS_EX_APPWINDOW,
                w!("STATIC"),
                w!("CapyIO Display"),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                width,
                height,
                None,
                None,
                None,
                None,
            )?
        });
        let mut device = None;
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                None,
            )?
        };
        let device = device.ok_or(E_FAIL)?;
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };
        let fullscreen = matches!(presentation, Presentation::Secondary);
        let flags = if fullscreen {
            DXGI_SWAP_CHAIN_FLAG_ALLOW_MODE_SWITCH
        } else {
            DXGI_SWAP_CHAIN_FLAG(0)
        };
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Flags: flags.0 as u32,
            Width: width as u32,
            Height: height as u32,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            ..Default::default()
        };
        let swap = unsafe { factory.CreateSwapChainForHwnd(&device, window.0, &desc, None, None)? };
        let decoder = HardwareDecoder::new(&device, mode, codec, chroma444)?;
        let processor = VideoProcessor::new(
            &device,
            (mode.width, mode.height),
            (width as u32, height as u32),
            mode.refresh_millihz,
            false,
        )?;
        let layer = crate::cursor_layer::Layer::new(
            &device,
            [mode.width, mode.height],
            [width as u32, height as u32],
        )?;
        if fullscreen {
            unsafe {
                swap.SetFullscreenState(true, &output)?;
                let desc = DXGI_MODE_DESC {
                    Width: width as u32,
                    Height: height as u32,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    RefreshRate: DXGI_RATIONAL {
                        Numerator: mode.refresh_millihz,
                        Denominator: 1000,
                    },
                    ..Default::default()
                };
                if let Err(e) = swap.ResizeTarget(&desc) {
                    let _ = swap.SetFullscreenState(false, None);
                    return Err(e);
                }
                if let Err(e) =
                    swap.ResizeBuffers(0, width as u32, height as u32, DXGI_FORMAT_UNKNOWN, flags)
                {
                    let _ = swap.SetFullscreenState(false, None);
                    return Err(e);
                }
            }
        }
        Ok(Self {
            decoder,
            processor,
            swap,
            window,
            layer,
            fullscreen,
            _thread: thread,
        })
    }
    pub fn pump_window(&self) -> bool {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, Some(self.window.0), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            IsWindow(Some(self.window.0)).as_bool()
        }
    }
    pub fn present(&mut self, picture: &OfficePicture) -> Result<bool> {
        let processor = &self.processor;
        let layer = &self.layer;
        let swap = &self.swap;
        self.decoder.decode(picture, |texture, slice| {
            processor.blit(texture, slice, &layer.desktop)?;
            draw(swap, layer)
        })
    }
}
impl Drop for DisplayReceiver {
    fn drop(&mut self) {
        unsafe {
            if self.fullscreen {
                let _ = self.swap.SetFullscreenState(false, None);
            }
        }
    }
}
fn draw(swap: &IDXGISwapChain1, layer: &crate::cursor_layer::Layer) -> Result<()> {
    let back = unsafe { swap.GetBuffer(0)? };
    layer.draw(&back)?;
    unsafe { swap.Present(1, DXGI_PRESENT(0)).ok() }
}
struct HardwareDecoder {
    transform: IMFTransform,
    _manager: IMFDXGIDeviceManager,
    mode: IddMonitorMode,
    codec: OfficeCodec,
    chroma444: bool,
    awaiting_key: bool,
}
impl HardwareDecoder {
    fn new(
        device: &ID3D11Device,
        mode: IddMonitorMode,
        codec: OfficeCodec,
        chroma444: bool,
    ) -> Result<Self> {
        let manager = device_manager(device)?;
        let cls = match codec {
            OfficeCodec::Avc => CLSID_MSH264DecoderMFT,
            OfficeCodec::Hevc => CLSID_MSH265DecoderMFT,
        };
        let transform: IMFTransform =
            unsafe { CoCreateInstance(&cls, None, CLSCTX_INPROC_SERVER)? };
        let attrs = unsafe { transform.GetAttributes()? };
        if unsafe { attrs.GetUINT32(&MF_SA_D3D11_AWARE) }.unwrap_or(0) == 0 {
            return Err(E_FAIL.into());
        }
        unsafe {
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            if let Ok(api) = transform.cast::<ICodecAPI>() {
                let low_latency = if codec == OfficeCodec::Avc {
                    1u32.into()
                } else {
                    true.into()
                };
                let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &low_latency);
            }
            transform.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            let input = video_type(
                mode,
                match codec {
                    OfficeCodec::Avc => MFVideoFormat_H264,
                    OfficeCodec::Hevc => MFVideoFormat_HEVC,
                },
            )?;
            if chroma444 {
                input.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_444_8.0 as u32)?;
            }
            transform.SetInputType(0, &input, 0)?;
        }
        choose_output(&transform, chroma444)?;
        unsafe {
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(Self {
            transform,
            _manager: manager,
            mode,
            codec,
            chroma444,
            awaiting_key: true,
        })
    }

    fn decode(
        &mut self,
        picture: &OfficePicture,
        mut present: impl FnMut(&ID3D11Texture2D, u32) -> Result<()>,
    ) -> Result<bool> {
        if picture.codec != self.codec
            || picture.annex_b.is_empty()
            || picture.annex_b.len() > 16 * 1024 * 1024
        {
            return Err(E_INVALIDARG.into());
        }
        if self.awaiting_key && !picture.key {
            return Ok(false);
        }
        let time = picture
            .presentation_us
            .checked_mul(10)
            .and_then(|t| i64::try_from(t).ok())
            .ok_or(E_INVALIDARG)?;
        let sample = unsafe { MFCreateSample()? };
        unsafe {
            let len = picture.annex_b.len() as u32;
            let buffer = MFCreateMemoryBuffer(len)?;
            let mut dest = ptr::null_mut();
            buffer.Lock(&mut dest, None, None)?;
            ptr::copy_nonoverlapping(picture.annex_b.as_ptr(), dest, len as usize);
            buffer.Unlock()?;
            buffer.SetCurrentLength(len)?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(10_000_000_000 / i64::from(self.mode.refresh_millihz))?;
            self.transform.ProcessInput(0, &sample, 0)?;
        }
        self.awaiting_key = false;
        let mut presented = false;
        for _ in 0..32 {
            let mut b = MFT_OUTPUT_DATA_BUFFER::default();
            let mut status = 0;
            let result = unsafe {
                self.transform
                    .ProcessOutput(0, std::slice::from_mut(&mut b), &mut status)
            };
            let decoded = unsafe { ManuallyDrop::take(&mut b.pSample) };
            drop(unsafe { ManuallyDrop::take(&mut b.pEvents) });
            match result {
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(presented),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    choose_output(&self.transform, self.chroma444)?;
                    continue;
                }
                result => result?,
            }
            let decoded = decoded.ok_or(E_FAIL)?;
            let surface: IMFDXGIBuffer = unsafe { decoded.GetBufferByIndex(0)? }.cast()?;
            let mut raw = ptr::null_mut();
            unsafe { surface.GetResource(&ID3D11Texture2D::IID, &mut raw)? };
            let texture = unsafe { ID3D11Texture2D::from_raw(raw) };
            present(&texture, unsafe { surface.GetSubresourceIndex()? })?;
            presented = true;
        }
        Err(E_FAIL.into())
    }
}
impl Drop for HardwareDecoder {
    fn drop(&mut self) {
        let _ = unsafe { self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0) };
    }
}

fn choose_output(t: &IMFTransform, chroma444: bool) -> Result<()> {
    for index in 0.. {
        let ty = unsafe { t.GetOutputAvailableType(0, index)? };
        let sub = unsafe { ty.GetGUID(&MF_MT_SUBTYPE)? };
        let compatible = if chroma444 {
            sub == MFVideoFormat_AYUV
        } else {
            [MFVideoFormat_NV12, MFVideoFormat_P010, MFVideoFormat_AYUV].contains(&sub)
        };
        if compatible && unsafe { t.SetOutputType(0, &ty, 0) }.is_ok() {
            return Ok(());
        }
    }
    Err(E_FAIL.into())
}
fn find_output(
    name: &str,
    presentation: Presentation,
) -> Result<(IDXGIAdapter1, IDXGIOutput, RECT)> {
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    for i in 0.. {
        let adapter = unsafe { factory.EnumAdapters1(i)? };
        for n in 0.. {
            let output = match unsafe { adapter.EnumOutputs(n) } {
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                result => result?,
            };
            let d = unsafe { output.GetDesc()? };
            let len = d
                .DeviceName
                .iter()
                .position(|&v| v == 0)
                .unwrap_or(d.DeviceName.len());
            if !d.AttachedToDesktop.as_bool()
                || !String::from_utf16_lossy(&d.DeviceName[..len]).eq_ignore_ascii_case(name)
            {
                continue;
            }
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !unsafe { GetMonitorInfoW(d.Monitor, &mut info) }.as_bool() {
                return Err(E_FAIL.into());
            }
            if matches!(presentation, Presentation::Secondary) && info.dwFlags & 1 != 0 {
                return Err(E_INVALIDARG.into());
            }
            return Ok((
                adapter,
                output,
                if matches!(presentation, Presentation::Preview) {
                    info.rcWork
                } else {
                    info.rcMonitor
                },
            ));
        }
    }
    Err(DXGI_ERROR_NOT_FOUND.into())
}

/// Native geometry of the primary interactive display, in oriented physical pixels.
pub struct Output {
    pub name: String,
    pub mode: IddMonitorMode,
    pub dpi: u32,
    pub primary: bool,
}
pub fn outputs() -> Result<Vec<Output>> {
    use windows::Win32::{
        Graphics::Gdi::{
            DEVMODEW, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_FLAGS, EnumDisplaySettingsExW,
        },
        UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
    };
    let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
    let mut outputs = Vec::new();
    let paths = crate::display_config::query_all_paths()
        .map_err(|e| windows::core::Error::new(E_FAIL, e.to_string()))?;
    for i in 0.. {
        let adapter = match unsafe { factory.EnumAdapters1(i) } {
            Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
            r => r?,
        };
        for n in 0.. {
            let out = match unsafe { adapter.EnumOutputs(n) } {
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                r => r?,
            };
            let d = unsafe { out.GetDesc()? };
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !d.AttachedToDesktop.as_bool()
                || !unsafe { GetMonitorInfoW(d.Monitor, &mut info) }.as_bool()
            {
                continue;
            }
            let mut dm = DEVMODEW {
                dmSize: size_of::<DEVMODEW>() as u16,
                ..Default::default()
            };
            if !unsafe {
                EnumDisplaySettingsExW(
                    windows::core::PCWSTR(d.DeviceName.as_ptr()),
                    ENUM_CURRENT_SETTINGS,
                    &mut dm,
                    ENUM_DISPLAY_SETTINGS_FLAGS(0),
                )
            }
            .as_bool()
            {
                return Err(E_FAIL.into());
            }
            let (mut x, mut y) = (0, 0);
            unsafe { GetDpiForMonitor(d.Monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y)? };
            let len = d
                .DeviceName
                .iter()
                .position(|&v| v == 0)
                .unwrap_or(d.DeviceName.len());
            let name = String::from_utf16_lossy(&d.DeviceName[..len]);
            let rate = paths
                .iter()
                .filter(|p| p.flags & windows::Win32::Graphics::Gdi::DISPLAYCONFIG_PATH_ACTIVE != 0)
                .find(|p| crate::display_config::source_gdi_name(p).ok().as_ref() == Some(&name))
                .map(|p| p.targetInfo.refreshRate)
                .filter(|r| r.Denominator > 0 && r.Numerator > 0)
                .map(|r| {
                    ((u64::from(r.Numerator) * 1000 + u64::from(r.Denominator) / 2)
                        / u64::from(r.Denominator)) as u32
                })
                .unwrap_or(dm.dmDisplayFrequency.saturating_mul(1000));
            outputs.push(Output {
                name,
                mode: IddMonitorMode {
                    width: dm.dmPelsWidth,
                    height: dm.dmPelsHeight,
                    refresh_millihz: rate,
                },
                dpi: x,
                primary: info.dwFlags & 1 != 0,
            });
        }
    }
    Ok(outputs)
}

pub fn primary_mode() -> Result<(String, IddMonitorMode, u32)> {
    let o = outputs()?
        .into_iter()
        .find(|o| o.primary)
        .ok_or(DXGI_ERROR_NOT_FOUND)?;
    Ok((o.name, o.mode, o.dpi))
}
fn d3d_device(adapter: &IDXGIAdapter1) -> Result<ID3D11Device> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?
    };
    device.ok_or(E_FAIL.into())
}
pub fn decoder_modes(
    output: Option<&str>,
) -> Result<Vec<capyio_display_transport::office_mode::OfficeMode>> {
    use capyio_display_transport::office_mode::OfficeMode;
    let _thread = MediaThread::start()?;
    let target = outputs()?
        .into_iter()
        .find(|o| output.map_or(o.primary, |n| !o.primary && n == o.name))
        .ok_or(DXGI_ERROR_NOT_FOUND)?;
    let mode = target.mode;
    let dpi = target.dpi;
    let (adapter, out, _) = find_output(&target.name, Presentation::Preview)?;
    let mut rates = vec![mode.refresh_millihz];
    if output.is_some() {
        let output: IDXGIOutput1 = out.cast()?;
        let mut n = 0;
        unsafe {
            output.GetDisplayModeList1(
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ENUM_MODES(0),
                &mut n,
                None,
            )?
        };
        if n > 4096 {
            return Err(E_INVALIDARG.into());
        }
        let mut desc = vec![DXGI_MODE_DESC1::default(); n as usize];
        unsafe {
            output.GetDisplayModeList1(
                DXGI_FORMAT_B8G8R8A8_UNORM,
                DXGI_ENUM_MODES(0),
                &mut n,
                Some(desc.as_mut_ptr()),
            )?
        };
        for d in desc.into_iter().take(n as usize).filter(|d| {
            d.Width == mode.width
                && d.Height == mode.height
                && d.RefreshRate.Denominator > 0
                && !d.Stereo.as_bool()
        }) {
            let hz = ((1000 * u64::from(d.RefreshRate.Numerator)
                + u64::from(d.RefreshRate.Denominator) / 2)
                / u64::from(d.RefreshRate.Denominator)) as u32;
            if (60000..=120000).contains(&hz) && !rates.contains(&hz) {
                rates.push(hz);
            }
        }
    }
    let device = d3d_device(&adapter)?;
    let decoder: ID3D11VideoDevice = device.cast()?;
    // Decoding and native-chroma presentation must both work on this output's GPU.
    let converter = VideoProcessor::new(
        &device,
        (mode.width, mode.height),
        (mode.width, mode.height),
        mode.refresh_millihz,
        false,
    )?;
    let mut modes = Vec::new();
    for (codec, cls, sub) in [
        (
            OfficeCodec::Hevc,
            CLSID_MSH265DecoderMFT,
            MFVideoFormat_HEVC,
        ),
        (OfficeCodec::Avc, CLSID_MSH264DecoderMFT, MFVideoFormat_H264),
    ] {
        let Ok(t) =
            (unsafe { CoCreateInstance::<_, IMFTransform>(&cls, None, CLSCTX_INPROC_SERVER) })
        else {
            continue;
        };
        if unsafe { t.GetAttributes()?.GetUINT32(&MF_SA_D3D11_AWARE) }.unwrap_or(0) == 0 {
            continue;
        }
        let manager = device_manager(&device)?;
        if unsafe { t.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize) }
            .is_err()
        {
            continue;
        }
        for (profile, format, chroma444) in match codec {
            OfficeCodec::Avc => vec![(
                D3D11_DECODER_PROFILE_H264_VLD_NOFGT,
                DXGI_FORMAT_NV12,
                false,
            )],
            OfficeCodec::Hevc => vec![
                (
                    D3D12_VIDEO_DECODE_PROFILE_HEVC_MAIN_444,
                    DXGI_FORMAT_AYUV,
                    true,
                ),
                (D3D11_DECODER_PROFILE_HEVC_VLD_MAIN, DXGI_FORMAT_NV12, false),
            ],
        } {
            if converter
                .require_conversion(format, DXGI_FORMAT_B8G8R8A8_UNORM, false)
                .is_err()
            {
                continue;
            }
            let desc = D3D11_VIDEO_DECODER_DESC {
                Guid: profile,
                SampleWidth: mode.width,
                SampleHeight: mode.height,
                OutputFormat: format,
            };
            if unsafe { decoder.GetVideoDecoderConfigCount(&desc) }.unwrap_or(0) == 0 {
                continue;
            }
            for &rate in &rates {
                let mode = IddMonitorMode {
                    refresh_millihz: rate,
                    ..mode
                };
                let ty = video_type(mode, sub)?;
                if chroma444 {
                    unsafe {
                        ty.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH265VProfile_Main_444_8.0 as u32)?
                    };
                }
                let m = OfficeMode {
                    width: mode.width,
                    height: mode.height,
                    refresh_millihz: mode.refresh_millihz,
                    scale_percent: (dpi * 100 + 48) / 96,
                    codec,
                    chroma444,
                };
                if modes.len() < 32
                    && m.valid()
                    && unsafe { t.SetInputType(0, &ty, 0) }.is_ok()
                    && choose_output(&t, chroma444).is_ok()
                {
                    modes.push(m);
                }
            }
        }
    }
    Ok(modes)
}

pub fn select_encoder_mode(
    modes: &[capyio_display_transport::office_mode::OfficeMode],
    bitrate: u32,
) -> Result<capyio_display_transport::office_mode::OfficeMode> {
    let (name, _, _) = primary_mode()?;
    let (adapter, _, _) = find_output(&name, Presentation::Preview)?;
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?
    };
    let device = device.ok_or(E_FAIL)?;
    for &m in modes {
        let mode = IddMonitorMode {
            width: m.width,
            height: m.height,
            refresh_millihz: m.refresh_millihz,
        };
        if crate::hardware_codec::HardwareEncoder::open(
            &device,
            mode,
            m.codec,
            m.chroma444,
            bitrate,
        )
        .and_then(|mut encoder| encoder.probe_chroma(&device, mode))
        .is_ok()
        {
            return Ok(m);
        }
    }
    Err(E_FAIL.into())
}

/// Decrypted ingress before hardware decode. An idle poll preserves the current presentation.
pub fn read_access_unit(
    channel: &mut capyio_transport::MediaChannel,
    codec: OfficeCodec,
    deadline: std::time::Instant,
) -> std::result::Result<Option<OfficePicture>, capyio_transport::Error> {
    match OfficePicture::receive(channel, codec, deadline) {
        Err(capyio_transport::Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => Ok(None),
        r => r.map(Some),
    }
}
/// Video reassembly can wait for network fragments independently of cursor presentation.
pub fn run(
    selected: capyio_display_transport::office_mode::OfficeMode,
    video: capyio_transport::PreparedMedia,
    cursor: capyio_transport::PreparedMedia,
    secondary: Option<String>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> std::result::Result<(), String> {
    use capyio_display_transport::cursor::CursorOverlay;
    use capyio_transport::Error as TransportError;
    use std::{
        sync::{atomic::Ordering, mpsc},
        thread,
        time::{Duration, Instant},
    };
    let codec = selected.codec;
    let mode = IddMonitorMode {
        width: selected.width,
        height: selected.height,
        refresh_millihz: selected.refresh_millihz,
    };
    let (name, presentation) = match secondary {
        Some(name) => (name, Presentation::Secondary),
        None => (
            primary_mode().map_err(|e| e.to_string())?.0,
            Presentation::Preview,
        ),
    };
    let mut window = DisplayReceiver::open(mode, codec, selected.chroma444, presentation, &name)
        .map_err(|e| e.to_string())?;
    let mut video = video
        .activate(Duration::from_secs(3))
        .map_err(|e| e.to_string())?;
    let mut cursor = cursor
        .activate(Duration::from_secs(3))
        .map_err(|e| e.to_string())?;
    let (tx, rx) = mpsc::sync_channel(2);
    thread::scope(|scope| {
        let stopped = &stop;
        let worker = scope.spawn(move || {
            while !stopped.load(Ordering::Acquire) {
                let Some(pic) = read_access_unit(
                    &mut video,
                    codec,
                    Instant::now() + Duration::from_millis(30),
                )
                .map_err(|e| e.to_string())?
                else {
                    continue;
                };
                if tx.send(pic).is_err() {
                    break;
                }
            }
            Ok::<(), String>(())
        });
        let mut overlay = CursorOverlay::default();
        let result = (|| {
            while !stop.load(Ordering::Acquire) && window.pump_window() {
                match rx.try_recv() {
                    Ok(p) => {
                        if window.present(&p).map_err(|e| e.to_string())? {
                            ready.store(true, Ordering::Release);
                        }
                    }
                    Err(mpsc::TryRecvError::Disconnected) => break,
                    Err(mpsc::TryRecvError::Empty) => {}
                }
                let b = match cursor.network_receive(Instant::now() + Duration::from_millis(4)) {
                    Err(TransportError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => {
                        continue;
                    }
                    other => other.map_err(|e| e.to_string())?,
                };
                if let Some((pos, shape)) = overlay.update(&b).map_err(|e| e.to_string())? {
                    if window.layer.update(pos, shape).map_err(|e| e.to_string())?
                        && ready.load(Ordering::Acquire)
                    {
                        draw(&window.swap, &window.layer).map_err(|e| e.to_string())?;
                    }
                    cursor
                        .send_deadline(
                            &pos.acknowledgement(),
                            Instant::now() + Duration::from_millis(30),
                        )
                        .map_err(|e| e.to_string())?;
                }
            }
            Ok(())
        })();
        stop.store(true, Ordering::Release);
        drop(rx);
        result.and(worker.join().map_err(|_| "display video ingress failed")?)
    })
}

#[cfg(test)]
mod hardware_tests {
    use super::*;
    use crate::hardware_codec::HardwareEncoder;
    use capyio_display::PictureRequest;
    use std::{
        thread,
        time::{Duration, Instant},
    };

    /// Opt-in synthetic GPU traffic. Never acquires a desktop, window or monitor lease.
    #[test]
    #[ignore = "requires a D3D11 GPU and compatible Media Foundation hardware encoder"]
    fn synthetic_hardware_encoder_emits_initial_motion_and_refinement() {
        exercise(false);
    }

    #[test]
    #[ignore = "requires hardware AVC encode and DXVA decode"]
    fn synthetic_hardware_avc_decodes_to_d3d11_without_a_window() {
        exercise(true);
    }

    fn exercise(decode_avc: bool) {
        let _mf = MediaThread::start().unwrap();
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        let device = (0..)
            .map_while(|i| unsafe { factory.EnumAdapters1(i) }.ok())
            .filter(|a| {
                unsafe { a.GetDesc1() }
                    .is_ok_and(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            })
            .find_map(|a| d3d_device(&a).ok())
            .expect("hardware D3D11 adapter");
        let mode = IddMonitorMode {
            width: 1280,
            height: 720,
            refresh_millihz: 60_000,
        };
        let mut selected = None;
        let candidates: &[(OfficeCodec, bool)] = if decode_avc {
            &[(OfficeCodec::Avc, false)]
        } else {
            &[
                (OfficeCodec::Hevc, true),
                (OfficeCodec::Hevc, false),
                (OfficeCodec::Avc, true),
                (OfficeCodec::Avc, false),
            ]
        };
        for &(codec, chroma444) in candidates {
            match HardwareEncoder::open(&device, mode, codec, chroma444, 12_000_000) {
                Ok(mut enc) => {
                    if let Err(e) = enc.probe_chroma(&device, mode) {
                        eprintln!("{codec:?} 444={chroma444}: {e}");
                        continue;
                    }
                    selected = Some((enc, codec, chroma444));
                    break;
                }
                Err(e) => eprintln!("{codec:?} 444={chroma444}: {e}"),
            }
        }
        let (mut encoder, codec, chroma444) = selected.expect("no compatible hardware encoder");
        let desc = D3D11_TEXTURE2D_DESC {
            Width: mode.width,
            Height: mode.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            ..Default::default()
        };
        let mut decoder =
            decode_avc.then(|| HardwareDecoder::new(&device, mode, codec, chroma444).unwrap());
        let converter = VideoProcessor::new(
            &device,
            (mode.width, mode.height),
            (mode.width, mode.height),
            mode.refresh_millihz,
            false,
        )
        .unwrap();
        let mut decoded = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut decoded)) }.unwrap();
        let decoded = decoded.unwrap();
        let mut texture = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }.unwrap();
        let texture = texture.unwrap();
        let mut target = None;
        unsafe { device.CreateRenderTargetView(&texture, None, Some(&mut target)) }.unwrap();
        let target = target.unwrap();
        let context = unsafe { device.GetImmediateContext() }.unwrap();
        let clock = Instant::now();
        for (color, request) in [
            ([0.0, 0.2, 0.3, 1.0], PictureRequest::Initial),
            ([0.1, 0.2, 0.3, 1.0], PictureRequest::Motion),
            ([0.1, 0.2, 0.3, 1.0], PictureRequest::Refine),
        ] {
            if request == PictureRequest::Refine {
                thread::sleep(Duration::from_millis(100));
            }
            unsafe { context.ClearRenderTargetView(&target, &color) };
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut submitted = false;
            loop {
                assert!(
                    Instant::now() < deadline,
                    "waiting for {request:?}, submitted={submitted}"
                );
                if let Some(picture) = encoder.poll().unwrap() {
                    assert!(submitted);
                    if request != PictureRequest::Motion {
                        assert!(picture.key);
                    }
                    if let Some(decoder) = &mut decoder {
                        assert!(
                            decoder
                                .decode(&picture, |surface, slice| converter
                                    .blit(surface, slice, &decoded))
                                .unwrap(),
                            "decoder withheld {request:?} until another frame"
                        );
                    }
                    eprintln!(
                        "{codec:?} 444={chroma444} decoded={decode_avc} {request:?}: {} bytes, key={}",
                        picture.annex_b.len(),
                        picture.key
                    );
                    break;
                }
                if !submitted && encoder.can_submit() {
                    encoder
                        .submit(&texture, request, clock.elapsed().as_micros() as i64)
                        .unwrap();
                    submitted = true;
                }
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
}
