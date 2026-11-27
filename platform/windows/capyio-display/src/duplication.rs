//! Desktop Duplication for a verified extended output in the interactive session.
use std::time::{Duration, Instant};

use capyio_display::{DesktopMotion, PictureRequest};
use capyio_display_transport::cursor::{CursorPosition, CursorShape, ShapeKind};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, HMODULE, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Direct3D11::*,
            Dxgi::{Common::DXGI_MODE_ROTATION_IDENTITY, *},
        },
    },
    core::{Error, Interface, Result},
};

use crate::{IddConnectedMonitor, IddMonitorMode, verify_owned_windows_display_output};

pub struct DesktopUpdate<'a> {
    /// The texture is private to capture. The consumer must finish reading it
    /// or submit a conversion to an encoder-owned GPU surface before the next poll.
    pub picture: Option<(PictureRequest, &'a ID3D11Texture2D)>,
    pub pointer: Option<CursorPosition>,
    pub shape: Option<&'a CursorShape>,
}

pub struct DesktopDuplication {
    duplication: IDXGIOutputDuplication,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    latest: Option<ID3D11Texture2D>,
    dirty: Vec<RECT>,
    moved: Vec<DXGI_OUTDUPL_MOVE_RECT>,
    shape: Vec<u8>,
    cached_shape: Option<CursorShape>,
    hotspot: (i32, i32),
    mode: IddMonitorMode,
    started: Instant,
    motion: DesktopMotion,
}

struct Acquired<'a>(&'a IDXGIOutputDuplication);
impl Drop for Acquired<'_> {
    fn drop(&mut self) {
        // Acquired only after AcquireNextFrame succeeds, including error exits.
        let _ = unsafe { self.0.ReleaseFrame() };
    }
}

impl DesktopDuplication {
    pub fn open(monitor: IddConnectedMonitor, mode: IddMonitorMode) -> Result<Self> {
        let verify = || {
            verify_owned_windows_display_output(monitor, mode)
                .map_err(|e| Error::new(E_FAIL, e.to_string()))
        };
        let owned = verify()?;
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1()? };
        for index in 0.. {
            let adapter = unsafe { factory.EnumAdapters1(index)? };
            for output_index in 0.. {
                let output = match unsafe { adapter.EnumOutputs(output_index) } {
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    result => result?,
                };
                let desc = unsafe { output.GetDesc()? };
                let len = desc
                    .DeviceName
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(desc.DeviceName.len());
                if !desc.AttachedToDesktop.as_bool()
                    || String::from_utf16_lossy(&desc.DeviceName[..len]) != owned.gdi_device_name()
                {
                    continue;
                }
                let mut device = None;
                let mut context = None;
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
                        Some(&mut context),
                    )?
                };
                let device = device.ok_or(E_FAIL)?;
                let output: IDXGIOutput1 = output.cast()?;
                let duplication = unsafe { output.DuplicateOutput(&device)? };
                let surface = unsafe { duplication.GetDesc() };
                if verify()? != owned
                    || surface.ModeDesc.Width != mode.width
                    || surface.ModeDesc.Height != mode.height
                    || surface.Rotation != DXGI_MODE_ROTATION_IDENTITY
                {
                    return Err(Error::new(
                        E_FAIL,
                        "capture target changed during duplication setup",
                    ));
                }
                return Ok(Self {
                    device,
                    context: context.ok_or(E_FAIL)?,
                    duplication,
                    latest: None,
                    dirty: vec![],
                    moved: vec![],
                    shape: vec![],
                    cached_shape: None,
                    hotspot: (0, 0),
                    mode,
                    started: Instant::now(),
                    motion: DesktopMotion::default(),
                });
            }
        }
        Err(DXGI_ERROR_NOT_FOUND.into())
    }

    pub fn device(&self) -> &ID3D11Device {
        &self.device
    }

    /// Finite waits let the owner observe revocation and fire a refinement even
    /// when DXGI never signals another desktop or mouse event.
    pub fn poll(&mut self, maximum_wait: Duration) -> Result<DesktopUpdate<'_>> {
        let due = self
            .motion
            .deadline()
            .map(|d| d.saturating_sub(self.started.elapsed()));
        let wait = due
            .unwrap_or(maximum_wait)
            .min(maximum_wait)
            .min(Duration::from_millis(100));
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource = None;
        let acquired = unsafe {
            self.duplication.AcquireNextFrame(
                wait.as_nanos().div_ceil(1_000_000) as u32,
                &mut info,
                &mut resource,
            )
        };
        let now = self.started.elapsed();
        let mut pointer = None;
        let mut shape = None;
        let request = match acquired {
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => self.motion.timer(now),
            result => {
                result?;
                let _frame = Acquired(&self.duplication);
                let size = info.TotalMetadataBufferSize as usize;
                if size > 8 * 1024 * 1024 || info.PointerShapeBufferSize > 256 * 256 * 4 {
                    return Err(Error::new(
                        E_INVALIDARG,
                        "duplication metadata exceeds capacity",
                    ));
                }
                let (mut dirty_bytes, mut move_bytes) = (0, 0);
                if size != 0 {
                    self.dirty
                        .resize(size.div_ceil(size_of::<RECT>()), RECT::default());
                    self.moved.resize(
                        size.div_ceil(size_of::<DXGI_OUTDUPL_MOVE_RECT>()),
                        Default::default(),
                    );
                    unsafe {
                        self.duplication.GetFrameMoveRects(
                            size as u32,
                            self.moved.as_mut_ptr(),
                            &mut move_bytes,
                        )?;
                        self.duplication.GetFrameDirtyRects(
                            size as u32,
                            self.dirty.as_mut_ptr(),
                            &mut dirty_bytes,
                        )?;
                    }
                }
                if info.PointerShapeBufferSize != 0 {
                    self.shape.resize(info.PointerShapeBufferSize as usize, 0);
                    let mut shape_info = DXGI_OUTDUPL_POINTER_SHAPE_INFO::default();
                    let mut actual = 0;
                    unsafe {
                        self.duplication.GetFramePointerShape(
                            info.PointerShapeBufferSize,
                            self.shape.as_mut_ptr().cast(),
                            &mut actual,
                            &mut shape_info,
                        )?
                    };
                    let new_shape = unpack_shape(
                        shape_info,
                        self.shape.get(..actual as usize).ok_or(E_INVALIDARG)?,
                    )?;
                    self.hotspot = (shape_info.HotSpot.x, shape_info.HotSpot.y);
                    if self
                        .cached_shape
                        .as_ref()
                        .is_none_or(|s| s.id() != new_shape.id())
                    {
                        self.cached_shape = Some(new_shape);
                        shape = self.cached_shape.as_ref();
                    }
                }
                if info.LastMouseUpdateTime != 0 {
                    let pos = info.PointerPosition.Position;
                    pointer = Some(CursorPosition {
                        x_norm: normalize(pos.x.saturating_add(self.hotspot.0), self.mode.width),
                        y_norm: normalize(pos.y.saturating_add(self.hotspot.1), self.mode.height),
                        visible: info.PointerPosition.Visible.as_bool()
                            && self.cached_shape.is_some(),
                        shape: self.cached_shape.as_ref().map_or([0; 32], CursorShape::id),
                    });
                }
                let request = self
                    .motion
                    .desktop(now, dirty_bytes as usize, move_bytes as usize);
                if matches!(
                    request,
                    Some(PictureRequest::Initial | PictureRequest::Motion)
                ) {
                    let input: ID3D11Texture2D = resource.ok_or(E_FAIL)?.cast()?;
                    if self.latest.is_none() {
                        let mut desc = D3D11_TEXTURE2D_DESC::default();
                        unsafe { input.GetDesc(&mut desc) };
                        desc.Usage = D3D11_USAGE_DEFAULT;
                        desc.CPUAccessFlags = 0;
                        desc.MiscFlags = 0;
                        // The retained RGB surface also feeds the fixed-function video processor.
                        desc.BindFlags =
                            (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32;
                        unsafe {
                            self.device
                                .CreateTexture2D(&desc, None, Some(&mut self.latest))?
                        };
                    }
                    unsafe {
                        self.context
                            .CopyResource(self.latest.as_ref().ok_or(E_FAIL)?, &input)
                    };
                }
                request
            }
        };
        Ok(DesktopUpdate {
            picture: request.zip(self.latest.as_ref()),
            pointer,
            shape,
        })
    }
}

fn normalize(pixel: i32, dimension: u32) -> u16 {
    let last = dimension.saturating_sub(1).max(1);
    let value = pixel.clamp(0, last as i32) as u64;
    ((value * 65535 + u64::from(last) / 2) / u64::from(last)) as u16
}

fn unpack_shape(info: DXGI_OUTDUPL_POINTER_SHAPE_INFO, bytes: &[u8]) -> Result<CursorShape> {
    let (kind, rows, height, row_bytes) = match info.Type {
        1 if info.Height.is_multiple_of(2) => (
            ShapeKind::Monochrome,
            info.Height,
            info.Height / 2,
            info.Width.div_ceil(8),
        ),
        2 | 4 => (
            if info.Type == 2 {
                ShapeKind::Color
            } else {
                ShapeKind::MaskedColor
            },
            info.Height,
            info.Height,
            info.Width.checked_mul(4).ok_or(E_INVALIDARG)?,
        ),
        _ => return Err(E_INVALIDARG.into()),
    };
    if !(1..=256).contains(&info.Width)
        || !(1..=256).contains(&height)
        || row_bytes > info.Pitch
        || info
            .Pitch
            .checked_mul(rows)
            .is_none_or(|n| n as usize != bytes.len())
    {
        return Err(E_INVALIDARG.into());
    }
    let mut packed = Vec::with_capacity((row_bytes * rows) as usize);
    for row in bytes.chunks_exact(info.Pitch as usize) {
        packed.extend_from_slice(&row[..row_bytes as usize]);
    }
    let hot = (
        info.HotSpot.x.try_into().map_err(|_| E_INVALIDARG)?,
        info.HotSpot.y.try_into().map_err(|_| E_INVALIDARG)?,
    );
    CursorShape::new(kind, info.Width as u16, height as u16, hot, &packed)
        .map_err(|_| E_INVALIDARG.into())
}
